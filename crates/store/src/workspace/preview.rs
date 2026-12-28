use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use openemployee_domain::{sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use url::Url;
use uuid::Uuid;

use super::{WorkspacePurpose, WorkspaceRequest, host_proof, new_lease};
use crate::{
    Error, Human, Store,
    admin::checked_endpoint,
    jobs::text_ok,
    live::controls,
    work::{current_human, log},
};

#[cfg(test)]
mod tests;

mod budget;
mod desk;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewService {
    pub seat: Uuid,
    pub host: String,
    pub label: String,
    pub endpoint: String,
    pub preview_origin: String,
    pub console_origin: String,
    pub max_seconds: i32,
    pub daily_viewer_seconds: Option<i32>,
    pub viewers: BTreeSet<Uuid>,
}

#[derive(Serialize)]
pub struct PreviewLaunch {
    pub url: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(FromRow, PartialEq, Eq)]
pub struct PreviewAccess {
    pub endpoint: String,
    pub workspace_state: String,
    pub service_id: Uuid,
    pub viewer: Uuid,
    pub label: String,
    pub origin: String,
    host: String,
    generation: i64,
    visit: Uuid,
}

fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn digest(value: &str) -> Result<String, Error> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::NotFound);
    }
    Ok(sha256(value.as_bytes()))
}

fn host(url: &Url) -> Result<String, Error> {
    if url.path() != "/" {
        return Err(Error::Invalid("preview origin URL"));
    }
    let name = url
        .host_str()
        .ok_or(Error::Invalid("preview origin host"))?;
    Ok(url
        .port()
        .map_or_else(|| name.to_owned(), |port| format!("{name}:{port}")))
}

impl Store {
    pub async fn add_preview_service(
        &self,
        human: &Human,
        config: PreviewService,
    ) -> Result<Uuid, Error> {
        if config.viewers.is_empty()
            || config.viewers.len() > 256
            || !(30..=3600).contains(&config.max_seconds)
            || config
                .daily_viewer_seconds
                .is_some_and(|n| !(0..=budget::MAX_SECONDS).contains(&n))
            || !valid_id(&config.host)
            || !text_ok(&config.label, 160)
        {
            return Err(Error::Invalid("registered preview service"));
        }
        let endpoint = checked_endpoint(&config.endpoint)?;
        let preview = checked_endpoint(&config.preview_origin)?;
        let console = checked_endpoint(&config.console_origin)?;
        if preview.host_str() == console.host_str() || preview.host_str() == endpoint.host_str() {
            return Err(Error::Invalid(
                "use a dedicated browser hostname for previews",
            ));
        }
        let authority = host(&preview)?;
        host(&console)?;
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        // Serialize registration with retirement, including seats without a computer.
        let (_, _, enabled) = super::manage(&mut tx, human, config.seat).await?;
        if !enabled {
            return Err(Error::Conflict(
                "cannot register a preview for a retired employee",
            ));
        }
        let id = Uuid::new_v4();
        let created = sqlx::query("INSERT INTO preview_services(id,seat_id,host,label,endpoint,origin,authority,max_seconds,daily_viewer_seconds)
             SELECT $1,$2,h.name,$4,$5,$6,$7,$8,$9 FROM workspace_hosts h
             WHERE h.name=$3 AND h.provider IN ('simulated','libvirt') AND NOT EXISTS (
               SELECT FROM workspaces w WHERE w.seat_id=$2 AND w.host<>h.name)
             ON CONFLICT DO NOTHING")
            .bind(id).bind(config.seat).bind(config.host).bind(config.label).bind(endpoint.as_str())
            .bind(preview.as_str().trim_end_matches('/')).bind(authority).bind(config.max_seconds)
            .bind(config.daily_viewer_seconds)
            .execute(&mut *tx).await?;
        if created.rows_affected() != 1 {
            return Err(Error::Conflict(
                "Check the workspace host and use a new preview hostname.",
            ));
        }
        for user in config.viewers {
            let matching=sqlx::query("INSERT INTO preview_viewers(service_id,actor_id)
                SELECT $1,id FROM principals WHERE id=$2 AND enabled AND kind IN ('admin','employee')")
                .bind(id).bind(user).execute(&mut *tx).await?;
            if matching.rows_affected() != 1 {
                return Err(Error::Invalid("preview viewer is not an active person"));
            }
        }
        log(
            &mut tx,
            human.id,
            None,
            "preview.service_registered",
            json!({"service_id":id,"seat_id":config.seat,"daily_viewer_seconds":config.daily_viewer_seconds}),
        )
        .await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(id)
    }

    pub async fn launch_preview(
        &self,
        human: &Human,
        service: Uuid,
        console_authority: &str,
    ) -> Result<PreviewLaunch, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let config: Option<(Uuid, String, String, String, i32)> = sqlx::query_as(
            "SELECT p.seat_id,p.host,p.origin,p.authority,p.max_seconds
            FROM preview_services p JOIN preview_viewers v ON v.service_id=p.id
            JOIN seats s ON s.id=p.seat_id JOIN principals worker ON worker.id=s.principal_id
            WHERE p.id=$1 AND p.enabled AND v.actor_id=$2 AND worker.enabled
            AND NOT s.paused AND NOT s.release_pending
            FOR UPDATE OF s FOR SHARE OF p,v,worker",
        )
        .bind(service)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((seat, host, origin, authority, seconds)) = config else {
            return Err(Error::NotFound);
        };
        if authority.eq_ignore_ascii_case(console_authority)
            || !controls(&mut tx).await?.allows_effect("workspace.preview")
        {
            return Err(Error::Denied);
        }
        // Rotating a still-current visit in this transaction is continuous
        // demand. Check it before closing the previous entry or cookie.
        let lease = new_lease(
            &mut tx,
            human.id,
            seat,
            WorkspaceRequest {
                host,
                purpose: WorkspacePurpose::Viewer,
                seconds,
            },
            None,
        )
        .await?;
        budget::reserve(&mut tx, service, lease.id).await?;
        sqlx::query("WITH ended AS (
            UPDATE preview_sessions SET revoked_at=clock_timestamp(),entry_hash=NULL,cookie_hash=NULL
            WHERE service_id=$1 AND actor_id=$2 AND revoked_at IS NULL
            RETURNING lease_id
        ) UPDATE workspace_leases SET closed_at=least(expires_at,clock_timestamp())
            WHERE id IN (SELECT lease_id FROM ended) AND closed_at IS NULL")
            .bind(service).bind(human.id).execute(&mut *tx).await?;
        let secret = token();
        sqlx::query("INSERT INTO preview_sessions(id,service_id,actor_id,lease_id,entry_hash) VALUES($1,$2,$3,$4,$5)")
            .bind(Uuid::new_v4()).bind(service).bind(human.id).bind(lease.id).bind(digest(&secret)?)
            .execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "preview.requested",
            json!({"service_id":service,"lease_id":lease.id}),
        )
        .await?;
        tx.commit().await?;
        Ok(PreviewLaunch {
            url: format!("{origin}/_openemployee/access/{secret}"),
            expires_at: lease.expires_at,
        })
    }

