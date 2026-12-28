//! Explicitly selected aggregate reports share an audit receiver's transport
//! and credential lease, but never advance the compliance cursor.
use super::{Delivery, NAMESPACE, receipt};
use openemployee_store::{Keyring, checked_endpoint};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(FromRow)]
struct Outgoing {
    id: Uuid,
    destination: Uuid,
    endpoint: String,
    format: String,
    secret: Vec<u8>,
    report: Value,
}

impl Delivery {
    pub(crate) async fn report_step(&self, key: &Keyring) -> anyhow::Result<bool> {
        let mut tx = self.pool.begin().await?;
        let row:Option<Outgoing>=sqlx::query_as("SELECT r.id,r.destination,d.endpoint,d.format,d.secret,
             jsonb_build_object('type','openemployee.supervision.v1','team_id',s.team_id,
             'observed_at',r.observed_at,'scheduled_for',r.scheduled_for,'intervals',r.intervals,
             'counts',r.counts,'raised',r.raised,'cleared',r.cleared) report
            FROM oe_supervision_reports r
            JOIN oe_supervision_schedules s ON s.id=r.schedule AND s.revision=r.revision AND s.enabled
            JOIN principals p ON p.id=s.owner_id AND p.enabled AND p.kind='admin'
            JOIN oe_audit_destinations d ON d.id=s.destination AND d.id=r.destination AND d.enabled
            WHERE r.state='pending' AND r.next_attempt<=clock_timestamp()
              AND (d.lease_until IS NULL OR d.lease_until<=clock_timestamp())
              AND NOT EXISTS (SELECT 1 FROM oe_supervision_reports prior WHERE prior.schedule=r.schedule
                    AND prior.state='pending' AND prior.seq<r.seq)
            ORDER BY r.next_attempt,r.seq LIMIT 1 FOR UPDATE OF d,s,r SKIP LOCKED")
            .fetch_optional(&mut *tx).await?;
        let Some(row) = row else { return Ok(false) };
        self.licenses.require_in(&mut tx).await?;
        let secret = key.open_extension(NAMESPACE, row.destination, &row.secret)?;
        let event_id = format!("supervision:{}", row.id);
        let hec = row.format == "splunk_hec";
        let request = self
            .client
            .post(checked_endpoint(&row.endpoint)?)
            .header("idempotency-key", &event_id);
        let request = if hec {
            request
                .header("authorization", format!("Splunk {}", secret.as_str()))
                .json(
                    &json!({"source":"openemployee","sourcetype":"openemployee:supervision",
                    "event":{"event_id":event_id,"record":row.report}}),
                )
        } else {
            anyhow::ensure!(row.format == "https", "invalid report destination");
            request
                .bearer_auth(secret.as_str())
                .json(&json!({"id":event_id,"event":row.report}))
        }
        .build()
        .map_err(|_| anyhow::anyhow!("invalid report request"))?;
        drop(secret);
        let lease = Uuid::new_v4();
        sqlx::query("UPDATE oe_audit_destinations SET delivery_lease=$2,lease_until=clock_timestamp()+interval '30 seconds'
            WHERE id=$1").bind(row.destination).bind(lease).execute(&mut *tx).await?;
        sqlx::query("UPDATE oe_supervision_reports SET attempts=attempts+1,lease=$2,last_result='sending',
             next_attempt=clock_timestamp()+make_interval(secs=>least(3600.0,30.0*power(2.0,least(attempts,7))))
             WHERE id=$1")
            .bind(row.id).bind(lease).execute(&mut *tx).await?;
        self.licenses.require_in(&mut tx).await?;
        tx.commit().await?;
        // At-least-once with a stable ID. Never hold a database lock across I/O.
        let result = receipt::read(self.client.execute(request).await, hec).await;
        let mut tx = self.pool.begin().await?;
        let released = sqlx::query(
            "UPDATE oe_audit_destinations SET delivery_lease=NULL,lease_until=NULL
            WHERE id=$1 AND delivery_lease=$2",
        )
        .bind(row.destination)
        .bind(lease)
        .execute(&mut *tx)
        .await?;
        if released.rows_affected() != 1 {
            return Ok(false);
        }
        let finished = sqlx::query(
            "UPDATE oe_supervision_reports SET lease=NULL,last_result=$3,
            state=CASE WHEN $4 THEN 'accepted' ELSE state END,
            accepted_at=CASE WHEN $4 THEN clock_timestamp() END,
            next_attempt=greatest(next_attempt,clock_timestamp()+make_interval(secs=>$5::int))
            WHERE id=$1 AND lease=$2 AND state='pending'",
        )
        .bind(row.id)
        .bind(lease)
        .bind(result.class)
        .bind(result.accepted())
        .bind(result.retry_seconds)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(finished.rows_affected() == 1 && result.accepted())
    }
}
