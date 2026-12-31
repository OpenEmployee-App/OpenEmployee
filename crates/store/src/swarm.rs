//! Durable storage for bounded swarm plans, runs and append-only events.

mod authority;
mod budget;
mod inspection;
mod lifecycle;
mod scheduler;
pub(crate) use budget::{model, storage, workspace};
#[cfg(test)]
mod tests;
pub(crate) use authority::{
    advance_receipt, check_action, link, restrict_context, restrict_grants, review,
};
use lifecycle::*;
use openemployee_domain::swarm::{
    SwarmChild, SwarmEvaluation, SwarmEvent, SwarmEvidence, SwarmMessage, SwarmNode, SwarmNodeKind,
    SwarmPlan, SwarmRun, SwarmSnapshot, SwarmStatus,
};
use openemployee_domain::{Effect, canonical_json, sha256};
use serde_json::Value;
use sqlx::{Row, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};

async fn require_swarm_operator(
    tx: &mut Tx<'_>,
    human: &Human,
    seat_id: Uuid,
) -> Result<(), Error> {
    if current_human(tx, human).await? == "admin" {
        return Ok(());
    }
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT FROM seats s
             JOIN memberships m ON m.team_id=s.team_id
             WHERE s.id=$1 AND m.principal_id=$2 AND m.role IN ('owner','reviewer')
         )",
    )
    .bind(seat_id)
    .bind(human.id())
    .fetch_one(&mut **tx)
    .await?;
    if allowed { Ok(()) } else { Err(Error::Denied) }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmSettlement {
    pub provider_micros: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tool_calls: u32,
    pub messages: u32,
    pub storage_bytes: u64,
}

impl Store {
    pub async fn swarm_plans(&self, human: &Human) -> Result<Vec<SwarmPlan>, Error> {
        let mut tx = self.postgres().begin().await?;
        let plans: Vec<Json<SwarmPlan>> = if current_human(&mut tx, human).await? == "admin" {
            sqlx::query_scalar(
                "SELECT DISTINCT ON (id) plan FROM swarm_plans
                 WHERE task_id IS NULL OR task_knowledge_readable(task_id,$1)
                 ORDER BY id, revision DESC",
            )
            .bind(human.id())
            .fetch_all(&mut *tx)
            .await?
        } else {
            sqlx::query_scalar(
                "SELECT DISTINCT ON (p.id) p.plan FROM swarm_plans p
                 JOIN seats s ON s.id=p.parent_seat
                 JOIN memberships m ON m.team_id=s.team_id
                 WHERE m.principal_id=$1 AND m.role IN ('owner','reviewer')
                   AND (p.task_id IS NULL OR task_knowledge_readable(p.task_id,$1))
                 ORDER BY p.id, p.revision DESC",
            )
            .bind(human.id())
            .fetch_all(&mut *tx)
            .await?
        };
        tx.commit().await?;
        Ok(plans.into_iter().map(|plan| plan.0).collect())
    }

