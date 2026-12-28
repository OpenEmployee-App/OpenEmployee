use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use openemployee_store::{Human, RolePin, Store};
use serde::{Deserialize, Serialize};
use sqlx::{Acquire, FromRow, PgConnection};
use uuid::Uuid;

use crate::{api, entitlement::Claims, licenses::Licenses};

mod catalog;
#[cfg(test)]
mod signoff_audit;

#[derive(Clone)]
struct Releases {
    core: Store,
    licenses: Licenses,
}

#[derive(Debug, PartialEq)]
enum ApplyFailure {
    Signoff(Uuid),
    Other(StatusCode),
}

impl From<StatusCode> for ApplyFailure {
    fn from(status: StatusCode) -> Self {
        Self::Other(status)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stage {
    minutes: u16,
    changes: Vec<SeatPin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SeatPin {
    seat: Uuid,
    expected_digest: String,
    expected_policy_revision: Option<i64>,
    digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rollback {
    minutes: u16,
}

#[derive(Debug, Serialize, FromRow)]
struct Signoff {
    id: Uuid,
    approved_by: Uuid,
    approved_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    rollback_of: Option<Uuid>,
    applied_by: Option<Uuid>,
    applied_at: Option<DateTime<Utc>>,
}

#[derive(Debug, PartialEq, Serialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
enum Checkpoint {
    Clear,
    Busy,
    Reconcile,
}

#[derive(Debug, Serialize, FromRow)]
struct SeatRelease {
    seat_id: Uuid,
    name: String,
    team: String,
    role: String,
    from_digest: String,
    to_digest: String,
    policy_revision: i64,
    initial_release: bool,
    current_digest: String,
    current_revision: i64,
    release_pending: bool,
    enabled: bool,
    checkpoint: Checkpoint,
    replay_required: bool,
}

impl SeatRelease {
    fn matches_applied(&self) -> bool {
        self.enabled
            && !self.release_pending
            && self.current_digest == self.to_digest
            && self.policy_revision.checked_add(1) == Some(self.current_revision)
    }

    fn matches_signoff(&self) -> bool {
        self.enabled
            && self.from_digest == self.current_digest
            && self.policy_revision == self.current_revision
            && self.initial_release == self.release_pending
    }
}

#[derive(Serialize)]
struct Rollout {
    signoff: Signoff,
    seats: Vec<SeatRelease>,
    stale_or_drifted: Vec<Uuid>,
    review_required: bool,
}

pub(crate) async fn mount(core: Store, licenses: Licenses) -> anyhow::Result<Router> {
    let mut tx = core.postgres().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("rollouts.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Router::new()
        .route(
            "/api/v1/enterprise/rollouts",
            get(catalog::list).post(stage),
        )
        .route("/api/v1/enterprise/rollouts/choices", get(catalog::choices))
        .route("/api/v1/enterprise/rollouts/{id}", get(inspect))
        .route("/api/v1/enterprise/rollouts/{id}/apply", post(apply))
        .route("/api/v1/enterprise/rollouts/{id}/rollback", post(rollback))
        .with_state(Releases { core, licenses })
        .layer(axum::middleware::map_response(
            |mut res: axum::response::Response| async move {
                res.headers_mut().insert(
                    axum::http::header::CACHE_CONTROL,
                    axum::http::HeaderValue::from_static("private, no-store"),
                );
                res
            },
        )))
}

fn unavailable(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

async fn check_admin(db: &mut PgConnection, actor: Uuid) -> Result<(), StatusCode> {
    let enabled: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM principals WHERE id=$1 AND enabled AND kind='admin' FOR SHARE",
    )
    .bind(actor)
    .fetch_optional(db)
    .await
    .map_err(unavailable)?;
    enabled.map(|_| ()).ok_or(StatusCode::FORBIDDEN)
}

async fn seats(db: &mut PgConnection, rollout: Uuid) -> Result<Vec<SeatRelease>, StatusCode> {
    sqlx::query_as(
        "SELECT r.seat_id,s.name,t.label AS team,r.role,r.from_digest,r.to_digest,r.policy_revision,r.initial_release,
                s.role_digest AS current_digest,s.policy_revision AS current_revision,
                s.release_pending,p.enabled,
                CASE WHEN s.id IN (SELECT seat_id FROM attempts WHERE outcome IN ('dispatching','uncertain'))
                       OR s.id IN (SELECT seat_id FROM workspace_code_jobs WHERE state='uncertain')
                     THEN 'reconcile'
                     WHEN s.id IN (SELECT seat_id FROM leases)
                       OR s.id IN (SELECT seat_id FROM workspace_code_jobs WHERE state IN ('running','queued'))
                     THEN 'busy' ELSE 'clear' END AS checkpoint,
                s.mode='autonomous' AND NOT EXISTS (
                    SELECT FROM model_replay_checks WHERE profile_id=s.primary_model
                      AND role=r.role AND role_digest=r.to_digest) AS replay_required
         FROM oe_role_rollout_seats r JOIN seats s ON s.id=r.seat_id
         JOIN teams t ON t.id=s.team_id
         JOIN principals p ON p.id=s.principal_id WHERE r.rollout_id=$1 ORDER BY r.seat_id",
    )
    .bind(rollout)
    .fetch_all(db)
    .await
    .map_err(unavailable)
}

async fn locked_signoff(db: &mut PgConnection, id: Uuid) -> Result<Signoff, StatusCode> {
    sqlx::query_as("SELECT * FROM oe_role_rollouts WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(db)
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::NOT_FOUND)
}

async fn authorized(db: &mut PgConnection, id: Uuid, term: &Claims) -> Result<bool, StatusCode> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM oe_role_release_grants
            WHERE rollout_id=$1 AND license_id=$2 AND license_revision=$3 AND withdrawn_at IS NULL)",
    )
    .bind(id)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .fetch_one(db)
    .await
    .map_err(unavailable)
}

async fn audit(
    db: &mut PgConnection,
    actor: Uuid,
    event: &str,
    id: Uuid,
) -> Result<(), StatusCode> {
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,jsonb_build_object('rollout_id',$3::uuid))")
        .bind(actor).bind(event).bind(id).execute(db).await.map_err(unavailable)?;
    Ok(())
}

