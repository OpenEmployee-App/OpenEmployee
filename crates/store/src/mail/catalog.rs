use super::{INTAKE, READ, SOURCE, admin};
use crate::{Error, Human, Store};
use openemployee_domain::{Duty, integrations::ModelProfile, presets::Preset};
use serde::Serialize;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(FromRow, Serialize)]
pub struct InboxConnection {
    pub id: Uuid,
    pub label: String,
    pub provider: String,
    pub team: Option<String>,
    pub enabled: bool,
    pub bound: bool,
}

#[derive(FromRow, Serialize)]
pub struct InboxChoice {
    pub id: Uuid,
    pub name: String,
    pub team: String,
    pub mode: String,
    pub paused: bool,
    pub role_digest: String,
    pub duties: Json<Vec<Duty>>,
    #[serde(skip)]
    profile: Json<ModelProfile>,
    pub primary_ready: bool,
}

impl Store {
    pub async fn inbox_connections(
        &self,
        actor: &Human,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<InboxConnection>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let read_op = |preset: Preset| {
            preset
                .operations()
                .into_iter()
                .find(|op| op.capability == READ)
                .map(Json)
                .ok_or(Error::Invalid("missing mail preset"))
        };
        let rows = sqlx::query_as(
            "SELECT c.id,c.label,c.provider,t.label AS team,
                c.enabled AND c.secret IS NOT NULL AS enabled,m.id IS NOT NULL AS bound
             FROM connections c LEFT JOIN teams t ON t.id=c.team_id
             LEFT JOIN mail_sources m ON m.connection_id=c.id
             JOIN operations o ON o.connection_id=c.id AND o.capability=$1
             WHERE ($2::uuid IS NULL OR c.id<$2)
              AND (m.id IS NOT NULL OR (c.enabled AND c.secret IS NOT NULL))
              AND ((c.provider='microsoft.graph' AND o.definition=$3)
                OR (c.provider='google.gmail' AND o.definition=$4))
             ORDER BY c.id DESC LIMIT $5",
        )
        .bind(READ)
        .bind(before)
        .bind(read_op(Preset::MicrosoftGraph)?)
        .bind(read_op(Preset::GoogleGmail)?)
        .bind(i64::from(limit.clamp(1, 50)))
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn inbox_choices(
        &self,
        actor: &Human,
        connection: Uuid,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<InboxChoice>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        if !super::allowed(&mut tx, connection).await? {
            return Err(Error::Conflict(
                "Company rules do not permit automatic mailbox intake.",
            ));
        }
        let mut rows: Vec<InboxChoice> = sqlx::query_as(
            "SELECT s.id,s.name,t.label AS team,s.mode,s.paused,s.role_digest,
                r.pack->'duties' AS duties,mp.profile,mp.enabled AS primary_ready
             FROM seats s JOIN teams t ON t.id=s.team_id
             JOIN principals p ON p.id=s.principal_id
             JOIN model_profiles mp ON mp.id=s.primary_model
             JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
             JOIN connections c ON c.id=$1 AND (c.team_id IS NULL OR c.team_id=s.team_id)
             WHERE p.enabled AND s.mode<>'replay' AND c.enabled AND c.secret IS NOT NULL
               AND c.provider IN ('microsoft.graph','google.gmail')
               AND ($2::uuid IS NULL OR s.id<$2)
               AND r.pack->'capabilities' ?& $3
             ORDER BY s.id DESC LIMIT $4",
        )
        .bind(connection)
        .bind(before)
        .bind(vec![READ, INTAKE])
        .bind(i64::from(limit.clamp(1, 50)))
        .fetch_all(&mut *tx)
        .await?;
        let source = format!("connection.{}", connection.simple());
        let policy = crate::live::controls(&mut tx).await?;
        for choice in &mut rows {
            choice.primary_ready &= ["human.request", SOURCE, &source]
                .iter()
                .all(|name| choice.profile.data.permits(name) && policy.allows_source(name));
        }
        tx.commit().await?;
        Ok(rows)
    }
}
