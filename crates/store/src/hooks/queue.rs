use super::*;
use chrono::SecondsFormat;

const MAX_ATTEMPTS: i32 = 6;

#[derive(FromRow)]
struct Job {
    id: Uuid,
    hook_id: Uuid,
    hook_revision: i64,
    task_id: Uuid,
    task_revision: i64,
    stream_seq: i64,
    event: String,
    occurred_at: DateTime<Utc>,
    state: String,
    attempts: i32,
    attempt_id: Option<Uuid>,
}

impl Job {
    fn payload(&self, seat: Uuid) -> Value {
        json!({"version":1,"kind":"event","hook_id":self.hook_id,"delivery_id":self.id,
            "seat_id":seat,"task_id":self.task_id,"revision":self.task_revision,
            "sequence":self.stream_seq,"event":self.event,
            "occurred_at":self.occurred_at.to_rfc3339_opts(SecondsFormat::Micros,true)})
    }
}

pub struct Delivery {
    pub request: Request,
    hook_id: Uuid,
    revision: i64,
    number: i32,
}

async fn allowed(tx: &mut Tx<'_>, h: &Hook, d: &Job) -> Result<bool, Error> {
    let Some(owner) = h.activated_by else {
        return Ok(false);
    };
    if h.state != "active"
        || d.hook_revision != h.revision
        || d.hook_id != h.id
        || !EVENTS.contains(&d.event.as_str())
        || !h.events.contains(&d.event)
        || !eligible(tx, h).await?
    {
        return Ok(false);
    }
    // Delivery has no employee session. An operator's interactive source
    // rights must not leak into an unattended replay or retry.
    sqlx::query("SELECT set_config('openemployee.reader_session','',true)")
        .execute(&mut **tx)
        .await?;
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM principals p WHERE p.id=$1 AND p.enabled
        AND hook_task_visible($2,$3,p.id) AND (p.kind='admin' OR (p.kind='employee' AND EXISTS(
            SELECT 1 FROM memberships m WHERE m.team_id=$4 AND m.principal_id=p.id AND m.role='owner'))))")
        .bind(owner).bind(d.task_id).bind(h.seat_id).bind(h.team_id).fetch_one(&mut **tx).await?)
}

async fn cancel(tx: &mut Tx<'_>, id: Uuid) -> Result<(), Error> {
    sqlx::query("UPDATE hook_deliveries SET state='canceled',lease_until=NULL,last_result='permission_lost' WHERE id=$1")
        .bind(id).execute(&mut **tx).await?;
    Ok(())
}

