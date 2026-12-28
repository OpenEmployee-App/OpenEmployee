use super::{WorkspacePurpose, WorkspaceRequest};
use crate::{
    Error, Human, Store,
    live::controls,
    work::{Tx, current_human, log},
};
use openemployee_domain::valid_id;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowsBinding {
    pub host: String,
    pub target: String,
    pub enabled: bool,
}

async fn allowed(tx: &mut Tx<'_>) -> Result<bool, Error> {
    let rules = controls(tx).await?;
    Ok(rules.allows_effect("workspace.desktop")
        && !rules.require_review.contains("workspace.desktop"))
}

pub(super) async fn fence_leases(tx: &mut Tx<'_>, host: &str) -> Result<bool, Error> {
    let denied = !allowed(tx).await?;
    sqlx::query("UPDATE workspace_leases l SET closed_at=clock_timestamp()
        FROM windows_bindings b JOIN seats s ON s.id=b.seat_id JOIN principals a ON a.id=s.principal_id
        WHERE b.host=$1 AND l.seat_id=b.seat_id AND l.closed_at IS NULL
        AND ($2 OR NOT b.enabled OR s.paused OR NOT a.enabled OR NOT EXISTS(
            SELECT 1 FROM principals p WHERE p.id=l.actor_id AND p.enabled AND (p.kind='admin' OR
            (p.id=s.principal_id AND (l.task_id IS NOT NULL OR EXISTS(SELECT 1 FROM excel_jobs j
             JOIN tasks t ON t.id=j.task_id JOIN excel_comparisons c ON c.id=j.comparison_id
             WHERE j.lease_id=l.id AND j.state IN ('queued','running') AND c.enabled AND j.policy_revision=s.policy_revision
             AND t.seat_id=s.id AND t.revision=j.task_revision AND t.state='waiting'))) OR EXISTS(SELECT 1 FROM memberships m
            WHERE m.team_id=s.team_id AND m.principal_id=p.id AND m.role='owner'))))")
        .bind(host).bind(denied).execute(&mut **tx).await?;
    Ok(denied)
}

pub(super) async fn check_lease(
    tx: &mut Tx<'_>,
    seat: Uuid,
    request: &WorkspaceRequest,
) -> Result<(), Error> {
    let provider: String = sqlx::query_scalar("SELECT provider FROM workspace_hosts WHERE name=$1")
        .bind(&request.host)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
    if provider.starts_with("windows_") {
        if !matches!(request.purpose, WorkspacePurpose::Desktop) || !allowed(tx).await? {
            return Err(Error::Denied);
        }
        sqlx::query("SELECT seat_id FROM windows_bindings WHERE seat_id=$1 AND host=$2 AND enabled FOR SHARE")
            .bind(seat).bind(&request.host).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    }
    Ok(())
}

impl Store {
    pub async fn bind_windows(
        &self,
        who: &Human,
        seat: Uuid,
        config: WindowsBinding,
    ) -> Result<(), Error> {
        if !valid_id(&config.host) || !valid_id(&config.target) {
            return Err(Error::Invalid("Windows host or target"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        let (_, _, enabled) = super::manage(&mut tx, who, seat).await?;
        if config.enabled && !enabled {
            return Err(Error::Conflict("cannot bind a retired employee"));
        }
        let dedicated:bool=sqlx::query_scalar("SELECT provider='windows_attached' FROM workspace_hosts WHERE name=$1 AND provider IN ('windows_attached','windows_provisioned')")
            .bind(&config.host).fetch_optional(&mut *tx).await?.ok_or(Error::Invalid("Windows workspace host"))?;
        let available: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM workspaces WHERE seat_id=$1 AND host<>$2)",
        )
        .bind(seat)
        .bind(&config.host)
        .fetch_one(&mut *tx)
        .await?;
        if !available {
            return Err(Error::Conflict("seat already has another workspace host"));
        }
        if config.enabled {
            sqlx::query("INSERT INTO workspaces(seat_id,host) VALUES ($1,$2) ON CONFLICT(seat_id) DO NOTHING")
                .bind(seat).bind(&config.host).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO windows_bindings(seat_id,host,target,dedicated,enabled) VALUES ($1,$2,$3,$4,true)
                ON CONFLICT(seat_id) DO UPDATE SET enabled=true WHERE windows_bindings.host=$2 AND windows_bindings.target=$3 RETURNING seat_id")
                .bind(seat).bind(&config.host).bind(&config.target).bind(dedicated).fetch_optional(&mut *tx).await
                .map_err(|error| if error.as_database_error().is_some_and(|db|db.is_unique_violation()) {Error::Conflict("dedicated session is already assigned")} else {Error::Db(error)})?
                .ok_or(Error::Conflict("Windows binding cannot be redirected"))?;
            sqlx::query(
                "INSERT INTO workspace_task_grants VALUES ($1,$2,'desktop') ON CONFLICT DO NOTHING",
            )
            .bind(seat)
            .bind(&config.host)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query("UPDATE windows_bindings SET enabled=false WHERE seat_id=$1 AND host=$2 AND target=$3 RETURNING seat_id")
                .bind(seat).bind(&config.host).bind(&config.target).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
            sqlx::query("DELETE FROM workspace_task_grants WHERE seat_id=$1 AND host=$2 AND purpose='desktop'")
                .bind(seat).bind(&config.host).execute(&mut *tx).await?;
            sqlx::query("UPDATE workspace_leases SET closed_at=clock_timestamp() WHERE seat_id=$1 AND purpose='desktop' AND closed_at IS NULL")
                .bind(seat).execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            who.id,
            None,
            "windows.binding_changed",
            json!({"seat":seat,"host":config.host,"enabled":config.enabled,"attached":dedicated}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