enum Selection {
    Forward(Stage),
    Rollback { prior: Uuid, minutes: u16 },
}

impl Selection {
    async fn resolve(self, db: &mut PgConnection) -> Result<(Stage, Option<Uuid>), StatusCode> {
        match self {
            Self::Forward(input) => Ok((input, None)),
            Self::Rollback { prior, minutes } => {
                let original = locked_signoff(db, prior).await?;
                let prior_seats = seats(db, prior).await?;
                if original.applied_at.is_none()
                    || prior_seats.is_empty()
                    || prior_seats
                        .iter()
                        .any(|seat| seat.initial_release || !seat.matches_applied())
                {
                    return Err(StatusCode::CONFLICT);
                }
                // Never adopt a newer policy just because the digest matches.
                // Staging rechecks this exact snapshot under each seat lock.
                let changes = prior_seats
                    .into_iter()
                    .map(|seat| SeatPin {
                        seat: seat.seat_id,
                        expected_digest: seat.to_digest,
                        expected_policy_revision: Some(seat.current_revision),
                        digest: seat.from_digest,
                    })
                    .collect();
                Ok((Stage { changes, minutes }, Some(prior)))
            }
        }
    }
}

type Tx = sqlx::Transaction<'static, sqlx::Postgres>;

struct Access {
    tx: Tx,
    caller: api::Operator,
    human: Human,
    term: Claims,
}

async fn refusal<T>(
    mut tx: Tx,
    actor: api::Operator,
    event: &'static str,
    status: StatusCode,
) -> Result<T, StatusCode> {
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,'{}')")
        .bind(actor.id)
        .bind(event)
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
    api::check_session(&mut tx, &actor).await?;
    tx.commit().await.map_err(unavailable)?;
    Err(status)
}

impl Releases {
    async fn admit(
        &self,
        headers: &HeaderMap,
        denied: &'static str,
        withheld: &'static str,
    ) -> Result<Access, StatusCode> {
        let (mut tx, caller, human, is_admin) =
            api::lock_human_session(&self.core, headers).await?;
        if !is_admin {
            return refusal(tx, caller, denied, StatusCode::FORBIDDEN).await;
        }
        let term = match api::decision_term(&self.licenses, &mut tx).await {
            Ok(term) => term,
            Err(status @ StatusCode::PAYMENT_REQUIRED) => {
                return refusal(tx, caller, withheld, status).await;
            }
            Err(status) => return Err(status),
        };
        Ok(Access {
            tx,
            caller,
            human,
            term,
        })
    }

