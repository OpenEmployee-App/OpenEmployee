use chrono::{DateTime, Utc};
use openemployee_domain::{DiscoveryRule, DiscoverySource, Duty, RolePack};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Lease, Store,
    releases::owns,
    work::{Tx, current_human, log},
};

pub(crate) const SOURCE: &str = "commitment.record";
#[cfg(test)]
mod procedure_tests;
pub(crate) mod procedures;

#[derive(FromRow)]
struct Source {
    current: bool,
    outcome: String,
    due_at: DateTime<Utc>,
}

/// The durable task holds a reference, not a reusable copy of the promise.
/// Lock the source until the planning or dispatch transaction is journaled.
pub(crate) async fn record(tx: &mut Tx<'_>, lease: &Lease) -> Result<Option<Value>, Error> {
    commitment(tx, lease.task_id, lease.seat_id).await
}

// Discovery is a reference, not a grant. Check the original opt-in or
// promise again when offering a replacement model and when applying it.
pub(crate) async fn recovery(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    data: &openemployee_domain::integrations::DataRule,
) -> Result<(), Error> {
    let allowed = if let Some((_, _, collection)) = procedures::target(tx, task).await? {
        data.permits("knowledge.search")
            && data.permits(&format!("knowledge.collection.{collection}"))
    } else {
        data.permits(SOURCE)
            && crate::live::controls(tx).await?.allows_source(SOURCE)
            && commitment(tx, task, seat).await?.is_some()
    };
    allowed.then_some(()).ok_or(Error::Denied)
}

async fn commitment(tx: &mut Tx<'_>, task: Uuid, seat: Uuid) -> Result<Option<Value>, Error> {
    let source: Option<Source> = sqlx::query_as(
        "SELECT c.outcome,c.due_at,
                (d.seat_id=$2 AND c.seat_id=d.seat_id AND t.seat_id=d.seat_id AND t.requester_id=s.principal_id
                 AND d.role_digest=s.role_digest AND EXISTS (
                     SELECT 1 FROM seat_discovery w JOIN principals h ON h.id=w.enabled_by AND h.enabled
                     WHERE w.seat_id=d.seat_id AND w.activation=d.activation AND w.role_digest=d.role_digest
                       AND w.collection_id IS NULL AND (h.kind='admin' OR (h.kind='employee' AND EXISTS (
                         SELECT 1 FROM memberships m WHERE m.principal_id=h.id AND m.team_id=s.team_id AND m.role='owner')))
                     FOR SHARE OF w)
                 AND c.revision=d.commitment_revision AND c.state IN ('planned','communicated')) AS current
         FROM discovered_work d JOIN commitments c ON c.id=d.commitment_id
         JOIN tasks t ON t.id=d.task_id
         JOIN seats s ON s.id=d.seat_id WHERE d.task_id=$1 FOR SHARE OF c"
    ).bind(task).bind(seat).fetch_optional(&mut **tx).await?;
    match source {
        Some(row) if row.current => Ok(Some(json!({"outcome":row.outcome,"due_at":row.due_at}))),
        Some(_) => Err(Error::Conflict(
            "the source commitment or responsible seat changed",
        )),
        None => Ok(None),
    }
}

