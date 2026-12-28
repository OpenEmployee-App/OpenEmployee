use std::time::Duration;

use chrono::{DateTime, Utc};
use openemployee_store::{Keyring, checked_endpoint};
use serde::Serialize;
use serde_json::json;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::licenses::Licenses;

mod receipt;
mod supervision;

const NAMESPACE: &str = "enterprise.audit";

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Format {
    Https,
    SplunkHec,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Self::Https => "https",
            Self::SplunkHec => "splunk_hec",
        }
    }
}

#[derive(FromRow)]
struct Destination {
    endpoint: String,
    format: String,
    secret: Vec<u8>,
    first_seq: i64,
    enabled: bool,
}

#[derive(Serialize, FromRow)]
struct Event {
    event_id: Uuid,
    stream_epoch: Uuid,
    #[serde(skip_serializing)]
    legacy_key: bool,
    seq: i64,
    actor_id: Uuid,
    task_id: Option<Uuid>,
    event: String,
    at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub struct Health {
    id: Uuid,
    enabled: bool,
    format: String,
    first_seq: i64,
    credential_revision: i64,
    rotated_at: Option<DateTime<Utc>>,
    as_of: DateTime<Utc>,
    cursor: Option<i64>,
    complete_through: Option<i64>,
    gaps: i64,
    unavailable: i64,
    first_unavailable: Option<i64>,
    first_pending: Option<i64>,
    oldest_pending_at: Option<DateTime<Utc>>,
    next_retry_at: Option<DateTime<Utc>>,
    last_accepted_at: Option<DateTime<Utc>>,
    last_attempt_at: Option<DateTime<Utc>>,
    last_attempt_seq: Option<i64>,
    last_result: Option<String>,
    delivered: i64,
    backlog: i64,
    delayed: i64,
}

#[derive(Clone)]
pub struct Delivery {
    pool: PgPool,
    licenses: Licenses,
    client: reqwest::Client,
}

impl Delivery {
    pub(super) async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql("CREATE TABLE IF NOT EXISTS oe_audit_destinations (
            id uuid PRIMARY KEY, endpoint text NOT NULL, format text NOT NULL,
            secret bytea NOT NULL, first_seq bigint NOT NULL CHECK(first_seq>0), enabled boolean NOT NULL DEFAULT true
        );
        CREATE TABLE IF NOT EXISTS oe_audit_deliveries (
            destination uuid NOT NULL REFERENCES oe_audit_destinations(id),
            seq bigint NOT NULL REFERENCES history(seq), attempts int NOT NULL,
            next_at timestamptz NOT NULL, delivered_at timestamptz,
            PRIMARY KEY(destination,seq)
        );
        ALTER TABLE oe_audit_destinations
            ADD COLUMN IF NOT EXISTS delivery_lease uuid,
            ADD COLUMN IF NOT EXISTS lease_until timestamptz,
            ADD COLUMN IF NOT EXISTS last_attempt_at timestamptz,
            ADD COLUMN IF NOT EXISTS last_attempt_seq bigint,
            ADD COLUMN IF NOT EXISTS last_result text,
            ADD COLUMN IF NOT EXISTS credential_revision bigint NOT NULL DEFAULT 1,
            ADD COLUMN IF NOT EXISTS rotated_at timestamptz").execute(&mut *tx).await?;
        sqlx::raw_sql(include_str!("audit.sql"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await
    }

    fn client_builder() -> reqwest::ClientBuilder {
        reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
    }

    pub async fn open(pool: PgPool, licenses: Licenses) -> anyhow::Result<Self> {
        Self::install(&pool).await?;
        let client = Self::client_builder().build()?;
        Ok(Self {
            pool,
            licenses,
            client,
        })
    }

    pub async fn configure(
        &self,
        endpoint: &str,
        format: Format,
        first_seq: i64,
        token: &str,
        key: &Keyring,
    ) -> anyhow::Result<Uuid> {
        let mut tx = self.pool.begin().await?;
        self.licenses.require_in(&mut tx).await?;
        ensure_ready(&mut tx).await?;
        anyhow::ensure!(first_seq > 0, "audit starting sequence must be positive");
        let endpoint = checked_endpoint(endpoint)?;
        let id = Uuid::new_v4();
        let secret = key.seal_extension(NAMESPACE, id, token)?;
        sqlx::query("INSERT INTO oe_audit_destinations(id,endpoint,format,secret,first_seq) VALUES($1,$2,$3,$4,$5)")
            .bind(id).bind(endpoint.as_str()).bind(format.name()).bind(secret).bind(first_seq)
            .execute(&mut *tx).await?;
        self.licenses.require_in(&mut tx).await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn disable(&self, destination: Uuid) -> anyhow::Result<()> {
        self.licenses.require().await?;
        let changed = sqlx::query("UPDATE oe_audit_destinations SET enabled=false WHERE id=$1")
            .bind(destination)
            .execute(&self.pool)
            .await?;
        anyhow::ensure!(changed.rows_affected() == 1, "unknown audit destination");
        Ok(())
    }

    pub async fn rotate(
        &self,
        id: Uuid,
        revision: i64,
        token: &str,
        key: &Keyring,
    ) -> anyhow::Result<i64> {
        let mut tx = self.pool.begin().await?;
        self.licenses.require_in(&mut tx).await?;
        let previous: Vec<u8> = sqlx::query_scalar(
            "SELECT secret FROM oe_audit_destinations
             WHERE id=$1 AND enabled AND credential_revision=$2
               AND (lease_until IS NULL OR lease_until<=clock_timestamp())
             FOR UPDATE",
        )
        .bind(id)
        .bind(revision)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!("check destination state, revision and outstanding delivery")
        })?;
        // Using another installation's operator key would strand the receiver.
        key.open_extension(NAMESPACE, id, &previous)?;
        let replacement = key.seal_extension(NAMESPACE, id, token)?;
        let next: i64 = sqlx::query_scalar(
            "UPDATE oe_audit_destinations SET secret=$2,credential_revision=credential_revision+1,
             rotated_at=clock_timestamp(),delivery_lease=NULL,lease_until=NULL,
             last_result=CASE WHEN last_result='sending' THEN 'unconfirmed' ELSE last_result END
             WHERE id=$1 RETURNING credential_revision",
        )
        .bind(id)
        .bind(replacement)
        .fetch_one(&mut *tx)
        .await?;
        self.licenses.require_in(&mut tx).await?;
        tx.commit().await?;
        Ok(next)
    }

