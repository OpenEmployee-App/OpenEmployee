use super::{Human, Identity, Json, Settings, Uuid, subject};
use crate::{entitlement, licenses};
use anyhow::{Context, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clap::{Parser, Subcommand};
use openemployee_store::Store;
use std::{io::Read, path::PathBuf};

#[derive(Parser)]
#[command(name = "openemployee saml")]
pub struct Cli {
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,
    #[arg(long)]
    recovery_token_file: PathBuf,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Pin a reviewed IdP, HTTPS callback, policy and one signing certificate.
    Configure {
        settings: PathBuf,
        #[arg(long)]
        certificate_file: PathBuf,
    },
    /// Map a qualified persistent NameID to an existing employee.
    Bind { subject: String, employee: Uuid },
    /// Withdraw that exact binding, pending handoffs and live SAML sessions.
    Unbind { subject: String, employee: Uuid },
    /// Remove pending logins and revoke all SAML sessions. Always available to recovery.
    Disable,
}

fn bounded(path: PathBuf, size: u64) -> anyhow::Result<String> {
    let mut value = String::new();
    std::fs::File::open(path)?
        .take(size + 1)
        .read_to_string(&mut value)?;
    ensure!(value.len() <= size as usize, "input file too large");
    Ok(value)
}

fn certificate(pem: &str) -> anyhow::Result<String> {
    let raw = pem
        .trim()
        .strip_prefix("-----BEGIN CERTIFICATE-----")
        .and_then(|value| value.strip_suffix("-----END CERTIFICATE-----"))
        .context("provide exactly one PEM signing certificate")?;
    let encoded: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let der = STANDARD
        .decode(encoded)
        .context("invalid PEM certificate")?;
    ensure!(
        !der.is_empty() && der.len() <= 8192,
        "invalid signing certificate size"
    );
    Ok(STANDARD.encode(der))
}

pub async fn command(input: Cli) -> anyhow::Result<()> {
    let core = Store::open(&input.database_url).await?;
    let recovery = core
        .authenticate(bounded(input.recovery_token_file, 1024)?.trim())
        .await?;
    let licenses = licenses::Licenses::open(
        core.postgres().clone(),
        entitlement::Verifier::distribution()?,
    )
    .await?;
    let site = Identity::open(core, licenses).await?;
    match input.action {
        Action::Configure {
            settings,
            certificate_file,
        } => {
            let settings = serde_json::from_str(&bounded(settings, 16_384)?)?;
            let encoded = certificate(&bounded(certificate_file, 16_384)?)?;
            site.configure(&recovery, settings, encoded).await
        }
        Action::Bind { subject, employee } => site.bind(&recovery, &subject, employee, true).await,
        Action::Unbind { subject, employee } => {
            site.bind(&recovery, &subject, employee, false).await
        }
        Action::Disable => site.disable(&recovery).await,
    }
}

impl Identity {
    async fn recovery(&self, actor: &Human) -> anyhow::Result<()> {
        ensure!(
            self.core.is_admin(actor).await?,
            "test a local recovery administrator session first"
        );
        let sessions = self.core.own_sessions(actor, None).await?;
        let local: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions s
            WHERE s.session_id=$1 AND s.principal_id=$2 AND s.proof_kind IS NULL AND s.passkey_parent IS NULL
            AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() AND local_session_eligible(s))")
            .bind(sessions.current.id).bind(actor.id()).fetch_one(self.pool()).await?;
        ensure!(local, "a local recovery administrator is required");
        Ok(())
    }

    pub(super) async fn configure(
        &self,
        actor: &Human,
        settings: Settings,
        encoded: String,
    ) -> anyhow::Result<()> {
        self.recovery(actor).await?;
        self.licenses.require().await?;
        settings.validate()?;
        let expires = self
            .verifier
            .certificate_expiry(&encoded)
            .await
            .map_err(|_| {
                anyhow::anyhow!("check the signing certificate and installed SAML verifier")
            })?;
        let mut tx = self.pool().begin().await?;
        self.licenses.managed_grants_until(&mut tx).await?;
        sqlx::query("INSERT INTO oe_saml_settings(id,settings,certificate,certificate_expires)
            VALUES($1,$2,$3,$4) ON CONFLICT(singleton) DO UPDATE SET id=excluded.id,settings=excluded.settings,
            certificate=excluded.certificate,certificate_expires=excluded.certificate_expires")
            .bind(Uuid::new_v4()).bind(Json(settings)).bind(encoded).bind(expires).execute(&mut *tx).await?;
        withdraw(&mut tx).await?;
        sqlx::query("INSERT INTO history(actor_id,event) VALUES($1,'saml.configured')")
            .bind(actor.id())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn disable(&self, actor: &Human) -> anyhow::Result<()> {
        self.recovery(actor).await?;
        let mut tx = self.pool().begin().await?;
        sqlx::query("DELETE FROM oe_saml_settings")
            .execute(&mut *tx)
            .await?;
        withdraw(&mut tx).await?;
        sqlx::query("INSERT INTO history(actor_id,event) VALUES($1,'saml.disabled')")
            .bind(actor.id())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn bind(
        &self,
        actor: &Human,
        name: &str,
        employee: Uuid,
        add: bool,
    ) -> anyhow::Result<()> {
        self.recovery(actor).await?;
        subject(name)?;
        let mut tx = self.pool().begin().await?;
        if add {
            self.licenses.managed_grants_until(&mut tx).await?;
        }
        let Json(settings): Json<Settings> =
            sqlx::query_scalar("SELECT settings FROM oe_saml_settings WHERE singleton FOR SHARE")
                .fetch_optional(&mut *tx)
                .await?
                .context("configure SAML first")?;
        let event = if add {
            let added=sqlx::query("INSERT INTO oe_saml_bindings(idp_entity_id,sp_entity_id,subject,principal_id)
                SELECT $1,$2,$3,p.id FROM principals p WHERE p.id=$4 AND p.kind='employee' AND p.enabled
                AND NOT EXISTS(SELECT 1 FROM local_passkey_accounts a WHERE a.principal_id=p.id)
                ON CONFLICT DO NOTHING")
                .bind(&settings.idp_entity_id).bind(&settings.sp_entity_id).bind(name).bind(employee)
                .execute(&mut *tx).await?;
            ensure!(
                added.rows_affected() == 1,
                "NameID already bound or employee unavailable"
            );
            "saml.employee_bound"
        } else {
            let id: Uuid = sqlx::query_scalar(
                "DELETE FROM oe_saml_bindings WHERE idp_entity_id=$1 AND sp_entity_id=$2
                AND subject=$3 AND principal_id=$4 RETURNING id",
            )
            .bind(&settings.idp_entity_id)
            .bind(&settings.sp_entity_id)
            .bind(name)
            .bind(employee)
            .fetch_optional(&mut *tx)
            .await?
            .context("binding not found")?;
            sqlx::query(
                "UPDATE sessions s SET revoked_at=clock_timestamp() FROM oe_saml_sessions m
                WHERE s.digest=m.digest AND m.binding_id=$1 AND s.revoked_at IS NULL",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            "saml.employee_unbound"
        };
        sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,jsonb_build_object('id',$3::uuid))")
            .bind(actor.id()).bind(event).bind(employee).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn withdraw(tx: &mut sqlx::PgConnection) -> anyhow::Result<()> {
    sqlx::raw_sql("DELETE FROM oe_saml_challenges; DELETE FROM oe_saml_handoffs;
        UPDATE sessions SET revoked_at=clock_timestamp() WHERE proof_kind='saml' AND revoked_at IS NULL;")
        .execute(tx).await?;
    Ok(())
}