// A reservation can outlive its input. Procedure evidence is already
// checked by worker_dispatch; commitments have a separate source of truth.
pub(crate) async fn dispatch(tx: &mut Tx<'_>, reservation: Uuid) -> Result<(), Error> {
    let row: Option<(Uuid, Uuid, chrono::NaiveDate, bool)> = sqlx::query_as(
        "SELECT r.seat_id,r.task_id,r.day,d.commitment_id IS NOT NULL
         FROM model_reservations r JOIN discovered_work d ON d.task_id=r.task_id
         JOIN tasks t ON t.id=r.task_id WHERE r.id=$1 FOR SHARE OF t",
    )
    .bind(reservation)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((seat, task, day, promise)) = row else {
        return Ok(());
    };
    if promise {
        if !crate::live::controls(tx).await?.allows_source(SOURCE) {
            return Err(Error::Denied);
        }
        commitment(tx, task, seat).await?.ok_or(Error::Denied)?;
    }
    crate::spend::check_limits(tx, seat, task, day, None).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryConfig {
    pub role_digest: String,
    pub enabled: bool,
    pub collection_id: Option<Uuid>,
}

#[derive(Serialize)]
pub struct DiscoveryStatus {
    pub role_digest: String,
    pub rule: Option<DiscoveryRule>,
    pub duty: Option<Duty>,
    pub enabled: bool,
    pub next_scan: Option<DateTime<Utc>>,
    pub started_today: i64,
    pub collections: Vec<procedures::Collection>,
    pub collection_id: Option<Uuid>,
    pub binding_current: bool,
}

#[derive(FromRow)]
struct Watch {
    id: Uuid,
    team_id: Uuid,
    principal_id: Uuid,
    primary_model: Option<Uuid>,
    role_digest: String,
    pack: Json<RolePack>,
}

// Scanning cannot reserve a future call. Skip unfunded work and check the
// actual model and current limits again when planning and dispatching.
async fn can_start(
    tx: &mut Tx<'_>,
    watch: &Watch,
    sources: &[&str],
    controls: &openemployee_domain::controls::CompanyControls,
) -> Result<bool, Error> {
    let Some(primary) = watch.primary_model else {
        return Ok(false);
    };
    let Some(model) = crate::live::profile(tx, primary).await? else {
        return Ok(false);
    };
    let Some(cost) = model.profile.max_call_micros else {
        return Ok(false);
    };
    if !model.profile.available_to(watch.team_id, watch.id)
        || std::iter::once("human.request")
            .chain(sources.iter().copied())
            .any(|tag| !controls.allows_source(tag) || !model.profile.data.permits(tag))
    {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "WITH today AS (SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date AS day)
         SELECT EXISTS(SELECT FROM today t,company_spend c,seat_spend s WHERE c.singleton AND s.seat_id=$1
            AND c.daily_ceiling >= $2::bigint+(SELECT coalesce(sum(ceiling_micros),0) FROM company_model_reservations WHERE day=t.day)
            AND s.daily_ceiling >= $2::bigint+(SELECT coalesce(sum(ceiling_micros),0) FROM worker_model_reservations WHERE day=t.day AND seat_id=$1))"
    ).bind(watch.id).bind(cost).fetch_one(&mut **tx).await?)
}

async fn count_today(tx: &mut Tx<'_>, seat: Uuid) -> Result<i64, Error> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM discovered_work WHERE seat_id=$1
        AND created_at >= date_trunc('day',statement_timestamp(),'UTC')",
    )
    .bind(seat)
    .fetch_one(&mut **tx)
    .await?)
}

