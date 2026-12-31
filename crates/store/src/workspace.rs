use chrono::{DateTime, Utc};
use openemployee_domain::valid_id;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, Postgres, pool::PoolConnection};
use uuid::Uuid;

pub(crate) mod browser;
mod disposal;
pub use disposal::ArchiveClaim;
pub(crate) mod code;
pub(crate) mod delivery;
pub(crate) mod excel;
mod host_proof;
pub use browser::{BrowserJob, BrowserVisit};
pub use excel::{ExcelComparison, ExcelJob};
pub(crate) mod packages;
pub(crate) mod projects;
pub use projects::{AssignProject, ProjectView};
mod preview;
mod status;
pub use status::WorkspaceStatus;
mod windows;
pub use code::{
    CloseUnverified, ClosureReview, CodeCandidate, CodeJob, WorkspaceCodeGrant, WorkspaceProof,
};
pub use packages::PackageWorkspace;
pub use packages::{
    PACKAGE_BYTES, Package, PackagePin, PackageRequest, PackageSource, PackageSourceConfig,
};
pub use preview::{PreviewAccess, PreviewLaunch, PreviewService};
pub use windows::WindowsBinding;

use crate::{
    Error, Human, Lease, Store,
    work::{Tx, context, current_human, log},
};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspacePurpose {
    Browser,
    Code,
    Desktop,
    Viewer,
    Service,
}

