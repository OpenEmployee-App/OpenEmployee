use super::code::code_host;
use crate::{
    Error, Human, Lease, Store,
    jobs::lock_task,
    live::controls,
    work::{Tx, can_review, current_human, log},
};
use openemployee_domain::guest::{CodingAgent, Project};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignProject {
    pub revision: i64,
    pub bundle_sha256: String,
    pub base_commit: String,
    pub branch: String,
    pub agent: CodingAgent,
    pub max_commands: i32,
}

#[derive(Serialize, FromRow)]
pub struct ProjectView {
    pub project: Json<Project>,
    pub max_commands: i32,
    pub submitted: i64,
}

pub(crate) async fn current(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
) -> Result<Option<ProjectView>, Error> {
    let view=sqlx::query_as::<_,ProjectView>("SELECT d.configuration AS project,d.max_commands,
        (SELECT count(*) FROM workspace_code_jobs j WHERE j.project_id=d.id) AS submitted
        FROM development_projects d
        JOIN tasks t ON t.id=d.task_id AND t.seat_id=d.seat_id
        JOIN seats s ON s.id=d.seat_id AND s.role_digest=d.role_digest
        JOIN principals p ON p.id=s.principal_id AND p.enabled
        JOIN principals admin ON admin.id=d.approved_by AND admin.kind='admin' AND admin.enabled
        JOIN workspace_task_grants g ON g.seat_id=d.seat_id AND g.host=d.host AND g.purpose='code'
        JOIN workspace_hosts h ON h.name=d.host AND h.provider='libvirt'
        JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
        WHERE d.task_id=$1 AND d.seat_id=$2 AND NOT s.paused AND d.revoked_at IS NULL
        AND s.mode IN ('supervised','autonomous') AND NOT s.release_pending
        AND r.pack->'capabilities' ?& ARRAY['workspace.code','workspace.develop']
        AND NOT EXISTS(SELECT 1 FROM workspaces w WHERE w.seat_id=s.id AND (w.host<>g.host OR w.retired_until IS NOT NULL))
        FOR SHARE OF d,g,admin")
        .bind(task).bind(seat).fetch_optional(&mut **tx).await?;
    Ok(view)
}

pub(crate) async fn available(
    tx: &mut Tx<'_>,
    lease: &Lease,
) -> Result<Option<ProjectView>, Error> {
    let rules = controls(tx).await?;
    if !rules.allows_effect("workspace.develop")
        || rules.require_review.contains("workspace.develop")
    {
        return Ok(None);
    }
    Ok(current(tx, lease.task_id, lease.seat_id)
        .await?
        .filter(|p| p.submitted < i64::from(p.max_commands)))
}

impl Store {
    pub async fn assign_project(
        &self,
        human: &Human,
        task: Uuid,
        input: AssignProject,
    ) -> Result<ProjectView, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let item = lock_task(&mut tx, task).await?;
        if !crate::task_evidence::readable(&mut tx, task, human.id).await? {
            return Err(Error::Denied);
        }
        if !matches!(item.state.as_str(), "queued" | "waiting") || item.revision != input.revision {
            return Err(Error::Conflict(
                "project requires a current queued or waiting task",
            ));
        }
        let host = code_host(&mut tx, item.seat_id)
            .await?
            .ok_or(Error::Denied)?;
        let project = Project {
            id: Uuid::new_v4(),
            bundle_sha256: input.bundle_sha256,
            base_commit: input.base_commit,
            branch: input.branch,
            agent: input.agent,
        };
        if !project.valid() || !(1..=128).contains(&input.max_commands) {
            return Err(Error::Invalid("engineering project or command budget"));
        }
        let inserted=sqlx::query("INSERT INTO development_projects(id,task_id,seat_id,role_digest,host,configuration,max_commands,approved_by)
            SELECT $1,$2,s.id,s.role_digest,$3,$4,$5,$6 FROM seats s WHERE s.id=$7 AND s.mode IN ('supervised','autonomous')
            ON CONFLICT DO NOTHING")
            .bind(project.id).bind(task).bind(host).bind(Json(&project)).bind(input.max_commands).bind(human.id).bind(item.seat_id)
            .execute(&mut *tx).await?;
        if inserted.rows_affected() != 1 {
            return Err(Error::Conflict(
                "another project is assigned or live work is disabled",
            ));
        }
        let view = current(&mut tx, task, item.seat_id)
            .await?
            .ok_or(Error::Denied)?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "workspace.project_assigned",
            json!({"id":project.id,"max_commands":input.max_commands}),
        )
        .await?;
        tx.commit().await?;
        Ok(view)
    }

    pub async fn project(&self, human: &Human, task: Uuid) -> Result<ProjectView, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::NotFound);
        }
        let view = current(&mut tx, task, item.seat_id)
            .await?
            .ok_or(Error::NotFound)?;
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.project_inspected",
                json!({"id":view.project.id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(view)
    }

    pub async fn revoke_project(&self, human: &Human, task: Uuid, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        lock_task(&mut tx, task).await?;
        let result=sqlx::query("UPDATE development_projects SET revoked_at=clock_timestamp() WHERE task_id=$1 AND id=$2 AND revoked_at IS NULL")
            .bind(task).bind(id).execute(&mut *tx).await?;
        if result.rows_affected() != 1 {
            return Err(Error::NotFound);
        }
        sqlx::query("WITH stopped AS (UPDATE workspace_code_jobs SET state='fenced'
            WHERE project_id=$1 AND state='queued' RETURNING lease_id)
            UPDATE workspace_leases SET closed_at=clock_timestamp() WHERE id IN (SELECT lease_id FROM stopped)")
            .bind(id).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "workspace.project_revoked",
            json!({"id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
