use openemployee_domain::{
    Effect, RolePack,
    browser::{BrowserGuide, Form, PAGE_BYTES},
    integrations::strong_etag,
    sha256,
};
use serde_json::json;
use sqlx::{Acquire, FromRow, types::Json};
use uuid::Uuid;

use super::{WorkspaceController, WorkspacePurpose, WorkspaceRequest, new_lease};
use crate::{
    Error, Lease, OperationAccess, Store,
    jobs::lock_task,
    live::{controls, grants_for},
    work::{Tx, context, log, release, set_state},
};

pub struct BrowserVisit {
    pub(crate) proposal: Uuid,
    pub(crate) host: String,
    pub(crate) effect: Effect,
    pub(crate) connection: OperationAccess,
}

impl BrowserVisit {
    pub fn effect(&self) -> &Effect {
        &self.effect
    }
    pub fn connection(&self) -> &OperationAccess {
        &self.connection
    }
}

pub(crate) async fn host(tx: &mut Tx<'_>, seat: Uuid) -> Result<String, Error> {
    let rules = controls(tx).await?;
    if !rules.allows_effect("workspace.browser")
        || rules.require_review.contains("workspace.browser")
    {
        return Err(Error::Denied);
    }
    sqlx::query_scalar("SELECT g.host FROM workspace_task_grants g JOIN workspace_hosts h ON h.name=g.host
        WHERE g.seat_id=$1 AND g.purpose='browser' AND h.provider='libvirt' ORDER BY g.host LIMIT 1")
        .bind(seat).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)
}

pub(crate) async fn consume(
    tx: &mut Tx<'_>,
    proposal: Uuid,
    seat: Uuid,
) -> Result<Option<String>, Error> {
    let row: Option<(String, bool)> = sqlx::query_as(
        "SELECT etag,state='matched' AND created_at>clock_timestamp()-interval '5 minutes'
        FROM workspace_browser_jobs WHERE proposal_id=$1 AND seat_id=$2 FOR UPDATE",
    )
    .bind(proposal)
    .bind(seat)
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        None => Ok(None),
        Some((etag, true)) if strong_etag(&etag) => {
            sqlx::query("UPDATE workspace_browser_jobs SET state='consumed' WHERE proposal_id=$1")
                .bind(proposal)
                .execute(&mut **tx)
                .await?;
            Ok(Some(etag))
        }
        _ => Err(Error::Conflict("browser preflight is not current")),
    }
}

