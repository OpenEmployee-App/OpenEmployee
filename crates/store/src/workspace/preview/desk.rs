use super::{Error, Human, Store, current_human, log};
use crate::work::Tx;
use serde_json::{Value, json};
use uuid::Uuid;

async fn check(tx: &mut Tx<'_>, admin: &Human, seat: Uuid) -> Result<(), Error> {
    if current_human(tx, admin).await? != "admin" {
        return Err(Error::Denied);
    }
    let (_, _, enabled) = super::super::manage(tx, admin, seat).await?;
    if !enabled {
        return Err(Error::NotFound);
    }
    Ok(())
}

async fn inspected(mut tx: Tx<'_>, admin: &Human, seat: Uuid, view: &str) -> Result<(), Error> {
    log(
        &mut tx,
        admin.id,
        None,
        "preview.settings_inspected",
        json!({"seat_id":seat,"view":view}),
    )
    .await?;
    if current_human(&mut tx, admin).await? != "admin" {
        return Err(Error::Denied);
    }
    tx.commit().await?;
    Ok(())
}

impl Store {
    pub async fn preview_directory(
        &self,
        admin: &Human,
        seat: Uuid,
        after: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        check(&mut tx, admin, seat).await?;
        let hosts: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('name',name,'simulated',provider='simulated')
             FROM workspace_hosts h WHERE provider IN ('libvirt','simulated')
               AND NOT EXISTS(SELECT 1 FROM workspaces w WHERE w.seat_id=$1 AND w.host<>h.name)
             ORDER BY name",
        )
        .bind(seat)
        .fetch_all(&mut *tx)
        .await?;
        let mut services: Vec<Value> = sqlx::query_scalar(include_str!("desk.sql"))
            .bind(seat)
            .bind(after)
            .fetch_all(&mut *tx)
            .await?;
        let next = (services.len() > 10).then(|| services[9]["id"].clone());
        services.truncate(10);
        inspected(tx, admin, seat, "services").await?;
        Ok(json!({"hosts":hosts,"items":services,"next_after":next}))
    }

    pub async fn preview_candidates(
        &self,
        admin: &Human,
        seat: Uuid,
        query: &str,
    ) -> Result<Value, Error> {
        if query.len() > 240 {
            return Err(Error::Invalid("preview viewer search"));
        }
        let mut tx = self.pool.begin().await?;
        check(&mut tx, admin, seat).await?;
        let mut people: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',id,'name',name) FROM principals
             WHERE enabled AND kind IN ('admin','employee')
             AND (strpos(lower(name), lower($1))>0 OR strpos(id::text,lower($1))>0)
             ORDER BY name,id LIMIT 13",
        )
        .bind(query.trim())
        .fetch_all(&mut *tx)
        .await?;
        let more = people.len() > 12;
        people.truncate(12);
        inspected(tx, admin, seat, "viewers").await?;
        Ok(json!({"items":people,"more":more}))
    }
}