impl WorkspacePurpose {
    fn needs_preview(self) -> bool {
        matches!(self, Self::Viewer | Self::Service)
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Code => "code",
            Self::Desktop => "desktop",
            Self::Viewer => "viewer",
            Self::Service => "service",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceProvider {
    Simulated,
    Libvirt,
    WindowsAttached,
    WindowsProvisioned,
}

impl WorkspaceProvider {
    fn as_str(self) -> &'static str {
        match self {
            Self::Simulated => "simulated",
            Self::Libvirt => "libvirt",
            Self::WindowsAttached => "windows_attached",
            Self::WindowsProvisioned => "windows_provisioned",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRequest {
    pub host: String,
    pub purpose: WorkspacePurpose,
    pub seconds: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetirementReview {
    pub seat_id: Uuid,
    pub confirm_name: String,
    pub expected_revision: i64,
}

#[derive(Debug, Serialize, FromRow)]
pub struct WorkspaceLeaseView {
    pub id: Uuid,
    pub seat_id: Uuid,
    pub state: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, FromRow, Serialize)]
pub struct WorkspaceView {
    pub host: String,
    pub state: String,
    pub last_error: Option<String>,
    pub retired_until: Option<DateTime<Utc>>,
    pub active_leases: i64,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VmAction {
    Start,
    Stop,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceTransition {
    pub seat_id: Uuid,
    pub generation: i64,
    pub action: VmAction,
    #[serde(skip)]
    pub windows_target: Option<String>,
    #[serde(skip)]
    pub simulation_disk: Option<Uuid>,
}

pub struct WorkspaceController {
    // Close this connection on drop so a failed controller cannot leave a pooled
    // connection holding the host's session lock.
    connection: PoolConnection<Postgres>,
    host: String,
    provider: WorkspaceProvider,
    session: Uuid,
}

/// Dropping a selection rolls it back. Once commit starts, wait for its
/// result before dispatching or returning a known unstarted job to the queue.
#[must_use]
pub struct PendingClaim<'a, Job> {
    tx: Tx<'a>,
    job: Option<Job>,
}

impl<Job> PendingClaim<'_, Job> {
    pub async fn commit(self) -> Result<Option<Job>, Error> {
        self.tx.commit().await?;
        Ok(self.job)
    }
}

#[derive(FromRow)]
struct RuntimeRow {
    seat_id: Uuid,
    state: String,
    generation: i64,
    retired: bool,
    wanted: bool,
    idle_since: Option<DateTime<Utc>>,
    can_retry: bool,
}

async fn manage(tx: &mut Tx<'_>, human: &Human, seat: Uuid) -> Result<(Uuid, bool, bool), Error> {
    let kind = current_human(tx, human).await?;
    let (team, principal, paused): (Uuid, Uuid, bool) =
        sqlx::query_as("SELECT team_id,principal_id,paused FROM seats WHERE id=$1 FOR UPDATE")
            .bind(seat)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?;
    // A concurrent retirement may have disabled the principal while we waited
    // for the seat. Read the principal in a fresh snapshot after the lock.
    let (enabled, owner): (bool, bool) = sqlx::query_as(
        "SELECT enabled,EXISTS(SELECT 1 FROM memberships
        WHERE principal_id=$1 AND team_id=$2 AND role='owner') FROM principals WHERE id=$3",
    )
    .bind(human.id)
    .bind(team)
    .bind(principal)
    .fetch_one(&mut **tx)
    .await?;
    if kind != "admin" && !owner {
        return Err(Error::NotFound);
    }
    Ok((principal, paused, enabled))
}

async fn retirement_target(
    tx: &mut Tx<'_>,
    human: &Human,
    seat: Uuid,
    review: Option<RetirementReview>,
) -> Result<(Uuid, bool), Error> {
    if current_human(tx, human).await? != "admin" {
        return Err(Error::Denied);
    }
    let (principal, _, enabled) = manage(tx, human, seat).await?;
    // Match the exact confirmation while holding the same lock as the change.
    if let Some(review) = review {
        let matches: bool =
            sqlx::query_scalar("SELECT name=$2 AND control_revision=$3 FROM seats WHERE id=$1")
                .bind(seat)
                .bind(review.confirm_name)
                .bind(review.expected_revision)
                .fetch_one(&mut **tx)
                .await?;
        if seat != review.seat_id || !matches {
            return Err(Error::Conflict("refresh and review this employee again"));
        }
    }
    Ok((principal, enabled))
}

async fn commit_retirement(mut tx: Tx<'_>, human: &Human) -> Result<(), Error> {
    // The administrator's session can expire during a workspace or journal wait.
    if current_human(&mut tx, human).await? != "admin" {
        return Err(Error::Denied);
    }
    tx.commit().await?;
    Ok(())
}

// Called under the seat lock at both boundaries: older archives could still
// contain live routes or host grants. Keep the Windows target for release.
async fn withdraw_workspace_access(
    tx: &mut Tx<'_>,
    seat: Uuid,
) -> Result<serde_json::Value, Error> {
    let grants = sqlx::query("DELETE FROM workspace_task_grants WHERE seat_id=$1")
        .bind(seat)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    let desktops =
        sqlx::query("UPDATE windows_bindings SET enabled=false WHERE seat_id=$1 AND enabled")
            .bind(seat)
            .execute(&mut **tx)
            .await?
            .rows_affected();
    let routes =
        sqlx::query("UPDATE preview_services SET enabled=false WHERE seat_id=$1 AND enabled")
            .bind(seat)
            .execute(&mut **tx)
            .await?
            .rows_affected();
    let projects = sqlx::query("UPDATE development_projects SET revoked_at=clock_timestamp() WHERE seat_id=$1 AND revoked_at IS NULL")
        .bind(seat).execute(&mut **tx).await?.rows_affected();
    if grants + desktops + routes + projects > 0 {
        sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
            .bind(seat)
            .execute(&mut **tx)
            .await?;
    }
    Ok(
        json!({"task_grants":grants,"desktops":desktops,"preview_services":routes,"projects":projects}),
    )
}

async fn new_lease(
    tx: &mut Tx<'_>,
    actor: Uuid,
    seat: Uuid,
    request: WorkspaceRequest,
    run: Option<&Lease>,
) -> Result<WorkspaceLeaseView, Error> {
    if !valid_id(&request.host) || !(1..=3600).contains(&request.seconds) {
        return Err(Error::Invalid("workspace host or lease duration"));
    }
    windows::check_lease(tx, seat, &request).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO workspaces(seat_id,host,simulation_disk)
        SELECT $1,$2,CASE WHEN provider='simulated' THEN gen_random_uuid() END
        FROM workspace_hosts WHERE name=$2 ON CONFLICT DO NOTHING",
    )
    .bind(seat)
    .bind(&request.host)
    .execute(&mut **tx)
    .await?;
    let (mut state, generation): (String, i64) = sqlx::query_as(
        "UPDATE workspaces SET idle_since=NULL
        WHERE seat_id=$1 AND host=$2 AND retired_until IS NULL RETURNING state,generation",
    )
    .bind(seat)
    .bind(&request.host)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict(
        "workspace is archived or bound to another host",
    ))?;
    let until = host_proof::deadline(tx, &request.host).await?;
    // Under the same workspace lock as finish(), distinguish a second
    // overlapping lease from new demand after every old lease ended.
    if state == "starting"
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM current_workspace_leases WHERE seat_id=$1)",
        )
        .bind(seat)
        .fetch_one(&mut **tx)
        .await?
    {
        withdraw_start(tx, seat, generation, "wake_replaced").await?;
        state = "stopping".into();
    }
    let mut expires_at=sqlx::query_scalar("INSERT INTO workspace_leases (id,seat_id,actor_id,purpose,expires_at,task_id,task_generation)
        SELECT $1,$2,$3,$4,least(clock_timestamp()+make_interval(secs=>$5::int),$8::timestamptz),$6,$7
        WHERE $8 IS NULL OR $8>clock_timestamp() RETURNING expires_at")
        .bind(id).bind(seat).bind(actor).bind(request.purpose.as_str()).bind(request.seconds)
        .bind(run.map(|l|l.task_id())).bind(run.map(|l|l.generation))
        .bind(until).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    if let Some(worker) = run {
        crate::swarm::workspace(tx, worker.task_id(), id).await?;
        expires_at = sqlx::query_scalar("SELECT expires_at FROM workspace_leases WHERE id=$1")
            .bind(id)
            .fetch_one(&mut **tx)
            .await?;
    }
    log(
        tx,
        actor,
        run.map(Lease::task_id),
        "workspace.requested",
        json!({"seat_id":seat,"id":id,"purpose":request.purpose}),
    )
    .await?;
    Ok(WorkspaceLeaseView {
        id,
        seat_id: seat,
        state,
        expires_at,
    })
}

