//! Read a lost response without creating, reconnecting or revealing a source.
use super::*;
use sha2::{Digest, Sha256};

impl Store {
    pub async fn source_registration(
        &self,
        human: &Human,
        request: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let mut tx = self.pool.begin().await?;
        let previous = lookup(&mut tx, human, request).await?;
        tx.commit().await?;
        Ok(previous)
    }
}

pub(super) async fn lookup(
    tx: &mut Tx<'_>,
    human: &Human,
    request: Uuid,
) -> Result<Option<Uuid>, Error> {
    // A check may arrive while the original POST is committing. Read the
    // receipt and the operator's current permissions after that wait.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut **tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("source-registration:{}:{request}", human.id))
        .execute(&mut **tx)
        .await?;
    if current_human(tx, human).await? != "admin" {
        return Err(Error::Denied);
    }
    let prior: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT connection_id FROM source_registration_receipts
         WHERE actor_id=$1 AND request_id=$2",
    )
    .bind(human.id)
    .bind(request)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(connection) = prior else {
        return Ok(None);
    };
    let active = sqlx::query_scalar(
        "SELECT c.id FROM connections c JOIN knowledge_sources s ON s.connection_id=c.id
         WHERE c.id=$1 AND c.enabled AND s.owner_id=$2 FOR SHARE OF c,s",
    )
    .bind(connection)
    .bind(human.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict(
        "The registered source is no longer available.",
    ))?;
    Ok(Some(active))
}

pub(super) async fn check(
    tx: &mut Tx<'_>,
    id: Uuid,
    spec: &NewSource,
    credential: Option<&String>,
    key: Option<&Keyring>,
) -> Result<(), Error> {
    let changed = || Error::Conflict("The source registration details changed.");
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT s.index_secret FROM knowledge_sources s JOIN connections c ON s.connection_id=c.id
         WHERE c.id=$1 AND c.provider=$2 AND c.endpoint=$3 AND c.label=$4",
    )
    .bind(id)
    .bind(&spec.provider)
    .bind(&spec.endpoint)
    .bind(&spec.label)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(changed)?;
    match (sealed, credential) {
        (None, None) => Ok(()),
        (Some(bytes), Some(value)) => {
            let saved = key
                .ok_or_else(changed)?
                .open_extension("knowledge.index", id, &bytes)?;
            if Sha256::digest(saved.as_bytes()) == Sha256::digest(value.as_bytes()) {
                Ok(())
            } else {
                Err(changed())
            }
        }
        _ => Err(changed()),
    }
}
