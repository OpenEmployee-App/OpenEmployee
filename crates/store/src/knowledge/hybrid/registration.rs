use super::*;
use sha2::{Digest, Sha256};

// A generation retains its creator, collection and immutable settings even
// after retirement. Its primary key is the receipt. Keep this namespace
// stable across upgrades and independent of settings so changed retries fail.
pub(super) fn generation(actor: &Human, request: Uuid) -> Result<Uuid, Error> {
    if request.is_nil() {
        return Err(Error::Invalid("index registration request"));
    }
    let digest = Sha256::new()
        .chain_update(b"openemployee:knowledge:index-registration:v1")
        .chain_update(actor.id().as_bytes())
        .chain_update(request.as_bytes())
        .finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    Ok(uuid::Builder::from_custom_bytes(bytes).into_uuid())
}

pub(super) async fn lookup(
    tx: &mut Tx<'_>,
    actor: &Human,
    collection: Uuid,
    id: Uuid,
    retry: Option<&Settings>,
) -> Result<bool, Error> {
    // Wait for a concurrent first delivery, then check current access and
    // read its committed result in a fresh statement snapshot.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut **tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("index-registration:{id}"))
        .execute(&mut **tx)
        .await?;
    if current_human(tx, actor).await? != "admin" {
        return Err(Error::Denied);
    }
    sqlx::query(
        "SELECT c.id FROM knowledge_collections c JOIN knowledge_members m ON m.collection_id=c.id
         WHERE c.id=$1 AND m.principal_id=$2 AND NOT c.paused AND NOT c.refresh_required
         AND c.origin<>'live' AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
         FOR SHARE OF c,m",
    )
    .bind(collection)
    .bind(actor.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let prior: Option<Uuid> = sqlx::query_scalar(
        "SELECT collection_id FROM knowledge_hybrid_indexes WHERE id=$1 AND created_by=$2",
    )
    .bind(id)
    .bind(actor.id())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(source) = prior else {
        return Ok(false);
    };
    let changed = Error::Conflict("The index registration details changed.");
    if source != collection {
        return if retry.is_some() {
            Err(changed)
        } else {
            Ok(false)
        };
    }
    let scope = load(tx, actor.id(), id).await?;
    preflight(tx, &scope, true).await?;
    if retry.is_some_and(|settings| settings != &scope.configuration.0) {
        return Err(changed);
    }
    Ok(true)
}

impl Store {
    pub async fn search_generation_receipt(
        &self,
        actor: &Human,
        collection: Uuid,
        request: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let id = generation(actor, request)?;
        let mut tx = self.postgres().begin().await?;
        let exists = lookup(&mut tx, actor, collection, id, None).await?;
        tx.commit().await?;
        Ok(exists.then_some(id))
    }
}
