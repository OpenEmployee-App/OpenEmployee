//! A review projection, never a dispatch permit. Do not expose provider
//! payloads, URLs or credentials through the configuration choices.
use super::*;
use crate::{
    jobs::TaskLock,
    workspace::{code, projects},
};
use chrono::Utc;

#[derive(FromRow)]
struct Seat {
    name: String,
    mode: String,
    paused: bool,
    policy_revision: i64,
    code: bool,
    delivery: bool,
    enabled: bool,
}

async fn inspect_proof(
    tx: &mut Tx<'_>,
    task: &TaskLock,
    b: &DeliveryBinding,
) -> Result<Value, Error> {
    if !b.current {
        return Ok(json!({"state":"inactive"}));
    }
    match check_read(tx, task.seat_id, &b.policy).await {
        Ok(()) => (),
        Err(Error::Denied | Error::Domain(_) | Error::Invalid(_)) => {
            return Ok(json!({"state":"read_denied"}));
        }
        Err(e) => return Err(e),
    }
    let Some(row) = observation(tx, task.id, b).await? else {
        return Ok(json!({"state":"awaiting_read"}));
    };
    let mut proof =
        json!({"attempt_id":row.id,"observed_at":row.observed_at,"expires_at":row.expires_at});
    if row.superseded || !row.fresh {
        proof["state"] = json!(if row.superseded {
            "superseded"
        } else {
            "expired"
        });
        return Ok(proof);
    }
    let Ok(change) = serde_json::from_value::<Change>(row.evidence) else {
        proof["state"] = json!("invalid_read");
        return Ok(proof);
    };
    let p = &b.policy;
    let mut blockers = change.checks(p);
    if !change.matches_target(p) {
        proof["state"] = json!("target_mismatch");
        return Ok(proof);
    }
    let merge = change.merged_revision();
    if merge.is_none() {
        blockers.push(
            if change.gitlab.as_ref().is_some_and(|g| g.state == "closed") {
                "gitlab_closed"
            } else if change.github.as_ref().is_some_and(|g| g.state == "CLOSED") {
                "closed_unmerged"
            } else if change.merged.is_none() {
                "merge_pending"
            } else {
                "merge_mismatch"
            },
        );
    } else if let Some(environment) = &p.deploy_to {
        match &change.deployment {
            None => blockers.push("deployment_pending"),
            Some(d) if &d.environment != environment || Some(d.revision.as_str()) != merge => {
                blockers.push("deployment_mismatch")
            }
            Some(d) if !d.healthy => blockers.push("deployment_unhealthy"),
            _ => (),
        }
    }
    let cited: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM task_outcomes
        WHERE task_id=$1 AND revision=$2 AND $3=ANY(evidence))",
    )
    .bind(task.id)
    .bind(task.revision)
    .bind(row.id)
    .fetch_one(&mut **tx)
    .await?;
    proof["state"] = json!(if change.complete(p) {
        "verified"
    } else {
        "blocked"
    });
    proof["blockers"] = json!(blockers);
    proof["head"] = json!(change.head);
    proof["tree"] = json!(change.tree);
    proof["ci_run"] = json!(valid_id(&change.ci.run).then_some(change.ci.run.as_str()));
    proof["ci_passed"] = json!(change.ci.passed);
    proof["approvals"] = json!(change.review.approvals);
    proof["open_threads"] = json!(change.review.open_threads);
    if let Some(github) = &change.github {
        proof["github"] = json!(github);
    }
    if let Some(gitlab) = &change.gitlab {
        proof["gitlab"] = json!(gitlab);
    }
    proof["merged_revision"] = json!(merge);
    proof["cited"] = json!(cited);
    Ok(proof)
}

async fn targets(tx: &mut Tx<'_>, seat: Uuid) -> Result<Vec<Value>, Error> {
    let grants = grants_for(tx, seat).await?;
    let now = Utc::now();
    let (connections, resources): (Vec<_>, Vec<_>) = grants
        .into_iter()
        .filter(|g| {
            g.capability == READ
                && valid_id(&g.resource)
                && g.arguments.is_empty()
                && g.expires_at.is_none_or(|d| d > now)
        })
        .map(|g| (g.connection, g.resource))
        .unzip();
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object('label',c.label,'connection',c.id,'change',g.resource)
            || CASE WHEN c.provider=$6 THEN jsonb_build_object('github',
                trim(trailing '/' from split_part(c.endpoint,'/repos/',2)))
                WHEN c.provider=$8 THEN jsonb_build_object('gitlab',
                trim(trailing '/' from split_part(c.endpoint,'/api/v4/projects/',2))) ELSE '{}'::jsonb END
        FROM (SELECT DISTINCT * FROM unnest($1::uuid[], $2::text[]) AS t(connection,resource)) g
        JOIN connections c ON c.id=g.connection JOIN operations o ON c.id=o.connection_id
        WHERE c.enabled AND o.capability=$4 AND
            ((c.provider=$3 AND o.definition=$5) OR (c.provider=$6 AND o.definition=$7)
              OR (c.provider=$8 AND o.definition=$9))
        ORDER BY c.label,g.resource,c.id",
    )
    .bind(connections)
    .bind(resources)
    .bind(PROVIDER)
    .bind(READ)
    .bind(Json(&development_operations()[0]))
    .bind(github::PROVIDER)
    .bind(Json(&Preset::GithubDelivery.operations()[0]))
    .bind(gitlab::PROVIDER)
    .bind(Json(&Preset::GitlabDelivery.operations()[0]))
    .fetch_all(&mut **tx)
    .await?)
}