impl Store {
    pub async fn discovery(
        &self,
        actor: &Human,
        seat: Uuid,
        update: Option<DiscoveryConfig>,
    ) -> Result<DiscoveryStatus, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, actor).await?;
        let watch: Watch = sqlx::query_as(
            "SELECT s.id,s.team_id,s.principal_id,s.primary_model,s.role_digest,r.pack FROM seats s
             JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
             JOIN principals p ON p.id=s.principal_id
             WHERE s.id=$1 AND p.enabled AND s.mode<>'replay' FOR UPDATE OF s",
        )
        .bind(seat)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        owns(&mut tx, actor, &kind, watch.team_id).await?;
        let procedure = watch
            .pack
            .discovery
            .as_ref()
            .is_some_and(|r| r.source == DiscoverySource::ProcedureChanges);
        if let Some(config) = update {
            if kind != "admin" {
                sqlx::query("SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner' FOR SHARE")
                    .bind(watch.team_id).bind(actor.id()).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
            }
            if config.role_digest != watch.role_digest {
                return Err(Error::Conflict(
                    "role changed; review the current discovery rule",
                ));
            }
            if config.collection_id.is_some() && (!config.enabled || !procedure) {
                return Err(Error::Invalid("unexpected discovery collection"));
            }
            if config.enabled {
                watch.pack.validate()?;
                if watch.pack.discovery.is_none() || watch.pack.digest() != watch.role_digest {
                    return Err(Error::Invalid("the role needs a valid discovery rule"));
                }
                if procedure {
                    let collection = config
                        .collection_id
                        .ok_or(Error::Invalid("discovery collection"))?;
                    procedures::enable(&mut tx, &watch, actor, collection).await?;
                } else {
                    sqlx::query(
                        "INSERT INTO seat_discovery AS d(seat_id,role_digest,enabled_by)
                    VALUES ($1,$2,$3) ON CONFLICT(seat_id) DO UPDATE SET
                    role_digest=excluded.role_digest,enabled_by=excluded.enabled_by,activation=gen_random_uuid()
                    WHERE (d.role_digest,d.enabled_by) IS DISTINCT FROM (excluded.role_digest,excluded.enabled_by)",
                    )
                    .bind(seat)
                    .bind(&watch.role_digest)
                    .bind(actor.id)
                    .execute(&mut *tx)
                    .await?;
                }
            } else {
                sqlx::query("DELETE FROM seat_discovery WHERE seat_id=$1")
                    .bind(seat)
                    .execute(&mut *tx)
                    .await?;
            }
            log(
                &mut tx,
                actor.id,
                None,
                "seat.discovery_changed",
                json!({"seat":seat,"enabled":config.enabled,"role_digest":watch.role_digest}),
            )
            .await?;
        }
        let next_scan = sqlx::query_scalar(
            "SELECT next_scan FROM seat_discovery
            WHERE seat_id=$1 AND role_digest=$2",
        )
        .bind(seat)
        .bind(&watch.role_digest)
        .fetch_optional(&mut *tx)
        .await?;
        let (collections, collection_id) = if procedure {
            procedures::choices(&mut tx, &watch, actor).await?
        } else {
            (vec![], None)
        };
        let started_today = count_today(&mut tx, seat).await?;
        let duty = watch.pack.discovery.as_ref().and_then(|rule| {
            watch
                .pack
                .duties
                .iter()
                .find(|duty| duty.id == rule.duty)
                .cloned()
        });
        tx.commit().await?;
        Ok(DiscoveryStatus {
            enabled: next_scan.is_some(),
            rule: watch.pack.0.discovery,
            duty,
            role_digest: watch.role_digest,
            next_scan,
            started_today,
            collections,
            collection_id,
            binding_current: next_scan.is_some() && (!procedure || collection_id.is_some()),
        })
    }

    /// A scan owns one idle seat and advances its schedule in the same commit
    /// as intake. Concurrent executors skip the locked seat.
    pub async fn discover_due(&self) -> Result<Option<Uuid>, Error> {
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        let watch: Option<Watch> = sqlx::query_as(
            "SELECT s.id,s.team_id,s.principal_id,s.primary_model,s.role_digest,r.pack
             FROM seat_discovery d JOIN seats s ON s.id=d.seat_id AND s.role_digest=d.role_digest
             JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
             JOIN principals p ON p.id=s.principal_id JOIN principals h ON h.id=d.enabled_by
             WHERE d.next_scan <= clock_timestamp() AND s.mode<>'replay'
               AND p.enabled AND NOT s.paused AND NOT s.release_pending AND h.enabled
               AND (h.kind='admin' OR (h.kind='employee' AND EXISTS (
                 SELECT 1 FROM memberships m WHERE m.principal_id=h.id
                  AND m.team_id=s.team_id AND m.role='owner')))
               AND NOT EXISTS(SELECT 1 FROM leases l WHERE l.seat_id=s.id)
               AND NOT EXISTS(SELECT 1 FROM tasks t WHERE t.seat_id=s.id AND t.state NOT IN ('done','closed','canceled'))
             ORDER BY d.next_scan,s.id LIMIT 1 FOR UPDATE OF s,d SKIP LOCKED",
        ).fetch_optional(&mut *tx).await?;
        let Some(watch) = watch else { return Ok(None) };
        let rule = watch
            .pack
            .discovery
            .as_ref()
            .ok_or(Error::Invalid("missing discovery rule"))?;
        watch.pack.validate()?;
        if watch.pack.digest() != watch.role_digest {
            return Err(Error::Conflict("discovery role integrity check failed"));
        }
        let activation: Uuid = sqlx::query_scalar(
            "UPDATE seat_discovery SET next_scan=clock_timestamp()+make_interval(mins=>$2)
            WHERE seat_id=$1 RETURNING activation",
        )
        .bind(watch.id)
        .bind(i32::from(rule.cadence_minutes))
        .fetch_one(&mut *tx)
        .await?;
        if count_today(&mut tx, watch.id).await? >= i64::from(rule.daily_limit) {
            tx.commit().await?;
            return Ok(None);
        }
        if rule.source == DiscoverySource::ProcedureChanges {
            let task = procedures::discover(&mut tx, &watch, rule).await?;
            tx.commit().await?;
            return Ok(task);
        }
        let controls = crate::live::controls(&mut tx).await?;
        if !can_start(&mut tx, &watch, &[SOURCE], &controls).await? {
            tx.commit().await?;
            return Ok(None);
        }
        let candidate: Option<(Uuid,i64)> = sqlx::query_as(
            "SELECT c.id,c.revision FROM commitments c WHERE c.seat_id=$1
             AND c.state IN ('planned','communicated')
             AND c.due_at <= clock_timestamp()+make_interval(mins=>$2)
             AND NOT EXISTS(SELECT 1 FROM discovered_work j
                 WHERE j.commitment_id=c.id AND j.commitment_revision=c.revision)
             AND NOT EXISTS(SELECT 1 FROM tasks t WHERE t.seat_id=$1 AND t.state NOT IN ('done','closed','canceled'))
             ORDER BY c.due_at,c.id LIMIT 1 FOR UPDATE OF c SKIP LOCKED"
        ).bind(watch.id).bind(i32::from(rule.horizon_minutes)).fetch_optional(&mut *tx).await?;
        let Some((commitment, revision)) = candidate else {
            tx.commit().await?;
            return Ok(None);
        };
        let task = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO tasks (id,seat_id,requester_id,title,input,state)
            VALUES ($1,$2,$3,'Follow up on an open commitment',$4,'queued')",
        )
        .bind(task)
        .bind(watch.id)
        .bind(watch.principal_id)
        .bind(json!({"source":SOURCE,"duty":rule.duty,"commitment_id":commitment}))
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO discovered_work(task_id,seat_id,role_digest,commitment_id,commitment_revision,activation)
                     VALUES ($1,$2,$3,$4,$5,$6)")
            .bind(task).bind(watch.id).bind(&watch.role_digest).bind(commitment).bind(revision)
            .bind(activation)
            .execute(&mut *tx).await?;
        log(
            &mut tx,
            watch.principal_id,
            Some(task),
            "task.discovered",
            json!({"source":"open_commitments","commitment":commitment,"revision":revision,"duty":rule.duty,"role_digest":watch.role_digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(Some(task))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Deploy, RegisterModel, SeatBudget};
    use openemployee_domain::{Effect, Mode, Target};

    #[sqlx::test(migrations = "./migrations")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn discovery_is_idle_scoped_deduplicated_and_rechecked(pool: sqlx::PgPool) {
        let store = Store { pool: pool.clone() };
        let token = store.bootstrap("Example", "Owner").await.unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&owner, "Operations").await.unwrap();
        let person = store.add_employee(&owner, "Requester").await.unwrap();
        let token = store.employee_session(&owner, person.id).await.unwrap();
        let requester = store.authenticate(&token).await.unwrap();
        let mut role: RolePack =
            serde_json::from_str(include_str!("../../../fixtures/roles/operations.json")).unwrap();
        role.discovery.as_mut().unwrap().daily_limit = 1;
        let digest = store.publish_role(&owner, role.clone()).await.unwrap();
        let model = store
            .register_model(
                &owner,
                RegisterModel {
                    profile: serde_json::from_value(
                        json!({"label":"Local","endpoint":"http://127.0.0.1:1",
                "model":"local","data":{"scope":"all_authorized"},"max_call_micros":0}),
                    )
                    .unwrap(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let seat = store
            .deploy(
                &owner,
                Deploy {
                    team_id: team.id,
                    name: "Coordinator".into(),
                    role: role.role.clone(),
                    digest: digest.clone(),
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: true,
                },
            )
            .await
            .unwrap();
        let config = |enabled| {
            Some(DiscoveryConfig {
                role_digest: digest.clone(),
                enabled,
                collection_id: None,
            })
        };
        assert!(store.directory(&owner).await.unwrap()[0].can_configure_discovery);
        assert!(!store.directory(&requester).await.unwrap()[0].can_configure_discovery);
        assert!(
            store
                .discovery(&requester, seat, config(true))
                .await
                .is_err()
        );
        let task = store
            .submit(&requester, seat, "Initial check", json!({}), "initial")
            .await
            .unwrap();
        let due = Utc::now() + chrono::Duration::minutes(5);
        let promise = store
            .create_commitment(&owner, task.id, "Confirm access", due)
            .await
            .unwrap();
        store
            .create_commitment(
                &owner,
                task.id,
                "Second promise",
                due + chrono::Duration::minutes(5),
            )
            .await
            .unwrap();
        assert!(!store.discovery(&owner, seat, None).await.unwrap().enabled);
        store.discovery(&owner, seat, config(true)).await.unwrap();
        assert!(store.discover_due().await.unwrap().is_none());
        store
            .close_manually(&owner, task.id, task.revision, "Operator closed")
            .await
            .unwrap();
        store.pause_seat(&owner, seat, true).await.unwrap();
        assert!(store.discover_due().await.unwrap().is_none());
        store.pause_seat(&owner, seat, false).await.unwrap();
        assert!(store.discover_due().await.unwrap().is_none());
        assert_eq!(
            store
                .discovery(&owner, seat, None)
                .await
                .unwrap()
                .started_today,
            0
        );
        store.company_budget(&owner, 0).await.unwrap();
        store
            .seat_budget(
                &owner,
                seat,
                SeatBudget {
                    daily_ceiling: 0,
                    priority_reserve: 0,
                    reserve_priority: 90,
                },
            )
            .await
            .unwrap();
        assert!(store.discover_due().await.unwrap().is_none());
        sqlx::query("UPDATE seat_discovery SET next_scan=clock_timestamp()-interval '2 days' WHERE seat_id=$1")
            .bind(seat).execute(&pool).await.unwrap();
        let (a, b) = tokio::join!(store.discover_due(), store.discover_due());
        let a = a.unwrap();
        let b = b.unwrap();
        assert_ne!(a.is_some(), b.is_some());
        let id = a.or(b).unwrap();
        assert_ne!(id, task.id);
        assert_eq!(
            store.detail(&owner, task.id).await.unwrap().task.state,
            "closed"
        );
        assert!(store.detail(&requester, id).await.is_err());
        let lease = store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), id);
        assert_eq!(lease.input["commitment_id"], json!(promise.id));
        assert!(!lease.input.to_string().contains("Confirm access"));
        let plan = store.plan_live(&lease).await.unwrap();
        assert_eq!(plan.input["commitment"]["outcome"], "Confirm access");
        assert!(plan.tools.is_empty());
        let first = store
            .start_model_call(plan.model.id, crate::CallOrigin::Task(plan.reservation))
            .await
            .unwrap();
        store
            .finish_model_call(first, crate::CallStatus::Success, None, None)
            .await
            .unwrap();
        let plan = store.plan_live(&lease).await.unwrap();
        let proposal = store
            .propose(
                &lease,
                Effect {
                    capability: "file.metadata.read".into(),
                    target: Target {
                        connection: Uuid::new_v4(),
                        resource: "record".into(),
                    },
                    arguments: Default::default(),
                },
            )
            .await
            .unwrap();
        sqlx::query("UPDATE commitments SET state='withdrawn',revision=revision+1 WHERE id=$1")
            .bind(promise.id)
            .execute(&pool)
            .await
            .unwrap();
        let dispatch = store
            .start_model_call(plan.model.id, crate::CallOrigin::Task(plan.reservation))
            .await;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM model_calls WHERE reservation_id=$1"
            )
            .bind(plan.reservation)
            .fetch_one(&pool)
            .await
            .unwrap(),
            0
        );
        assert!(matches!(
            dispatch,
            Err(Error::Conflict(
                "the source commitment or responsible seat changed"
            ))
        ));
        assert!(matches!(
            store.prepare_live(&lease, proposal).await,
            Err(Error::Conflict(
                "the source commitment or responsible seat changed"
            ))
        ));
        store.hold(&lease, "source_changed").await.unwrap();
        store
            .close_manually(&owner, id, 1, "Handled")
            .await
            .unwrap();
        store.discovery(&owner, seat, config(false)).await.unwrap();
        let status = store.discovery(&owner, seat, config(true)).await.unwrap();
        assert_eq!(status.started_today, 1);
        assert!(store.discover_due().await.unwrap().is_none());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM discovered_work")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
    }
}