impl Store {
    pub async fn configure_workspace_host(
        &self,
        name: &str,
        provider: WorkspaceProvider,
        capacity: i32,
        warm_seconds: i32,
    ) -> Result<(), Error> {
        // Standalone setup must not overwrite a running controller's limits.
        let mut tx = self.pool.begin().await?;
        let locked: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock(hashtextextended('workspace-host:'||$1,0))",
        )
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;
        if !locked {
            return Err(Error::Conflict(
                "the workspace host already has a controller",
            ));
        }
        Self::write_workspace_host(&mut tx, name, provider, capacity, warm_seconds).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn write_workspace_host(
        connection: &mut sqlx::PgConnection,
        name: &str,
        provider: WorkspaceProvider,
        capacity: i32,
        warm_seconds: i32,
    ) -> Result<(), Error> {
        if !valid_id(name) || !(1..=4096).contains(&capacity) || !(0..=3600).contains(&warm_seconds)
        {
            return Err(Error::Invalid("workspace host"));
        }
        let result=sqlx::query("INSERT INTO workspace_hosts VALUES($1,$2,$3,$4)
            ON CONFLICT(name) DO UPDATE SET capacity=excluded.capacity,warm_seconds=excluded.warm_seconds
            WHERE workspace_hosts.provider=excluded.provider")
            .bind(name).bind(provider.as_str()).bind(capacity).bind(warm_seconds).execute(connection).await?;
        if result.rows_affected() != 1 {
            return Err(Error::Conflict(
                "the workspace host uses a different provider",
            ));
        }
        Ok(())
    }

    pub async fn workspace_controller(
        &self,
        host: &str,
        provider: WorkspaceProvider,
    ) -> Result<WorkspaceController, Error> {
        let mut controller = self.lock_workspace_host(host, provider).await?;
        let good: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workspace_hosts WHERE name=$1 AND provider=$2)",
        )
        .bind(host)
        .bind(provider.as_str())
        .fetch_one(&mut *controller.connection)
        .await?;
        if !good {
            return Err(Error::NotFound);
        }
        host_proof::register(&mut controller.connection, host).await?;
        Ok(controller)
    }

    pub async fn start_workspace_controller(
        &self,
        host: &str,
        provider: WorkspaceProvider,
        capacity: i32,
        warm_seconds: i32,
    ) -> Result<WorkspaceController, Error> {
        // Keep the same session lock from configuration through the last transition.
        let mut controller = self.lock_workspace_host(host, provider).await?;
        Self::write_workspace_host(
            &mut controller.connection,
            host,
            provider,
            capacity,
            warm_seconds,
        )
        .await?;
        host_proof::register(&mut controller.connection, host).await?;
        Ok(controller)
    }

    async fn lock_workspace_host(
        &self,
        host: &str,
        provider: WorkspaceProvider,
    ) -> Result<WorkspaceController, Error> {
        let mut connection = self.pool.acquire().await?;
        connection.close_on_drop();
        let have_lock: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_lock(hashtextextended('workspace-host:'||$1,0))",
        )
        .bind(host)
        .fetch_one(&mut *connection)
        .await?;
        if !have_lock {
            return Err(Error::Conflict(
                "the workspace host already has a controller",
            ));
        }
        Ok(WorkspaceController {
            connection,
            host: host.into(),
            provider,
            session: Uuid::new_v4(),
        })
    }

    pub async fn workspace(&self, human: &Human, seat: Uuid) -> Result<WorkspaceView, Error> {
        let mut tx = self.pool.begin().await?;
        manage(&mut tx, human, seat).await?;
        let row=sqlx::query_as("SELECT host,state,last_error,retired_until,
            (SELECT count(*) FROM current_workspace_leases l WHERE l.seat_id=w.seat_id) AS active_leases
            FROM workspaces w WHERE seat_id=$1").bind(seat).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        log(
            &mut tx,
            human.id,
            None,
            "workspace.inspected",
            json!({"seat_id":seat}),
        )
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    pub async fn request_workspace(
        &self,
        human: &Human,
        seat: Uuid,
        request: WorkspaceRequest,
    ) -> Result<WorkspaceLeaseView, Error> {
        if request.purpose.needs_preview() {
            return Err(Error::Conflict(
                "use a registered preview service for viewer leases",
            ));
        }
        let mut tx = self.pool.begin().await?;
        let (_, paused, enabled) = manage(&mut tx, human, seat).await?;
        if paused || !enabled {
            return Err(Error::Conflict("seat is paused or retired"));
        }
        let out = new_lease(&mut tx, human.id, seat, request, None).await?;
        tx.commit().await?;
        Ok(out)
    }

    pub async fn request_task_workspace(
        &self,
        lease: &Lease,
        request: WorkspaceRequest,
    ) -> Result<WorkspaceLeaseView, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let capability = match request.purpose {
            WorkspacePurpose::Browser => "workspace.browser",
            WorkspacePurpose::Code => "workspace.code",
            WorkspacePurpose::Desktop => "workspace.desktop",
            _ => return Err(Error::Denied),
        };
        if ctx.mode == "replay"
            || (ctx.mode == "shadow" && matches!(request.purpose, WorkspacePurpose::Desktop))
            || !ctx.role.capabilities.iter().any(|c| c == capability)
        {
            return Err(Error::Denied);
        }
        let granted: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM workspace_task_grants
            WHERE seat_id=$1 AND host=$2 AND purpose=$3)",
        )
        .bind(lease.seat_id)
        .bind(&request.host)
        .bind(request.purpose.as_str())
        .fetch_one(&mut *tx)
        .await?;
        if !granted {
            return Err(Error::Denied);
        }
        let out = new_lease(&mut tx, ctx.agent, lease.seat_id, request, Some(lease)).await?;
        tx.commit().await?;
        Ok(out)
    }

    pub async fn release_workspace(
        &self,
        human: &Human,
        seat: Uuid,
        lease: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        manage(&mut tx, human, seat).await?;
        sqlx::query("SELECT seat_id FROM workspaces WHERE seat_id=$1 FOR UPDATE")
            .bind(seat)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let result=sqlx::query("UPDATE workspace_leases SET closed_at=coalesce(closed_at,least(expires_at,clock_timestamp())) WHERE id=$1 AND seat_id=$2")
            .bind(lease).bind(seat).execute(&mut *tx).await?;
        if result.rows_affected() != 1 {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn retire_workspace(
        &self,
        human: &Human,
        seat: Uuid,
        archive_days: i32,
    ) -> Result<(), Error> {
        self.retire_reviewed(human, seat, archive_days, None).await
    }

    pub async fn retire_reviewed(
        &self,
        human: &Human,
        seat: Uuid,
        archive_days: i32,
        review: Option<RetirementReview>,
    ) -> Result<(), Error> {
        if !(1..=730).contains(&archive_days) {
            return Err(Error::Invalid("workspace archive window"));
        }
        let mut tx = self.pool.begin().await?;
        let (principal, enabled) = retirement_target(&mut tx, human, seat, review).await?;
        if !enabled {
            return Err(Error::Conflict("seat is already retired"));
        }
        let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM attempts WHERE seat_id=$1 AND outcome IN ('dispatching','uncertain'))
            OR EXISTS(SELECT 1 FROM workspace_code_jobs WHERE seat_id=$1 AND state IN ('running','uncertain'))")
            .bind(seat).fetch_one(&mut *tx).await?;
        if active {
            return Err(Error::Conflict(
                "reconcile the seat's pending effects before retirement",
            ));
        }
        let updated = sqlx::query(
            "UPDATE workspaces SET archive_id=gen_random_uuid(),retired_until=clock_timestamp()+make_interval(days=>$2)
            WHERE seat_id=$1 AND retired_until IS NULL",
        )
        .bind(seat)
        .bind(archive_days)
        .execute(&mut *tx)
        .await?;
        // Only use the seat's recovery window when it has no workspace. A
        // bound workspace must always reconcile its own shutdown and archive.
        let paused = sqlx::query(
            "UPDATE seats SET paused=true,unbound_archive_until=
                CASE WHEN $2 THEN clock_timestamp()+make_interval(days=>$3) END
             WHERE id=$1 AND (NOT $2 OR NOT EXISTS(SELECT FROM workspaces WHERE seat_id=$1))",
        )
        .bind(seat)
        .bind(updated.rows_affected() == 0)
        .bind(archive_days)
        .execute(&mut *tx)
        .await?;
        if paused.rows_affected() != 1 {
            return Err(Error::Conflict("workspace is already archived"));
        }
        crate::study::interrupt(&mut tx, seat).await?;
        sqlx::query("UPDATE leases SET expires_at=clock_timestamp() WHERE seat_id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
            .bind(principal)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE workspace_leases SET closed_at=coalesce(closed_at,clock_timestamp()) WHERE seat_id=$1")
            .bind(seat).execute(&mut *tx).await?;
        let withdrawn = withdraw_workspace_access(&mut tx, seat).await?;
        log(
            &mut tx,
            human.id,
            None,
            "workspace.retired",
            json!({"seat_id":seat,"archive_days":archive_days,"withdrawn":withdrawn}),
        )
        .await?;
        commit_retirement(tx, human).await
    }

    pub async fn restore_workspace(&self, human: &Human, seat: Uuid) -> Result<(), Error> {
        self.restore_reviewed(human, seat, None).await
    }

    pub async fn restore_reviewed(
        &self,
        human: &Human,
        seat: Uuid,
        review: Option<RetirementReview>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (principal, enabled) = retirement_target(&mut tx, human, seat, review).await?;
        if enabled {
            return Err(Error::Conflict("seat is not retired"));
        }
        let restored = sqlx::query(
            "UPDATE workspaces SET retired_until=NULL,archive_id=NULL
            WHERE seat_id=$1 AND state='off' AND retired_until>clock_timestamp()",
        )
        .bind(seat)
        .execute(&mut *tx)
        .await?;
        let paused = sqlx::query(
            "UPDATE seats SET paused=true,unbound_archive_until=NULL
             WHERE id=$1 AND ($2 OR (unbound_archive_until>clock_timestamp()
                AND NOT EXISTS(SELECT FROM workspaces WHERE seat_id=$1)))",
        )
        .bind(seat)
        .bind(restored.rows_affected() == 1)
        .execute(&mut *tx)
        .await?;
        if paused.rows_affected() != 1 {
            return Err(Error::Conflict("archive is expired or shutdown is pending"));
        }
        let withdrawn = withdraw_workspace_access(&mut tx, seat).await?;
        sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
            .bind(principal)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            None,
            "workspace.restored_paused",
            json!({"seat_id":seat,"withdrawn":withdrawn}),
        )
        .await?;
        commit_retirement(tx, human).await
    }
}

