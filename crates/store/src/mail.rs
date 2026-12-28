use chrono::{DateTime, Utc};
use openemployee_domain::{RolePack, canonical_json, sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    Error, Human, Keyring, Lease, Store,
    live::controls,
    work::{Tx, current_human, log},
};

pub(crate) const SOURCE: &str = "mail.message";
mod catalog;
mod support;
pub use catalog::{InboxChoice, InboxConnection};
pub use support::SupportConfirmation;
#[cfg(test)]
mod tests;
const INTAKE: &str = "mail.inbox.intake";
const READ: &str = "mail.message.read";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxConfig {
    pub seat_id: Uuid,
    pub role_digest: String,
    pub duty: String,
    pub lookback_hours: i32,
}

#[derive(FromRow, Serialize)]
pub struct InboxStatus {
    pub id: Uuid,
    pub seat_id: Uuid,
    pub seat_name: String,
    pub seat_paused: bool,
    pub role_digest: String,
    pub duty: String,
    pub lookback_hours: i32,
    pub lower_bound: DateTime<Utc>,
    pub next_poll: DateTime<Utc>,
    pub last_success: Option<DateTime<Utc>>,
    pub last_failure: Option<String>,
    pub failures: i32,
    pub resyncs: i32,
    pub last_resync: Option<DateTime<Utc>>,
    pub page_count: i32,
    pub paused: bool,
}

pub struct InboxMessage {
    pub id: String,
    pub received_at: DateTime<Utc>,
    pub subject: String,
    pub sender: String,
    pub excerpt: String,
}

pub struct InboxPage {
    pub messages: Vec<InboxMessage>,
    pub cursor: String,
    pub more: bool,
}

#[derive(Clone, Copy)]
pub enum InboxFailure {
    Throttled(i32),
    Unavailable,
    Unauthorized,
    InvalidResponse,
    ExpiredCursor,
}

#[derive(FromRow)]
pub struct InboxLease {
    pub provider: String,
    pub endpoint: String,
    pub lower_bound: DateTime<Utc>,
    connection_id: Uuid,
    id: Uuid,
    lease: Uuid,
    secret: Vec<u8>,
    cursor_sealed: Option<Vec<u8>>,
}

impl InboxLease {
    pub fn credential(&self, key: &Keyring) -> Result<Zeroizing<String>, Error> {
        key.open("connector", self.connection_id, &self.secret)
    }

    pub fn cursor(&self, key: &Keyring) -> Result<Option<Zeroizing<String>>, Error> {
        self.cursor_sealed
            .as_deref()
            .map(|data| key.open_extension("mail.cursor", self.id, data))
            .transpose()
    }
}

async fn admin(tx: &mut Tx<'_>, actor: &Human) -> Result<(), Error> {
    if current_human(tx, actor).await? != "admin" {
        return Err(Error::Denied);
    }
    Ok(())
}

async fn allowed(tx: &mut Tx<'_>, connection: Uuid) -> Result<bool, Error> {
    let policy = controls(tx).await?;
    Ok([READ, INTAKE]
        .iter()
        .all(|cap| policy.allows_effect(cap) && !policy.require_review.contains(*cap))
        && policy.allows_source(SOURCE)
        && policy.allows_source(&format!("connection.{}", connection.simple())))
}

#[derive(FromRow)]
struct Destination {
    principal_id: Uuid,
    seat_id: Uuid,
    duty: String,
}

/// Evidence stays attached to the exact inbox grant, even after a handover.
pub(crate) async fn record(tx: &mut Tx<'_>, lease: &Lease) -> Result<Option<(Uuid, Value)>, Error> {
    evidence_for(tx, lease.task_id, lease.seat_id).await
}

async fn evidence_for(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
) -> Result<Option<(Uuid, Value)>, Error> {
    let item: Option<(Uuid, Uuid, Value)> =
        sqlx::query_as("SELECT source_id,connection_id,evidence FROM mail_items WHERE task_id=$1")
            .bind(task)
            .fetch_optional(&mut **tx)
            .await?;
    let Some((id, connection, evidence)) = item else {
        return Ok(None);
    };
    if !Store::mail_source_current_in(tx, id, seat, connection).await? {
        return Err(Error::Denied);
    }
    Ok(Some((connection, evidence)))
}

