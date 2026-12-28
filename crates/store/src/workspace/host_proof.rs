//! A managed controller cannot borrow a reviewer's proof or a previous boot.
use super::{DateTime, Error, Tx, Utc};
use sqlx::PgConnection;

pub(super) async fn register(db: &mut PgConnection, host: &str) -> Result<(), Error> {
    let installed: bool = sqlx::query_scalar(
        "SELECT to_regprocedure('oe_register_workspace_controller(text)') IS NOT NULL",
    )
    .fetch_one(&mut *db)
    .await?;
    if installed {
        sqlx::query("SELECT oe_register_workspace_controller($1)")
            .bind(host)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

/// None means unrestricted, an absent or unusable required verifier denies.
pub(super) async fn deadline(tx: &mut Tx<'_>, host: &str) -> Result<Option<DateTime<Utc>>, Error> {
    let Some(policy) = crate::live::controls(tx).await?.workspace_proof else {
        return Ok(None);
    };
    if !policy.hosts.contains_key(host) {
        return Err(Error::Denied);
    }
    let installed: bool = sqlx::query_scalar(
        "SELECT to_regprocedure('oe_workspace_evidence_until(text)') IS NOT NULL",
    )
    .fetch_one(&mut **tx)
    .await?;
    if !installed {
        return Err(Error::Denied);
    }
    let limit: Option<DateTime<Utc>> = sqlx::query_scalar("SELECT oe_workspace_evidence_until($1)")
        .bind(host)
        .fetch_one(&mut **tx)
        .await?;
    limit.map(Some).ok_or(Error::Denied)
}

pub(super) async fn blocked(tx: &mut Tx<'_>, host: &str) -> Result<bool, Error> {
    match deadline(tx, host).await {
        Ok(_) => Ok(false),
        Err(Error::Denied) => Ok(true),
        Err(error) => Err(error),
    }
}
