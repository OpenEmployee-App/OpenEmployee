//! SP-initiated SAML profile. The trusted verifier consumes signed XML once;
//! PostgreSQL owns browser correlation, replay fencing and employee sessions.
use crate::licenses::{Licenses, LoginTerm};
use axum::{Router, http::StatusCode};
use chrono::{DateTime, Duration, Utc};
use openemployee_domain::sha256;
use openemployee_store::{Human, Store, checked_endpoint};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool, Postgres, Transaction, types::Json};
use uuid::Uuid;

mod admin;
mod browser;
#[cfg(test)]
pub(crate) mod tests;
mod verifier;
pub use admin::{Cli, command};

const CALLBACK: &str = "/api/v1/enterprise/saml/callback";
const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
fn unauthorized() -> StatusCode {
    StatusCode::UNAUTHORIZED
}
fn db(_: sqlx::Error) -> StatusCode {
    UNAVAILABLE
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    idp_entity_id: String,
    sp_entity_id: String,
    sso_endpoint: String,
    callback: String,
    authn_context: String,
    require_signed_response: bool,
}

fn subject(value: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !value.is_empty()
            && value.len() <= 256
            && value.trim() == value
            && !value.chars().any(char::is_control),
        "invalid persistent NameID"
    );
    Ok(())
}

impl Settings {
    fn validate(&self) -> anyhow::Result<()> {
        for value in [
            &self.idp_entity_id,
            &self.sp_entity_id,
            &self.sso_endpoint,
            &self.callback,
            &self.authn_context,
        ] {
            anyhow::ensure!(
                !value.is_empty()
                    && value.len() <= 512
                    && value.bytes().all(|c| c.is_ascii_graphic())
                    && !value.contains(['<', '>', '"', '\'', '&', '\\']),
                "invalid SAML identifier or endpoint"
            );
        }
        for value in [&self.sso_endpoint, &self.callback] {
            let url = checked_endpoint(value)?;
            anyhow::ensure!(
                url.scheme() == "https" && url.as_str() == value,
                "SAML requires canonical HTTPS endpoints"
            );
        }
        anyhow::ensure!(
            checked_endpoint(&self.callback)?.path() == CALLBACK
                && self.idp_entity_id != self.sp_entity_id,
            "check SAML identities and callback path"
        );
        Ok(())
    }
}

#[derive(FromRow)]
struct Config {
    id: Uuid,
    settings: Json<Settings>,
    certificate: String,
}

#[derive(Clone)]
struct Identity {
    core: Store,
    licenses: Licenses,
    verifier: verifier::Verifier,
}

pub async fn routes(core: Store, licenses: Licenses) -> anyhow::Result<Router> {
    Ok(browser::routes(Identity::open(core, licenses).await?))
}

