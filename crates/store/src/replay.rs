use openemployee_domain::{RolePack, canonical_json, sha256};
use serde_json::{Value, json};
use sqlx::types::Json;
use uuid::Uuid;

use crate::{
    Error, Human, ModelAccess, Store,
    work::{Tx, current_human, log},
};

mod recovery;
pub use recovery::{ModelRestart, TaskModelRecovery};

pub struct ReplayProfile {
    pub model: ModelAccess,
    pub role: RolePack,
    pub(crate) role_digest: String,
}

pub(crate) async fn replay_profile(
    tx: &mut Tx<'_>,
    profile: Uuid,
    role: &str,
    digest: &str,
) -> Result<ReplayProfile, Error> {
    let pack: Json<RolePack> =
        sqlx::query_scalar("SELECT pack FROM role_versions WHERE role=$1 AND digest=$2")
            .bind(role)
            .bind(digest)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?;
    if pack.digest() != digest {
        return Err(Error::Conflict("role version failed verification"));
    }
    let model: ModelAccess =
        sqlx::query_as("SELECT id,profile,secret FROM model_profiles WHERE id=$1 AND enabled")
            .bind(profile)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?;
    if model.profile.max_call_micros != Some(0)
        || !model.profile.data.permits("role.replay")
        || !crate::live::controls(tx)
            .await?
            .allows_source("role.replay")
        || model.credential(None).is_err()
    {
        return Err(Error::Conflict(
            "replay requires an approved credential-free model profile with zero call cost",
        ));
    }
    Ok(ReplayProfile {
        model,
        role: pack.0,
        role_digest: digest.into(),
    })
}

impl Store {
    pub async fn prepare_model_replay(
        &self,
        human: &Human,
        profile: Uuid,
        role: &str,
        digest: &str,
    ) -> Result<ReplayProfile, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let run = replay_profile(&mut tx, profile, role, digest).await?;
        tx.commit().await?;
        Ok(run)
    }

    pub async fn finish_model_replay(
        &self,
        human: &Human,
        run: &ReplayProfile,
        suite: Value,
        evidence: Value,
    ) -> Result<(), Error> {
        if evidence["passed"] != true || evidence["suite_sha256"] != sha256(&canonical_json(&suite))
        {
            return Err(Error::Invalid(
                "passing replay evidence must match the saved suite",
            ));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM model_profiles WHERE id=$1 AND enabled AND secret IS NULL)")
            .bind(run.model.id).fetch_one(&mut *tx).await?;
        if !active {
            return Err(Error::Denied);
        }
        sqlx::query("INSERT INTO model_replay_checks(profile_id,role,role_digest,evidence,suite) VALUES($1,$2,$3,$4,$5)
            ON CONFLICT(profile_id,role,role_digest) DO UPDATE SET verified_at=clock_timestamp(),evidence=excluded.evidence,suite=excluded.suite")
            .bind(run.model.id).bind(&run.role.role).bind(&run.role_digest).bind(evidence).bind(suite).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "model.replay_verified",
            json!({"model":run.model.id,"role_digest":run.role_digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