// The provider might already have switched the machine on. Retain its
// capacity until shutdown is observed, but fence every old boot receipt.
async fn withdraw_start(
    tx: &mut Tx<'_>,
    seat: Uuid,
    generation: i64,
    reason: &'static str,
) -> Result<i64, Error> {
    let (worker, next, reason): (Uuid, i64, String) = sqlx::query_as(
        "UPDATE workspaces w SET generation=w.generation+1,state='stopping',
            retry_after=NULL,idle_since=NULL,
            last_error=CASE WHEN w.retired_until IS NOT NULL THEN 'seat_retired' ELSE $3 END
         FROM seats s WHERE s.id=w.seat_id AND w.seat_id=$1 AND w.generation=$2 AND w.state='starting'
         RETURNING s.principal_id,w.generation,w.last_error",
    )
    .bind(seat)
    .bind(generation)
    .bind(reason)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict("workspace transition is not current"))?;
    log(
        tx,
        worker,
        None,
        "workspace.start_withdrawn",
        json!({"seat_id":seat,"generation":generation,"reason":reason}),
    )
    .await?;
    Ok(next)
}

impl WorkspaceController {
    /// The hypervisor is queried outside a transaction. A shutdown report
    /// only applies to this host and the generation that was observed.
    pub async fn running_linux_guests(&mut self) -> Result<Vec<(Uuid, i64)>, Error> {
        if self.provider != WorkspaceProvider::Libvirt {
            return Err(Error::Denied);
        }
        Ok(sqlx::query_as(
            "SELECT seat_id,generation FROM workspaces WHERE host=$1 AND state='running'",
        )
        .bind(&self.host)
        .fetch_all(&mut *self.connection)
        .await?)
    }