impl Store {
    pub async fn inspect_browser_page(
        &self,
        lease: &Lease,
        visit: BrowserVisit,
        path: &str,
        etag: &str,
        page: &str,
    ) -> Result<(), Error> {
        if page.trim().is_empty()
            || page.len() > PAGE_BYTES
            || page.contains('\0')
            || !strong_etag(etag)
            || !path.starts_with('/')
            || path.starts_with("//")
            || path.len() > 1024
        {
            return Err(Error::Invalid("portal snapshot"));
        }
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let current: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM proposals WHERE id=$1 AND task_id=$2
            AND state='proposed' AND revision=$3 AND policy_revision=$4 AND effect=$5)",
        )
        .bind(visit.proposal)
        .bind(lease.task_id)
        .bind(ctx.revision)
        .bind(ctx.policy_revision)
        .bind(Json(&visit.effect))
        .fetch_one(&mut *tx)
        .await?;
        if !current
            || host(&mut tx, lease.seat_id).await? != visit.host
            || !grants_for(&mut tx, lease.seat_id)
                .await?
                .iter()
                .any(|grant| grant.matches(&visit.effect, ctx.now))
        {
            return Err(Error::Denied);
        }
        let wake = new_lease(
            &mut tx,
            ctx.agent,
            lease.seat_id,
            WorkspaceRequest {
                host: visit.host,
                purpose: WorkspacePurpose::Browser,
                seconds: 300,
            },
            None,
        )
        .await?;
        crate::swarm::workspace(&mut tx, lease.task_id(), wake.id).await?;
        crate::swarm::storage(&mut tx, lease.task_id(), page.len() as i64).await?;
        let digest = sha256(page.as_bytes());
        sqlx::query("INSERT INTO workspace_browser_jobs(proposal_id,seat_id,lease_id,path,etag,page,page_sha256,state)
            VALUES($1,$2,$3,$4,$5,$6,$7,'queued')")
            .bind(visit.proposal).bind(lease.seat_id).bind(wake.id).bind(path).bind(etag).bind(page).bind(&digest)
            .execute(&mut *tx).await?;
        set_state(&mut tx, lease.task_id, "waiting").await?;
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "browser.inspection_queued",
            json!({"proposal":visit.proposal,"page_sha256":digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[derive(FromRow)]
pub struct BrowserJob {
    pub seat_id: Uuid,
    pub page: String,
    proposal_id: Uuid,
    task_id: Uuid,
    path: String,
    page_sha256: String,
    generation: i64,
    effect: Json<Effect>,
    role: Json<RolePack>,
}

impl BrowserJob {
    fn guide(&self) -> Option<&BrowserGuide> {
        self.role
            .browser_guides
            .iter()
            .find(|guide| guide.capability == self.effect.capability)
    }
}

impl WorkspaceController {
    pub async fn finish_browser(&mut self, job: BrowserJob, forms: &[Form]) -> Result<(), Error> {
        let matched = job
            .guide()
            .is_some_and(|guide| guide.matches_effect(&job.path, forms, &job.effect))
            && self.browser_current(&job).await?;
        let mut tx = self.connection.begin().await?;
        let task = lock_task(&mut tx, job.task_id).await?;
        let closed: Option<Uuid> = sqlx::query_scalar(
            "UPDATE workspace_browser_jobs SET state=$2,page=NULL
            WHERE proposal_id=$1 AND state='queued' AND seat_id=$3 RETURNING lease_id",
        )
        .bind(job.proposal_id)
        .bind(if matched { "matched" } else { "held" })
        .bind(job.seat_id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(lease) = closed {
            sqlx::query("UPDATE workspace_leases SET closed_at=coalesce(closed_at,clock_timestamp()) WHERE id=$1")
                .bind(lease).execute(&mut *tx).await?;
            if matched && task.state == "waiting" && task.seat_id == job.seat_id {
                sqlx::query("UPDATE tasks SET state='queued',ready_at=clock_timestamp(),updated_at=clock_timestamp()
                    WHERE id=$1 AND EXISTS(SELECT 1 FROM proposals WHERE id=$2 AND state='proposed' AND revision=$3)")
                    .bind(task.id).bind(job.proposal_id).bind(task.revision).execute(&mut *tx).await?;
            }
            let actor: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
                .bind(job.seat_id)
                .fetch_one(&mut *tx)
                .await?;
            log(
                &mut tx,
                actor,
                Some(task.id),
                if matched {
                    "browser.matched"
                } else {
                    "browser.needs_review"
                },
                json!({"proposal":job.proposal_id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn browser_job(&mut self) -> Result<Option<BrowserJob>, Error> {
        let mut tx = self.connection.begin().await?;
        sqlx::query("WITH expired AS (
            UPDATE workspace_browser_jobs b SET state='held',page=NULL FROM workspace_leases l,workspaces w,proposals p,seats s,tasks t
            WHERE b.seat_id=w.seat_id AND w.host=$1 AND b.lease_id=l.id AND b.state='queued'
            AND p.id=b.proposal_id AND s.id=b.seat_id AND t.id=p.task_id
            AND (l.closed_at IS NOT NULL OR l.expires_at<=clock_timestamp() OR p.state<>'proposed'
                OR s.policy_revision<>p.policy_revision OR t.revision<>p.revision OR t.seat_id<>s.id OR t.state<>'waiting')
            RETURNING b.lease_id)
            UPDATE workspace_leases SET closed_at=coalesce(closed_at,clock_timestamp()) WHERE id IN (SELECT lease_id FROM expired)")
            .bind(&self.host).execute(&mut *tx).await?;
        let job: Option<BrowserJob> = sqlx::query_as("SELECT b.seat_id,b.proposal_id,b.page,b.path,b.page_sha256,w.generation,
            p.task_id,p.effect,r.pack AS role FROM workspace_browser_jobs b
            JOIN workspace_leases l ON l.id=b.lease_id JOIN workspaces w ON w.seat_id=b.seat_id
            JOIN proposals p ON p.id=b.proposal_id JOIN tasks t ON t.id=p.task_id
            JOIN seats s ON s.id=b.seat_id JOIN principals a ON a.id=s.principal_id
            JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            JOIN workspace_task_grants g ON g.host=w.host AND g.seat_id=s.id AND g.purpose='browser'
            WHERE w.host=$1 AND w.state='running' AND w.retired_until IS NULL AND b.state='queued'
            AND p.state='proposed' AND t.state='waiting' AND t.seat_id=s.id AND t.revision=p.revision
            AND s.policy_revision=p.policy_revision AND a.enabled AND NOT s.paused
            AND l.closed_at IS NULL AND l.expires_at>clock_timestamp()+interval '30 seconds'
            ORDER BY b.created_at LIMIT 1")
            .bind(&self.host).fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        let Some(job) = job else {
            return Ok(None);
        };
        if !self.browser_current(&job).await? {
            self.finish_browser(job, &[]).await?;
            return Ok(None);
        }
        Ok(Some(job))
    }

    pub async fn browser_current(&mut self, job: &BrowserJob) -> Result<bool, Error> {
        let mut tx = self.connection.begin().await?;
        let rules = controls(&mut tx).await?;
        let now = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        let valid = rules.allows_effect("workspace.browser") && !rules.require_review.contains("workspace.browser")
            && rules.allows_effect(&job.effect.capability) && sha256(job.page.as_bytes())==job.page_sha256
            && grants_for(&mut tx,job.seat_id).await?.iter().any(|grant|grant.matches(&job.effect,now))
            && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM workspace_browser_jobs b
                JOIN workspaces w ON w.seat_id=b.seat_id JOIN workspace_leases l ON l.id=b.lease_id
                JOIN proposals p ON p.id=b.proposal_id JOIN tasks t ON t.id=p.task_id
                JOIN seats s ON s.id=b.seat_id JOIN principals a ON a.id=s.principal_id
                JOIN workspace_task_grants g ON g.seat_id=s.id AND g.host=w.host AND g.purpose='browser'
                WHERE b.proposal_id=$1 AND b.seat_id=$2 AND w.generation=$3 AND w.host=$4
                AND w.state='running' AND b.state='queued' AND t.state='waiting' AND p.state='proposed'
                AND t.seat_id=s.id AND p.revision=t.revision AND p.policy_revision=s.policy_revision
                AND NOT s.paused AND a.enabled AND l.closed_at IS NULL AND l.expires_at>clock_timestamp())")
                .bind(job.proposal_id).bind(job.seat_id).bind(job.generation).bind(&self.host).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok(valid)
    }
}