impl Store {
    /// The journal commits before the HTTP call. Recovery reuses the event
    /// identity but signs a fresh attempt; the receiver must deduplicate it.
    pub async fn next_hook_delivery(&self, key: &Keyring) -> Result<Option<Delivery>, Error> {
        let mut tx = self.pool.begin().await?;
        let candidate:Option<Uuid>=sqlx::query_scalar("SELECT h.id FROM event_hooks h JOIN hook_deliveries d ON d.hook_id=h.id
            WHERE ((d.state='pending' AND d.ready_at<=clock_timestamp())
               OR (d.state='sending' AND d.lease_until<=clock_timestamp()))
            AND NOT EXISTS(SELECT 1 FROM hook_deliveries prev WHERE prev.hook_id=h.id AND prev.task_id=d.task_id
                AND prev.stream_seq<d.stream_seq AND prev.state IN ('pending','sending'))
            ORDER BY d.ready_at,d.id LIMIT 1 FOR NO KEY UPDATE OF h SKIP LOCKED")
            .fetch_optional(&mut *tx).await?;
        let Some(hook) = candidate else {
            return Ok(None);
        };
        let h = get(&mut tx, hook).await?;
        let job:Option<Job>=sqlx::query_as("SELECT d.* FROM hook_deliveries d
            WHERE d.hook_id=$1 AND ((d.state='pending' AND d.ready_at<=clock_timestamp())
               OR (d.state='sending' AND d.lease_until<=clock_timestamp()))
            AND NOT EXISTS(SELECT 1 FROM hook_deliveries prev WHERE prev.hook_id=$1 AND prev.task_id=d.task_id
                AND prev.stream_seq<d.stream_seq AND prev.state IN ('pending','sending'))
            ORDER BY d.ready_at,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED")
            .bind(hook).fetch_optional(&mut *tx).await?;
        let Some(d) = job else { return Ok(None) };
        if d.state == "sending" {
            sqlx::query(
                "UPDATE hook_attempts SET outcome='lease_expired',finished_at=clock_timestamp()
                WHERE id=$1 AND finished_at IS NULL",
            )
            .bind(d.attempt_id)
            .execute(&mut *tx)
            .await?;
            if d.attempts >= MAX_ATTEMPTS {
                sqlx::query("UPDATE hook_deliveries SET state='failed',lease_until=NULL,last_result='lease_expired' WHERE id=$1")
                    .bind(d.id).execute(&mut *tx).await?;
                tx.commit().await?;
                return Ok(None);
            }
        }
        if !allowed(&mut tx, &h, &d).await? {
            cancel(&mut tx, d.id).await?;
            tx.commit().await?;
            return Ok(None);
        }
        let request = Request::sign(&h, key, d.id, &d.payload(h.seat_id))?;
        let number = d
            .attempts
            .checked_add(1)
            .ok_or(Error::Conflict("hook attempt limit"))?;
        sqlx::query(
            "INSERT INTO hook_attempts(id,delivery_id,number,signed_at,body_sha256,signature)
            VALUES($1,$2,$3,$4,$5,$6)",
        )
        .bind(request.attempt)
        .bind(d.id)
        .bind(number)
        .bind(request.timestamp)
        .bind(&request.hash)
        .bind(&request.signature)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "UPDATE hook_deliveries SET state='sending',attempts=$2,attempt_id=$3,
            lease_until=clock_timestamp()+interval '45 seconds',last_result=NULL WHERE id=$1",
        )
        .bind(d.id)
        .bind(number)
        .bind(request.attempt)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(Delivery {
            request,
            hook_id: hook,
            revision: h.revision,
            number,
        }))
    }