    pub async fn health(&self, id: Uuid) -> anyhow::Result<Health> {
        let mut db = self.pool.acquire().await?;
        Self::snapshot(&mut db, id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("unknown audit destination"))
    }

    pub(super) async fn snapshot(
        db: &mut sqlx::PgConnection,
        id: Uuid,
    ) -> Result<Option<Health>, sqlx::Error> {
        sqlx::query_as(include_str!("delivery_health.sql"))
            .bind(id)
            .fetch_optional(db)
            .await
    }

    pub async fn step(&self, id: Uuid, key: &Keyring) -> anyhow::Result<bool> {
        let mut tx = self.pool.begin().await?;
        self.licenses.require_in(&mut tx).await?;
        ensure_ready(&mut tx).await?;
        let destination = sqlx::query_as::<_, Destination>(
            "SELECT endpoint,format,secret,first_seq,enabled FROM oe_audit_destinations
             WHERE id=$1 AND (lease_until IS NULL OR lease_until <= clock_timestamp())
             FOR UPDATE SKIP LOCKED",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(destination) = destination else {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM oe_audit_destinations WHERE id=$1)",
            )
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            anyhow::ensure!(exists, "unknown audit destination");
            return Ok(false);
        };
        anyhow::ensure!(destination.enabled, "disabled audit destination");
        let event = sqlx::query_as::<_, Event>(
            "SELECT h.seq,h.event_id,h.stream_epoch,h.actor_id,h.task_id,h.event,h.at,
             h.stream_epoch=(SELECT initial_epoch FROM oe_audit_retention WHERE singleton) legacy_key
             FROM oe_audit_evidence h LEFT JOIN oe_audit_deliveries d ON d.destination=$1 AND d.seq=h.seq
             WHERE h.retired_at IS NULL AND h.seq>=$2 AND d.delivered_at IS NULL
               AND (d.next_at IS NULL OR d.next_at<=statement_timestamp())
             ORDER BY h.seq LIMIT 1",
        )
        .bind(id)
        .bind(destination.first_seq)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(event) = event else {
            return Ok(false);
        };