impl Identity {
    async fn open(core: Store, licenses: Licenses) -> anyhow::Result<Self> {
        let mut tx = core.postgres().begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(include_str!("saml/bindings.sql"))
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(include_str!("saml/schema.sql"))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Self {
            core,
            licenses,
            verifier: verifier::Verifier::default(),
        })
    }

    fn pool(&self) -> &PgPool {
        self.core.postgres()
    }

    async fn config(&self) -> Result<(Config, LoginTerm), StatusCode> {
        let term = LoginTerm::from(&self.licenses.require().await.map_err(crate::api::error)?);
        if !self.verifier.available() {
            return Err(UNAVAILABLE);
        }
        let config: Config = sqlx::query_as(
            "SELECT id,settings,certificate FROM oe_saml_settings
            WHERE singleton AND certificate_expires>clock_timestamp()",
        )
        .fetch_optional(self.pool())
        .await
        .map_err(db)?
        .ok_or(StatusCode::NOT_FOUND)?;
        config.settings.validate().map_err(|_| UNAVAILABLE)?;
        Ok((config, term))
    }

    async fn grant(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        revision: Option<Uuid>,
    ) -> Result<(Uuid, Uuid, i64, DateTime<Utc>), StatusCode> {
        let (license_id, license_revision, cutoff) = self
            .licenses
            .managed_identity_grant(tx)
            .await
            .map_err(crate::api::error)?;
        let current: Uuid = sqlx::query_scalar(
            "SELECT id FROM oe_saml_settings
            WHERE singleton AND certificate_expires>clock_timestamp() FOR SHARE",
        )
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or_else(unauthorized)?;
        if revision.is_some_and(|expected| expected != current) {
            return Err(unauthorized());
        }
        Ok((current, license_id, license_revision, cutoff))
    }

    async fn handoff(
        &self,
        config: &Config,
        proof: verifier::Assertion,
        expected: LoginTerm,
    ) -> Result<String, StatusCode> {
        let mut tx = self.pool().begin().await.map_err(db)?;
        let (current, license_id, revision, cutoff) = self.grant(&mut tx, Some(config.id)).await?;
        if LoginTerm(license_id, revision) != expected {
            return Err(unauthorized());
        }
        let (employee, binding): (Uuid,Uuid) = sqlx::query_as(
            "SELECT p.id,b.id FROM oe_saml_bindings b JOIN principals p ON p.id=b.principal_id
            WHERE b.idp_entity_id=$1 AND b.sp_entity_id=$2 AND b.subject=$3 AND p.enabled AND p.kind='employee'
            AND NOT EXISTS(SELECT 1 FROM local_passkey_accounts a WHERE a.principal_id=p.id) FOR SHARE OF b,p")
            .bind(&config.settings.idp_entity_id).bind(&config.settings.sp_entity_id).bind(&proof.name)
            .fetch_optional(&mut *tx).await.map_err(db)?.ok_or_else(unauthorized)?;
        let now = Utc::now();
        let end = proof.session_end.min(cutoff);
        let expires = proof.expires.min(end).min(now + Duration::seconds(60));
        if expires <= now {
            return Err(unauthorized());
        }
        sqlx::query("DELETE FROM oe_saml_consumed WHERE expires_at<=clock_timestamp()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        // Keep the longest accepted message lifetime, even if a subsequent
        // presentation of the same ID claims a different validity window.
        let keys = [&proof.response, &proof.assertion]
            .map(|id| sha256(format!("{}\n{id}", config.settings.idp_entity_id).as_bytes()));
        let added = sqlx::query(
            "INSERT INTO oe_saml_consumed(digest,expires_at)
            SELECT id,clock_timestamp()+interval '12 minutes' FROM unnest($1::text[]) id ORDER BY id
            ON CONFLICT DO NOTHING",
        )
        .bind(keys.as_slice())
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if added.rows_affected() != 2 {
            return Err(unauthorized());
        }
        sqlx::query("DELETE FROM oe_saml_handoffs WHERE expires_at<=clock_timestamp()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let ticket = browser::random_text();
        sqlx::query("INSERT INTO oe_saml_handoffs(digest,binding_id,config_id,principal_id,expires_at,session_end)
            VALUES ($1,$2,$3,$4,$5,$6)").bind(expected.digest(browser::HANDOFF, &ticket)).bind(binding).bind(current).bind(employee)
            .bind(expires).bind(end).execute(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(ticket)
    }

    async fn complete(&self, ticket: &str) -> Result<String, StatusCode> {
        let mut tx = self.pool().begin().await.map_err(db)?;
        let (current, license_id, license_revision, cutoff) = self.grant(&mut tx, None).await?;
        let (employee, binding, session_end): (Uuid,Uuid,DateTime<Utc>) = sqlx::query_as(
            "WITH employee AS MATERIALIZED (
                SELECT p.id,b.id binding FROM oe_saml_handoffs h JOIN principals p ON p.id=h.principal_id
                JOIN oe_saml_bindings b ON b.id=h.binding_id AND b.principal_id=p.id
                WHERE h.digest=$1 AND h.config_id=$2 AND p.enabled AND p.kind='employee'
                AND NOT EXISTS(SELECT 1 FROM local_passkey_accounts a WHERE a.principal_id=p.id)
                FOR SHARE OF p,b
            )
            DELETE FROM oe_saml_handoffs h USING employee e
            WHERE h.digest=$1 AND h.config_id=$2 AND h.binding_id=e.binding AND h.principal_id=e.id
            AND h.expires_at>clock_timestamp() RETURNING h.principal_id,h.binding_id,h.session_end")
            .bind(LoginTerm(license_id, license_revision).digest(browser::HANDOFF, ticket)).bind(current)
            .fetch_optional(&mut *tx).await.map_err(db)?.ok_or_else(unauthorized)?;
        let token = format!("oe_{}", browser::random_text());
        let digest = Sha256::digest(token.as_bytes()).to_vec();
        let until = session_end.min(cutoff).min(Utc::now() + Duration::hours(8));
        let saved = sqlx::query(
            "INSERT INTO sessions(digest,principal_id,expires_at,proof_kind)
            SELECT $1,$2,$3,'saml' WHERE $3>clock_timestamp()",
        )
        .bind(&digest)
        .bind(employee)
        .bind(until)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if saved.rows_affected() != 1 {
            return Err(unauthorized());
        }
        self.licenses
            .record_identity_session(&mut tx, &digest, license_id, license_revision, until)
            .await
            .map_err(crate::api::error)?;
        sqlx::query("INSERT INTO oe_saml_sessions(digest,binding_id) VALUES($1,$2)")
            .bind(&digest)
            .bind(binding)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        sqlx::query("INSERT INTO history(actor_id,event) VALUES($1,'saml.signed_in')")
            .bind(employee)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(token)
    }
}
