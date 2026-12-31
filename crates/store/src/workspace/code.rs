use openemployee_domain::{canonical_json, guest::GuestRequest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

mod closure;
pub use closure::{CloseUnverified, ClosureReview};

use super::{WorkspaceController, WorkspacePurpose, WorkspaceRequest, new_lease, packages};
use crate::{
    Error, Human, Lease, Store,
    jobs::lock_task,
    live::controls,
    work::{Tx, can_review, context, current_human, log, release, set_state},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceCodeGrant {
    pub host: String,
    pub enabled: bool,
}

#[derive(Serialize, FromRow)]
pub struct WorkspaceProof {
    pub id: Uuid,
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closure_review: Option<ClosureReview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Uuid>,
    pub state: String,
    pub package_ids: Vec<Uuid>,
    pub result: Option<Value>,
}

pub struct CodeJob {
    pub seat_id: Uuid,
    pub request: GuestRequest,
    generation: i64,
}

/// Readiness probes need a seat, not a committed job or its script.
#[derive(FromRow)]
pub struct CodeCandidate {
    id: Uuid,
    task_id: Uuid,
    pub seat_id: Uuid,
    generation: i64,
}

#[derive(FromRow)]
struct Claimed {
    id: Uuid,
    project_id: Option<Uuid>,
    task_id: Uuid,
    seat_id: Uuid,
    script: String,
    package_ids: Vec<Uuid>,
    generation: i64,
}

pub(crate) async fn code_host(tx: &mut Tx<'_>, seat: Uuid) -> Result<Option<String>, Error> {
    Ok(sqlx::query_scalar(
        "SELECT g.host FROM workspace_task_grants g JOIN workspace_hosts h ON h.name=g.host
        WHERE g.seat_id=$1 AND g.purpose='code' AND h.provider='libvirt' ORDER BY g.host LIMIT 1",
    )
    .bind(seat)
    .fetch_optional(&mut **tx)
    .await?)
}

impl Store {
    pub async fn grant_workspace_code(
        &self,
        human: &Human,
        seat: Uuid,
        config: WorkspaceCodeGrant,
    ) -> Result<(), Error> {
        self.grant_workspace_tool(human, seat, config, WorkspacePurpose::Code, None)
            .await
    }

    /// Host grants affect a whole seat. Compare both versions inside the
    /// grant transaction when acting from one of that seat's tasks.
    pub async fn grant_project_host(
        &self,
        human: &Human,
        task: Uuid,
        seat: Uuid,
        revision: i64,
        policy_revision: i64,
        config: WorkspaceCodeGrant,
    ) -> Result<(), Error> {
        self.grant_workspace_tool(
            human,
            seat,
            config,
            WorkspacePurpose::Code,
            Some((task, revision, policy_revision)),
        )
        .await
    }

    pub async fn grant_workspace_browser(
        &self,
        human: &Human,
        seat: Uuid,
        config: WorkspaceCodeGrant,
    ) -> Result<(), Error> {
        self.grant_workspace_tool(human, seat, config, WorkspacePurpose::Browser, None)
            .await
    }

    async fn grant_workspace_tool(
        &self,
        human: &Human,
        seat: Uuid,
        config: WorkspaceCodeGrant,
        purpose: WorkspacePurpose,
        expected: Option<(Uuid, i64, i64)>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        if let Some((task, revision, policy_revision)) = expected {
            let item = lock_task(&mut tx, task).await?;
            if !crate::task_evidence::readable(&mut tx, task, human.id).await? {
                return Err(Error::Denied);
            }
            if item.seat_id != seat || item.revision != revision {
                return Err(Error::Conflict("refresh the worker and task assignment"));
            }
            let current:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM seats s
                JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
                JOIN principals p ON p.id=s.principal_id WHERE s.id=$1 AND s.policy_revision=$2
                AND (NOT $3 OR (s.mode IN ('supervised','autonomous') AND NOT s.paused AND NOT s.release_pending AND p.enabled
                AND r.pack->'capabilities' ?& ARRAY['workspace.code','workspace.develop']
                AND NOT EXISTS(SELECT 1 FROM workspaces w WHERE w.seat_id=s.id AND (w.host<>$4 OR w.retired_until IS NOT NULL))
                AND NOT EXISTS(SELECT 1 FROM workspace_task_grants g WHERE g.seat_id=s.id AND g.purpose='code'))))")
                .bind(seat).bind(policy_revision).bind(config.enabled).bind(&config.host).fetch_one(&mut *tx).await?;
            if !current || (config.enabled && !matches!(item.state.as_str(), "queued" | "waiting"))
            {
                return Err(Error::Conflict(
                    "refresh the workspace host and seat policy",
                ));
            }
        } else {
            let (_, _, enabled) = super::manage(&mut tx, human, seat).await?;
            if config.enabled && !enabled {
                return Err(Error::Conflict("cannot grant a host to a retired employee"));
            }
        }
        if config.enabled {
            let inserted = sqlx::query(
                "INSERT INTO workspace_task_grants(seat_id,host,purpose)
                SELECT $1,name,$3 FROM workspace_hosts WHERE name=$2 AND provider='libvirt'
                ON CONFLICT (seat_id,host,purpose) DO UPDATE SET purpose=excluded.purpose",
            )
            .bind(seat)
            .bind(&config.host)
            .bind(purpose.as_str())
            .execute(&mut *tx)
            .await?;
            if inserted.rows_affected() != 1 {
                return Err(Error::Invalid("Linux workspace host"));
            }
        } else {
            sqlx::query(
                "DELETE FROM workspace_task_grants WHERE seat_id=$1 AND host=$2 AND purpose=$3",
            )
            .bind(seat)
            .bind(&config.host)
            .bind(purpose.as_str())
            .execute(&mut *tx)
            .await?;
            if matches!(purpose, WorkspacePurpose::Code) {
                sqlx::query(
                    "UPDATE development_projects SET revoked_at=clock_timestamp()
                    WHERE seat_id=$1 AND host=$2 AND revoked_at IS NULL",
                )
                .bind(seat)
                .bind(&config.host)
                .execute(&mut *tx)
                .await?;
            }
        }
        sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            None,
            if matches!(purpose, WorkspacePurpose::Browser) {
                "workspace.browser_grant_changed"
            } else {
                "workspace.code_grant_changed"
            },
            json!({"seat":seat,"host":config.host,"enabled":config.enabled}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn submit_code_job(&self, lease: &Lease, script: &str) -> Result<(), Error> {
        self.submit_code_with_packages(lease, script, &[]).await
    }

    pub async fn submit_code_with_packages(
        &self,
        lease: &Lease,
        script: &str,
        package_ids: &[Uuid],
    ) -> Result<(), Error> {
        self.queue_code(lease, script, package_ids, None).await
    }

    pub async fn submit_development(
        &self,
        lease: &Lease,
        project: Uuid,
        script: &str,
    ) -> Result<(), Error> {
        self.queue_code(lease, script, &[], Some(project)).await
    }

    async fn queue_code(
        &self,
        lease: &Lease,
        script: &str,
        package_ids: &[Uuid],
        project_id: Option<Uuid>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let rules = controls(&mut tx).await?;
        if ctx.mode == "replay"
            || !ctx.role.capabilities.iter().any(|c| c == "workspace.code")
            || !rules.allows_effect("workspace.code")
            || rules.require_review.contains("workspace.code")
        {
            return Err(Error::Denied);
        }
        let host = code_host(&mut tx, lease.seat_id)
            .await?
            .ok_or(Error::Denied)?;
        let job = Uuid::new_v4();
        let project = if let Some(id) = project_id {
            Some(
                super::projects::available(&mut tx, lease)
                    .await?
                    .filter(|p| p.project.id == id)
                    .ok_or(Error::Denied)?
                    .project
                    .0,
            )
        } else {
            None
        };
        let request = GuestRequest {
            job,
            task: lease.task_id,
            project,
            script: script.into(),
            modules: packages::resolve(&mut tx, lease.seat_id, package_ids).await?,
        };
        if !request.valid() {
            return Err(Error::Invalid("workspace program or package set"));
        }
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM workspace_code_jobs WHERE task_id=$1 AND project_id IS NULL",
        )
        .bind(lease.task_id)
        .fetch_one(&mut *tx)
        .await?;
        if project_id.is_none() && count >= 8 {
            return Err(Error::Conflict("workspace task budget exhausted"));
        }
        let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM workspace_code_jobs WHERE task_id=$1 AND state IN ('queued','running','uncertain'))")
            .bind(lease.task_id).fetch_one(&mut *tx).await?;
        if active {
            return Err(Error::Conflict("workspace work is already pending"));
        }
        let resource = new_lease(
            &mut tx,
            ctx.agent,
            lease.seat_id,
            WorkspaceRequest {
                host,
                purpose: WorkspacePurpose::Code,
                seconds: 300,
            },
            None,
        )
        .await?;
        crate::swarm::workspace(&mut tx, lease.task_id(), resource.id).await?;
        crate::swarm::storage(&mut tx, lease.task_id(), script.len() as i64).await?;
        sqlx::query("INSERT INTO workspace_code_jobs(id,task_id,seat_id,lease_id,task_revision,policy_revision,script,package_ids,state,project_id)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,'queued',$9)")
            .bind(job).bind(lease.task_id).bind(lease.seat_id).bind(resource.id).bind(ctx.revision)
            .bind(ctx.policy_revision).bind(script).bind(package_ids).bind(project_id).execute(&mut *tx).await?;
        set_state(&mut tx, lease.task_id, "waiting").await?;
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "workspace.code_queued",
            json!({"job_id":job,"packages":package_ids}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn workspace_proof(
        &self,
        human: &Human,
        task: Uuid,
    ) -> Result<Vec<WorkspaceProof>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::NotFound);
        }
        let mut rows = proof_for(&mut tx, task, item.seat_id).await?;
        if item.state == "waiting" && rows.iter().any(|job| job.state == "uncertain") {
            for job in rows.iter_mut().filter(|job| job.state == "uncertain") {
                job.closure_review = closure::review(&mut tx, human, &kind, &item, job.id).await?;
            }
        }
        // Native Office results are never part of the model's code evidence.
        rows.extend(sqlx::query_as::<_, WorkspaceProof>("SELECT j.id,j.state,ARRAY[]::uuid[] AS package_ids,NULL::uuid AS project_id,
            jsonb_build_object('operation','excel.compare','comparison_id',c.id,'workbook_sha256',c.sha256,
                'sheet',c.sheet,'left_cell',c.left_cell,'right_cell',c.right_cell) AS result
            FROM excel_jobs j JOIN excel_comparisons c ON c.id=j.comparison_id
            WHERE j.task_id=$1 AND c.seat_id=$2 ORDER BY j.created_at")
            .bind(task).bind(item.seat_id).fetch_all(&mut *tx).await?);
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.workspace_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(rows)
    }
}

pub(crate) async fn proof_for(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
) -> Result<Vec<WorkspaceProof>, Error> {
    Ok(sqlx::query_as("SELECT id,state,result,package_ids,project_id FROM workspace_code_jobs WHERE task_id=$1 AND seat_id=$2 ORDER BY created_at,id")
        .bind(task).bind(seat).fetch_all(&mut **tx).await?)
}

impl WorkspaceController {
    pub async fn claim_code(&mut self) -> Result<Option<CodeJob>, Error> {
        let Some(candidate) = self.code_candidate().await? else {
            return Ok(None);
        };
        self.prepare_code(candidate).await?.commit().await
    }

    pub async fn code_candidate(&mut self) -> Result<Option<CodeCandidate>, Error> {
        use sqlx::Acquire;
        let mut tx = self.connection.begin().await?;
        // A controller crash after dispatch cannot safely rerun the script.
        sqlx::query("UPDATE workspace_code_jobs j SET state='uncertain' FROM workspaces w,workspace_leases l
            WHERE j.seat_id=w.seat_id AND j.lease_id=l.id AND w.host=$1 AND j.state='running'
            AND (l.expires_at<=clock_timestamp() OR l.closed_at IS NOT NULL
                 OR w.state<>'running' OR w.generation IS DISTINCT FROM j.generation)")
            .bind(&self.host).execute(&mut *tx).await?;
        sqlx::query(
            "UPDATE workspace_code_jobs j SET state='fenced' FROM workspaces w,workspace_leases l
            WHERE j.seat_id=w.seat_id AND j.lease_id=l.id AND w.host=$1 AND j.state='queued'
              AND (l.expires_at<=clock_timestamp() OR l.closed_at IS NOT NULL)",
        )
        .bind(&self.host)
        .execute(&mut *tx)
        .await?;
        let authorities = controls(&mut tx).await?;
        if !authorities.allows_effect("workspace.code")
            || authorities.require_review.contains("workspace.code")
        {
            tx.commit().await?;
            return Ok(None);
        }
        let next=sqlx::query_as("SELECT j.id,j.task_id,j.seat_id,w.generation FROM workspace_code_jobs j
            JOIN workspaces w ON w.seat_id=j.seat_id JOIN workspace_leases l ON l.id=j.lease_id
            JOIN tasks t ON t.id=j.task_id JOIN seats s ON s.id=j.seat_id
            JOIN principals p ON p.id=s.principal_id JOIN workspace_task_grants g ON g.seat_id=s.id AND g.host=w.host AND g.purpose='code'
            WHERE j.state='queued' AND w.host=$1 AND w.state='running' AND p.enabled AND NOT s.paused
              AND t.seat_id=s.id AND t.state='waiting' AND t.revision=j.task_revision AND s.policy_revision=j.policy_revision
              AND l.closed_at IS NULL AND l.expires_at>clock_timestamp()+interval '50 seconds'
            ORDER BY j.created_at,j.id LIMIT 1").bind(&self.host).fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        Ok(next)
    }

    pub async fn prepare_code(
        &mut self,
        candidate: CodeCandidate,
    ) -> Result<super::PendingClaim<'_, CodeJob>, Error> {
        use sqlx::Acquire;
        let mut tx = self.connection.begin().await?;
        let CodeCandidate {
            id,
            task_id: task,
            seat_id: seat,
            generation,
        } = candidate;
        lock_task(&mut tx, task).await?;
        let job=sqlx::query_as("UPDATE workspace_code_jobs j SET state='running',generation=w.generation
           FROM workspaces w,workspace_leases l,tasks t,seats s,principals p
           WHERE j.id=$1 AND j.task_id=$2 AND j.seat_id=$3 AND w.host=$4 AND w.generation=$5
             AND j.state='queued' AND l.id=j.lease_id AND w.seat_id=j.seat_id AND w.state='running'
             AND t.id=j.task_id AND s.id=j.seat_id AND p.id=s.principal_id AND p.enabled AND NOT s.paused
             AND t.seat_id=s.id AND t.state='waiting' AND t.revision=j.task_revision AND s.policy_revision=j.policy_revision
             AND l.closed_at IS NULL AND l.expires_at>clock_timestamp()+interval '50 seconds'
             AND EXISTS(SELECT 1 FROM workspace_task_grants g WHERE g.seat_id=s.id AND g.host=w.host AND g.purpose='code')
           RETURNING j.id,j.task_id,j.seat_id,j.script,j.generation,j.package_ids,j.project_id")
            .bind(id).bind(task).bind(seat).bind(&self.host).bind(generation).fetch_optional(&mut *tx).await?;
        let Some(Claimed {
            id,
            project_id,
            task_id,
            seat_id,
            script,
            generation,
            package_ids,
        }) = job
        else {
            return Ok(super::PendingClaim { tx, job: None });
        };
        let modules = match packages::resolve(&mut tx, seat_id, &package_ids).await {
            Ok(files) => Some(files),
            Err(Error::Denied | Error::Invalid(_)) => None,
            Err(error) => return Err(error),
        };
        let project = if let Some(id) = project_id {
            super::projects::current(&mut tx, task_id, seat_id)
                .await?
                .filter(|p| p.project.id == id)
                .map(|p| p.project.0)
        } else {
            None
        };
        let request = modules
            .filter(|_| project_id.is_none() || project.is_some())
            .map(|modules| GuestRequest {
                job: id,
                task: task_id,
                project,
                script,
                modules,
            });
        let Some(request) = request.filter(GuestRequest::valid) else {
            sqlx::query("WITH stopped AS (UPDATE workspace_code_jobs SET state='fenced' WHERE id=$1 RETURNING lease_id)
                UPDATE workspace_leases SET closed_at=clock_timestamp() WHERE id IN (SELECT lease_id FROM stopped)")
                .bind(id).execute(&mut *tx).await?;
            return Ok(super::PendingClaim { tx, job: None });
        };
        let job = CodeJob {
            seat_id,
            request,
            generation,
        };
        let allowed = Self::authorize_claimed(&mut tx, &self.host, &job).await?;
        Ok(super::PendingClaim {
            tx,
            job: allowed.then_some(job),
        })
    }

    pub async fn defer_code(&mut self, job: CodeJob) -> Result<(), Error> {
        sqlx::query("UPDATE workspace_code_jobs SET state='queued',generation=NULL WHERE id=$1 AND generation=$2 AND state='running'")
            .bind(job.request.job).bind(job.generation).execute(&mut *self.connection).await?;
        Ok(())
    }

    pub async fn authorize_code(&mut self, job: &CodeJob) -> Result<bool, Error> {
        use sqlx::Acquire;
        let mut tx = self.connection.begin().await?;
        let allowed = Self::authorize_claimed(&mut tx, &self.host, job).await?;
        tx.commit().await?;
        Ok(allowed)
    }

    async fn authorize_claimed(tx: &mut Tx<'_>, host: &str, job: &CodeJob) -> Result<bool, Error> {
        let task = lock_task(tx, job.request.task).await?;
        let rules = controls(tx).await?;
        let ids: Option<Vec<Uuid>> = sqlx::query_scalar("SELECT j.package_ids FROM workspace_code_jobs j
            JOIN workspace_leases l ON l.id=j.lease_id JOIN workspaces w ON w.seat_id=j.seat_id
            JOIN seats s ON s.id=j.seat_id JOIN principals p ON p.id=s.principal_id
            JOIN workspace_task_grants g ON g.seat_id=j.seat_id AND g.host=w.host AND g.purpose='code'
            WHERE j.id=$1 AND j.task_id=$2 AND j.seat_id=$3 AND j.generation=$4 AND w.generation=$4
            AND w.host=$5 AND w.state='running' AND w.retired_until IS NULL AND j.state='running'
            AND j.task_revision=$6 AND j.policy_revision=s.policy_revision AND j.script=$7
            AND p.enabled AND NOT s.paused AND l.closed_at IS NULL AND l.expires_at>clock_timestamp()+
                CASE WHEN j.project_id IS NULL THEN interval '30 seconds' ELSE interval '120 seconds' END
            AND j.project_id IS NOT DISTINCT FROM $8
            FOR UPDATE OF j")
            .bind(job.request.job).bind(task.id).bind(job.seat_id).bind(job.generation).bind(host)
            .bind(task.revision).bind(&job.request.script).bind(job.request.project.as_ref().map(|p|p.id)).fetch_optional(&mut **tx).await?;
        let permitted_project = if let Some(project) = job.request.project.as_ref() {
            rules.allows_effect("workspace.develop")
                && !rules.require_review.contains("workspace.develop")
                && super::projects::current(tx, task.id, job.seat_id)
                    .await?
                    .is_some_and(|p| p.project.0 == *project)
        } else {
            true
        };
        let allowed = if let Some(ids) = ids
            && permitted_project
            && task.state == "waiting"
            && task.seat_id == job.seat_id
            && rules.allows_effect("workspace.code")
            && !rules.require_review.contains("workspace.code")
        {
            match packages::resolve(tx, job.seat_id, &ids).await {
                Ok(modules) => modules == job.request.modules && job.request.valid(),
                Err(Error::Invalid(_) | Error::Denied) => false,
                Err(err) => return Err(err),
            }
        } else {
            false
        };
        if !allowed {
            sqlx::query("WITH stopped AS (UPDATE workspace_code_jobs SET state='fenced' WHERE id=$1 AND generation=$2 AND state='running' RETURNING lease_id)
                UPDATE workspace_leases SET closed_at=clock_timestamp() WHERE id IN (SELECT lease_id FROM stopped)")
                .bind(job.request.job).bind(job.generation).execute(&mut **tx).await?;
        }
        Ok(allowed)
    }

    pub async fn finish_code(&mut self, job: CodeJob, result: Option<Value>) -> Result<(), Error> {
        use sqlx::Acquire;
        let mut tx = self.connection.begin().await?;
        let task = lock_task(&mut tx, job.request.task).await?;
        // A guest can reply after its original lease ended, even while a
        // replacement computer is running for the same employee.
        let current = sqlx::query_scalar::<_, bool>(
            "WITH locked AS MATERIALIZED (
                SELECT l.expires_at, w.generation=j.generation AND w.state='running'
                    AND w.retired_until IS NULL AND l.closed_at IS NULL
                    AND j.task_revision=$6 AND j.policy_revision=s.policy_revision
                    AND NOT s.paused AND p.enabled AS current
                FROM workspace_code_jobs j
                JOIN workspace_leases l ON l.id=j.lease_id AND l.seat_id=j.seat_id
                JOIN workspaces w ON w.seat_id=j.seat_id
                JOIN seats s ON s.id=w.seat_id JOIN principals p ON p.id=s.principal_id
                WHERE j.id=$1 AND j.generation=$2 AND j.state='running' AND j.task_id=$3
                   AND j.seat_id=$4 AND w.host=$5 FOR UPDATE OF w,l,j
             ) SELECT current AND expires_at>clock_timestamp() FROM locked",
        )
        .bind(job.request.job)
        .bind(job.generation)
        .bind(task.id)
        .bind(job.seat_id)
        .bind(&self.host)
        .bind(task.revision)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(current) = current else {
            // A stale reply still took the task lock. This connection stays
            // with the controller, so don't defer rollback to its next poll.
            tx.rollback().await?;
            return Ok(());
        };
        let result =
            result.filter(|_| current && task.seat_id == job.seat_id && task.state == "waiting");
        let status = result.as_ref().and_then(|r| r["exit_code"].as_i64());
        let result = result.filter(|value| canonical_json(value).len() <= 64_000);
        let out = if result.is_none() {
            "uncertain"
        } else if status == Some(0) {
            "done"
        } else {
            "failed"
        };
        let row: Option<Uuid> = sqlx::query_scalar(
            "UPDATE workspace_code_jobs SET state=$3,result=$4
            WHERE id=$1 AND generation=$2 AND state='running' RETURNING lease_id",
        )
        .bind(job.request.job)
        .bind(job.generation)
        .bind(out)
        .bind(result)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(lease) = row {
            sqlx::query(
                "UPDATE workspace_leases SET closed_at=least(expires_at,clock_timestamp())
                         WHERE id=$1 AND closed_at IS NULL",
            )
            .bind(lease)
            .execute(&mut *tx)
            .await?;
            if out != "uncertain" {
                sqlx::query("UPDATE tasks SET state='queued',revision=revision+1,ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1")
                    .bind(job.request.task).execute(&mut *tx).await?;
                // The completed lease advances only its own swarm checkpoint.
                sqlx::query("UPDATE swarm_children c SET task_revision=t.revision
                    FROM swarm_workspaces sw JOIN workspace_code_jobs j ON j.lease_id=sw.lease_id
                    JOIN tasks t ON t.id=j.task_id
                    WHERE sw.lease_id=$1 AND c.execution_id=sw.execution_id AND c.run_id=sw.run_id
                    AND c.task_id=t.id AND c.seat_id=t.seat_id AND c.task_revision=j.task_revision
                    AND t.revision=j.task_revision+1 AND c.state='running' AND c.retired_at IS NULL")
                    .bind(lease).execute(&mut *tx).await?;
            }
            let actor: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
                .bind(job.seat_id)
                .fetch_one(&mut *tx)
                .await?;
            log(
                &mut tx,
                actor,
                Some(job.request.task),
                "workspace.code_finished",
                json!({"state":out,"job_id":job.request.job}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