    pub async fn activate_preview(&self, authority: &str, entry: &str) -> Result<String, Error> {
        let entry = digest(entry)?;
        let secret = token();
        let mut tx = self.pool.begin().await?;
        let policy = controls(&mut tx).await?;
        if !policy.allows_effect("workspace.preview") {
            return Err(Error::NotFound);
        }
        let host: String = sqlx::query_scalar(
            "UPDATE preview_sessions p SET entry_hash=NULL,cookie_hash=$3
            FROM current_preview_sessions v, preview_services d
            WHERE v.id=p.id AND p.entry_hash=$1 AND v.authority=$2 AND p.revoked_at IS NULL
              AND d.id=p.service_id RETURNING d.host",
        )
        .bind(entry)
        .bind(authority)
        .bind(digest(&secret)?)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if policy.workspace_proof.is_some() && host_proof::blocked(&mut tx, &host).await? {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(secret)
    }

    pub async fn preview_access(
        &self,
        authority: &str,
        cookie: &str,
    ) -> Result<PreviewAccess, Error> {
        let digest = digest(cookie)?;
        let mut tx = self.pool.begin().await?;
        let policy = controls(&mut tx).await?;
        if !policy.allows_effect("workspace.preview") {
            return Err(Error::NotFound);
        }
        let hit: PreviewAccess = sqlx::query_as(
            "SELECT v.endpoint,v.workspace_state,d.host,w.generation,p.id AS visit,
                p.service_id,p.actor_id AS viewer,d.label,d.origin
            FROM preview_sessions p JOIN current_preview_sessions v ON v.id=p.id
            JOIN preview_services d ON d.id=p.service_id
            JOIN workspaces w ON w.seat_id=d.seat_id
            WHERE v.authority=$1 AND p.cookie_hash=$2",
        )
        .bind(authority)
        .bind(digest)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        // The controller may have disconnected before its last report expired.
        if policy.workspace_proof.is_some() && host_proof::blocked(&mut tx, &hit.host).await? {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(hit)
    }

    pub async fn remove_preview_viewer(
        &self,
        human: &Human,
        service: Uuid,
        viewer: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        // Launch holds this viewer row through commit. Its removal trigger
        // also closes any outstanding visits and their viewer leases.
        sqlx::query(
            "DELETE FROM preview_viewers WHERE service_id=$1 AND actor_id=$2 RETURNING actor_id",
        )
        .bind(service)
        .bind(viewer)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        log(
            &mut tx,
            human.id,
            None,
            "preview.viewer_removed",
            json!({"service_id":service,"viewer_id":viewer}),
        )
        .await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn revoke_preview(&self, human: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let changed = sqlx::query("UPDATE preview_services SET enabled=false WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::NotFound);
        }
        log(
            &mut tx,
            human.id,
            None,
            "preview.service_revoked",
            json!({"service_id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