    pub async fn create_swarm_plan(
        &self,
        human: &Human,
        mut plan: SwarmPlan,
    ) -> Result<SwarmPlan, Error> {
        let mut tx = self.postgres().begin().await?;
        require_swarm_operator(&mut tx, human, plan.parent_seat).await?;
        plan.validate()?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,17))")
            .bind(plan.id.to_string())
            .execute(&mut *tx)
            .await?;
        let prior: Option<Json<SwarmPlan>> = sqlx::query_scalar(
            "SELECT plan FROM swarm_plans WHERE id=$1 ORDER BY revision DESC LIMIT 1",
        )
        .bind(plan.id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(Json(old)) = prior {
            if old.parent_seat != plan.parent_seat
                || old.task_id != plan.task_id
                || old.commitment_id != plan.commitment_id
            {
                return Err(Error::Conflict(
                    "swarm ownership cannot be changed by revision",
                ));
            }
            if plan.revision <= old.revision {
                let retry: Option<Json<SwarmPlan>> =
                    sqlx::query_scalar("SELECT plan FROM swarm_plans WHERE id=$1 AND revision=$2")
                        .bind(plan.id)
                        .bind(plan.revision)
                        .fetch_optional(&mut *tx)
                        .await?;
                if retry.is_some_and(|p| p.0 == plan) {
                    check_target(&mut tx, human, &plan).await?;
                    return Ok(plan);
                }
                return Err(Error::Conflict(
                    "swarm revision already exists; review the latest plan",
                ));
            }
        }
        check_target(&mut tx, human, &plan).await?;
        let next_revision: Option<i64> =
            sqlx::query_scalar("SELECT max(revision) FROM swarm_plans WHERE id=$1")
                .bind(plan.id)
                .fetch_one(&mut *tx)
                .await?;
        plan.revision = plan.revision.max(
            next_revision
                .unwrap_or(0)
                .checked_add(1)
                .ok_or(Error::Invalid("swarm plan revision"))?,
        );
        plan.validate()?;
        let digest = plan.digest();
        sqlx::query(
            "INSERT INTO swarm_plans(id,parent_seat,task_id,commitment_id,revision,plan_digest,plan,created_by)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(plan.id)
        .bind(plan.parent_seat)
        .bind(plan.task_id)
        .bind(plan.commitment_id)
        .bind(plan.revision)
        .bind(&digest)
        .bind(Json(&plan))
        .bind(human.id())
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id(),
            plan.task_id,
            "swarm.plan_created",
            serde_json::json!({"plan":plan.id,"digest":digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(plan)
    }

    pub async fn swarm_plan(&self, human: &Human, id: Uuid) -> Result<SwarmPlan, Error> {
        let mut tx = self.postgres().begin().await?;
        let plan: Option<Json<SwarmPlan>> = sqlx::query_scalar(
            "SELECT plan FROM swarm_plans WHERE id=$1 ORDER BY revision DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let plan = plan.ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, plan.0.parent_seat).await?;
        require_plan_sources(&mut tx, human, &plan.0).await?;
        Ok(plan.0)
    }

    /// Return the latest plan together with nodes that are ready in its newest
    /// active run. A preview must account for already-dispatched children so a
    /// refresh cannot suggest duplicate work.
    pub async fn swarm_plan_preview(
        &self,
        human: &Human,
        id: Uuid,
    ) -> Result<(SwarmPlan, Vec<String>), Error> {
        let mut tx = self.postgres().begin().await?;
        let plan: SwarmPlan = sqlx::query_scalar::<_, Json<SwarmPlan>>(
            "SELECT plan FROM swarm_plans WHERE id=$1 ORDER BY revision DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?
        .0;
        require_swarm_operator(&mut tx, human, plan.parent_seat).await?;
        require_plan_sources(&mut tx, human, &plan).await?;

        let run_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM swarm_runs
             WHERE plan_id=$1 AND plan_revision=$2
               AND status IN ('queued','running','paused','canceling')
             ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(plan.id)
        .bind(plan.revision)
        .fetch_optional(&mut *tx)
        .await?;
        let children = if let Some(run_id) = run_id {
            sqlx::query(
                "SELECT node_id,state FROM swarm_children WHERE run_id=$1 AND retired_at IS NULL",
            )
            .bind(run_id)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|row| -> Result<SwarmChild, sqlx::Error> {
                Ok(SwarmChild {
                    id: Uuid::nil(),
                    run_id,
                    node_id: row.try_get("node_id")?,
                    task_id: None,
                    execution_id: Uuid::nil(),
                    lease_token: Uuid::nil(),
                    state: row.try_get("state")?,
                    seat_id: None,
                    grant_digest: String::new(),
                    started_at: None,
                    finished_at: None,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        let ready_nodes = plan
            .ready_nodes(&children)
            .into_iter()
            .map(str::to_owned)
            .collect();
        Ok((plan, ready_nodes))
    }

    pub async fn start_swarm_run(&self, human: &Human, plan_id: Uuid) -> Result<SwarmRun, Error> {
        self.start_swarm_revision(human, plan_id, None).await
    }

    pub async fn start_swarm_revision(
        &self,
        human: &Human,
        plan_id: Uuid,
        expected: Option<&str>,
    ) -> Result<SwarmRun, Error> {
        let mut tx = self.postgres().begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,17))")
            .bind(plan_id.to_string())
            .execute(&mut *tx)
            .await?;
        let plan: Json<SwarmPlan> = sqlx::query_scalar(
            "SELECT plan FROM swarm_plans WHERE id=$1 ORDER BY revision DESC LIMIT 1",
        )
        .bind(plan_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, plan.0.parent_seat).await?;
        plan.validate()?;
        if expected.is_some_and(|digest| digest != plan.digest()) {
            return Err(Error::Conflict("the previewed swarm plan changed"));
        }
        let (revision, policy) = check_target(&mut tx, human, &plan.0).await?;
        let prior:Option<Uuid>=sqlx::query_scalar("SELECT id FROM swarm_runs WHERE plan_id=$1 AND plan_revision=$2
            AND status IN ('queued','running','paused','canceling') ORDER BY created_at DESC LIMIT 1")
            .bind(plan_id).bind(plan.revision).fetch_optional(&mut *tx).await?;
        if let Some(id) = prior {
            tx.commit().await?;
            return Ok(self.swarm_snapshot(human, id).await?.run);
        }
        let digest = plan.0.digest();
        let id = Uuid::new_v4();
        let run = SwarmRun {
            id,
            plan_id,
            plan_revision: plan.0.revision,
            plan_digest: digest.clone(),
            status: SwarmStatus::Queued,
            started_at: None,
            finished_at: None,
            spent_micros: 0,
            input_tokens: 0,
            output_tokens: 0,
            active_children: 0,
            reserved_provider_micros: 0,
            reserved_tool_calls: 0,
            reserved_messages: 0,
            reserved_storage_bytes: 0,
        };
        sqlx::query(
            "INSERT INTO swarm_runs(id,plan_id,plan_revision,plan_digest,status,created_by,parent_revision,parent_policy,deadline)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,clock_timestamp()+make_interval(secs=>$9))",
        )
        .bind(run.id)
        .bind(run.plan_id)
        .bind(run.plan_revision)
        .bind(&digest)
        .bind("queued")
        .bind(human.id()).bind(revision).bind(policy).bind(f64::from(plan.0.budget.wall_clock_seconds))
        .execute(&mut *tx)
        .await?;
        event(&mut tx, id, "queued", None, human.id()).await?;
        log(
            &mut tx,
            human.id(),
            plan.0.task_id,
            "swarm.run_queued",
            serde_json::json!({"run":id,"plan":plan_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(run)
    }

    pub async fn set_swarm_status(
        &self,
        human: &Human,
        run_id: Uuid,
        status: SwarmStatus,
    ) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let seat: Uuid = sqlx::query_scalar(
            "SELECT p.parent_seat FROM swarm_runs r JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE r.id=$1",
        )
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        let current: String =
            sqlx::query_scalar("SELECT status FROM swarm_runs WHERE id=$1 FOR UPDATE")
                .bind(run_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        let current: SwarmStatus = serde_json::from_value(Value::String(current))
            .map_err(|_| Error::Conflict("invalid stored swarm status"))?;
        if status == SwarmStatus::Draft || !current.can_transition(status) {
            return Err(Error::Conflict("invalid swarm status transition"));
        }
        if status == SwarmStatus::Completed && current != SwarmStatus::Running {
            return Err(Error::Conflict("only a running swarm can complete"));
        }
        if matches!(status, SwarmStatus::Running | SwarmStatus::Completed) {
            let plan = active_plan(&mut tx, human, run_id, false).await?;
            if status == SwarmStatus::Running && current == SwarmStatus::Paused {
                resume_children(&mut tx, human, run_id, &plan).await?;
            }
        }
        if matches!(
            status,
            SwarmStatus::Paused
                | SwarmStatus::Canceling
                | SwarmStatus::Canceled
                | SwarmStatus::Failed
        ) {
            stop_children(&mut tx, run_id, status == SwarmStatus::Paused).await?;
        }
        if status == SwarmStatus::Completed {
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM swarm_children c JOIN proposals p ON p.task_id=c.task_id
                 WHERE c.run_id=$1 AND p.state IN ('proposed','dispatching','uncertain')) OR EXISTS(
                 SELECT FROM swarm_reservations WHERE run_id=$1 AND actual IS NULL)",
            )
            .bind(run_id)
            .fetch_one(&mut *tx)
            .await?
            {
                return Err(Error::Conflict(
                    "unsettled swarm work requires reconciliation",
                ));
            }
            let plan: Json<SwarmPlan> = sqlx::query_scalar(
                "SELECT plan FROM swarm_plans r JOIN swarm_runs s ON s.plan_id=r.id AND s.plan_revision=r.revision WHERE s.id=$1",
            )
            .bind(run_id)
            .fetch_one(&mut *tx)
            .await?;
            let children = sqlx::query_as::<_, (Uuid, String, Option<Uuid>, Uuid, Uuid, String, Option<Uuid>, String, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>)>(
                "SELECT id,node_id,task_id,execution_id,lease_token,state,seat_id,grant_digest,started_at,finished_at FROM swarm_children WHERE run_id=$1 ORDER BY id",
            )
            .bind(run_id)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|(id, node_id, task_id, execution_id, lease_token, state, seat_id, grant_digest, started_at, finished_at)| SwarmChild {
                id, run_id, node_id, task_id, execution_id, lease_token, state, seat_id, grant_digest,
                started_at: started_at.map(|value| value.to_rfc3339()),
                finished_at: finished_at.map(|value| value.to_rfc3339()),
            })
            .collect::<Vec<_>>();
            let evidence = sqlx::query_as::<_, (Uuid, String, String, String, Option<String>, Option<Uuid>, bool)>(
                "SELECT id,node_id,kind,digest,source_revision,artifact_id,verified FROM swarm_evidence WHERE run_id=$1 ORDER BY created_at,id",
            )
            .bind(run_id)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|(id, node_id, kind, digest, source_revision, artifact_id, verified)| SwarmEvidence { id, run_id, node_id, kind, digest, source_revision, artifact_id, verified })
            .collect::<Vec<_>>();
            let evaluations = sqlx::query_as::<_, (Uuid, Option<String>, String, String, bool, String)>(
                "SELECT id,node_id,evaluator,status,independent,details_digest FROM swarm_evaluations WHERE run_id=$1 ORDER BY created_at,id",
            )
            .bind(run_id)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .map(|(id, node_id, evaluator, status, independent, details_digest)| SwarmEvaluation { id, run_id, node_id, evaluator, status, independent, details_digest })
            .collect::<Vec<_>>();
            if let Some(blocker) = plan
                .0
                .completion_blocker(&children, &evidence, &evaluations)
            {
                return Err(Error::Conflict(blocker));
            }
        }
        let kind = match status {
            SwarmStatus::Running if current == SwarmStatus::Paused => "resumed",
            SwarmStatus::Running => "started",
            SwarmStatus::Completed => "completed",
            SwarmStatus::Paused => "paused",
            SwarmStatus::Failed => "failed",
            SwarmStatus::Canceled | SwarmStatus::Canceling => "canceled",
            _ => "queued",
        };
        if current != status {
            event(&mut tx, run_id, kind, None, human.id()).await?;
        }
        let status = serde_json::to_string(&status)?.trim_matches('"').to_owned();
        let terminal = matches!(status.as_str(), "completed" | "failed" | "canceled");
        let result = if terminal {
            sqlx::query("UPDATE swarm_runs SET status=$2,finished_at=clock_timestamp() WHERE id=$1")
                .bind(run_id)
                .bind(&status)
                .execute(&mut *tx)
                .await?
        } else {
            sqlx::query("UPDATE swarm_runs SET status=$2,started_at=COALESCE(started_at,clock_timestamp()) WHERE id=$1")
                .bind(run_id).bind(&status).execute(&mut *tx).await?
        };
        if result.rows_affected() != 1 {
            return Err(Error::Conflict("swarm run changed while updating status"));
        }
        log(
            &mut tx,
            human.id(),
            None,
            "swarm.run_status",
            serde_json::json!({"run":run_id,"status":status}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Stop a run and fence all of its active children in one transaction.
    /// This is the emergency path; it never attempts to resume or retry work.
    pub async fn emergency_stop_swarm(&self, human: &Human, run_id: Uuid) -> Result<(), Error> {
        self.stop_swarm_from(human, run_id, None).await
    }

    pub async fn stop_mobile_swarm(
        &self,
        human: &Human,
        device: Uuid,
        run_id: Uuid,
        revision: i64,
    ) -> Result<(), Error> {
        self.stop_swarm_from(human, run_id, Some((device, revision)))
            .await
    }

    async fn stop_swarm_from(
        &self,
        human: &Human,
        run_id: Uuid,
        mobile: Option<(Uuid, i64)>,
    ) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let (seat, task, revision, current): (Uuid, Option<Uuid>, i64, String) = sqlx::query_as(
            "SELECT p.parent_seat,p.task_id,r.plan_revision,r.status FROM swarm_runs r
             JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision
             WHERE r.id=$1 FOR UPDATE",
        )
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        if let Some((_, expected)) = mobile {
            // Match mobile_runs, not swarm_snapshot: a supervisor may stop
            // a visible run without reading a retired child's private work.
            if let Some(task) = task
                && !crate::task_evidence::readable(&mut tx, task, human.id()).await?
            {
                return Err(Error::NotFound);
            }
            if expected != revision {
                return Err(Error::Conflict("Run revision changed."));
            }
        }
        if matches!(current.as_str(), "completed" | "failed" | "canceled") {
            return Err(Error::Conflict("swarm run is already terminal"));
        }
        stop_children(&mut tx, run_id, false).await?;
        event(&mut tx, run_id, "canceled", None, human.id()).await?;
        sqlx::query(
            "UPDATE swarm_runs SET status='canceled',active_children=0,finished_at=clock_timestamp() WHERE id=$1",
        )
        .bind(run_id)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id(),
            None,
            "swarm.emergency_stopped",
            serde_json::json!({"run":run_id}),
        )
        .await?;
        if let Some((device, _)) = mobile {
            crate::mobile::current_supervisor(&mut tx, human, seat).await?;
            if let Some(task) = task
                && !crate::task_evidence::readable(&mut tx, task, human.id()).await?
            {
                return Err(Error::NotFound);
            }
            crate::mobile::current_device(&mut tx, human, device).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn spawn_swarm_child(
        &self,
        human: &Human,
        run_id: Uuid,
        node_id: &str,
        seat_id: Option<Uuid>,
        grant_digest: &str,
    ) -> Result<SwarmChild, Error> {
        self.dispatch_child(human, run_id, node_id, seat_id, grant_digest, None)
            .await
    }

    async fn dispatch_child(
        &self,
        human: &Human,
        run_id: Uuid,
        node_id: &str,
        seat_id: Option<Uuid>,
        grant_digest: &str,
        replace: Option<Uuid>,
    ) -> Result<SwarmChild, Error> {
        if node_id.is_empty() {
            return Err(Error::Invalid("swarm child binding"));
        }
        let mut tx = self.postgres().begin().await?;
        let (plan, status): (Json<SwarmPlan>, String) = sqlx::query_as(
            "SELECT p.plan,r.status FROM swarm_runs r JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE r.id=$1 AND r.deadline>clock_timestamp() FOR UPDATE OF r",
        )
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, plan.0.parent_seat).await?;
        if status != "running" {
            return Err(Error::Conflict("swarm run is not accepting children"));
        }
        let node = plan
            .0
            .nodes
            .iter()
            .find(|node| node.id == node_id)
            .ok_or(Error::NotFound)?;
        if node.allow_spawn && !plan.0.policy.allow_child_spawning {
            return Err(Error::Conflict("child spawning is disabled by policy"));
        }
        let assigned = node.seat_id.unwrap_or(plan.parent_seat);
        let execution_seat = seat_id.unwrap_or(assigned);
        if execution_seat != assigned
            && (replace.is_none() || current_human(&mut tx, human).await? != "admin")
        {
            return Err(Error::Denied);
        }
        let (revision, policy) = check_target(&mut tx, human, &plan.0).await?;
        sqlx::query(
            "SELECT 1 FROM swarm_runs WHERE id=$1 AND parent_revision=$2 AND parent_policy=$3",
        )
        .bind(run_id)
        .bind(revision)
        .bind(policy)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let seat_policy = check_seat(&mut tx, human, &plan.0, node, execution_seat).await?;
        if replace.is_none()
            && let Some(existing) = scheduler::existing_child(
                &mut tx,
                run_id,
                node_id,
                human.id(),
                execution_seat,
                grant_digest,
            )
            .await?
        {
            return Ok(existing);
        }
        let attempt =
            scheduler::prepare_attempt(&mut tx, human, run_id, node, replace, execution_seat)
                .await?;
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM swarm_children WHERE run_id=$1 AND state IN ('queued','running','paused')",
        )
        .bind(run_id)
        .fetch_one(&mut *tx)
        .await?;
        if active >= i64::from(plan.0.budget.max_parallel) {
            return Err(Error::Conflict("swarm parallel limit reached"));
        }
        let completed_dependencies: Vec<(String, String)> = sqlx::query_as(
            "SELECT node_id,state FROM swarm_children WHERE run_id=$1 AND retired_at IS NULL",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await?;
        let observed = completed_dependencies
            .into_iter()
            .map(|(node_id, state)| SwarmChild {
                id: Uuid::nil(),
                run_id,
                node_id,
                task_id: None,
                execution_id: Uuid::nil(),
                lease_token: Uuid::nil(),
                state,
                seat_id: None,
                grant_digest: String::new(),
                started_at: None,
                finished_at: None,
            })
            .collect::<Vec<_>>();
        if !plan.0.ready_nodes(&observed).contains(&node_id) {
            return Err(Error::Conflict("swarm node dependencies are not finished"));
        }

        let expected_grant = sha256(&canonical_json(&serde_json::json!({
            "run": run_id,
            "plan": plan.0.id,
            "revision": plan.0.revision,
            "node": node_id,
            "attempt": attempt,
            "seat_policy": seat_policy,
            "parent_policy": policy,
            "seat": execution_seat,
            "role": &node.role,
            "capabilities": &node.capabilities,
            "targets": &node.targets,
            "policy": &plan.0.policy,
            "budget": &plan.0.budget
        })));
        if !grant_digest.is_empty() && grant_digest != expected_grant {
            return Err(Error::Conflict("swarm child grant does not match plan"));
        }
        let task_id = if matches!(node.kind, SwarmNodeKind::Worker | SwarmNodeKind::Specialist) {
            let task_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO tasks(id,seat_id,requester_id,parent_id,title,input,state)
                 VALUES($1,$2,$3,$4,$5,$6,'queued')",
            )
            .bind(task_id)
            .bind(execution_seat)
            .bind(human.id())
            .bind(plan.0.task_id)
            .bind(&node.title)
            .bind(serde_json::json!({
                "swarm_run": run_id,
                "swarm_node": node_id,
                "objective": plan.0.objective
            }))
            .execute(&mut *tx)
            .await?;
            Some(task_id)
        } else {
            None
        };
        let child = SwarmChild {
            id: Uuid::new_v4(),
            run_id,
            node_id: node_id.into(),
            task_id,
            execution_id: Uuid::new_v4(),
            lease_token: Uuid::new_v4(),
            state: "queued".into(),
            seat_id: Some(execution_seat),
            grant_digest: expected_grant,
            started_at: None,
            finished_at: None,
        };
        sqlx::query(
            "INSERT INTO swarm_children(id,run_id,node_id,task_id,execution_id,lease_token,state,seat_id,grant_digest,seat_policy,task_revision,dispatched_by,expires_at,attempt)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,1,$11,(SELECT deadline FROM swarm_runs WHERE id=$2),$12)",
        )
        .bind(child.id)
        .bind(child.run_id)
        .bind(&child.node_id)
        .bind(child.task_id)
        .bind(child.execution_id)
        .bind(child.lease_token)
        .bind(&child.state)
        .bind(child.seat_id)
        .bind(&child.grant_digest).bind(seat_policy).bind(human.id()).bind(attempt)
        .execute(&mut *tx)
        .await?;
        event(&mut tx, run_id, "queued", Some(node_id), human.id()).await?;
        sqlx::query("UPDATE swarm_runs SET active_children=active_children+1 WHERE id=$1")
            .bind(run_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(child)
    }

    pub async fn append_swarm_message(
        &self,
        human: &Human,
        message: SwarmMessage,
    ) -> Result<(), Error> {
        self.append_swarm_message_for(human, message, None).await
    }

    pub async fn append_swarm_message_for(
        &self,
        human: &Human,
        message: SwarmMessage,
        expected_execution: Option<Uuid>,
    ) -> Result<(), Error> {
        if message.source_node.is_empty() || message.audience.is_empty() {
            return Err(Error::Invalid("swarm message audience"));
        }
        if sha256(&canonical_json(&message.payload)) != message.payload_digest {
            return Err(Error::Conflict("swarm message digest mismatch"));
        }
        let mut tx = self.postgres().begin().await?;
        active_plan(&mut tx, human, message.run_id, true).await?;
        let seat: Uuid = sqlx::query_scalar(
            "SELECT p.parent_seat FROM swarm_runs r JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE r.id=$1",
        )
        .bind(message.run_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        let plan: Json<SwarmPlan> = sqlx::query_scalar(
            "SELECT p.plan FROM swarm_runs r JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE r.id=$1",
        )
        .bind(message.run_id)
        .fetch_one(&mut *tx)
        .await?;
        let known = |node: &str| plan.0.nodes.iter().any(|item| item.id == node);
        if !known(&message.source_node)
            || message
                .destination_node
                .as_deref()
                .is_some_and(|node| !known(node))
        {
            return Err(Error::Invalid("swarm message node"));
        }
        let execution = review_execution(
            &mut tx,
            message.run_id,
            &message.source_node,
            expected_execution,
        )
        .await?;
        let size = canonical_json(&message.payload).len();
        if size > 65536 || !openemployee_domain::valid_id(&message.audience) {
            return Err(Error::Invalid("swarm message size or audience"));
        }
        if sqlx::query("UPDATE swarm_runs SET used_messages=used_messages+1,used_storage_bytes=used_storage_bytes+$2
            WHERE id=$1 AND used_messages+reserved_messages<$3
            AND used_storage_bytes+reserved_storage_bytes+$2<=$4 AND EXISTS(
              SELECT FROM swarm_children WHERE run_id=$1 AND node_id=$5 AND state='running' AND expires_at>clock_timestamp())")
            .bind(message.run_id).bind(size as i64).bind(i64::from(plan.budget.max_messages)).bind(plan.budget.storage_bytes as i64)
            .bind(&message.source_node).execute(&mut *tx).await?.rows_affected()!=1{
            return Err(Error::Conflict("swarm message not permitted or budget exhausted"));
        }
        sqlx::query(
            "INSERT INTO swarm_messages(id,run_id,source_node,destination_node,kind,audience,payload,payload_digest,execution_id)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(message.id)
        .bind(message.run_id)
        .bind(message.source_node)
        .bind(message.destination_node)
        .bind(serde_json::to_string(&message.kind)?.trim_matches('"'))
        .bind(message.audience)
        .bind(message.payload)
        .bind(message.payload_digest).bind(execution)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn record_swarm_evidence(
        &self,
        human: &Human,
        evidence: SwarmEvidence,
    ) -> Result<(), Error> {
        self.record_swarm_evidence_for(human, evidence, None).await
    }

    pub async fn record_swarm_evidence_for(
        &self,
        human: &Human,
        evidence: SwarmEvidence,
        expected_execution: Option<Uuid>,
    ) -> Result<(), Error> {
        if evidence.node_id.is_empty()
            || !openemployee_domain::valid_id(&evidence.kind)
            || !valid_digest(&evidence.digest)
            || evidence
                .source_revision
                .as_deref()
                .is_some_and(|s| !openemployee_domain::valid_id(s))
        {
            return Err(Error::Invalid("swarm evidence"));
        }
        let mut tx = self.postgres().begin().await?;
        let seat: Uuid = sqlx::query_scalar(
            "SELECT p.parent_seat FROM swarm_runs r JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE r.id=$1",
        )
        .bind(evidence.run_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        active_plan(&mut tx, human, evidence.run_id, true).await?;
        let execution = review_execution(
            &mut tx,
            evidence.run_id,
            &evidence.node_id,
            expected_execution,
        )
        .await?;
        sqlx::query("SELECT 1 FROM swarm_children c WHERE c.run_id=$1 AND c.node_id=$2 AND c.state='running'
                     AND c.expires_at>clock_timestamp() AND ($3::uuid IS NULL OR EXISTS(
                        SELECT FROM artifacts a JOIN artifact_revisions ar ON ar.artifact_id=a.id
                        WHERE a.id=$3 AND a.task_id=c.task_id AND ar.sha256=$4 AND ar.expires_at>clock_timestamp()))")
            .bind(evidence.run_id).bind(&evidence.node_id).bind(evidence.artifact_id).bind(&evidence.digest)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        if evidence.verified && current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let plan: Json<SwarmPlan> = sqlx::query_scalar(
            "SELECT p.plan FROM swarm_runs r JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE r.id=$1",
        )
        .bind(evidence.run_id)
        .fetch_one(&mut *tx)
        .await?;
        if !plan.0.nodes.iter().any(|node| node.id == evidence.node_id) {
            return Err(Error::Invalid("swarm evidence node"));
        }
        event(
            &mut tx,
            evidence.run_id,
            "evidence_recorded",
            Some(&evidence.node_id),
            human.id(),
        )
        .await?;
        sqlx::query(
            "INSERT INTO swarm_evidence(id,run_id,node_id,kind,digest,source_revision,artifact_id,verified,reviewer,execution_id)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        )
        .bind(evidence.id)
        .bind(evidence.run_id)
        .bind(evidence.node_id)
        .bind(evidence.kind)
        .bind(evidence.digest)
        .bind(evidence.source_revision)
        .bind(evidence.artifact_id)
        .bind(evidence.verified).bind(human.id()).bind(execution)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn start_swarm_child(
        &self,
        human: &Human,
        child_id: Uuid,
        lease_token: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let seat: Uuid = sqlx::query_scalar(
            "SELECT p.parent_seat FROM swarm_children c JOIN swarm_runs r ON r.id=c.run_id JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE c.id=$1",
        )
        .bind(child_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        let (run, node) = active_child(&mut tx, human, child_id).await?;
        if sqlx::query("SELECT FROM swarm_children WHERE id=$1 AND lease_token=$2 AND state='running' AND expires_at>clock_timestamp() FOR SHARE")
            .bind(child_id).bind(lease_token).fetch_optional(&mut *tx).await?.is_some(){
            return Ok(());
        }
        event(&mut tx, run, "child_started", Some(&node.id), human.id()).await?;
        let result = sqlx::query(
            "UPDATE swarm_children SET state='running',started_at=clock_timestamp()
             WHERE id=$1 AND lease_token=$2 AND state='queued' AND expires_at>clock_timestamp()
             AND EXISTS(SELECT FROM swarm_runs r WHERE r.id=swarm_children.run_id AND r.status='running'
               AND r.deadline>clock_timestamp())",
        )
        .bind(child_id)
        .bind(lease_token)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(Error::Conflict("child lease is stale or already started"));
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn finish_swarm_child(
        &self,
        human: &Human,
        child_id: Uuid,
        lease_token: Uuid,
        state: &str,
    ) -> Result<(), Error> {
        if !matches!(state, "finished" | "failed" | "canceled") {
            return Err(Error::Invalid("swarm child terminal state"));
        }
        let mut tx = self.postgres().begin().await?;
        let seat: Uuid = sqlx::query_scalar(
            "SELECT p.parent_seat FROM swarm_children c JOIN swarm_runs r ON r.id=c.run_id JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE c.id=$1",
        )
        .bind(child_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        let (run, node) = active_child(&mut tx, human, child_id).await?;
        validate_finish(&mut tx, run, child_id, &node, state).await?;
        event(
            &mut tx,
            run,
            if state == "finished" {
                "child_finished"
            } else {
                "failed"
            },
            Some(&node.id),
            human.id(),
        )
        .await?;
        let result = sqlx::query(
            "UPDATE swarm_children SET state=$3,finished_at=clock_timestamp()
             WHERE id=$1 AND lease_token=$2 AND state='running' AND expires_at>clock_timestamp()",
        )
        .bind(child_id)
        .bind(lease_token)
        .bind(state)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(Error::Conflict("child lease is stale or not active"));
        }
        sqlx::query(
            "UPDATE swarm_runs SET active_children=GREATEST(active_children-1,0)
             WHERE id=(SELECT run_id FROM swarm_children WHERE id=$1)",
        )
        .bind(child_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn fence_swarm_child(
        &self,
        human: &Human,
        child_id: Uuid,
        lease_token: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let seat: Uuid = sqlx::query_scalar(
            "SELECT p.parent_seat FROM swarm_children c JOIN swarm_runs r ON r.id=c.run_id JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE c.id=$1",
        )
        .bind(child_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        let (run_id,name):(Uuid,String)=sqlx::query_as("SELECT r.id,c.node_id FROM swarm_children c JOIN swarm_runs r ON r.id=c.run_id WHERE c.id=$1 FOR UPDATE OF r,c")
            .bind(child_id).fetch_one(&mut *tx).await?;
        fence_task(&mut tx, child_id, false).await?;
        event(&mut tx, run_id, "failed", Some(&name), human.id()).await?;
        let result = sqlx::query(
            "UPDATE swarm_children SET state='fenced',lease_token=gen_random_uuid(),finished_at=clock_timestamp()
             WHERE id=$1 AND lease_token=$2 AND state IN ('queued','running','paused')",
        )
        .bind(child_id)
        .bind(lease_token)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(Error::Conflict("child lease is stale or already fenced"));
        }
        sqlx::query(
            "UPDATE swarm_runs SET active_children=GREATEST(active_children-1,0)
             WHERE id=(SELECT run_id FROM swarm_children WHERE id=$1)",
        )
        .bind(child_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn swarm_snapshot(
        &self,
        human: &Human,
        run_id: Uuid,
    ) -> Result<SwarmSnapshot, Error> {
        let mut tx = self.postgres().begin().await?;
        // A snapshot exports the whole history, including evidence from retired attempts.
        let seat: Uuid = sqlx::query_scalar(
            "SELECT p.parent_seat FROM swarm_runs r JOIN swarm_plans p
             ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE r.id=$1
             AND (p.task_id IS NULL OR task_knowledge_readable(p.task_id,$2))
             AND NOT EXISTS (SELECT FROM swarm_children c WHERE c.run_id=r.id
                 AND c.task_id IS NOT NULL AND NOT task_knowledge_readable(c.task_id,$2))
             FOR SHARE OF r",
        )
        .bind(run_id)
        .bind(human.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        let row = sqlx::query(
            "SELECT id,plan_id,plan_revision,plan_digest,status,started_at,finished_at,spent_micros,input_tokens,output_tokens,active_children,
                    reserved_provider_micros+model_held_micros AS reserved_provider_micros,reserved_tool_calls,reserved_messages,reserved_storage_bytes
             FROM swarm_runs WHERE id=$1",
        )
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let status: String = row.try_get("status")?;
        let run = SwarmRun {
            id: row.try_get("id")?,
            plan_id: row.try_get("plan_id")?,
            plan_revision: row.try_get("plan_revision")?,
            plan_digest: row.try_get("plan_digest")?,
            status: serde_json::from_value(Value::String(status))
                .map_err(|_| Error::Conflict("invalid stored swarm status"))?,
            started_at: row
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("started_at")?
                .map(|value| value.to_rfc3339()),
            finished_at: row
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("finished_at")?
                .map(|value| value.to_rfc3339()),
            spent_micros: row.try_get::<i64, _>("spent_micros")? as u64,
            input_tokens: row.try_get::<i64, _>("input_tokens")? as u64,
            output_tokens: row.try_get::<i64, _>("output_tokens")? as u64,
            active_children: row.try_get::<i32, _>("active_children")? as u16,
            reserved_provider_micros: row.try_get::<i64, _>("reserved_provider_micros")? as u64,
            reserved_tool_calls: row.try_get::<i32, _>("reserved_tool_calls")? as u32,
            reserved_messages: row.try_get::<i32, _>("reserved_messages")? as u32,
            reserved_storage_bytes: row.try_get::<i64, _>("reserved_storage_bytes")? as u64,
        };
        let children = sqlx::query(
            "SELECT id,node_id,task_id,execution_id,state,seat_id,grant_digest,started_at,finished_at
             FROM swarm_children WHERE run_id=$1 ORDER BY id",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|row| {
            Ok(SwarmChild {
                id: row.try_get("id")?,
                run_id,
                node_id: row.try_get("node_id")?,
                task_id: row.try_get("task_id")?,
                execution_id: row.try_get("execution_id")?,
                lease_token: Uuid::nil(),
                state: row.try_get("state")?,
                seat_id: row.try_get("seat_id")?,
                grant_digest: row.try_get("grant_digest")?,
                started_at: row
                    .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("started_at")?
                    .map(|value| value.to_rfc3339()),
                finished_at: row
                    .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("finished_at")?
                    .map(|value| value.to_rfc3339()),
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
        let messages = sqlx::query(
            "SELECT id,source_node,destination_node,kind,audience,payload_digest,created_at
             FROM swarm_messages WHERE run_id=$1 ORDER BY created_at,id",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|row| {
            let kind: String = row.try_get("kind")?;
            Ok(SwarmMessage {
                id: row.try_get("id")?,
                run_id,
                source_node: row.try_get("source_node")?,
                destination_node: row.try_get("destination_node")?,
                kind: serde_json::from_value(Value::String(kind))
                    .map_err(|_| sqlx::Error::Decode("invalid swarm message kind".into()))?,
                audience: row.try_get("audience")?,
                payload: Value::Null,
                payload_digest: row.try_get("payload_digest")?,
                created_at: row
                    .try_get::<chrono::DateTime<chrono::Utc>, _>("created_at")?
                    .to_rfc3339(),
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
        let events = sqlx::query(
            "SELECT id,sequence,kind,node_id,actor_seat,created_at
             FROM swarm_events WHERE run_id=$1 ORDER BY sequence",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|row| {
            let kind: String = row.try_get("kind")?;
            Ok(SwarmEvent {
                id: row.try_get("id")?,
                run_id,
                sequence: row.try_get("sequence")?,
                kind: serde_json::from_value(Value::String(kind))
                    .map_err(|_| sqlx::Error::Decode("invalid swarm event kind".into()))?,
                node_id: row.try_get("node_id")?,
                actor_seat: row.try_get("actor_seat")?,
                details: Value::Null,
                created_at: row
                    .try_get::<chrono::DateTime<chrono::Utc>, _>("created_at")?
                    .to_rfc3339(),
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
        let evidence = sqlx::query(
            "SELECT id,node_id,kind,digest,source_revision,artifact_id,verified
             FROM swarm_evidence WHERE run_id=$1 ORDER BY created_at,id",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|row| {
            Ok(SwarmEvidence {
                id: row.try_get("id")?,
                run_id,
                node_id: row.try_get("node_id")?,
                kind: row.try_get("kind")?,
                digest: row.try_get("digest")?,
                source_revision: row.try_get("source_revision")?,
                artifact_id: row.try_get("artifact_id")?,
                verified: row.try_get("verified")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
        let evaluations = sqlx::query(
            "SELECT id,node_id,evaluator,status,independent,details_digest
             FROM swarm_evaluations WHERE run_id=$1 ORDER BY created_at,id",
        )
        .bind(run_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|row| {
            Ok(SwarmEvaluation {
                id: row.try_get("id")?,
                run_id,
                node_id: row.try_get("node_id")?,
                evaluator: row.try_get("evaluator")?,
                status: row.try_get("status")?,
                independent: row.try_get("independent")?,
                details_digest: row.try_get("details_digest")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
        Ok(SwarmSnapshot {
            run,
            children,
            messages,
            events,
            evidence,
            evaluations,
        })
    }

    /// Route a child action through the ordinary task lease and broker. The
    /// child lease alone is insufficient; the queued child task must also have
    /// been claimed by its assigned seat and still hold the current generation.
    pub async fn propose_swarm_effect(
        &self,
        human: &Human,
        child_id: Uuid,
        child_lease_token: Uuid,
        destination: &str,
        effect: Effect,
    ) -> Result<Uuid, Error> {
        effect.check()?;
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "SELECT c.task_id,c.node_id,l.seat_id,l.token,l.generation,t.input,
                    p.plan, s.mode,
                    (SELECT r.receipt_id FROM outcome_report_retries r WHERE r.task_id=t.id AND r.revision=t.revision) AS receipt_id
             FROM swarm_children c
             JOIN tasks t ON t.id=c.task_id AND t.state='running'
             JOIN leases l ON l.task_id=t.id AND l.seat_id=c.seat_id
            JOIN swarm_runs sr ON sr.id=c.run_id
            JOIN swarm_plans p ON p.id=sr.plan_id AND p.revision=sr.plan_revision
             JOIN seats s ON s.id=l.seat_id AND s.generation=l.generation
             WHERE c.id=$1 AND c.lease_token=$2 AND c.state='running' AND sr.status='running'
               AND l.expires_at>clock_timestamp()",
        )
        .bind(child_id)
        .bind(child_lease_token)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let node_id: String = row.try_get("node_id")?;
        let plan: Json<SwarmPlan> = row.try_get("plan")?;
        require_swarm_operator(&mut tx, human, plan.0.parent_seat).await?;
        let provider = if row.try_get::<String, _>("mode")? == "replay" {
            "fixture".to_owned()
        } else {
            crate::live::operation(&mut tx, &effect).await?.provider
        };
        if provider != destination {
            return Err(Error::Denied);
        }
        plan.0
            .check_node_action(&node_id, &effect.capability, &provider)?;
        let lease = crate::Lease {
            seat_id: row.try_get("seat_id")?,
            task_id: row.try_get("task_id")?,
            token: row.try_get("token")?,
            generation: row.try_get("generation")?,
            input: row.try_get("input")?,
            report_receipt: row.try_get("receipt_id")?,
        };
        self.propose_in(
            tx,
            &lease,
            effect,
            Some((human, child_id, child_lease_token)),
        )
        .await
    }

    pub async fn record_swarm_evaluation(
        &self,
        human: &Human,
        evaluation: SwarmEvaluation,
    ) -> Result<(), Error> {
        self.record_swarm_evaluation_for(human, evaluation, None)
            .await
    }

    pub async fn record_swarm_evaluation_for(
        &self,
        human: &Human,
        evaluation: SwarmEvaluation,
        expected_execution: Option<Uuid>,
    ) -> Result<(), Error> {
        if evaluation.evaluator.trim().is_empty()
            || !matches!(
                evaluation.status.as_str(),
                "passed" | "failed" | "blocked" | "inconclusive"
            )
            || !valid_digest(&evaluation.details_digest)
        {
            return Err(Error::Invalid("swarm evaluation"));
        }
        let mut tx = self.postgres().begin().await?;
        let seat: Uuid = sqlx::query_scalar(
            "SELECT p.parent_seat FROM swarm_runs r JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision WHERE r.id=$1",
        )
        .bind(evaluation.run_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, seat).await?;
        let plan = active_plan(&mut tx, human, evaluation.run_id, true).await?;
        let node = evaluation
            .node_id
            .as_deref()
            .ok_or(Error::Invalid("swarm evaluation node"))?;
        let definition = plan
            .nodes
            .iter()
            .find(|n| n.id == node)
            .ok_or(Error::Denied)?;
        review_execution(&mut tx, evaluation.run_id, node, expected_execution).await?;
        let (dispatcher, execution): (Uuid, Uuid) = sqlx::query_as(
            "SELECT dispatched_by,execution_id FROM swarm_children WHERE run_id=$1
            AND node_id=$2 AND state='running' AND expires_at>clock_timestamp()",
        )
        .bind(evaluation.run_id)
        .bind(node)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        if evaluation.independent
            && (current_human(&mut tx, human).await? != "admin"
                || dispatcher == human.id()
                || !matches!(
                    definition.kind,
                    SwarmNodeKind::Approval | SwarmNodeKind::Evaluator
                ))
        {
            return Err(Error::Denied);
        }
        if evaluation.independent {
            let kind = if evaluation.status == "passed" {
                "approval_granted"
            } else {
                "approval_denied"
            };
            event(&mut tx, evaluation.run_id, kind, Some(node), human.id()).await?;
        }
        sqlx::query("INSERT INTO swarm_evaluations(id,run_id,node_id,evaluator,status,independent,details_digest,reviewer,execution_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(evaluation.id).bind(evaluation.run_id).bind(evaluation.node_id).bind(human.id().to_string())
            .bind(evaluation.status).bind(evaluation.independent).bind(evaluation.details_digest).bind(human.id()).bind(execution)
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn require_plan_sources(
    tx: &mut Tx<'_>,
    human: &Human,
    plan: &SwarmPlan,
) -> Result<(), Error> {
    if let Some(task) = plan.task_id
        && !crate::task_evidence::readable(tx, task, human.id()).await?
    {
        return Err(Error::Denied);
    }
    Ok(())
}

async fn check_target(
    tx: &mut Tx<'_>,
    human: &Human,
    plan: &SwarmPlan,
) -> Result<(i64, i64), Error> {
    let policy: i64 = sqlx::query_scalar(
        "SELECT s.policy_revision FROM seats s JOIN principals a ON a.id=s.principal_id
        WHERE s.id=$1 AND a.enabled AND NOT s.paused AND NOT s.release_pending FOR SHARE OF s,a",
    )
    .bind(plan.parent_seat)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let mut revision = 1;
    if let Some(id) = plan.task_id {
        revision = sqlx::query_scalar(
            "SELECT revision FROM tasks t WHERE id=$1 AND seat_id=$2
            AND t.state NOT IN ('closed','done','canceled','needs_reconciliation')
            AND task_knowledge_readable(t.id,$3) AND task_knowledge_current(t.id)
            AND NOT EXISTS (SELECT FROM swarm_children WHERE task_id=t.id) FOR SHARE",
        )
        .bind(id)
        .bind(plan.parent_seat)
        .bind(human.id())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    }
    if let Some(id) = plan.commitment_id {
        let committed: i64 = sqlx::query_scalar(
            "SELECT revision FROM commitments WHERE id=$1 AND seat_id=$2
            AND state IN ('planned','communicated') AND ($3::uuid IS NULL OR EXISTS(
            SELECT FROM commitment_tasks WHERE task_id=$3 AND commitment_id=$1)) FOR SHARE",
        )
        .bind(id)
        .bind(plan.parent_seat)
        .bind(plan.task_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        if plan.task_id.is_none() {
            revision = committed;
        }
    }
    Ok((revision, policy))
}

async fn check_seat(
    tx: &mut Tx<'_>,
    human: &Human,
    plan: &SwarmPlan,
    node: &SwarmNode,
    seat: Uuid,
) -> Result<i64, Error> {
    require_swarm_operator(tx, human, seat).await?;
    let policy = sqlx::query_scalar(
        "SELECT s.policy_revision FROM seats s JOIN principals sp ON sp.id=s.principal_id
        JOIN seats owner ON owner.id=$2
        JOIN role_versions sr ON (sr.role,sr.digest)=(s.role,s.role_digest)
        JOIN role_versions pr ON (pr.role,pr.digest)=(owner.role,owner.role_digest)
        WHERE s.id=$1 AND sp.enabled AND NOT s.paused AND NOT s.release_pending
        AND (s.mode='replay')=(owner.mode='replay') AND s.team_id=owner.team_id
        AND ($3::text IS NULL OR s.role=$3) AND (sr.pack->'capabilities') ?& $4
        AND (pr.pack->'capabilities') ?& $4
        AND ($5::uuid IS NULL OR task_knowledge_readable($5,sp.id))
        FOR SHARE OF s,sp",
    )
    .bind(seat)
    .bind(plan.parent_seat)
    .bind(&node.role)
    .bind(&node.capabilities)
    .bind(plan.task_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(policy)
}

async fn event(
    tx: &mut Tx<'_>,
    run: Uuid,
    kind: &str,
    node: Option<&str>,
    actor: Uuid,
) -> Result<(), Error> {
    sqlx::query("SELECT swarm_event_append($1,$2,$3,NULL,jsonb_build_object('actor',$4::uuid))")
        .bind(run)
        .bind(kind)
        .bind(node)
        .bind(actor)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