    pub async fn record_linux_shutdown(
        &mut self,
        seat: Uuid,
        generation: i64,
    ) -> Result<(), Error> {
        use sqlx::Acquire;
        if self.provider != WorkspaceProvider::Libvirt {
            return Err(Error::Denied);
        }
        let mut tx = self.connection.begin().await?;
        let actor: Option<Uuid> = sqlx::query_scalar(
            "UPDATE workspaces w SET state='off',generation=w.generation+1,
                 idle_since=NULL,retry_after=NULL,last_error='guest_power_lost'
             FROM seats s WHERE s.id=w.seat_id AND w.host=$1 AND w.seat_id=$2
                AND w.generation=$3 AND w.state='running' RETURNING s.principal_id",
        )
        .bind(&self.host)
        .bind(seat)
        .bind(generation)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(actor) = actor else {
            tx.rollback().await?;
            return Ok(());
        };
        // An interrupted command may already have changed the durable disk.
        // Its own reservation must not trigger a restart or a second dispatch.
        sqlx::query(
            "WITH interrupted AS (
                UPDATE workspace_code_jobs SET state='uncertain'
                WHERE seat_id=$1 AND state='running' AND generation=$2 RETURNING lease_id
             )
             UPDATE workspace_leases SET closed_at=least(expires_at,clock_timestamp())
             WHERE seat_id=$1 AND closed_at IS NULL AND id IN (SELECT lease_id FROM interrupted)",
        )
        .bind(seat)
        .bind(generation)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            actor,
            None,
            "workspace.power_lost",
            json!({"seat_id":seat,"generation":generation}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn next(&mut self) -> Result<Option<WorkspaceTransition>, Error> {
        use sqlx::Acquire;
        let mut tx = self.connection.begin().await?;
        let (capacity, warm): (i32, i32) = sqlx::query_as(
            "SELECT capacity,warm_seconds FROM workspace_hosts WHERE name=$1 FOR NO KEY UPDATE",
        )
        .bind(&self.host)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("SELECT seat_id FROM workspaces WHERE host=$1 ORDER BY seat_id FOR UPDATE")
            .bind(&self.host)
            .execute(&mut *tx)
            .await?;
        let desktop_denied = if matches!(
            self.provider,
            WorkspaceProvider::WindowsAttached | WorkspaceProvider::WindowsProvisioned
        ) {
            windows::fence_leases(&mut tx, &self.host).await?
        } else {
            false
        };
        // An expired host check also ends the warm window. A stop remains
        // possible even while the verifier or the provider is unavailable.
        let blocked = host_proof::blocked(&mut tx, &self.host).await?;
        // Close expired or fenced reservations before choosing idle capacity.
        sqlx::query(
            "UPDATE workspace_leases l SET closed_at=least(expires_at,clock_timestamp())
            FROM workspaces w WHERE l.seat_id=w.seat_id AND w.host=$1 AND l.closed_at IS NULL
            AND ($2 OR NOT EXISTS(SELECT 1 FROM current_workspace_leases current WHERE current.id=l.id))",
        )
        .bind(&self.host)
        .bind(blocked)
        .execute(&mut *tx)
        .await?;
        let mut rows: Vec<RuntimeRow>=sqlx::query_as(
            "SELECT w.seat_id,w.state,w.generation,(w.retired_until IS NOT NULL OR $2 OR EXISTS(
                 SELECT 1 FROM windows_bindings b JOIN seats s ON s.id=b.seat_id WHERE b.seat_id=w.seat_id AND (NOT b.enabled OR s.paused))) AS retired,
                EXISTS(SELECT 1 FROM current_workspace_leases l WHERE l.seat_id=w.seat_id) AS wanted,
                w.idle_since, w.retry_after IS NULL OR w.retry_after<=clock_timestamp() AS can_retry
             FROM workspaces w WHERE w.host=$1 ORDER BY w.idle_since NULLS LAST,w.seat_id")
            .bind(&self.host).bind(desktop_denied || blocked).fetch_all(&mut *tx).await?;
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        let used = rows.iter().filter(|r| r.state != "off").count() as i32;
        let mut action = None;
        for row in &mut rows {
            if action.is_none() {
                match row.state.as_str() {
                    "starting" if row.retired || !row.wanted => {
                        // A retry delay for a failed start does not delay an abort.
                        let next =
                            withdraw_start(&mut tx, row.seat_id, row.generation, "wake_withdrawn")
                                .await?;
                        action = Some((row.seat_id, next, VmAction::Stop, false));
                    }
                    "starting" if row.can_retry => {
                        action = Some((row.seat_id, row.generation, VmAction::Start, false));
                    }
                    "stopping" if row.can_retry => {
                        action = Some((row.seat_id, row.generation, VmAction::Stop, false));
                    }
                    _ => {}
                }
            }
            if row.state == "running" && !row.wanted && row.idle_since.is_none() {
                // A replacement controller can first observe idleness after
                // the entire warm window. Use the deadline on this same poll.
                row.idle_since = sqlx::query_scalar(
                    "UPDATE workspaces SET idle_since=COALESCE(
                        (SELECT max(least(closed_at,expires_at)) FROM workspace_leases
                         WHERE seat_id=$1 AND closed_at IS NOT NULL),$2)
                     WHERE seat_id=$1 RETURNING idle_since",
                )
                .bind(row.seat_id)
                .bind(now)
                .fetch_one(&mut *tx)
                .await?;
            }
        }
        if action.is_none() {
            let waiting = rows
                .iter()
                .find(|r| r.state == "off" && !r.retired && r.wanted && r.can_retry);
            if let Some(row) = waiting.filter(|_| used < capacity) {
                action = Some((row.seat_id, row.generation, VmAction::Start, true));
            } else if let Some(row) = rows.iter().find(|r| {
                r.state == "running"
                    && !r.wanted
                    && (r.retired
                        || (waiting.is_some() && used >= capacity)
                        || r.idle_since.is_some_and(|at| {
                            at + chrono::Duration::seconds(i64::from(warm)) <= now
                        }))
            }) {
                action = Some((row.seat_id, row.generation, VmAction::Stop, true));
            }
        }
        let mut transition = None;
        if let Some((seat, mut generation, action, change)) = action {
            if change {
                generation=sqlx::query_scalar("UPDATE workspaces SET generation=generation+1,state=$2,retry_after=NULL,last_error=NULL
                    WHERE seat_id=$1 RETURNING generation").bind(seat)
                    .bind(match action {VmAction::Start=>"starting",VmAction::Stop=>"stopping"})
                    .fetch_one(&mut *tx).await?;
            }
            let (windows_target, simulation_disk) = sqlx::query_as(
                "SELECT b.target,w.simulation_disk FROM workspaces w
                 LEFT JOIN windows_bindings b ON b.seat_id=w.seat_id AND b.host=w.host
                 WHERE w.seat_id=$1 AND w.host=$2",
            )
            .bind(seat)
            .bind(&self.host)
            .fetch_one(&mut *tx)
            .await?;
            transition = Some(WorkspaceTransition {
                seat_id: seat,
                generation,
                action,
                windows_target,
                simulation_disk,
            });
        }
        tx.commit().await?;
        Ok(transition)
    }