        let token = key.open_extension(NAMESPACE, id, &destination.secret)?;
        let event_id = if event.legacy_key {
            format!("{id}:{}", event.seq)
        } else {
            format!("{id}:{}:{}", event.stream_epoch, event.seq)
        };
        let endpoint = checked_endpoint(&destination.endpoint)?;
        let req = self
            .client
            .post(endpoint)
            .header("idempotency-key", &event_id);
        let hec = destination.format == "splunk_hec";
        let request = if hec {
            req.header("authorization", format!("Splunk {}", token.as_str()))
                .json(&json!({
                    "time":event.at.timestamp(),"source":"openemployee","sourcetype":"openemployee:audit",
                    "event":{"event_id":&event_id, "record":&event}
                }))
        } else {
            anyhow::ensure!(destination.format == "https", "unknown delivery format");
            req.bearer_auth(token.as_str()).json(&json!({"id":&event_id,"event":&event}))
        }.build().map_err(|_| anyhow::anyhow!("invalid audit request"))?;
        drop(token);

        // Reserve one send per destination without occupying a database
        // connection during HTTP. A crashed sender leaves a bounded lease.
        let lease = Uuid::new_v4();
        sqlx::query(
            "UPDATE oe_audit_destinations SET delivery_lease=$2,
             lease_until=clock_timestamp()+interval '30 seconds',
             last_attempt_at=clock_timestamp(),last_attempt_seq=$3,last_result='sending' WHERE id=$1",
        )
        .bind(id).bind(lease).bind(event.seq).execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO oe_audit_deliveries(destination,seq,attempts,next_at)
             VALUES($1,$2,1,clock_timestamp()+interval '15 seconds')
             ON CONFLICT(destination,seq) DO UPDATE SET attempts=oe_audit_deliveries.attempts+1,
             next_at=clock_timestamp()+make_interval(secs=>
                least(3600.0,15.0*power(2.0,least(oe_audit_deliveries.attempts,8))))",
        )
        .bind(id)
        .bind(event.seq)
        .execute(&mut *tx)
        .await?;
        self.licenses.require_in(&mut tx).await?;
        tx.commit().await?;

        let result = receipt::read(self.client.execute(request).await, hec).await;
        let mut tx = self.pool.begin().await?;
        // A late response cannot release a successor's lease or rewrite its result.
        let finished = sqlx::query(
            "UPDATE oe_audit_destinations SET delivery_lease=NULL,lease_until=NULL,last_result=$3
             WHERE id=$1 AND delivery_lease=$2",
        )
        .bind(id)
        .bind(lease)
        .bind(result.class)
        .execute(&mut *tx)
        .await?;
        if finished.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE oe_audit_deliveries SET
             delivered_at=CASE WHEN $3 THEN clock_timestamp() END,
             next_at=greatest(next_at,clock_timestamp()+make_interval(secs=>$4::int))
             WHERE destination=$1 AND seq=$2 AND delivered_at IS NULL",
        )
        .bind(id)
        .bind(event.seq)
        .bind(result.accepted())
        .bind(result.retry_seconds)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result.accepted())
    }
}

async fn ensure_ready(tx: &mut sqlx::PgConnection) -> anyhow::Result<()> {
    let review: bool = sqlx::query_scalar(
        "SELECT review_required FROM oe_audit_retention WHERE singleton FOR SHARE",
    )
    .fetch_one(tx)
    .await?;
    anyhow::ensure!(!review, "audit retention review required after restore");
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