impl Store {
    pub async fn engineering_desk(&self, human: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        let task = lock_task(&mut tx, id).await?;
        if !can_review(&mut tx, human.id, task.team_id).await?
            || !crate::task_evidence::readable(&mut tx, id, human.id).await?
        {
            return Err(Error::NotFound);
        }
        let seat:Seat=sqlx::query_as("SELECT s.name,s.mode,s.paused OR s.release_pending AS paused,s.policy_revision,p.enabled,
            r.pack->'capabilities' ?& ARRAY['workspace.code','workspace.develop'] AS code,
            r.pack->'capabilities' ? 'development.change.read' AS delivery
            FROM seats s JOIN principals p ON p.id=s.principal_id JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            WHERE s.id=$1").bind(task.seat_id).fetch_one(&mut *tx).await?;
        let project = projects::current(&mut tx, id, task.seat_id).await?;
        let binding = binding(&mut tx, id).await?;
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM development_projects
            WHERE task_id=$1 AND seat_id=$2 AND revoked_at IS NULL",
        )
        .bind(id)
        .bind(task.seat_id)
        .fetch_optional(&mut *tx)
        .await?;
        if !seat.code && !seat.delivery && existing.is_none() && binding.is_none() {
            return Err(Error::NotFound);
        }
        let live = seat.enabled
            && !seat.paused
            && matches!(seat.mode.as_str(), "supervised" | "autonomous");
        let editable = live && matches!(task.state.as_str(), "queued" | "waiting");
        let rules = controls(&mut tx).await?;
        let allow_commands = ["workspace.code", "workspace.develop"]
            .iter()
            .all(|op| rules.allows_effect(op) && !rules.require_review.contains(*op));
        let mut view = json!({
            "seat_id":task.seat_id,"name":seat.name,"revision":task.revision,"task_state":task.state,
            "mode":seat.mode,"live":live,"admin":admin,"local":seat.code,"can_deliver":seat.delivery,
            "commands_allowed":allow_commands,"project":project,"project_inactive":project.is_none()&&existing.is_some(),
        });
        if let Some(b) = &binding {
            view["proof"] = inspect_proof(&mut tx, &task, b).await?;
            if b.current {
                view["delivery"] = json!(b);
            }
            if admin {
                view["previous"] = json!(b.binding_id);
            }
        }
        if admin {
            view["policy_revision"] = json!(seat.policy_revision);
            view["project_id"] = json!(existing);
            if seat.code {
                let hosts:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('name',h.name,'warm_seconds',h.warm_seconds,
                    'granted',g.seat_id IS NOT NULL,'compatible',w.seat_id IS NULL OR (w.host=h.name AND w.retired_until IS NULL))
                    FROM workspace_hosts h LEFT JOIN workspace_task_grants g ON g.host=h.name AND g.seat_id=$1 AND g.purpose='code'
                    LEFT JOIN workspaces w ON w.seat_id=$1 WHERE h.provider='libvirt' ORDER BY h.name")
                    .bind(task.seat_id).fetch_all(&mut *tx).await?;
                let host = code::code_host(&mut tx, task.seat_id).await?;
                let compatible = hosts.iter().any(|h| {
                    h["granted"] == true
                        && h["compatible"] == true
                        && h["name"].as_str() == host.as_deref()
                });
                view["hosts"] = json!(hosts);
                view["host"] = json!(host);
                view["can_assign"] =
                    json!(editable && compatible && existing.is_none() && allow_commands);
            }
            if seat.delivery && rules.allows_effect(READ) {
                let busy: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM proposals WHERE task_id=$1
                    AND state IN ('proposed','dispatching','uncertain'))",
                )
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
                view["targets"] = json!(targets(&mut tx, task.seat_id).await?);
                view["can_bind"] = json!(editable && !busy);
            }
            log(
                &mut tx,
                human.id,
                Some(id),
                "admin.engineering_inspected",
                json!({"seat":task.seat_id}),
            )
            .await?;
        }
        view["checked_at"] = json!(
            sqlx::query_scalar::<_, chrono::DateTime<Utc>>("SELECT clock_timestamp()")
                .fetch_one(&mut *tx)
                .await?
        );
        tx.commit().await?;
        Ok(view)
    }
}