    pub async fn hook_dispatch_current(&self, delivery: &Delivery) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        let h = get(&mut tx, delivery.hook_id).await?;
        let row: Option<Job> = sqlx::query_as(
            "SELECT * FROM hook_deliveries WHERE id=$1 AND state='sending'
            AND attempt_id=$2 AND lease_until>clock_timestamp() FOR UPDATE",
        )
        .bind(delivery.request.delivery)
        .bind(delivery.request.attempt)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(job) = row else { return Ok(false) };
        let current = h.revision == delivery.revision
            && h.endpoint == delivery.request.endpoint
            && allowed(&mut tx, &h, &job).await?;
        if !current {
            cancel(&mut tx, job.id).await?;
        }
        tx.commit().await?;
        Ok(current)
    }

    pub async fn finish_hook_delivery(
        &self,
        delivery: Delivery,
        response: Response,
    ) -> Result<(), Error> {
        let request = &delivery.request;
        let mut tx = self.pool.begin().await?;
        let h = get(&mut tx, delivery.hook_id).await?;
        let active = h.revision == delivery.revision && h.state == "active";
        let valid = request.verified(&response);
        let (reason, retry) = match response.status {
            _ if valid => ("verified", false),
            None => ("transport", true),
            Some(200..=299) => ("unverified_receipt", true),
            Some(408 | 425 | 429 | 500..=599) => ("receiver_busy", true),
            _ => ("rejected", false),
        };
        let state = if valid {
            "verified"
        } else if retry && delivery.number < MAX_ATTEMPTS {
            "pending"
        } else {
            "failed"
        };
        let delay = 5i32 * 2i32.pow(delivery.number.clamp(1, 6) as u32 - 1);
        let updated=sqlx::query("UPDATE hook_deliveries SET state=$3,last_result=$4,lease_until=NULL,
            ready_at=clock_timestamp()+make_interval(secs=>$5::integer)
            WHERE id=$1 AND attempt_id=$2 AND state='sending' AND lease_until>clock_timestamp() AND $6")
            .bind(request.delivery).bind(request.attempt).bind(state).bind(reason).bind(delay).bind(active)
            .execute(&mut *tx).await?;
        if updated.rows_affected() != 1 {
            tx.rollback().await?;
            return Err(Error::Conflict("hook delivery was fenced"));
        }
        sqlx::query("UPDATE hook_attempts SET outcome=$2,finished_at=clock_timestamp(),status=$3,receipt=$4 WHERE id=$1")
            .bind(request.attempt).bind(reason).bind(response.status)
            .bind(if valid{response.receipt}else{None}).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn retry_hook_delivery(
        &self,
        who: &Human,
        id: Uuid,
        delivery: Uuid,
        expected: i64,
        attempts: i32,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (h, _) = managed(&mut tx, who, id).await?;
        let row: Job =
            sqlx::query_as("SELECT * FROM hook_deliveries WHERE hook_id=$1 AND id=$2 FOR UPDATE")
                .bind(id)
                .bind(delivery)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        if h.revision != expected || row.state != "failed" || row.attempts != attempts {
            // Drop queues an asynchronous rollback. Release both row locks
            // before returning so SKIP LOCKED can see the original retry.
            tx.rollback().await?;
            return Err(Error::Conflict("refresh failed delivery before retrying"));
        }
        if !allowed(&mut tx, &h, &row).await? {
            tx.rollback().await?;
            return Err(Error::Denied);
        }
        sqlx::query("UPDATE hook_deliveries SET state='pending',ready_at=clock_timestamp(),last_result='manual_retry' WHERE id=$1")
            .bind(delivery).execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id(),
            None,
            "hook.retry_requested",
            json!({"hook":id,"delivery":delivery}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn hook_deliveries(
        &self,
        who: &Human,
        id: Uuid,
        before: Option<Uuid>,
    ) -> Result<Value, Error> {
        #[derive(FromRow)]
        struct Row {
            #[sqlx(flatten)]
            job: Job,
            details: Value,
        }
        let mut tx = self.pool.begin().await?;
        let (h, _) = managed(&mut tx, who, id).await?;
        let mut rows:Vec<Row>=sqlx::query_as("SELECT d.*,jsonb_strip_nulls(jsonb_build_object(
                'state',d.state,'attempts',d.attempts,'reason',d.last_result,'revision',d.hook_revision,
                'next_attempt',CASE WHEN d.state='pending' THEN d.ready_at END,
                'attempt_id',a.id,'status',a.status,'signed_at',a.signed_at,'signature',a.signature,
                'body_sha256',a.body_sha256,'receipt',a.receipt,'finished_at',a.finished_at)) AS details
            FROM hook_deliveries d
            LEFT JOIN hook_attempts a ON a.id=d.attempt_id
            WHERE d.hook_id=$1 AND hook_task_visible(d.task_id,$2,$4)
              AND ($3::uuid IS NULL OR (d.created_at,d.id)<(
                SELECT created_at,id FROM hook_deliveries WHERE hook_id=$1 AND id=$3))
            ORDER BY d.created_at DESC,d.id DESC LIMIT 51")
            .bind(id).bind(h.seat_id).bind(before).bind(who.id()).fetch_all(&mut *tx).await?;
        let more = rows.len() > 50;
        rows.truncate(50);
        let next = if more {
            rows.last().map(|r| r.job.id)
        } else {
            None
        };
        let items: Vec<_> = rows
            .into_iter()
            .map(|mut row| {
                let payload = row.job.payload(h.seat_id);
                row.details["body"] = json!(String::from_utf8_lossy(
                    &openemployee_domain::canonical_json(&payload)
                ));
                row.details["event"] = payload;
                row.details
            })
            .collect();
        log(
            &mut tx,
            who.id(),
            None,
            "hook.delivery_inspected",
            json!({"hook":id,"count":items.len()}),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"items":items,"next_before":next}))
    }
}