    pub async fn finish(
        &mut self,
        transition: &WorkspaceTransition,
        success: bool,
    ) -> Result<(), Error> {
        use sqlx::Acquire;
        let mut tx = self.connection.begin().await?;
        if transition.action == VmAction::Start {
            // Take the same lock as release, lease creation and retirement.
            // Read demand in a new statement *after* any lock wait.
            let (retired, fenced): (bool, bool) = sqlx::query_as(
                "SELECT retired_until IS NOT NULL,state='stopping' FROM workspaces
                 WHERE host=$1 AND seat_id=$2 AND ((generation=$3 AND state='starting')
                    OR (generation=$3+1 AND state='stopping' AND last_error IN ('host_check_required','wake_replaced')))
                 FOR UPDATE",
            )
            .bind(&self.host)
            .bind(transition.seat_id)
            .bind(transition.generation)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("workspace transition is not current"))?;
            if fenced {
                // Another transaction already withdrew this exact boot. Allow
                // the controller loop to continue with the required stop.
                tx.rollback().await?;
                return Ok(());
            }
            let wanted: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM current_workspace_leases WHERE seat_id=$1)",
            )
            .bind(transition.seat_id)
            .fetch_one(&mut *tx)
            .await?;
            if retired || !wanted || host_proof::blocked(&mut tx, &self.host).await? {
                withdraw_start(
                    &mut tx,
                    transition.seat_id,
                    transition.generation,
                    "wake_withdrawn",
                )
                .await?;
                tx.commit().await?;
                return Ok(());
            }
        }
        let (prior, next) = match transition.action {
            VmAction::Start => ("starting", "running"),
            VmAction::Stop => ("stopping", "off"),
        };
        let reply = sqlx::query(
            "UPDATE workspaces SET state=CASE WHEN $5 THEN $4 ELSE state END,
            idle_since=CASE WHEN $5 THEN NULL ELSE idle_since END,
            last_error=CASE WHEN $5 THEN NULL ELSE 'provider_transition_pending' END,
            retry_after=CASE WHEN $5 THEN NULL ELSE clock_timestamp()+interval '5 seconds' END
            WHERE host=$1 AND seat_id=$2 AND generation=$3 AND state=$6",
        )
        .bind(&self.host)
        .bind(transition.seat_id)
        .bind(transition.generation)
        .bind(next)
        .bind(success)
        .bind(prior)
        .execute(&mut *tx)
        .await?;
        if reply.rows_affected() != 1 {
            return Err(Error::Conflict("workspace transition is not current"));
        }
        tx.commit().await?;
        Ok(())
    }
}
