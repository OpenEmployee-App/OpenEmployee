use super::*;
use serde_json::json;

#[derive(sqlx::FromRow)]
struct Execution {
    id: Uuid,
    lease_token: Uuid,
    node_id: String,
    state: String,
    stale: bool,
    task_state: Option<String>,
    attempt: i32,
}

/// The caller holds the run lock. Retiring the old execution and inserting its
/// replacement commit together; the old task remains permanently fenced.
pub(super) async fn prepare_attempt(
    tx: &mut Tx<'_>,
    human: &Human,
    run: Uuid,
    node: &SwarmNode,
    prior: Option<Uuid>,
    seat: Uuid,
) -> Result<i32, Error> {
    let Some(child) = prior else { return Ok(1) };
    let (attempt,task,old_seat,state):(i32,Option<Uuid>,Uuid,String)=sqlx::query_as(
        "SELECT attempt,task_id,seat_id,state FROM swarm_children WHERE id=$1 AND run_id=$2
          AND node_id=$3 AND retired_at IS NULL AND state IN ('running','queued','failed','fenced') FOR UPDATE")
        .bind(child).bind(run).bind(&node.id).fetch_optional(&mut **tx).await?
        .ok_or(Error::Conflict("the original execution is no longer current"))?;
    if attempt >= i32::from(node.max_attempts) {
        return Err(Error::Conflict("node retry limit reached"));
    }
    if let Some(task) = task {
        let task_state: String =
            sqlx::query_scalar("SELECT state FROM tasks WHERE id=$1 FOR UPDATE")
                .bind(task)
                .fetch_one(&mut **tx)
                .await?;
        if matches!(task_state.as_str(),"needs_reconciliation"|"done"|"closed"|"waiting_approval") ||
            sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM proposals WHERE task_id=$1
                AND state NOT IN ('rejected','previewed')) OR EXISTS(SELECT FROM workspace_code_jobs
                WHERE task_id=$1 AND state IN ('running','uncertain','done')) OR EXISTS(
                SELECT FROM excel_jobs WHERE task_id=$1 AND state IN ('running','unconfirmed'))
                OR EXISTS(SELECT FROM attempts a
                JOIN proposals p ON p.id=a.proposal_id WHERE p.task_id=$1 AND a.outcome<>'rejected')")
                .bind(task).fetch_one(&mut **tx).await? {
            return Err(Error::Conflict("preserve and reconcile the existing action before replacement"));
        }
    }
    fence_task(tx, child, false).await?;
    sqlx::query("UPDATE swarm_children SET retired_at=clock_timestamp(),finished_at=coalesce(finished_at,clock_timestamp()),
        state='fenced',lease_token=gen_random_uuid() WHERE id=$1").bind(child).execute(&mut **tx).await?;
    if matches!(state.as_str(), "running" | "queued") {
        sqlx::query("UPDATE swarm_runs SET active_children=active_children-1 WHERE id=$1")
            .bind(run)
            .execute(&mut **tx)
            .await?;
    }
    sqlx::query("SELECT swarm_event_append($1,'retry_scheduled',$2,$3,$4)")
        .bind(run)
        .bind(&node.id)
        .bind(seat)
        .bind(json!({"prior_child":child,"prior_seat":old_seat,
            "attempt":attempt+1,"actor":human.id(),"takeover":old_seat!=seat}))
        .execute(&mut **tx)
        .await?;
    Ok(attempt + 1)
}

impl Store {
    pub async fn replace_swarm_child(
        &self,
        human: &Human,
        child: Uuid,
        standby: Option<Uuid>,
    ) -> Result<Uuid, Error> {
        let (run, node, seat): (Uuid, String, Uuid) = sqlx::query_as(
            "SELECT run_id,node_id,seat_id FROM swarm_children WHERE id=$1 AND retired_at IS NULL",
        )
        .bind(child)
        .fetch_optional(self.postgres())
        .await?
        .ok_or(Error::NotFound)?;
        let next = self
            .dispatch_child(
                human,
                run,
                &node,
                Some(standby.unwrap_or(seat)),
                "",
                Some(child),
            )
            .await?;
        self.start_swarm_child(human, next.id, next.lease_token)
            .await?;
        Ok(next.id)
    }

    /// Scheduling is opt-in: manual, lease-driven runs keep their API semantics.
    /// Never delegate a session credential or a reviewer decision to the scheduler.
    pub async fn schedule_swarm(&self, human: &Human, run: Uuid) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let plan = active_plan(&mut tx, human, run, false).await?;
        for node in &plan.nodes {
            check_seat(
                &mut tx,
                human,
                &plan,
                node,
                node.seat_id.unwrap_or(plan.parent_seat),
            )
            .await?;
        }
        let status: String = sqlx::query_scalar("SELECT status FROM swarm_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&mut *tx)
            .await?;
        if status == "paused" {
            return Err(Error::Conflict("resume the run explicitly"));
        }
        if status == "queued" {
            event(&mut tx, run, "started", None, human.id()).await?;
        }
        sqlx::query("UPDATE swarm_runs SET scheduled=true,scheduler_owner=coalesce(scheduler_owner,$2),
            status='running',started_at=coalesce(started_at,clock_timestamp()),next_poll=clock_timestamp() WHERE id=$1")
            .bind(run).bind(human.id()).execute(&mut *tx).await?;
        tx.commit().await?;
        self.advance_swarm(human, run).await
    }

    pub(crate) async fn advance_due_swarms(&self, replay: Option<bool>) -> Result<(), Error> {
        let due:Vec<(Uuid,Uuid)>=sqlx::query_as(
            "WITH due AS (SELECT r.id FROM swarm_runs r JOIN swarm_plans p ON (p.id,p.revision)=(r.plan_id,r.plan_revision)
             JOIN seats s ON s.id=p.parent_seat WHERE r.status IN ('queued','running','paused','canceling')
             AND ($1::boolean IS NULL OR (s.mode='replay')=$1)
             AND (r.deadline<=clock_timestamp() OR r.status='canceling' OR (r.scheduled AND r.status='running'))
             ORDER BY r.next_poll,r.id LIMIT 8 FOR UPDATE OF r SKIP LOCKED)
             UPDATE swarm_runs r SET next_poll=clock_timestamp() FROM due WHERE due.id=r.id
             RETURNING r.id,coalesce(r.scheduler_owner,r.created_by)")
            .bind(replay).fetch_all(self.postgres()).await?;
        for (run, principal) in due {
            let actor = Human::internal(principal);
            match self.advance_swarm(&actor, run).await {
                Ok(()) | Err(Error::Conflict(_) | Error::NotFound) => (),
                Err(Error::Denied) => self.halt_unauthorized_swarm(run, principal).await?,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    async fn halt_unauthorized_swarm(&self, run: Uuid, actor: Uuid) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        if sqlx::query(
            "SELECT FROM swarm_runs WHERE id=$1 AND status='running'
                AND scheduler_owner=$2 FOR UPDATE",
        )
        .bind(run)
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
        {
            stop_children(&mut tx, run, true).await?;
            sqlx::query("UPDATE swarm_runs SET status='paused' WHERE id=$1")
                .bind(run)
                .execute(&mut *tx)
                .await?;
            event(&mut tx, run, "paused", None, actor).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

impl Store {
    pub(crate) async fn advance_swarm(&self, human: &Human, run: Uuid) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let (status, expired, scheduled, owner, Json(plan)): (
            String,
            bool,
            bool,
            Uuid,
            Json<SwarmPlan>,
        ) = sqlx::query_as(
            "SELECT r.status,coalesce(r.deadline<=clock_timestamp(),true),r.scheduled,
            coalesce(r.scheduler_owner,r.created_by),p.plan FROM swarm_runs r JOIN swarm_plans p
            ON (p.id,p.revision)=(r.plan_id,r.plan_revision) WHERE r.id=$1 FOR UPDATE OF r",
        )
        .bind(run)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if human.session.is_some() || owner != human.id() {
            require_swarm_operator(&mut tx, human, plan.parent_seat).await?;
        }
        if !matches!(
            status.as_str(),
            "queued" | "running" | "paused" | "canceling"
        ) {
            return Ok(());
        }
        if expired || status == "canceling" {
            stop_children(&mut tx, run, false).await?;
            let final_state = if status == "canceling" {
                "canceled"
            } else {
                "failed"
            };
            sqlx::query(
                "UPDATE swarm_runs SET status=$2,finished_at=clock_timestamp() WHERE id=$1",
            )
            .bind(run)
            .bind(final_state)
            .execute(&mut *tx)
            .await?;
            event(&mut tx, run, final_state, None, human.id()).await?;
            tx.commit().await?;
            return Ok(());
        }
        if !scheduled || status != "running" {
            return Ok(());
        }
        let scheduler = Human::internal(owner);
        active_plan(&mut tx, &scheduler, run, true).await?;
        let current:Vec<Execution>=sqlx::query_as(
            "SELECT c.id,c.lease_token,c.node_id,c.state,c.expires_at<=clock_timestamp() AS stale,t.state AS task_state,c.attempt
             FROM swarm_children c LEFT JOIN tasks t ON t.id=c.task_id
             WHERE c.run_id=$1 AND c.retired_at IS NULL ORDER BY c.id FOR UPDATE OF c")
            .bind(run).fetch_all(&mut *tx).await?;
        let mut retry = Vec::new();
        let mut start = Vec::new();
        let mut finish = Vec::new();
        for Execution {
            id,
            lease_token: lease,
            node_id: name,
            state,
            stale,
            task_state: task,
            attempt: number,
        } in current
        {
            let node = plan
                .nodes
                .iter()
                .find(|n| n.id == name)
                .ok_or(Error::Denied)?;
            let failed = stale && matches!(state.as_str(), "running" | "queued");
            if failed {
                fence_task(&mut tx, id, false).await?;
                sqlx::query(
                    "UPDATE swarm_children SET state='failed',lease_token=gen_random_uuid(),
                    finished_at=clock_timestamp() WHERE id=$1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                sqlx::query("UPDATE swarm_runs SET active_children=active_children-1 WHERE id=$1")
                    .bind(run)
                    .execute(&mut *tx)
                    .await?;
                event(&mut tx, run, "failed", Some(&name), owner).await?;
            }
            if failed || state == "failed" {
                if number < i32::from(node.max_attempts) {
                    retry.push(id);
                }
            } else if state == "queued" {
                start.push((id, lease));
            } else if state == "running"
                && (task.is_none() || matches!(task.as_deref(), Some("done" | "closed")))
            {
                finish.push((id, lease));
            }
        }
        tx.commit().await?;
        for (id, lease) in start {
            self.start_swarm_child(&scheduler, id, lease).await?;
        }
        for (id, lease) in finish {
            match self
                .finish_swarm_child(&scheduler, id, lease, "finished")
                .await
            {
                Ok(()) | Err(Error::Conflict(_)) => (),
                Err(e) => return Err(e),
            }
        }
        for id in retry {
            match self.replace_swarm_child(&scheduler, id, None).await {
                Ok(_) | Err(Error::Conflict(_)) => (),
                Err(e) => return Err(e),
            }
        }
        let snapshot = self.swarm_snapshot(&scheduler, run).await?;
        if snapshot.run.status != SwarmStatus::Running {
            return Ok(());
        }
        if plan
            .completion_blocker(
                &snapshot.children,
                &snapshot.evidence,
                &snapshot.evaluations,
            )
            .is_none()
        {
            return self
                .set_swarm_status(&scheduler, run, SwarmStatus::Completed)
                .await;
        }
        let capacity = plan
            .budget
            .max_parallel
            .saturating_sub(snapshot.run.active_children);
        for node in plan
            .ready_nodes(&snapshot.children)
            .into_iter()
            .take(usize::from(capacity))
        {
            let c = self
                .spawn_swarm_child(&scheduler, run, node, None, "")
                .await?;
            self.start_swarm_child(&scheduler, c.id, c.lease_token)
                .await?;
        }
        Ok(())
    }
}

pub(super) async fn existing_child(
    tx: &mut Tx<'_>,
    run: Uuid,
    node: &str,
    actor: Uuid,
    seat: Uuid,
    digest: &str,
) -> Result<Option<SwarmChild>, Error> {
    let row = sqlx::query(
        "SELECT id,execution_id,task_id,lease_token,state,grant_digest,started_at,
        coalesce(dispatched_by=$3 AND seat_id=$4 AND expires_at>clock_timestamp() AND attempt=1
        AND state IN ('queued','running') AND ($5='' OR grant_digest=$5),false) AS replay
        FROM swarm_children WHERE run_id=$1 AND node_id=$2 AND retired_at IS NULL",
    )
    .bind(run)
    .bind(node)
    .bind(actor)
    .bind(seat)
    .bind(digest)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else { return Ok(None) };
    if !row.try_get::<bool, _>("replay")? {
        return Err(Error::Conflict("swarm node already dispatched"));
    }
    Ok(Some(SwarmChild {
        id: row.try_get("id")?,
        execution_id: row.try_get("execution_id")?,
        run_id: run,
        node_id: node.into(),
        task_id: row.try_get("task_id")?,
        lease_token: row.try_get("lease_token")?,
        state: row.try_get("state")?,
        seat_id: Some(seat),
        grant_digest: row.try_get("grant_digest")?,
        started_at: row
            .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("started_at")?
            .map(|d| d.to_rfc3339()),
        finished_at: None,
    }))
}
