use crate::{
    Error, Human, ModelAccess, Store,
    work::{current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Verified,
    Rejected,
    Inconclusive,
    Unavailable,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct ProbeResults {
    pub json_object: ProbeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<ProbeStatus>,
    pub tool_call: ProbeStatus,
    pub context_16k_bytes: ProbeStatus,
    pub image_input: ProbeStatus,
}

#[derive(Serialize, FromRow)]
pub struct ModelProbe {
    pub id: Uuid,
    pub profile_id: Uuid,
    pub ceiling_micros: i64,
    pub call_count: i16,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub results: Option<Json<ProbeResults>>,
}

pub enum ProbeStart {
    Existing(ModelProbe),
    Run { id: Uuid, model: Box<ModelAccess> },
}

impl Store {
    pub async fn latest_probe(
        &self,
        human: &Human,
        profile: Uuid,
    ) -> Result<Option<ModelProbe>, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let current = sqlx::query_as(
            "SELECT * FROM model_probes WHERE profile_id=$1 ORDER BY started_at DESC LIMIT 1",
        )
        .bind(profile)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(current)
    }

    pub async fn start_probe(
        &self,
        human: &Human,
        profile: Uuid,
        key: &str,
    ) -> Result<ProbeStart, Error> {
        self.start_probe_with_schema(human, profile, key, false)
            .await
    }

    pub async fn start_probe_with_schema(
        &self,
        human: &Human,
        profile: Uuid,
        key: &str,
        include_schema: bool,
    ) -> Result<ProbeStart, Error> {
        let call_count: i16 = if include_schema { 5 } else { 4 };
        if !openemployee_domain::valid_id(key) {
            return Err(Error::Invalid("probe idempotency key"));
        }
        let mut tx = self.begin_reservation().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let cap: i64 = sqlx::query_scalar(
            "SELECT daily_ceiling FROM company_spend WHERE singleton FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict(
            "configure the company budget before probing",
        ))?;
        if let Some(existing) = sqlx::query_as::<_, ModelProbe>(
            "SELECT * FROM model_probes WHERE profile_id=$1 AND operator_id=$2 AND request_key=$3",
        )
        .bind(profile)
        .bind(human.id)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?
        {
            if existing.call_count != call_count {
                return Err(Error::Conflict(
                    "the check set changed for this request key",
                ));
            }
            return Ok(ProbeStart::Existing(existing));
        }
        let model: ModelAccess = sqlx::query_as(
            "SELECT id,profile,secret FROM model_profiles WHERE id=$1 AND enabled FOR SHARE",
        )
        .bind(profile)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let rules = crate::live::controls(&mut tx).await?;
        if !model.profile.data.permits("model.probe")
            || !rules.allows_source("model.probe")
            || !rules.allows_effect("model.probe")
        {
            return Err(Error::Denied);
        }
        let charge = model
            .profile
            .max_call_micros
            .and_then(|cost| cost.checked_mul(i64::from(call_count)))
            .ok_or(Error::Conflict(
                "configure a per-call ceiling before probing",
            ))?;
        let day: chrono::NaiveDate =
            sqlx::query_scalar("SELECT (clock_timestamp() AT TIME ZONE 'UTC')::date")
                .fetch_one(&mut *tx)
                .await?;
        let used = crate::spend::company_reserved(&mut tx, day).await?;
        if used.saturating_add(charge) > cap {
            return Err(Error::Conflict("model probe exceeds the company ceiling"));
        }
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO model_probes(id,profile_id,operator_id,request_key,day,ceiling_micros,call_count) VALUES($1,$2,$3,$4,$5,$6,$7)")
            .bind(id).bind(profile).bind(human.id).bind(key).bind(day).bind(charge).bind(call_count).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "model.probe_reserved",
            json!({"profile":profile,"probe":id,"ceiling_micros":charge,"call_count":call_count}),
        )
        .await?;
        tx.commit().await?;
        Ok(ProbeStart::Run {
            id,
            model: Box::new(model),
        })
    }

    pub async fn complete_probe(
        &self,
        human: &Human,
        id: Uuid,
        results: ProbeResults,
    ) -> Result<ModelProbe, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let run = sqlx::query_as(
            "UPDATE model_probes SET completed_at=clock_timestamp(),results=$3
            WHERE id=$1 AND operator_id=$2 AND completed_at IS NULL
              AND (call_count=5)=$4 RETURNING *",
        )
        .bind(id)
        .bind(human.id)
        .bind(Json(&results))
        .bind(results.json_schema.is_some())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("probe already completed"))?;
        log(
            &mut tx,
            human.id,
            None,
            "model.probe_completed",
            json!({"probe":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(run)
    }
}
