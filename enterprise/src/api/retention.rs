//! Organization audit retention. The single policy row serializes hold,
//! destination and collection decisions; it never locks a provider call.
use super::{
    Official, error, private_json,
    reports::{Tx, begin, finish},
};
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[cfg(test)]
mod tests;
type Result<T> = std::result::Result<T, StatusCode>;
fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}
fn reference(value: &str) -> Result<()> {
    if (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_./".contains(&c))
    {
        return Ok(());
    }
    Err(StatusCode::UNPROCESSABLE_ENTITY)
}

#[derive(Serialize, FromRow)]
struct Policy {
    revision: i64,
    identity_days: Option<i32>,
    work_days: Option<i32>,
    company_days: Option<i32>,
    reference: Option<String>,
    review_required: bool,
    owner_id: Option<Uuid>,
    last_at: Option<chrono::DateTime<chrono::Utc>>,
    next_at: chrono::DateTime<chrono::Utc>,
}

async fn lock(tx: &mut Tx<'_>, revision: i64) -> Result<Policy> {
    sqlx::query_as("SELECT * FROM oe_audit_retention WHERE singleton AND revision=$1 FOR UPDATE")
        .bind(revision)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or(StatusCode::CONFLICT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<Uuid>,
    #[serde(default)]
    released: bool,
}

async fn read(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(q): Query<Page>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    let policy: Policy =
        sqlx::query_as("SELECT * FROM oe_audit_retention WHERE singleton FOR SHARE")
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
    let summary: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object(
        'retained',count(*),'held',count(*) FILTER(WHERE held),
        'eligible',count(*) FILTER(WHERE expired AND NOT held AND NOT missing),
        'awaiting_delivery',count(*) FILTER(WHERE expired AND missing),
        'retired',(SELECT count(*) FROM oe_audit_evidence WHERE retired_at IS NOT NULL),
        'first_seq',min(seq),'last_seq',max(seq),
        'owner_active',EXISTS(SELECT 1 FROM principals WHERE id=$1 AND kind='admin' AND enabled)
        ) FROM oe_audit_protection",
    )
    .bind(policy.owner_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    let mut held:Vec<(Uuid,Value)>=sqlx::query_as("SELECT id,to_jsonb(h) FROM oe_audit_holds h
        WHERE (released_at IS NOT NULL)=$1 AND ($2::uuid IS NULL OR id<$2) ORDER BY id DESC LIMIT 21")
        .bind(q.released).bind(q.before).fetch_all(&mut *tx).await.map_err(db)?;
    let next = (held.len() > 20).then(|| held[19].0);
    let holds: Vec<_> = held.drain(..).take(20).map(|r| r.1).collect();
    finish(
        &site,
        tx,
        actor,
        "admin.audit_retention_inspected",
        json!({"released":q.released}),
    )
    .await?;
    Ok(private_json(
        json!({"policy":policy,"summary":summary,"holds":holds,"next_before":next}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "action", rename_all = "snake_case")]
enum Change {
    Policy {
        reference: String,
        identity_days: Option<i32>,
        work_days: Option<i32>,
        company_days: Option<i32>,
    },
    Hold {
        reference: String,
        first_seq: i64,
        last_seq: i64,
        class: Option<String>,
        actor_id: Option<Uuid>,
        task_id: Option<Uuid>,
    },
    Review {
        hold: Uuid,
    },
    Release {
        hold: Uuid,
        review: Uuid,
        reference: String,
    },
    Reconcile {
        reference: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    revision: i64,
    change: Change,
}

async fn coverage(tx: &mut Tx<'_>, id: Uuid) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM oe_audit_evidence e JOIN oe_audit_holds h ON e.seq BETWEEN h.first_seq AND h.last_seq
            AND (h.class IS NULL OR h.class=e.class) AND (h.actor_id IS NULL OR h.actor_id=e.actor_id)
            AND (h.task_id IS NULL OR h.task_id=e.task_id)
        WHERE e.retired_at IS NULL AND h.id=$1 AND h.released_at IS NULL")
        .bind(id).fetch_one(&mut **tx).await.map_err(db)
}

async fn change(
    State(site): State<Official>,
    headers: HeaderMap,
    Json(input): Json<Input>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    let policy = lock(&mut tx, input.revision).await?;
    let session = actor.session;
    let mut next_revision = policy.revision + 1;
    let (event, result) = match input.change {
        Change::Policy {
            reference: reason,
            identity_days,
            work_days,
            company_days,
        } => {
            reference(&reason)?;
            if [identity_days, work_days, company_days]
                .into_iter()
                .flatten()
                .any(|v| !(1..=36500).contains(&v))
            {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
            sqlx::query("UPDATE oe_audit_retention SET identity_days=$1,work_days=$2,company_days=$3,
                owner_id=$4,reference=$5,next_at=clock_timestamp()+interval '1 hour' WHERE singleton")
                .bind(identity_days).bind(work_days).bind(company_days).bind(actor.id).bind(&reason)
                .execute(&mut *tx).await.map_err(db)?;
            (
                "audit.policy_changed",
                json!({"reference":reason,"identity_days":identity_days,"work_days":work_days,"company_days":company_days}),
            )
        }
        Change::Hold {
            reference: reason,
            first_seq,
            last_seq,
            class,
            actor_id,
            task_id,
        } => {
            reference(&reason)?;
            if first_seq < 1
                || last_seq < first_seq
                || class
                    .as_deref()
                    .is_some_and(|v| !matches!(v, "identity" | "work" | "company"))
            {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
            let id:Uuid=sqlx::query_scalar("INSERT INTO oe_audit_holds
               (reference,first_seq,last_seq,class,actor_id,task_id,placed_by)
               SELECT $1,$2,$3,$4,$5,$6,$7 WHERE $3::bigint<=(SELECT max(seq) FROM oe_audit_evidence) RETURNING id")
               .bind(&reason).bind(first_seq).bind(last_seq).bind(&class).bind(actor_id).bind(task_id).bind(actor.id)
               .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(StatusCode::UNPROCESSABLE_ENTITY)?;
            let records = coverage(&mut tx, id).await?;
            if records == 0 {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
            (
                "audit.hold_placed",
                json!({"hold":id,"records":records,"reference":reason,"first_seq":first_seq,"last_seq":last_seq,"class":class}),
            )
        }
        Change::Review { hold } => {
            if policy.review_required {
                return Err(StatusCode::CONFLICT);
            }
            let records = coverage(&mut tx, hold).await?;
            if records == 0 {
                return Err(StatusCode::NOT_FOUND);
            }
            let term = super::decision_term(&site.licenses, &mut tx).await?;
            sqlx::query("DELETE FROM oe_audit_release_reviews WHERE expires_at<=clock_timestamp() OR revision<>$1
                OR license_id<>$2 OR license_revision<>$3")
                .bind(policy.revision).bind(term.license_id).bind(i64::from(term.revision))
                .execute(&mut *tx).await.map_err(db)?;
            let (id,expires_at):(Uuid,chrono::DateTime<chrono::Utc>)=sqlx::query_as(
              "INSERT INTO oe_audit_release_reviews (session_id,hold_id,revision,records,license_id,license_revision,expires_at)
              VALUES($1,$2,$3,$4,$5,$6,least(clock_timestamp()+interval '5 minutes',$7))
              ON CONFLICT(session_id,hold_id) DO UPDATE
              SET id=excluded.id,revision=excluded.revision,records=excluded.records,expires_at=excluded.expires_at,
                  license_id=excluded.license_id,license_revision=excluded.license_revision RETURNING id,expires_at")
              .bind(session).bind(hold).bind(policy.revision).bind(records)
              .bind(term.license_id).bind(i64::from(term.revision)).bind(term.valid_until)
              .fetch_one(&mut *tx).await.map_err(db)?;
            next_revision = policy.revision;
            (
                "audit.release_reviewed",
                json!({"hold":hold,"records":records,"review":id,"expires_at":expires_at}),
            )
        }
        Change::Release {
            hold,
            review,
            reference: reason,
        } => {
            if policy.review_required {
                return Err(StatusCode::CONFLICT);
            }
            reference(&reason)?;
            let records = coverage(&mut tx, hold).await?;
            let term = super::decision_term(&site.licenses, &mut tx).await?;
            let consumed = sqlx::query(
                "DELETE FROM oe_audit_release_reviews WHERE id=$1 AND session_id=$2 AND hold_id=$3
                AND revision=$4 AND records=$5 AND expires_at>clock_timestamp()
                AND license_id=$6 AND license_revision=$7",
            )
            .bind(review)
            .bind(session)
            .bind(hold)
            .bind(policy.revision)
            .bind(records)
            .bind(term.license_id)
            .bind(i64::from(term.revision))
            .execute(&mut *tx)
            .await
            .map_err(db)?
            .rows_affected();
            if consumed != 1 {
                // Keep the refusal independent of the failed release. Trust
                // only the verified caller, never the submitted hold or review.
                tx.rollback().await.map_err(db)?;
                let (evidence, caller) = begin(&site, &headers).await?;
                if caller.id != actor.id || caller.session != session {
                    return Err(StatusCode::UNAUTHORIZED);
                }
                finish(
                    &site,
                    evidence,
                    caller,
                    "audit.hold_release_denied",
                    json!({}),
                )
                .await?;
                return Err(StatusCode::CONFLICT);
            }
            let released = sqlx::query(
                "UPDATE oe_audit_holds SET released_at=clock_timestamp(),released_by=$2,
                release_reference=$3 WHERE id=$1 AND released_at IS NULL",
            )
            .bind(hold)
            .bind(actor.id)
            .bind(&reason)
            .execute(&mut *tx)
            .await
            .map_err(db)?
            .rows_affected();
            if released != 1 {
                return Err(StatusCode::CONFLICT);
            }
            (
                "audit.hold_released",
                json!({"hold":hold,"records":records,"reference":reason}),
            )
        }
        Change::Reconcile { reference: reason } => {
            if !policy.review_required {
                return Err(StatusCode::CONFLICT);
            }
            reference(&reason)?;
            sqlx::query("UPDATE oe_audit_retention SET review_required=false,next_at=clock_timestamp() WHERE singleton")
                .execute(&mut *tx).await.map_err(db)?;
            ("audit.restore_reconciled", json!({"reference":reason}))
        }
    };
    if next_revision != policy.revision {
        sqlx::query("UPDATE oe_audit_retention SET revision=$1 WHERE singleton")
            .bind(next_revision)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
    }
    let mut audit = result.clone();
    audit
        .as_object_mut()
        .expect("audit fields")
        .remove("review");
    audit["revision"] = json!(next_revision);
    finish(&site, tx, actor, event, audit).await?;
    Ok(private_json(
        json!({"revision":next_revision,"result":result}),
    ))
}

async fn sweep(site: &Official) -> Result<u64> {
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    let owner: Option<Uuid> = sqlx::query_scalar(
        "SELECT r.owner_id FROM oe_audit_retention r
        JOIN principals p ON p.id=r.owner_id AND p.kind='admin' AND p.enabled
        WHERE singleton AND NOT review_required AND next_at<=statement_timestamp()
          AND coalesce(identity_days,work_days,company_days) IS NOT NULL
        FOR UPDATE OF r SKIP LOCKED FOR SHARE OF p SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let Some(owner) = owner else { return Ok(0) };
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    let n = sqlx::query(
        "WITH batch AS (
           SELECT seq FROM oe_audit_protection WHERE expired AND NOT held AND NOT missing
           ORDER BY at,seq LIMIT 500)
        UPDATE oe_audit_evidence e SET actor_id=NULL,task_id=NULL,event=NULL,at=NULL,class=NULL,
          event_id=NULL,stream_epoch=NULL,recorded_at=NULL,retired_at=clock_timestamp()
        FROM batch WHERE batch.seq=e.seq AND e.retired_at IS NULL",
    )
    .execute(&mut *tx)
    .await
    .map_err(db)?
    .rows_affected();
    sqlx::query("UPDATE oe_audit_retention SET last_at=clock_timestamp(),
        next_at=clock_timestamp()+CASE WHEN $1 THEN interval '15 seconds' ELSE interval '1 hour' END WHERE singleton")
        .bind(n==500).execute(&mut *tx).await.map_err(db)?;
    if n > 0 {
        sqlx::query(
            "INSERT INTO history(actor_id,event,detail) VALUES($1,'audit.retention_applied',$2)",
        )
        .bind(owner)
        .bind(json!({"count":n}))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    tx.commit().await.map_err(db)?;
    Ok(n)
}

pub(super) fn routes() -> Router<Official> {
    Router::new().route("/api/v1/enterprise/audit/retention", get(read).post(change))
}

pub(super) async fn run(site: Official) {
    loop {
        if let Err(status) = sweep(&site).await
            && status != StatusCode::PAYMENT_REQUIRED
        {
            eprintln!("OpenEmployee: audit retention check unavailable");
        }
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
    }
}
