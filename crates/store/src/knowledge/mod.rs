//! Collection membership is a local ceiling, never a substitute for an upstream ACL.
use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Acquire;
use sqlx::FromRow;
use uuid::Uuid;

pub(crate) mod brief;
pub mod calculation;
pub mod corrections;
pub(crate) mod delegation;
mod directory;
mod editions;
pub use delegation::{Delegate, DelegatedRead, Delegation};
pub mod file;
pub mod graph;
pub mod hybrid;
pub mod media;
pub(crate) mod model;
pub mod notifications;
pub mod ownership;
pub mod precedence;
mod proof;
mod quotation;
pub mod reader_oauth;
pub(crate) mod record_keys;
mod references;
mod revalidate;
pub use revalidate::{CachedRead, ReadCheck};
mod publish;
pub(crate) mod research;
pub use research::{Investigation, ResearchPolicy, ResearchSettings};
pub(crate) mod search;
pub(crate) mod sources;
mod sync;
pub mod worker_sources;
pub use publish::{
    KnowledgeDocument, KnowledgeRecord, KnowledgeUse, Publication, PublisherKey, PublisherView,
};
pub use search::{KnowledgeHit, KnowledgeQuery, SearchFeedback, SearchLog, SearchRating};
pub use sources::{BindSource, NewSource, SelectSource, SourceAccess, SourceView};
pub use sync::{KnowledgeScan, SyncStatus};

#[cfg(test)]
mod tests;

