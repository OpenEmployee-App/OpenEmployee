use super::*;

pub(super) async fn active_plan(
    tx: &mut Tx<'_>,
    human: &Human,
    run: Uuid,
    running: bool,
) -> Result<SwarmPlan, Error> {
    let (Json(plan), revision, policy): (Json<SwarmPlan>, Option<i64>, Option<i64>) =
        sqlx::query_as(
            "SELECT p.plan,r.parent_revision,r.parent_policy FROM swarm_runs r JOIN swarm_plans p
            ON (p.id,p.revision)=(r.plan_id,r.plan_revision)
          WHERE r.id=$1 AND r.deadline>clock_timestamp()
            AND (r.status='running' OR (NOT $2 AND r.status IN ('queued','paused')))
          FOR UPDATE OF r",
        )
        .bind(run)
        .bind(running)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Conflict("swarm run inactive or expired"))?;
    require_swarm_operator(tx, human, plan.parent_seat).await?;
    let (v, p) = check_target(tx, human, &plan).await?;
    if Some(v) != revision || Some(p) != policy {
        return Err(Error::Conflict("swarm parent authority changed"));
    }
    Ok(plan)
}

pub(super) async fn active_child(
    tx: &mut Tx<'_>,
    human: &Human,
    id: Uuid,
) -> Result<(Uuid, SwarmNode), Error> {
    let (run,name,seat,policy):(Uuid,String,Uuid,Option<i64>)=sqlx::query_as(
        "SELECT run_id,node_id,seat_id,seat_policy FROM swarm_children WHERE id=$1 AND retired_at IS NULL AND state IN ('running','queued') AND expires_at>clock_timestamp()")
        .bind(id).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let plan = active_plan(tx, human, run, true).await?;
    let node = plan
        .nodes
        .iter()
        .find(|n| n.id == name)
        .ok_or(Error::Denied)?;
    if Some(check_seat(tx, human, &plan, node, seat).await?) != policy {
        return Err(Error::Denied);
    }
    Ok((run, node.clone()))
}