    // Stage the permitted read event separately. An expiry during projection
    // must not leave a successful inspection or release the selected data.
    async fn finish_read<T>(
        &self,
        access: Access,
        viewed: &'static str,
        withheld: &'static str,
        report: T,
    ) -> Result<T, StatusCode> {
        let Access {
            mut tx,
            caller,
            term,
            ..
        } = access;
        let mut event = tx.begin().await.map_err(unavailable)?;
        sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,'{}')")
            .bind(caller.id)
            .bind(viewed)
            .execute(&mut *event)
            .await
            .map_err(unavailable)?;
        let refusal_status = match self
            .licenses
            .require_in(&mut event)
            .await
            .map_err(api::error)
        {
            Ok(active) if active == term => None,
            Ok(_) => Some(StatusCode::CONFLICT),
            Err(status @ StatusCode::PAYMENT_REQUIRED) => Some(status),
            Err(status) => return Err(status),
        };
        if let Some(status) = refusal_status {
            event.rollback().await.map_err(unavailable)?;
            return refusal(tx, caller, withheld, status).await;
        }
        api::check_session(&mut event, &caller).await?;
        event.commit().await.map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(report)
    }
    async fn sign(&self, headers: &HeaderMap, selection: Selection) -> Result<Rollout, StatusCode> {
        let (accepted, denied, withheld) = match &selection {
            Selection::Forward(_) => (
                "release.signed_off",
                "release.signoff_denied",
                "release.signoff_withheld",
            ),
            Selection::Rollback { .. } => (
                "release.rollback_signed_off",
                "release.rollback_denied",
                "release.rollback_withheld",
            ),
        };
        let Access {
            mut tx,
            caller: actor,
            term,
            ..
        } = self.admit(headers, denied, withheld).await?;
        let mut staged = tx.begin().await.map_err(unavailable)?;
        let signoff = match Self::stage(&mut staged, actor.id, selection, &term).await {
            Ok(signoff) => signoff,
            Err(
                status @ (StatusCode::CONFLICT
                | StatusCode::NOT_FOUND
                | StatusCode::UNPROCESSABLE_ENTITY),
            ) => {
                staged.rollback().await.map_err(unavailable)?;
                return refusal(tx, actor, denied, status).await;
            }
            Err(status @ StatusCode::PAYMENT_REQUIRED) => {
                staged.rollback().await.map_err(unavailable)?;
                return refusal(tx, actor, withheld, status).await;
            }
            Err(status) => return Err(status),
        };
        audit(&mut staged, actor.id, accepted, signoff.id).await?;
        let selected = seats(&mut staged, signoff.id).await?;
        if selected.is_empty() || selected.iter().any(|s| !s.matches_signoff()) {
            staged.rollback().await.map_err(unavailable)?;
            return refusal(tx, actor, denied, StatusCode::CONFLICT).await;
        }
        let live: bool = sqlx::query_scalar(
            "SELECT expires_at>clock_timestamp() FROM oe_role_rollouts WHERE id=$1",
        )
        .bind(signoff.id)
        .fetch_one(&mut *staged)
        .await
        .map_err(unavailable)?;
        let status = match self
            .licenses
            .require_in(&mut staged)
            .await
            .map_err(api::error)
        {
            Ok(active) if active == term && live => None,
            Ok(_) => Some(StatusCode::CONFLICT),
            Err(status @ StatusCode::PAYMENT_REQUIRED) => Some(status),
            Err(status) => return Err(status),
        };
        if let Some(status) = status {
            staged.rollback().await.map_err(unavailable)?;
            return refusal(tx, actor, withheld, status).await;
        }
        api::check_session(&mut staged, &actor).await?;
        staged.commit().await.map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Ok(Rollout {
            signoff,
            seats: selected,
            stale_or_drifted: Vec::new(),
            review_required: false,
        })
    }

    async fn stage(
        db: &mut PgConnection,
        actor: Uuid,
        selection: Selection,
        term: &Claims,
    ) -> Result<Signoff, StatusCode> {
        let (mut input, rollback_of) = selection.resolve(db).await?;
        if !(1..=1440).contains(&input.minutes) || !(1..=100).contains(&input.changes.len()) {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        input.changes.sort_unstable_by_key(|change| change.seat);
        if input
            .changes
            .windows(2)
            .any(|pair| pair[0].seat == pair[1].seat)
        {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let id = Uuid::new_v4();
        let signoff: Signoff = sqlx::query_as(
            "INSERT INTO oe_role_rollouts(id,approved_by,approved_at,expires_at,rollback_of)
            SELECT $1,$2,stamp,least(stamp+make_interval(mins=>$3),$5),$4
            FROM (SELECT clock_timestamp() AS stamp) clock WHERE stamp<$5 RETURNING *",
        )
        .bind(id)
        .bind(actor)
        .bind(i32::from(input.minutes))
        .bind(rollback_of)
        .bind(term.valid_until)
        .fetch_optional(&mut *db)
        .await
        .map_err(unavailable)?
        .ok_or(StatusCode::PAYMENT_REQUIRED)?;
        sqlx::query(
            "INSERT INTO oe_role_release_grants(rollout_id,license_id,license_revision)
            VALUES ($1,$2,$3)",
        )
        .bind(id)
        .bind(term.license_id)
        .bind(i64::from(term.revision))
        .execute(&mut *db)
        .await
        .map_err(unavailable)?;
        for change in input.changes {
            let row: Option<(String, String, i64, bool)> = sqlx::query_as(
                "SELECT s.role,s.role_digest,s.policy_revision,s.release_pending
                 FROM seats s JOIN principals p ON p.id=s.principal_id
                 WHERE s.id=$1 AND p.enabled FOR UPDATE OF s",
            )
            .bind(change.seat)
            .fetch_optional(&mut *db)
            .await
            .map_err(unavailable)?;
            let (role, from, revision, initial) = row.ok_or(StatusCode::NOT_FOUND)?;
            if from != change.expected_digest
                || change
                    .expected_policy_revision
                    .is_some_and(|v| v != revision)
                || (initial != (from == change.digest))
            {
                return Err(StatusCode::CONFLICT);
            }
            let inserted = sqlx::query(
                "INSERT INTO oe_role_rollout_seats
                 (rollout_id,seat_id,role,from_digest,to_digest,policy_revision,initial_release)
                 SELECT $1,$2,role,$3,digest,$6,$7 FROM role_versions WHERE role=$4 AND digest=$5",
            )
            .bind(id)
            .bind(change.seat)
            .bind(&from)
            .bind(role)
            .bind(change.digest)
            .bind(revision)
            .bind(initial)
            .execute(&mut *db)
            .await
            .map_err(unavailable)?;
            if inserted.rows_affected() != 1 {
                return Err(StatusCode::NOT_FOUND);
            }
        }
        Ok(signoff)
    }

    async fn blocked(
        &self,
        mut tx: Tx,
        caller: api::Operator,
        term: &Claims,
        id: Uuid,
        event: &'static str,
    ) -> Result<(), ApplyFailure> {
        let mut decision = tx.begin().await.map_err(unavailable)?;
        sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,'{}')")
            .bind(caller.id)
            .bind(event)
            .execute(&mut *decision)
            .await
            .map_err(unavailable)?;
        api::check_session(&mut decision, &caller).await?;
        let active = match self
            .licenses
            .require_in(&mut decision)
            .await
            .map_err(api::error)
        {
            Ok(active) => active,
            Err(status @ StatusCode::PAYMENT_REQUIRED) => {
                decision.rollback().await.map_err(unavailable)?;
                return refusal(tx, caller, "release.application_withheld", status)
                    .await
                    .map_err(Into::into);
            }
            Err(status) => return Err(status.into()),
        };
        // A grant can expire while waiting for work, or the refusal itself
        // can wait on projection. Preserve the existing signoff retry key.
        let live: bool = sqlx::query_scalar(
            "SELECT expires_at>clock_timestamp() FROM oe_role_rollouts WHERE id=$1",
        )
        .bind(id)
        .fetch_one(&mut *decision)
        .await
        .map_err(unavailable)?;
        if active != *term || !live || !authorized(&mut decision, id, term).await? {
            decision.rollback().await.map_err(unavailable)?;
            tx.rollback().await.map_err(unavailable)?;
            return Err(ApplyFailure::Signoff(caller.id));
        }
        decision.commit().await.map_err(unavailable)?;
        tx.commit().await.map_err(unavailable)?;
        Err(StatusCode::CONFLICT.into())
    }

    async fn apply(&self, headers: &HeaderMap, id: Uuid) -> Result<(), ApplyFailure> {
        const DENIED: &str = "release.application_denied";
        let Access {
            mut tx,
            caller,
            human: actor,
            term,
        } = self
            .admit(headers, DENIED, "release.application_withheld")
            .await?;
        let signoff = match locked_signoff(&mut tx, id).await {
            Ok(row) => row,
            Err(status @ StatusCode::NOT_FOUND) => {
                return refusal(tx, caller, DENIED, status)
                    .await
                    .map_err(Into::into);
            }
            Err(status) => return Err(status.into()),
        };
        if signoff.applied_at.is_some() {
            api::check_session(&mut tx, &caller).await?;
            self.licenses
                .require_in(&mut tx)
                .await
                .map_err(api::error)?;
            return Ok(());
        }
        check_admin(&mut tx, signoff.approved_by).await?;
        if signoff.expires_at <= Utc::now() || !authorized(&mut tx, id, &term).await? {
            tx.rollback().await.map_err(unavailable)?;
            return Err(ApplyFailure::Signoff(actor.id()));
        }
        sqlx::query(
            "SELECT s.id FROM seats s JOIN oe_role_rollout_seats r ON r.seat_id=s.id
             WHERE r.rollout_id=$1 ORDER BY s.id FOR UPDATE OF s",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
        let changes = seats(&mut tx, id).await?;
        if changes.is_empty() || changes.iter().any(|s| !s.matches_signoff()) {
            return self
                .blocked(tx, caller, &term, id, "release.application_drifted")
                .await;
        }
        // Classify the whole cohort under its seat locks. An unfinished
        // dispatch needs reconciliation even if its lease is still present.
        let unresolved = changes
            .iter()
            .any(|s| s.checkpoint == Checkpoint::Reconcile);
        let busy = changes.iter().any(|s| s.checkpoint == Checkpoint::Busy);
        if unresolved || busy {
            let event = if unresolved {
                "release.application_unresolved"
            } else {
                "release.application_busy"
            };
            return self.blocked(tx, caller, &term, id, event).await;
        }
        // The Core broker still checks each checkpoint, role and replay.
        // Roll back every earlier pin before retaining a later conflict.
        let mut candidate = tx.begin().await.map_err(unavailable)?;
        for change in changes {
            if let Err(err) = Store::apply_reviewed_role_pin(
                &mut candidate,
                &actor,
                change.seat_id,
                RolePin {
                    expected_digest: change.from_digest,
                    digest: change.to_digest,
                },
                id,
            )
            .await
            {
                candidate.rollback().await.map_err(unavailable)?;
                let status = match err {
                    openemployee_store::Error::Conflict(_)
                    | openemployee_store::Error::NotFound => {
                        return self
                            .blocked(tx, caller, &term, id, "release.application_blocked")
                            .await;
                    }
                    openemployee_store::Error::Denied => StatusCode::FORBIDDEN,
                    openemployee_store::Error::Invalid(_)
                    | openemployee_store::Error::Domain(_) => StatusCode::UNPROCESSABLE_ENTITY,
                    _ => StatusCode::SERVICE_UNAVAILABLE,
                };
                return Err(status.into());
            }
        }
        candidate.commit().await.map_err(unavailable)?;
        audit(&mut tx, actor.id(), "release.applied", id).await?;
        // A scheduled renewal can become active while waiting for seat locks.
        if self
            .licenses
            .require_in(&mut tx)
            .await
            .map_err(api::error)?
            != term
        {
            tx.rollback().await.map_err(unavailable)?;
            return Err(ApplyFailure::Signoff(actor.id()));
        }
        let applied = sqlx::query(
            "UPDATE oe_role_rollouts SET applied_by=$2,applied_at=clock_timestamp()
             WHERE id=$1 AND expires_at>clock_timestamp()",
        )
        .bind(id)
        .bind(actor.id())
        .execute(&mut *tx)
        .await
        .map_err(unavailable)?;
        if applied.rows_affected() != 1 {
            tx.rollback().await.map_err(unavailable)?;
            return Err(ApplyFailure::Signoff(actor.id()));
        }
        api::check_session(&mut tx, &caller).await?;
        tx.commit().await.map_err(unavailable)?;
        Ok(())
    }

    async fn inspect(&self, headers: &HeaderMap, id: Uuid) -> Result<Rollout, StatusCode> {
        const DENIED: &str = "admin.rollout_denied";
        const WITHHELD: &str = "admin.rollout_withheld";
        let mut access = self.admit(headers, DENIED, WITHHELD).await?;
        // Share-lock the decision while reading its cohort: a concurrent
        // application must not pair the old approval with newly pinned seats.
        let Some(signoff): Option<Signoff> =
            sqlx::query_as("SELECT * FROM oe_role_rollouts WHERE id=$1 FOR SHARE")
                .bind(id)
                .fetch_optional(&mut *access.tx)
                .await
                .map_err(unavailable)?
        else {
            return refusal(access.tx, access.caller, DENIED, StatusCode::NOT_FOUND).await;
        };
        let seats = seats(&mut access.tx, id).await?;
        let review_required =
            signoff.applied_at.is_none() && !authorized(&mut access.tx, id, &access.term).await?;
        let stale_or_drifted = seats
            .iter()
            .filter(|seat| {
                if signoff.applied_at.is_some() {
                    !seat.matches_applied()
                } else {
                    !seat.matches_signoff()
                }
            })
            .map(|seat| seat.seat_id)
            .collect();
        self.finish_read(
            access,
            "admin.rollout_viewed",
            WITHHELD,
            Rollout {
                signoff,
                seats,
                stale_or_drifted,
                review_required,
            },
        )
        .await
    }
}

async fn stage(
    State(site): State<Releases>,
    headers: HeaderMap,
    Json(input): Json<Stage>,
) -> Result<(StatusCode, Json<Rollout>), StatusCode> {
    let release = site.sign(&headers, Selection::Forward(input)).await?;
    Ok((StatusCode::CREATED, Json(release)))
}

async fn inspect(
    State(site): State<Releases>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Rollout>, StatusCode> {
    Ok(Json(site.inspect(&headers, id).await?))
}

async fn apply(
    State(site): State<Releases>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    match site.apply(&headers, id).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(ApplyFailure::Other(status)) => Err(status),
        Err(ApplyFailure::Signoff(actor)) => {
            api::rollout_denied(&site.core, &site.licenses, &headers, actor, id).await?;
            Err(StatusCode::CONFLICT)
        }
    }
}

async fn rollback(
    State(site): State<Releases>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Rollback>,
) -> Result<(StatusCode, Json<Rollout>), StatusCode> {
    let release = site
        .sign(
            &headers,
            Selection::Rollback {
                prior: id,
                minutes: input.minutes,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(release)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entitlement::tests::{claims, issue, signer};
    use openemployee_domain::{
        Mode,
        integrations::{DataRule, ModelProfile},
    };
    use openemployee_store::{Deploy, Error, RegisterModel};
    use serde_json::json;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn current_term_and_release_grant_are_required_for_unapplied_decisions(
        pool: sqlx::PgPool,
    ) {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = core.seed_fixture().await.unwrap();
        let admin = core.authenticate(&fixture.admin_token).await.unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {}", fixture.admin_token).parse().unwrap(),
        );
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let mut term = claims(org, Utc::now());
        term.valid_until = Utc::now() + chrono::Duration::minutes(10);
        licenses.import(&issue(&issuer, &term)).await.unwrap();
        let _routes = mount(core.clone(), licenses.clone()).await.unwrap();
        let seat = core.directory(&admin).await.unwrap().remove(0);
        let mut role = core
            .export_role(&admin, &seat.role, &seat.role_digest)
            .await
            .unwrap();
        role.mission.push_str(" Confirm the approved release.");
        let digest = core.publish_role(&admin, role).await.unwrap();
        let releases = Releases {
            core,
            licenses: licenses.clone(),
        };
        let selection = || Stage {
            minutes: 60,
            changes: vec![SeatPin {
                seat: seat.id,
                expected_digest: seat.role_digest.clone(),
                expected_policy_revision: None,
                digest: digest.clone(),
            }],
        };
        let original = releases
            .sign(&headers, Selection::Forward(selection()))
            .await
            .unwrap()
            .signoff
            .id;
        let signed = releases.inspect(&headers, original).await.unwrap();
        assert_eq!(
            signed.signoff.expires_at.timestamp_micros(),
            term.valid_until.timestamp_micros()
        );
        let mut future = term.clone();
        future.revision += 1;
        future.valid_from = term.valid_until;
        future.valid_until += chrono::Duration::days(30);
        licenses.import(&issue(&issuer, &future)).await.unwrap();
        assert!(
            !releases
                .inspect(&headers, original)
                .await
                .unwrap()
                .review_required
        );
        // Replace the effective term without changing the seat, owner or policy.
        term.revision += 2;
        licenses.import(&issue(&issuer, &term)).await.unwrap();
        assert!(
            releases
                .inspect(&headers, original)
                .await
                .unwrap()
                .review_required
        );
        assert_eq!(
            releases.apply(&headers, original).await,
            Err(ApplyFailure::Signoff(admin.id()))
        );
        // Pre-upgrade approvals lack a grant; mounting again must not infer one.
        let legacy = releases
            .sign(&headers, Selection::Forward(selection()))
            .await
            .unwrap()
            .signoff
            .id;
        sqlx::query("DELETE FROM oe_role_release_grants WHERE rollout_id=$1")
            .bind(legacy)
            .execute(&pool)
            .await
            .unwrap();
        let _upgrade = mount(releases.core.clone(), licenses).await.unwrap();
        assert_eq!(
            releases.apply(&headers, legacy).await,
            Err(ApplyFailure::Signoff(admin.id()))
        );
        let fresh = releases
            .sign(&headers, Selection::Forward(selection()))
            .await
            .unwrap()
            .signoff
            .id;
        releases.apply(&headers, fresh).await.unwrap();
        let applied = releases.inspect(&headers, fresh).await.unwrap();
        assert_eq!(applied.seats[0].current_digest, digest);
        assert!(!applied.review_required);
        assert!(applied.signoff.applied_at.is_some());
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn signed_cohort_is_atomic_and_cannot_bypass_saved_policy(pool: sqlx::PgPool) {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = core.seed_fixture().await.unwrap();
        let admin = core.authenticate(&fixture.admin_token).await.unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {}", fixture.admin_token).parse().unwrap(),
        );
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let key = issue(&issuer, &claims(org, Utc::now()));
        let router = mount(core.clone(), licenses.clone())
            .await
            .unwrap()
            .merge(crate::controls::routes(core.clone(), licenses.clone()));
        let releases = Releases {
            core: core.clone(),
            licenses: licenses.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!(
            "http://{}/api/v1/enterprise",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let http = reqwest::Client::new();
        let publish = || {
            http.post(format!("{base}/policy"))
                .bearer_auth(&fixture.admin_token)
                .json(&json!({"expected_revision":0,"rules":{"require_release_signoff":true}}))
        };
        assert_eq!(
            publish().send().await.unwrap().status(),
            StatusCode::PAYMENT_REQUIRED
        );
        licenses.import(&key).await.unwrap();
        assert_eq!(publish().send().await.unwrap().status(), StatusCode::OK);

        let mut seats = core.directory(&admin).await.unwrap();
        seats.sort_unstable_by_key(|s| s.id);
        let mut changes = Vec::new();
        for seat in &seats[..2] {
            let mut pack = core
                .export_role(&admin, &seat.role, &seat.role_digest)
                .await
                .unwrap();
            pack.mission.push_str(" Edition verified by the company.");
            let digest = core.publish_role(&admin, pack).await.unwrap();
            assert!(matches!(
                core.pin_role(
                    &admin,
                    seat.id,
                    RolePin {
                        expected_digest: seat.role_digest.clone(),
                        digest: digest.clone(),
                    }
                )
                .await,
                Err(Error::Conflict(_))
            ));
            changes
                .push(json!({"seat":seat.id,"expected_digest":seat.role_digest,"digest":digest}));
        }
        let stage = || {
            http.post(format!("{base}/rollouts"))
                .json(&json!({"minutes":60,"changes":changes}))
        };
        let catalog = |path: &str| {
            http.get(format!("{base}/rollouts{path}"))
                .bearer_auth(&fixture.admin_token)
        };
        let choices: serde_json::Value = catalog("/choices?limit=2")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let items = choices["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(choices["next_before"], items[1]["id"]);
        assert_eq!(items[1]["versions"][0]["digest"], changes[1]["digest"]);
        let mut stale = changes.clone();
        stale[1]["expected_policy_revision"] = json!(0);
        assert_eq!(
            http.post(format!("{base}/rollouts"))
                .bearer_auth(&fixture.admin_token)
                .json(&json!({"minutes":60,"changes":stale}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            stage().send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let staged = stage()
            .bearer_auth(&fixture.admin_token)
            .send()
            .await
            .unwrap();
        assert_eq!(staged.status(), StatusCode::CREATED);
        let value: serde_json::Value = staged.json().await.unwrap();
        let id: Uuid = serde_json::from_value(value["signoff"]["id"].clone()).unwrap();
        let apply = || {
            http.post(format!("{base}/rollouts/{id}/apply"))
                .bearer_auth(&fixture.admin_token)
        };

        sqlx::query("DELETE FROM oe_entitlements")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            apply().send().await.unwrap().status(),
            StatusCode::PAYMENT_REQUIRED
        );
        assert_eq!(
            catalog("/choices").send().await.unwrap().status(),
            StatusCode::PAYMENT_REQUIRED
        );
        licenses.import(&key).await.unwrap();

        let task = core
            .submit(
                &admin,
                seats[1].id,
                "Hold rollout",
                json!({}),
                "rollout-hold",
            )
            .await
            .unwrap();
        let lease = core.claim().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task.id);
        assert_eq!(apply().send().await.unwrap().status(), StatusCode::CONFLICT);
        assert!(
            releases
                .inspect(&headers, id)
                .await
                .unwrap()
                .seats
                .iter()
                .all(|s| s.current_digest == s.from_digest)
        );
        core.wait_until(&lease, Utc::now() + chrono::Duration::hours(1))
            .await
            .unwrap();

        let expired = stage()
            .bearer_auth(&fixture.admin_token)
            .send()
            .await
            .unwrap();
        assert_eq!(expired.status(), StatusCode::CREATED);
        let expired: serde_json::Value = expired.json().await.unwrap();
        let expired: Uuid = serde_json::from_value(expired["signoff"]["id"].clone()).unwrap();
        sqlx::query(
            "UPDATE oe_role_rollouts SET approved_at=clock_timestamp()-interval '2 hours',
            expires_at=clock_timestamp()-interval '1 hour' WHERE id=$1",
        )
        .bind(expired)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            releases.apply(&headers, expired).await,
            Err(ApplyFailure::Signoff(admin.id()))
        );

        assert_eq!(
            apply().send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        let applied = releases.inspect(&headers, id).await.unwrap();
        assert!(applied.signoff.applied_at.is_some());
        assert!(applied.stale_or_drifted.is_empty());
        assert_eq!(
            apply().send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        let rollback = releases
            .sign(
                &headers,
                Selection::Rollback {
                    prior: id,
                    minutes: 60,
                },
            )
            .await
            .unwrap()
            .signoff
            .id;
        releases.apply(&headers, rollback).await.unwrap();
        let latest: serde_json::Value = catalog("?limit=1")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(latest["next_before"], json!(rollback));
        assert_eq!(latest["items"][0]["seats"], 2);
        let older: serde_json::Value = catalog(&format!("?before={rollback}"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(older["items"].as_array().unwrap().len(), 2);
        assert_eq!(
            releases
                .inspect(&headers, id)
                .await
                .unwrap()
                .stale_or_drifted
                .len(),
            2
        );
        assert_eq!(
            releases
                .inspect(&headers, rollback)
                .await
                .unwrap()
                .signoff
                .rollback_of,
            Some(id)
        );

        let team = core.add_team(&admin, "New team").await.unwrap();
        let model = core
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: "Fixture".into(),
                        endpoint: "http://127.0.0.1:8000/v1".into(),
                        model: "fixture".into(),
                        data: DataRule::AllAuthorized,
                        quote_review_tokens: Default::default(),
                        direct_task_replies: false,
                        omit_knowledge_answer_response_format: false,
                        omit_worker_response_format: false,
                        max_call_micros: Some(0),
                        teams: Default::default(),
                        seats: Default::default(),
                    },
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let new_seat = core
            .deploy(
                &admin,
                Deploy {
                    team_id: team.id,
                    name: "Staged seat".into(),
                    role: seats[0].role.clone(),
                    digest: seats[0].role_digest.clone(),
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            core.pause_seat(&admin, new_seat, false).await,
            Err(Error::Conflict(_))
        ));
        let initial = releases
            .sign(
                &headers,
                Selection::Forward(Stage {
                    minutes: 30,
                    changes: vec![SeatPin {
                        seat: new_seat,
                        expected_digest: seats[0].role_digest.clone(),
                        expected_policy_revision: None,
                        digest: seats[0].role_digest.clone(),
                    }],
                }),
            )
            .await
            .unwrap()
            .signoff
            .id;
        releases.apply(&headers, initial).await.unwrap();
        let view = core
            .directory(&admin)
            .await
            .unwrap()
            .into_iter()
            .find(|s| s.id == new_seat)
            .unwrap();
        assert!(view.paused && !view.release_pending);
        core.pause_seat(&admin, new_seat, false).await.unwrap();
        server.abort();
    }
}