#[derive(FromRow, Serialize)]
pub struct CollectionView {
    pub id: Uuid,
    pub connection_id: Option<Uuid>,
    pub external_id: Option<String>,
    pub label: String,
    pub origin: String,
    pub owned: bool,
    pub can_publish: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub drive_media: bool,
    pub can_delegate: bool,
    pub paused: bool,
    pub refresh_required: bool,
    pub generation: i64,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(FromRow, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionGrant {
    pub principal_id: Uuid,
    pub can_publish: bool,
    pub can_delegate: bool,
    pub expires_at: Option<DateTime<Utc>>,
}

fn valid(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

/// A model must be approved for the originating app as well as the collection.
pub(crate) async fn connection_tags(
    tx: &mut Tx<'_>,
    sources: &[String],
) -> Result<Vec<String>, Error> {
    let ids: Vec<Uuid> = sources
        .iter()
        .filter_map(|s| s.strip_prefix("knowledge.collection."))
        .filter_map(|id| id.parse().ok())
        .collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let connections=sqlx::query_scalar::<_,Uuid>("SELECT DISTINCT connection_id FROM knowledge_collections WHERE id=ANY($1) AND connection_id IS NOT NULL")
        .bind(ids).fetch_all(&mut **tx).await?;
    Ok(connections
        .into_iter()
        .map(|id| format!("connection.{}", id.simple()))
        .collect())
}

// Interactive review cannot be performed by a worker or a publisher key.
async fn session(tx: &mut Tx<'_>, human: &Human) -> Result<(), Error> {
    current_human(tx, human).await?;
    sqlx::query(
        "SELECT 1 FROM sessions WHERE session_id=$1 AND principal_id=$2 AND revoked_at IS NULL
                AND expires_at>clock_timestamp() FOR SHARE",
    )
    .bind(human.session)
    .bind(human.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(())
}

async fn owned(tx: &mut Tx<'_>, human: &Human, id: Uuid) -> Result<(String, i64), Error> {
    current_human(tx, human).await?;
    sqlx::query_as(
        "SELECT origin,generation FROM knowledge_collections
        WHERE id=$1 AND owner_id=$2 AND owner_withdrawn_at IS NULL FOR UPDATE",
    )
    .bind(id)
    .bind(human.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)
}

// Only attribute a refusal to a current caller. Missing and inaccessible
// collections have the same decision, with no target or supplied detail.
async fn membership_refusal<T>(
    mut tx: Tx<'_>,
    actor: &Human,
    event: &'static str,
    error: Error,
) -> Result<T, Error> {
    current_human(&mut tx, actor).await?;
    log(&mut tx, actor.id, None, event, json!({})).await?;
    current_human(&mut tx, actor).await?;
    tx.commit().await?;
    Err(error)
}

async fn membership_owner<'a>(
    mut tx: Tx<'a>,
    actor: &Human,
    id: Uuid,
    denial: &'static str,
) -> Result<(Tx<'a>, String, i64), Error> {
    match owned(&mut tx, actor, id).await {
        Ok((origin, generation)) => Ok((tx, origin, generation)),
        Err(Error::Denied) => membership_refusal(tx, actor, denial, Error::Denied).await,
        Err(error) => Err(error),
    }
}

impl Store {
    pub async fn create_collection(
        &self,
        human: &Human,
        id: Uuid,
        label: &str,
    ) -> Result<Uuid, Error> {
        if id.is_nil() || !valid(label, 160) {
            return Err(Error::Invalid("collection"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let created = sqlx::query(
            "INSERT INTO knowledge_collections(id,label,owner_id,origin)
            VALUES ($1,$2,$3,'published') ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(label)
        .bind(human.id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if created == 0 {
            sqlx::query(
                "SELECT 1 FROM knowledge_collections WHERE id=$1 AND label=$2
                AND owner_id=$3 AND owner_withdrawn_at IS NULL AND origin='published'",
            )
            .bind(id)
            .bind(label)
            .bind(human.id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("collection id already used"))?;
        } else {
            sqlx::query("INSERT INTO knowledge_members(collection_id,principal_id,can_publish,can_delegate,binding)
                VALUES($1,$2,true,true,$3)").bind(id).bind(human.id).bind(Uuid::new_v4()).execute(&mut *tx).await?;
            log(
                &mut tx,
                human.id,
                None,
                "knowledge.created",
                json!({"collection":id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(id)
    }

    pub async fn collections(&self, human: &Human) -> Result<Vec<CollectionView>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let rows=sqlx::query_as("SELECT c.id,c.connection_id,c.external_id,label,origin,
            owner_id=$1 AND owner_withdrawn_at IS NULL AS owned,coalesce(can_publish,false) can_publish,
            coalesce(can_delegate,false) can_delegate,paused,refresh_required,generation,expires_at,
            (c.origin='synchronized' AND EXISTS(SELECT FROM connections k
                 WHERE k.id=c.connection_id AND k.enabled AND k.provider='google.drive')) drive_media
            FROM knowledge_collections c LEFT JOIN knowledge_members m ON c.id=m.collection_id
                AND m.principal_id=$1 AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
            WHERE (owner_id=$1 AND owner_withdrawn_at IS NULL) OR m.binding IS NOT NULL ORDER BY label,c.id")
            .bind(human.id).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn collection_grants(
        &self,
        human: &Human,
        id: Uuid,
    ) -> Result<Vec<CollectionGrant>, Error> {
        let (mut tx, _, _) = membership_owner(
            self.pool.begin().await?,
            human,
            id,
            "knowledge.members_inspection_denied",
        )
        .await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.members_inspected",
            json!({"collection":id}),
        )
        .await?;
        let rows = sqlx::query_as(
            "SELECT principal_id,can_publish,can_delegate,expires_at
            FROM knowledge_members WHERE collection_id=$1 ORDER BY principal_id",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn set_collection_grant(
        &self,
        human: &Human,
        id: Uuid,
        generation: i64,
        principal: Uuid,
        grant: Option<CollectionGrant>,
    ) -> Result<i64, Error> {
        self.change_collection_grant(human, id, generation, principal, grant, None)
            .await
    }

    pub async fn grant_from_directory(
        &self,
        human: &Human,
        id: Uuid,
        generation: i64,
        grant: CollectionGrant,
        selection: &str,
    ) -> Result<i64, Error> {
        self.change_collection_grant(
            human,
            id,
            generation,
            grant.principal_id,
            Some(grant),
            Some(selection),
        )
        .await
    }

    async fn change_collection_grant(
        &self,
        human: &Human,
        id: Uuid,
        generation: i64,
        principal: Uuid,
        grant: Option<CollectionGrant>,
        selection: Option<&str>,
    ) -> Result<i64, Error> {
        let denial = if grant.is_some() {
            "knowledge.access_grant_denied"
        } else {
            "knowledge.access_revoke_denied"
        };
        let (mut tx, origin, current) =
            membership_owner(self.pool.begin().await?, human, id, denial).await?;
        if generation != current {
            let event = if grant.is_some() {
                "knowledge.access_grant_stale"
            } else {
                "knowledge.access_revoke_stale"
            };
            return membership_refusal(
                tx,
                human,
                event,
                Error::Conflict("collection access changed"),
            )
            .await;
        }
        if origin == "published" && principal == human.id {
            return membership_refusal(tx, human, denial, Error::Invalid("owner grant")).await;
        }
        let expiry = grant.as_ref().and_then(|g| g.expires_at);
        if let Some(g) = &grant {
            if g.principal_id != principal || (g.can_publish && origin != "published") {
                return Err(Error::Invalid("collection grant"));
            }
            if expiry.is_some_and(|t| t <= Utc::now()) {
                return membership_refusal(
                    tx,
                    human,
                    "knowledge.access_grant_expired",
                    Error::Invalid("collection grant"),
                )
                .await;
            }
            let Some(kind) = sqlx::query_scalar::<_, String>(
                "SELECT kind FROM principals WHERE id=$1 AND enabled FOR SHARE",
            )
            .bind(principal)
            .fetch_optional(&mut *tx)
            .await?
            else {
                return membership_refusal(tx, human, denial, Error::NotFound).await;
            };
            if kind == "agent" && (g.can_publish || g.can_delegate) {
                return membership_refusal(tx, human, denial, Error::Denied).await;
            }
        }
        // Roll back the success event as well as every permission and sync
        // change if an approval becomes stale while waiting on the journal.
        let mut change = tx.begin().await?;
        let event = if grant.is_some() {
            "knowledge.access_granted"
        } else {
            match sqlx::query_scalar::<_, bool>(
                "DELETE FROM knowledge_members WHERE collection_id=$1 AND principal_id=$2
                 RETURNING expires_at IS NOT NULL AND expires_at<=clock_timestamp()",
            )
            .bind(id)
            .bind(principal)
            .fetch_optional(&mut *change)
            .await?
            {
                Some(false) => "knowledge.access_revoked",
                Some(true) => "knowledge.expired_access_removed",
                None => "knowledge.access_already_absent",
            }
        };
        log(
            &mut change,
            human.id,
            None,
            event,
            json!({"collection":id,"principal":principal}),
        )
        .await?;
        if let Some(g) = grant {
            if let Some(selection) = selection {
                match directory::verify(&mut change, human, id, generation, principal, selection)
                    .await
                {
                    Ok(()) => {}
                    Err(error @ Error::Conflict(_)) => {
                        change.rollback().await?;
                        return membership_refusal(
                            tx,
                            human,
                            "knowledge.access_grant_stale",
                            error,
                        )
                        .await;
                    }
                    Err(error) => return Err(error),
                }
            }
            sqlx::query("INSERT INTO knowledge_members(collection_id,principal_id,can_publish,can_delegate,expires_at,binding)
                VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(collection_id,principal_id) DO UPDATE SET
                    can_publish=$3,can_delegate=$4,expires_at=$5,binding=$6")
                .bind(id).bind(principal).bind(g.can_publish).bind(g.can_delegate).bind(g.expires_at)
                .bind(Uuid::new_v4()).execute(&mut *change).await?;
        }
        sqlx::query(
            "DELETE FROM knowledge_object_rights r USING knowledge_objects o
            WHERE r.object_id=o.id AND o.collection_id=$1 AND r.principal_id=$2",
        )
        .bind(id)
        .bind(principal)
        .execute(&mut *change)
        .await?;
        sqlx::query("UPDATE knowledge_collections SET generation=generation+1 WHERE id=$1")
            .bind(id)
            .execute(&mut *change)
            .await?;
        if origin == "synchronized" {
            // The old generation can no longer commit its pending page.
            // Release just that lease; keep the indexer's durable cursor,
            // any outstanding notice and the provider's retry deadline.
            sqlx::query(
                "UPDATE knowledge_sync SET lease_id=NULL,lease_until=NULL
                 WHERE collection_id=$1 AND lease_id IS NOT NULL",
            )
            .bind(id)
            .execute(&mut *change)
            .await?;
        }
        current_human(&mut change, human).await?;
        if let Some(until) = expiry
            && !sqlx::query_scalar::<_, bool>("SELECT $1::timestamptz>clock_timestamp()")
                .bind(until)
                .fetch_one(&mut *change)
                .await?
        {
            change.rollback().await?;
            return membership_refusal(
                tx,
                human,
                "knowledge.access_grant_expired",
                Error::Invalid("collection grant"),
            )
            .await;
        }
        change.commit().await?;
        tx.commit().await?;
        Ok(current + 1)
    }
}