pub(super) async fn validate_finish(
    tx: &mut Tx<'_>,
    run: Uuid,
    child: Uuid,
    node: &SwarmNode,
    state: &str,
) -> Result<(), Error> {
    let (task,uncertain):(Option<String>,bool)=sqlx::query_as(
        "SELECT t.state,EXISTS(SELECT FROM proposals WHERE task_id=t.id AND state IN ('dispatching','uncertain'))
         FROM swarm_children c LEFT JOIN tasks t ON t.id=c.task_id WHERE c.id=$1 FOR UPDATE OF c")
        .bind(child).fetch_one(&mut **tx).await?;
    if uncertain || task.as_deref() == Some("needs_reconciliation") {
        return Err(Error::Conflict("reconcile the original action first"));
    }
    if state != "finished" {
        fence_task(tx, child, false).await?;
        return Ok(());
    }
    if matches!(
        node.kind,
        SwarmNodeKind::Evaluator | SwarmNodeKind::Approval
    ) {
        let passed=sqlx::query_scalar::<_,bool>("SELECT status='passed' FROM swarm_evaluations
            WHERE run_id=$1 AND node_id=$2 AND execution_id=(SELECT execution_id FROM swarm_children WHERE id=$3) AND independent AND reviewer IS NOT NULL ORDER BY created_at DESC,id DESC LIMIT 1")
            .bind(run).bind(&node.id).bind(child).fetch_optional(&mut **tx).await?;
        if passed != Some(true) {
            return Err(Error::Conflict("this step needs an independent review"));
        }
    } else if !matches!(task.as_deref(), Some("done" | "closed")) {
        return Err(Error::Conflict(
            "the child task still needs a verified outcome",
        ));
    }
    let missing:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM unnest($3::text[]) item WHERE NOT EXISTS(
        SELECT FROM swarm_evidence e WHERE e.run_id=$1 AND e.node_id=$2 AND e.execution_id=(SELECT execution_id FROM swarm_children WHERE id=$4) AND e.kind=item AND e.verified AND e.reviewer IS NOT NULL))")
        .bind(run).bind(&node.id).bind(&node.required_evidence).bind(child).fetch_one(&mut **tx).await?;
    if missing {
        return Err(Error::Conflict("missing reviewed evidence"));
    }
    Ok(())
}

pub(super) async fn fence_task(tx: &mut Tx<'_>, child: Uuid, pause: bool) -> Result<(), Error> {
    let Some(task) = sqlx::query_scalar::<_, Uuid>(
        "SELECT task_id FROM swarm_children WHERE id=$1 AND task_id IS NOT NULL",
    )
    .bind(child)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    // Keep the original attempt for reconciliation even if the operator
    // cancels while the provider is processing it.
    sqlx::query("WITH closed AS (
        UPDATE workspace_leases l SET closed_at=clock_timestamp()
        FROM swarm_workspaces w JOIN swarm_children c ON c.execution_id=w.execution_id
        WHERE c.id=$1 AND l.id=w.lease_id AND l.closed_at IS NULL RETURNING l.id
    ), browser AS (
        UPDATE workspace_browser_jobs SET state='held',page=NULL
        WHERE lease_id IN (SELECT id FROM closed) AND state IN ('queued','matched')
    ), code AS (
        UPDATE workspace_code_jobs SET state=CASE WHEN state='running' THEN 'uncertain' ELSE 'fenced' END
        WHERE lease_id IN (SELECT id FROM closed) AND state IN ('queued','running')
    ) UPDATE excel_jobs SET state=CASE WHEN state='running' THEN 'unconfirmed' ELSE 'fenced' END
        WHERE lease_id IN (SELECT id FROM closed) AND state IN ('queued','running')")
        .bind(child).execute(&mut **tx).await?;
    sqlx::query("WITH lost AS (UPDATE proposals SET state='uncertain' WHERE task_id=$1
        AND state='dispatching' RETURNING id)
        UPDATE attempts SET outcome='uncertain' WHERE proposal_id IN (SELECT id FROM lost) AND outcome='dispatching'")
        .bind(task).execute(&mut **tx).await?;
    sqlx::query("UPDATE tasks SET state=CASE
        WHEN EXISTS(SELECT FROM proposals WHERE task_id=$1 AND state='uncertain')
           OR EXISTS(SELECT FROM workspace_code_jobs WHERE task_id=$1 AND state='uncertain')
           OR EXISTS(SELECT FROM excel_jobs WHERE task_id=$1 AND state='unconfirmed') THEN 'needs_reconciliation'
        WHEN NOT $2 THEN 'canceled' WHEN state='running' THEN 'queued' ELSE state END,updated_at=clock_timestamp()
        WHERE id=$1 AND state NOT IN ('closed','canceled','done','needs_reconciliation')")
        .bind(task).bind(pause).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM leases WHERE task_id=$1")
        .bind(task)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(super) async fn stop_children(tx: &mut Tx<'_>, run: Uuid, pause: bool) -> Result<(), Error> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM swarm_children WHERE run_id=$1
        AND state IN ('queued','running','paused') ORDER BY id FOR UPDATE",
    )
    .bind(run)
    .fetch_all(&mut **tx)
    .await?;
    for id in ids {
        fence_task(tx, id, pause).await?;
    }
    sqlx::query(
        "UPDATE swarm_children SET state=CASE WHEN $2 THEN 'paused' ELSE 'fenced' END,
        lease_token=gen_random_uuid(),finished_at=CASE WHEN NOT $2 THEN clock_timestamp() END
        WHERE run_id=$1 AND state IN ('queued','running','paused')",
    )
    .bind(run)
    .bind(pause)
    .execute(&mut **tx)
    .await?;
    if !pause {
        sqlx::query("UPDATE swarm_runs SET active_children=0 WHERE id=$1")
            .bind(run)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

pub(super) async fn resume_children(
    tx: &mut Tx<'_>,
    human: &Human,
    run: Uuid,
    plan: &SwarmPlan,
) -> Result<(), Error> {
    let children:Vec<(String,Uuid,i64,bool)>=sqlx::query_as(
        "SELECT c.node_id,c.seat_id,c.seat_policy,coalesce(c.task_id IS NULL OR
             (t.seat_id=c.seat_id AND t.revision=c.task_revision AND t.state NOT IN ('needs_reconciliation','canceled')
              AND task_knowledge_current(t.id)),false)
         FROM swarm_children c LEFT JOIN tasks t ON t.id=c.task_id WHERE c.run_id=$1 AND c.state='paused' FOR UPDATE OF c")
        .bind(run).fetch_all(&mut **tx).await?;
    for (name, seat, policy, ready) in children {
        let node = plan
            .nodes
            .iter()
            .find(|n| n.id == name)
            .ok_or(Error::Denied)?;
        if !ready || check_seat(tx, human, plan, node, seat).await? != policy {
            return Err(Error::Denied);
        }
    }
    sqlx::query("UPDATE swarm_children SET state=CASE WHEN started_at IS NULL THEN 'queued' ELSE 'running' END,
        lease_token=gen_random_uuid() WHERE run_id=$1 AND state='paused'")
        .bind(run).execute(&mut **tx).await?;
    Ok(())
}

// A legacy request without an execution ID is unambiguous only on attempt one.
pub(super) async fn review_execution(
    tx: &mut Tx<'_>,
    run: Uuid,
    node: &str,
    expected: Option<Uuid>,
) -> Result<Uuid, Error> {
    let (execution, task): (Uuid, Option<Uuid>) = sqlx::query_as(
        "SELECT execution_id,task_id FROM swarm_children WHERE run_id=$1 AND node_id=$2
         AND state='running' AND retired_at IS NULL AND expires_at>clock_timestamp()
         AND (execution_id=$3 OR ($3 IS NULL AND attempt=1)) FOR SHARE",
    )
    .bind(run)
    .bind(node)
    .bind(expected)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict(
        "review must target the current swarm execution",
    ))?;
    if let Some(task) = task {
        authority::bound(tx, task).await?.ok_or(Error::Denied)?;
    }
    Ok(execution)
}