async fn destination(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<Destination>, Error> {
    let row = sqlx::query_as(
        "SELECT s.principal_id,s.id AS seat_id,m.duty
         FROM mail_sources m JOIN connections c ON c.id=m.connection_id
         JOIN seats s ON s.id=m.seat_id JOIN principals p ON p.id=s.principal_id
         JOIN principals a ON a.id=m.approved_by
         WHERE m.id=$1 AND a.enabled AND a.kind='admin'
         AND s.role_digest=m.role_digest AND s.mode<>'replay' AND p.enabled
         AND NOT s.paused AND NOT s.release_pending AND c.enabled AND c.secret IS NOT NULL
         AND (c.team_id IS NULL OR c.team_id=s.team_id)
         FOR SHARE OF s,c,p,a",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

struct ReviewedMessage {
    connection: Uuid,
    body: Value,
    rules_revision: i64,
    redacted: bool,
}

async fn inspect(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: Uuid,
    seat: Uuid,
) -> Result<Option<ReviewedMessage>, Error> {
    let (connection, mut evidence) = evidence_for(tx, task, seat).await?.ok_or(Error::NotFound)?;
    let rules = crate::content::current(tx, seat).await?;
    let mut findings = Vec::new();
    let allowed = openemployee_domain::content::filter_sources(
        &mut evidence,
        &[
            "human.request",
            SOURCE,
            &format!("connection.{}", connection.simple()),
        ],
        &rules.rules,
        &mut findings,
    );
    crate::content::log_detections(tx, actor.id(), task, &findings).await?;
    log(
        tx,
        actor.id(),
        Some(task),
        "mail.evidence_inspected",
        json!({"connection":connection,"allowed":allowed,"rules":rules.revision}),
    )
    .await?;
    Ok(allowed.then(|| ReviewedMessage {
        connection,
        body: evidence,
        rules_revision: rules.revision,
        redacted: findings
            .iter()
            .any(|d| d.mode == openemployee_domain::content::DetectionMode::Redact),
    }))
}

impl Store {
    /// Recheck an exact inbox binding without exposing its contents. Callers
    /// still need the task, reader and source-rule checks for their operation.
    pub async fn mail_source_current_in(
        tx: &mut Tx<'_>,
        source: Uuid,
        seat: Uuid,
        connection: Uuid,
    ) -> Result<bool, Error> {
        let bound = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM mail_sources WHERE id=$1 AND seat_id=$2 AND connection_id=$3
              AND last_failure IS DISTINCT FROM 'restore' FOR SHARE",
        )
        .bind(source)
        .bind(seat)
        .bind(connection)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(bound.is_some()
            && destination(tx, source).await?.is_some()
            && allowed(tx, connection).await?)
    }

    pub async fn mail_evidence(&self, actor: &Human, task: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, actor).await?;
        let locked = crate::jobs::lock_task(&mut tx, task).await?;
        if !crate::work::can_review(&mut tx, actor.id(), locked.team_id).await? {
            return Err(Error::NotFound);
        }
        let item = inspect(&mut tx, actor, task, locked.seat_id).await?;
        tx.commit().await?;
        item.map(|item| item.body)
            .ok_or(Error::Conflict("A source rule blocks this message."))
    }

    /// This binding grants the typed inbox reader, never a general mail tool.
    pub async fn configure_inbox(
        &self,
        actor: &Human,
        connection: Uuid,
        input: InboxConfig,
    ) -> Result<Uuid, Error> {
        if !(1..=168).contains(&input.lookback_hours) || !valid_id(&input.duty) {
            return Err(Error::Invalid("mail intake limits or duty"));
        }
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let (provider, pack, operation): (
            String,
            Json<RolePack>,
            Json<openemployee_domain::integrations::Operation>,
        ) = sqlx::query_as(
            "SELECT c.provider,r.pack,o.definition FROM seats s
                JOIN principals p ON p.id=s.principal_id
                JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
                JOIN connections c ON c.id=$1 AND (c.team_id IS NULL OR c.team_id=s.team_id)
                JOIN operations o ON o.connection_id=c.id AND o.capability=$4
                WHERE s.id=$2 AND s.role_digest=$3 AND s.mode<>'replay' AND p.enabled
                AND c.enabled AND c.secret IS NOT NULL FOR SHARE OF c,s,p",
        )
        .bind(connection)
        .bind(input.seat_id)
        .bind(&input.role_digest)
        .bind(READ)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        use openemployee_domain::presets::Preset;
        let preset = match provider.as_str() {
            "microsoft.graph" => Preset::MicrosoftGraph,
            "google.gmail" => Preset::GoogleGmail,
            _ => return Err(Error::Denied),
        };
        if !preset.operations().contains(&operation.0)
            || !pack.duties.iter().any(|d| d.id == input.duty)
            || ![READ, INTAKE]
                .iter()
                .all(|cap| pack.capabilities.iter().any(|c| c == cap))
            || pack.digest() != input.role_digest
            || !allowed(&mut tx, connection).await?
        {
            return Err(Error::Denied);
        }
        let id = Uuid::new_v4();
        let changed = sqlx::query(
            "INSERT INTO mail_sources(connection_id,id,seat_id,role_digest,duty,
                approved_by,lookback_hours,lower_bound)
            VALUES($1,$2,$3,$4,$5,$6,$7,clock_timestamp()-make_interval(hours=>$7))
            ON CONFLICT(connection_id) DO NOTHING",
        )
        .bind(connection)
        .bind(id)
        .bind(input.seat_id)
        .bind(&input.role_digest)
        .bind(&input.duty)
        .bind(actor.id())
        .bind(input.lookback_hours)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict("an inbox binding already exists"));
        }
        log(
            &mut tx,
            actor.id(),
            None,
            "mail.bound",
            json!({"connection":connection,"binding":id,
            "seat":input.seat_id,"duty":input.duty,"lookback_hours":input.lookback_hours}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn inbox_status(
        &self,
        actor: &Human,
        connection: Uuid,
    ) -> Result<Option<InboxStatus>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let status = sqlx::query_as(
            "SELECT m.id,m.seat_id,s.name AS seat_name,s.paused AS seat_paused,
                m.role_digest,m.duty,m.lookback_hours,m.lower_bound,m.next_poll,m.last_success,
                m.last_failure,m.failures,m.resyncs,m.last_resync,m.page_count,m.paused
            FROM mail_sources m JOIN seats s ON s.id=m.seat_id WHERE m.connection_id=$1",
        )
        .bind(connection)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(status)
    }

    pub async fn remove_inbox(
        &self,
        actor: &Human,
        connection: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let removed = sqlx::query("DELETE FROM mail_sources WHERE connection_id=$1 AND id=$2")
            .bind(connection)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if removed.rows_affected() != 1 {
            return Err(Error::NotFound);
        }
        log(
            &mut tx,
            actor.id(),
            None,
            "mail.unbound",
            json!({"connection":connection,"binding":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn pause_inbox(
        &self,
        actor: &Human,
        connection: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let changed = sqlx::query(
            "UPDATE mail_sources SET paused=true,lease=NULL,lease_until=NULL
             WHERE connection_id=$1 AND id=$2 AND NOT paused",
        )
        .bind(connection)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict("inbox is not active"));
        }
        log(
            &mut tx,
            actor.id(),
            None,
            "mail.paused",
            json!({"connection":connection,"binding":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn resume_inbox(
        &self,
        actor: &Human,
        connection: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let changed = sqlx::query(
            "UPDATE mail_sources SET paused=false,page_count=0,
                last_failure=CASE WHEN last_failure='throttled' THEN last_failure END,
                next_poll=CASE WHEN last_failure='throttled' THEN greatest(next_poll,clock_timestamp())
                          ELSE clock_timestamp() END,lease=NULL,lease_until=NULL
            WHERE connection_id=$1 AND id=$2 AND paused",
        )
        .bind(connection)
        .bind(id)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict("inbox is not paused"));
        }
        log(
            &mut tx,
            actor.id(),
            None,
            "mail.resumed",
            json!({"connection":connection,"binding":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn claim_inbox(&self) -> Result<Option<InboxLease>, Error> {
        let mut tx = self.pool.begin().await?;
        let candidate: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT m.id,m.connection_id FROM mail_sources m JOIN seats s ON s.id=m.seat_id
             WHERE NOT m.paused AND m.next_poll<=clock_timestamp()
               AND (m.lease_until IS NULL OR m.lease_until<=clock_timestamp())
             ORDER BY m.next_poll,m.connection_id LIMIT 1 FOR SHARE OF s SKIP LOCKED FOR UPDATE OF m SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some((id, connection)) = candidate else {
            return Ok(None);
        };
        if destination(&mut tx, id).await?.is_none() || !allowed(&mut tx, connection).await? {
            sqlx::query(
                "UPDATE mail_sources SET next_poll=clock_timestamp()+interval '1 minute',
                lease=NULL,lease_until=NULL,last_failure='authorization' WHERE id=$1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(None);
        }
        let lease=sqlx::query_as("UPDATE mail_sources m SET lease=$2,
                lease_until=clock_timestamp()+interval '90 seconds'
             FROM connections c WHERE m.id=$1 AND c.id=m.connection_id
             RETURNING c.endpoint,c.provider,c.secret,m.connection_id,m.id,m.lease,m.lower_bound,m.cursor_sealed")
            .bind(id).bind(Uuid::new_v4()).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok(Some(lease))
    }

    /// A page can require several provider reads. Each request must still
    /// belong to the current lease and the original authorized destination.
    pub async fn check_inbox(&self, lease: &InboxLease) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if destination(&mut tx, lease.id).await?.is_none()
            || !allowed(&mut tx, lease.connection_id).await?
            || sqlx::query_scalar::<_, Uuid>(
                "SELECT id FROM mail_sources WHERE id=$1 AND lease=$2 AND NOT paused
                  AND lease_until>clock_timestamp() FOR SHARE",
            )
            .bind(lease.id)
            .bind(lease.lease)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
        {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn inbox_failed(
        &self,
        lease: &InboxLease,
        failure: InboxFailure,
    ) -> Result<(), Error> {
        let (reason, delay, reset) = match failure {
            InboxFailure::Throttled(seconds) => ("throttled", seconds.clamp(30, 86_400), false),
            InboxFailure::Unavailable => ("unavailable", 30, false),
            InboxFailure::Unauthorized => ("unauthorized", 300, false),
            InboxFailure::InvalidResponse => ("invalid_response", 60, false),
            InboxFailure::ExpiredCursor => ("expired_cursor", 30, true),
        };
        let changed=sqlx::query("UPDATE mail_sources SET lease=NULL,lease_until=NULL,
            last_failure=$3,failures=least(failures+1,1000),
            next_poll=clock_timestamp()+make_interval(secs=>greatest($4::int,least(900,30*(1<<least(failures,5))))),
            cursor_sealed=CASE WHEN $5 THEN NULL ELSE cursor_sealed END,
            lower_bound=CASE WHEN $5 THEN clock_timestamp()-make_interval(hours=>lookback_hours) ELSE lower_bound END,
            page_count=CASE WHEN $5 THEN 0 ELSE page_count END,
            paused=($5 AND (cursor_sealed IS NULL OR last_resync>clock_timestamp()-interval '1 hour')) IS TRUE,
            last_resync=CASE WHEN $5 THEN clock_timestamp() ELSE last_resync END,
            resyncs=resyncs+(CASE WHEN $5 THEN 1 ELSE 0 END)
            WHERE id=$1 AND lease=$2 AND lease_until>clock_timestamp()")
            .bind(lease.id).bind(lease.lease).bind(reason).bind(delay).bind(reset)
            .execute(&self.pool).await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict("mail lease expired or superseded"));
        }
        Ok(())
    }

    /// Commit task references, private evidence and the next cursor together.
    /// A crash before commit leaves the same provider page available for retry.
    pub async fn finish_inbox(
        &self,
        key: &Keyring,
        lease: &InboxLease,
        page: InboxPage,
    ) -> Result<usize, Error> {
        if page.messages.len() > 50 || page.cursor.len() > 16_384 || page.cursor.is_empty() {
            return Err(Error::Invalid("mail page bounds"));
        }
        let sealed = key.seal_extension("mail.cursor", lease.id, &page.cursor)?;
        let mut tx = self.pool.begin().await?;
        let target = destination(&mut tx, lease.id).await?.ok_or(Error::Denied)?;
        let live: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM mail_sources
            WHERE id=$1 AND lease=$2 AND lease_until>clock_timestamp() AND NOT paused FOR UPDATE",
        )
        .bind(lease.id)
        .bind(lease.lease)
        .fetch_optional(&mut *tx)
        .await?;
        if live.is_none() {
            return Err(Error::Conflict("mail lease expired or superseded"));
        }
        if !allowed(&mut tx, lease.connection_id).await? {
            return Err(Error::Denied);
        }
        let mut created = 0;
        for message in page.messages {
            if message.id.trim().is_empty()
                || message.id.len() > 512
                || message.id.chars().any(char::is_control)
                || message.subject.len() > 2048
                || message.sender.len() > 1024
                || message.excerpt.len() > 8192
                || [&message.subject, &message.sender, &message.excerpt]
                    .iter()
                    .any(|s| s.contains('\0'))
            {
                return Err(Error::Invalid("mail evidence bounds"));
            }
            if message.received_at < lease.lower_bound {
                continue;
            }
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM intake
                WHERE provider=$1 AND connection=$2 AND event_id=$3)",
            )
            .bind(&lease.provider)
            .bind(lease.connection_id)
            .bind(&message.id)
            .fetch_one(&mut *tx)
            .await?;
            if exists {
                continue;
            }
            let id = Uuid::new_v4();
            let evidence = json!({"subject":message.subject,"unverified_sender":message.sender,
                "excerpt":message.excerpt,"received_at":message.received_at});
            let digest = sha256(&canonical_json(&evidence));
            sqlx::query(
                "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
                VALUES ($1,$2,$3,'Review incoming mail',$4,'queued')",
            )
            .bind(id)
            .bind(target.seat_id)
            .bind(target.principal_id)
            .bind(json!({"source":SOURCE,"duty":target.duty}))
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO intake(provider,connection,event_id,input_digest,task_id)
                VALUES ($1,$2,$3,$4,$5)",
            )
            .bind(&lease.provider)
            .bind(lease.connection_id)
            .bind(&message.id)
            .bind(digest)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("INSERT INTO mail_items(task_id,source_id,connection_id,message_id,received_at,evidence)
                VALUES ($1,$2,$3,$4,$5,$6)")
                .bind(id).bind(lease.id).bind(lease.connection_id).bind(message.id)
                .bind(message.received_at).bind(evidence).execute(&mut *tx).await?;
            log(
                &mut tx,
                target.principal_id,
                Some(id),
                "mail.received",
                json!({"connection":lease.connection_id,"source":lease.id,"duty":target.duty}),
            )
            .await?;
            created += 1;
        }
        let changed=sqlx::query("UPDATE mail_sources SET cursor_sealed=$3,lease=NULL,lease_until=NULL,
            failures=0,last_success=clock_timestamp(),
            page_count=CASE WHEN $4 THEN page_count+1 ELSE 0 END,
            paused=$4 AND page_count>=19,
            last_failure=CASE WHEN $4 AND page_count>=19 THEN 'page_limit' END,
            next_poll=clock_timestamp()+CASE WHEN $4 THEN interval '1 second' ELSE interval '1 minute' END
            WHERE id=$1 AND lease=$2 AND lease_until>clock_timestamp()")
            .bind(lease.id).bind(lease.lease).bind(sealed).bind(page.more).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict("mail lease expired during intake"));
        }
        tx.commit().await?;
        Ok(created)
    }
}
