//! Independent service credentials for the external model gateway. A key
//! never resolves to a Human, employee grant, seat or collection binding.
use crate::{
    CallOrigin, Error, Human, ModelAccess, Store,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, FromRow};
use std::collections::BTreeSet;
use uuid::Uuid;

const SOURCE: &str = "gateway.external";
mod activity;
pub use activity::ActivityQuery;
pub const LIMITED: &str = "gateway resource limit reached";
pub const DUPLICATE: &str = "gateway request already reserved";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Chat,
    Embeddings,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Embeddings => "embeddings",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub alias: String,
    pub profile_id: Uuid,
    pub operation: Operation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewService {
    pub label: String,
    pub team_id: Option<Uuid>,
    pub expires_at: DateTime<Utc>,
    pub requests_per_minute: i32,
    pub daily_ceiling: i64,
    pub daily_tokens: i64,
    pub max_output_tokens: i32,
    pub models: Vec<Binding>,
}

#[derive(Serialize)]
pub struct IssuedKey {
    pub id: Uuid,
    pub secret: String,
}

pub struct Request {
    pub request_id: Uuid,
    pub alias: String,
    pub operation: Operation,
    pub input_bytes: usize,
    pub max_output_tokens: Option<i32>,
}

pub struct Permit {
    pub model: ModelAccess,
    pub max_output_tokens: i32,
    reservation: Uuid,
}

impl Permit {
    pub fn origin(&self) -> CallOrigin {
        CallOrigin::Gateway(self.reservation)
    }
}

#[derive(FromRow)]
struct Client {
    id: Uuid,
    key_id: Uuid,
    team_id: Option<Uuid>,
    requests_per_minute: i32,
    daily_ceiling: i64,
    daily_tokens: i64,
    max_output_tokens: i32,
}

async fn admin(tx: &mut Tx<'_>, who: &Human) -> Result<(), Error> {
    if current_human(tx, who).await? != "admin" {
        return Err(Error::Denied);
    }
    Ok(())
}

// Denials identify only the verified caller and the operation. Never include
// an untrusted service/key ID, model alias or requested expiry in the event.
async fn refused<T>(
    mut tx: Tx<'_>,
    who: &Human,
    event: &'static str,
    error: Error,
) -> Result<T, Error> {
    current_human(&mut tx, who).await?;
    log(&mut tx, who.id(), None, event, json!({})).await?;
    current_human(&mut tx, who).await?;
    tx.commit().await?;
    Err(error)
}

async fn authorize<'a>(mut tx: Tx<'a>, who: &Human, denial: &'static str) -> Result<Tx<'a>, Error> {
    if current_human(&mut tx, who).await? != "admin" {
        return refused(tx, who, denial, Error::Denied).await;
    }
    Ok(tx)
}

async fn elapsed(tx: &mut Tx<'_>, expiry: DateTime<Utc>) -> Result<bool, Error> {
    Ok(
        sqlx::query_scalar("SELECT $1::timestamptz<=clock_timestamp()")
            .bind(expiry)
            .fetch_one(&mut **tx)
            .await?,
    )
}

async fn model(tx: &mut Tx<'_>, team: Option<Uuid>, profile: Uuid) -> Result<ModelAccess, Error> {
    let m: ModelAccess = sqlx::query_as(
        "SELECT id,profile,secret FROM model_profiles WHERE id=$1 AND enabled FOR SHARE",
    )
    .bind(profile)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let rules = crate::live::controls(tx).await?;
    if m.profile.max_call_micros.is_none()
        || !m.profile.data.permits(SOURCE)
        || !rules.allows_source(SOURCE)
        || !rules.allows_effect("model.gateway")
        || !((m.profile.teams.is_empty() && m.profile.seats.is_empty())
            || team.is_some_and(|t| m.profile.teams.contains(&t)))
    {
        return Err(Error::Denied);
    }
    Ok(m)
}

impl Store {
    pub async fn create_gateway_service(
        &self,
        who: &Human,
        config: NewService,
    ) -> Result<Uuid, Error> {
        const DENIED: &str = "gateway.service_creation_denied";
        let mut tx = authorize(self.pool.begin().await?, who, DENIED).await?;
        let mut aliases = BTreeSet::new();
        if config.label.is_empty()
            || config.label.trim() != config.label
            || config.label.len() > 160
            || config.label.chars().any(char::is_control)
            || !(1..=60000).contains(&config.requests_per_minute)
            || !(0..=1_000_000_000_000).contains(&config.daily_ceiling)
            || !(1..=1_000_000_000_000).contains(&config.daily_tokens)
            || !(1..=131072).contains(&config.max_output_tokens)
            || !(1..=32).contains(&config.models.len())
            || config
                .models
                .iter()
                .any(|m| !openemployee_domain::valid_id(&m.alias) || !aliases.insert(&m.alias))
        {
            return Err(Error::Invalid("gateway service"));
        }
        let id = Uuid::new_v4();
        let mut change = tx.begin().await?;
        let created = sqlx::query("INSERT INTO gateway_services
            (id,label,team_id,created_by,expires_at,requests_per_minute,daily_ceiling,daily_tokens,max_output_tokens)
            SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9
            WHERE $5>clock_timestamp() AND ($3::uuid IS NULL OR EXISTS(SELECT 1 FROM teams WHERE id=$3))")
            .bind(id).bind(config.label).bind(config.team_id).bind(who.id()).bind(config.expires_at)
            .bind(config.requests_per_minute).bind(config.daily_ceiling).bind(config.daily_tokens).bind(config.max_output_tokens)
            .execute(&mut *change).await?;
        if created.rows_affected() != 1 {
            change.rollback().await?;
            let event = if elapsed(&mut tx, config.expires_at).await? {
                "gateway.service_creation_expired"
            } else {
                DENIED
            };
            return refused(tx, who, event, Error::Invalid("gateway team or expiry")).await;
        }
        for m in config.models {
            if let Err(error) = model(&mut change, config.team_id, m.profile_id).await {
                change.rollback().await?;
                return match error {
                    Error::Denied => refused(tx, who, DENIED, Error::Denied).await,
                    other => Err(other),
                };
            }
            sqlx::query("INSERT INTO gateway_models(service_id,alias,profile_id,operation) VALUES($1,$2,$3,$4)")
                .bind(id).bind(m.alias).bind(m.profile_id).bind(m.operation.name()).execute(&mut *change).await?;
        }
        log(
            &mut change,
            who.id(),
            None,
            "gateway.service_created",
            json!({"id":id}),
        )
        .await?;
        admin(&mut change, who).await?;
        if elapsed(&mut change, config.expires_at).await? {
            change.rollback().await?;
            return refused(
                tx,
                who,
                "gateway.service_creation_expired",
                Error::Invalid("gateway team or expiry"),
            )
            .await;
        }
        change.commit().await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn issue_gateway_key(
        &self,
        who: &Human,
        service: Uuid,
        expires: DateTime<Utc>,
    ) -> Result<IssuedKey, Error> {
        let mut tx = authorize(self.pool.begin().await?, who, "gateway.key_issue_denied").await?;
        let invalid = Error::Invalid("gateway service or key expiry");
        let id = Uuid::new_v4();
        let secret = format!("oeg_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let mut change = tx.begin().await?;
        let issued = sqlx::query(
            "INSERT INTO gateway_keys(id,service_id,digest,issued_by,expires_at)
            SELECT $1,id,$3,$4,$5 FROM gateway_services WHERE id=$2 AND revoked_at IS NULL
            AND $5>clock_timestamp() AND $5<=expires_at FOR SHARE",
        )
        .bind(id)
        .bind(service)
        .bind(Sha256::digest(secret.as_bytes()).to_vec())
        .bind(who.id())
        .bind(expires)
        .execute(&mut *change)
        .await?;
        if issued.rows_affected() != 1 {
            change.rollback().await?;
            let event = if elapsed(&mut tx, expires).await? {
                "gateway.key_issue_expired"
            } else {
                "gateway.key_issue_denied"
            };
            return refused(tx, who, event, invalid).await;
        }
        log(
            &mut change,
            who.id(),
            None,
            "gateway.key_issued",
            json!({"service":service,"key":id,"expires_at":expires}),
        )
        .await?;
        // Recheck after the potentially blocking journal/projection. The
        // service is share-locked, and the key cannot outlive that service.
        admin(&mut change, who).await?;
        if elapsed(&mut change, expires).await? {
            change.rollback().await?;
            return refused(tx, who, "gateway.key_issue_expired", invalid).await;
        }
        change.commit().await?;
        tx.commit().await?;
        Ok(IssuedKey { id, secret })
    }

    pub async fn revoke_gateway(
        &self,
        who: &Human,
        service: Uuid,
        key: Option<Uuid>,
    ) -> Result<(), Error> {
        let mut tx = authorize(self.pool.begin().await?, who, "gateway.revoke_denied").await?;
        let changed = if let Some(key) = key {
            sqlx::query(
                "UPDATE gateway_keys SET revoked_at=clock_timestamp()
                WHERE service_id=$1 AND id=$2 AND revoked_at IS NULL",
            )
            .bind(service)
            .bind(key)
            .execute(&mut *tx)
            .await?
        } else {
            sqlx::query(
                "UPDATE gateway_services SET revoked_at=clock_timestamp()
                WHERE id=$1 AND revoked_at IS NULL",
            )
            .bind(service)
            .execute(&mut *tx)
            .await?
        };
        let event = if changed.rows_affected() == 1 {
            "gateway.revoked"
        } else if sqlx::query_scalar::<_, bool>(
            "SELECT CASE WHEN $2::uuid IS NULL THEN EXISTS(
                SELECT FROM gateway_services WHERE id=$1 AND revoked_at IS NOT NULL)
             ELSE EXISTS(SELECT FROM gateway_keys
                WHERE service_id=$1 AND id=$2 AND revoked_at IS NOT NULL) END",
        )
        .bind(service)
        .bind(key)
        .fetch_one(&mut *tx)
        .await?
        {
            "gateway.already_revoked"
        } else {
            return refused(tx, who, "gateway.revoke_denied", Error::NotFound).await;
        };
        log(
            &mut tx,
            who.id(),
            None,
            event,
            json!({"service":service,"key":key}),
        )
        .await?;
        admin(&mut tx, who).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn gateway_services(&self, who: &Human) -> Result<Vec<Value>, Error> {
        let mut tx = authorize(
            self.pool.begin().await?,
            who,
            "gateway.services_inspection_denied",
        )
        .await?;
        let rows=sqlx::query_scalar(concat!("SELECT to_jsonb(s)-'created_by' || jsonb_build_object(
            'models',ARRAY(SELECT jsonb_build_object('alias',m.alias,'profile_id',m.profile_id,'operation',m.operation)
                FROM gateway_models m WHERE m.service_id=s.id ORDER BY m.alias),
            'keys',ARRAY(SELECT jsonb_build_object('id',k.id,'issued_at',k.issued_at,'expires_at',k.expires_at,
                'last_used',k.last_used,'revoked_at',k.revoked_at) FROM gateway_keys k WHERE k.service_id=s.id ORDER BY k.issued_at DESC))
            || (", include_str!("gateway/today.sql"), ")
            FROM gateway_services s ORDER BY s.created_at DESC,s.id")).fetch_all(&mut *tx).await?;
        log(
            &mut tx,
            who.id(),
            None,
            "gateway.services_inspected",
            json!({}),
        )
        .await?;
        admin(&mut tx, who).await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// A service's client UUID is not the internal usage ID. A reservation
    /// may exist without a dispatch, even after the service has been retired.
    pub async fn gateway_request(
        &self,
        who: &Human,
        service: Uuid,
        request: Uuid,
    ) -> Result<Value, Error> {
        self.gateway_request_snapshot(who, service, request, false)
            .await
    }

    /// Refresh the selected application's totals in the same snapshot as
    /// the receipt, without reloading credentials or another service.
    pub async fn gateway_request_snapshot(
        &self,
        who: &Human,
        service: Uuid,
        request: Uuid,
        include_today: bool,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let details: Value = sqlx::query_scalar(concat!(
            "SELECT jsonb_build_object(
                'service_id',r.gateway_service,'request_id',r.request_id,'call_id',c.id,
                'alias',r.gateway_alias,'reserved_at',r.reserved_at,
                'reserved_micros',r.ceiling_micros,
                'reserved_tokens',greatest(r.gateway_tokens,c.input_tokens+c.output_tokens),
                'status',coalesce(c.status,'reserved'),
                'input_tokens',c.input_tokens,'output_tokens',c.output_tokens,
                'cost_nanos',c.cost_nanos::text,'cost_source',c.cost_source)
                || CASE WHEN $3::boolean THEN (",
            include_str!("gateway/today.sql"),
            ")
                     ELSE '{}'::jsonb END
             FROM processing_reservations r JOIN gateway_services s ON s.id=r.gateway_service
             LEFT JOIN model_calls c ON c.processing_id=r.id AND c.purpose='gateway'
             WHERE r.gateway_service=$1 AND r.request_id=$2 AND r.purpose='gateway'",
        ))
        .bind(service)
        .bind(request)
        .bind(include_today)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        // Keep the client-supplied identifier out of the inspection journal.
        log(
            &mut tx,
            who.id(),
            None,
            "usage.inspected",
            json!({"service":service,"request":details["call_id"]}),
        )
        .await?;
        admin(&mut tx, who).await?;
        tx.commit().await?;
        Ok(details)
    }
}

async fn authenticated_key(tx: &mut Tx<'_>, token: &str) -> Result<Uuid, Error> {
    if token.len() != 68
        || !token.starts_with("oeg_")
        || !token[4..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(Error::Denied);
    }
    sqlx::query_scalar("SELECT id FROM gateway_keys WHERE digest=$1 AND revoked_at IS NULL AND expires_at>clock_timestamp()")
        .bind(Sha256::digest(token.as_bytes()).to_vec()).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)
}

async fn client(tx: &mut Tx<'_>, key: Uuid) -> Result<Client, Error> {
    sqlx::query_as(
        "SELECT s.*,k.id AS key_id FROM gateway_services s JOIN gateway_keys k ON k.service_id=s.id
        WHERE k.id=$1 AND s.expires_at>clock_timestamp() AND k.expires_at>clock_timestamp()
          AND s.revoked_at IS NULL AND k.revoked_at IS NULL FOR SHARE OF s,k",
    )
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)
}

impl Store {
    /// Return only the approved aliases. Internal profile IDs, team names,
    /// endpoints, rates and provider credentials stay behind this boundary.
    pub async fn gateway_models(&self, token: &str) -> Result<Vec<Value>, Error> {
        let mut tx = self.pool.begin().await?;
        let key = authenticated_key(&mut tx, token).await?;
        let service = client(&mut tx, key).await?;
        let rows: Vec<(String, Uuid, String)> = sqlx::query_as(
            "SELECT alias,profile_id,operation FROM gateway_models
            WHERE service_id=$1 ORDER BY alias",
        )
        .bind(service.id)
        .fetch_all(&mut *tx)
        .await?;
        let mut result = vec![];
        for (name, profile, operation) in rows {
            match model(&mut tx,service.team_id,profile).await {
                Ok(_) => result.push(json!({"id":name,"object":"model","owned_by":"openemployee","created":0,"operation":operation})),
                Err(Error::Denied)=>{},
                Err(e)=>return Err(e),
            }
        }
        tx.commit().await?;
        Ok(result)
    }

    pub async fn reserve_gateway(&self, token: &str, req: Request) -> Result<Permit, Error> {
        if req.request_id.is_nil()
            || !openemployee_domain::valid_id(&req.alias)
            || !(1..=2_097_152).contains(&req.input_bytes)
            || req
                .max_output_tokens
                .is_some_and(|n| n < 1 || req.operation != Operation::Chat)
        {
            return Err(Error::Invalid("gateway request"));
        }
        let mut tx = self.begin_reservation().await?;
        let key = authenticated_key(&mut tx, token).await?;
        // The company lock also serializes the service's rolling limit,
        // including concurrent requests from different keys and API replicas.
        let cap: i64 = sqlx::query_scalar(
            "SELECT daily_ceiling FROM company_spend WHERE singleton FOR UPDATE",
        )
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("company spend policy is required"))?;
        let service = client(&mut tx, key).await?;
        let profile: Uuid = sqlx::query_scalar(
            "SELECT profile_id FROM gateway_models
            WHERE service_id=$1 AND alias=$2 AND operation=$3 FOR SHARE",
        )
        .bind(service.id)
        .bind(&req.alias)
        .bind(req.operation.name())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let model = model(&mut tx, service.team_id, profile).await?;
        let cost = model.profile.max_call_micros.ok_or(Error::Denied)?;
        let output = match req.operation {
            Operation::Chat => req.max_output_tokens.unwrap_or(service.max_output_tokens),
            Operation::Embeddings => 0,
        };
        if output > service.max_output_tokens {
            return Err(Error::Invalid("output limit"));
        }
        let tokens = req.input_bytes as i64 + i64::from(output);
        if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM processing_reservations WHERE gateway_service=$1 AND request_id=$2)")
            .bind(service.id).bind(req.request_id).fetch_one(&mut *tx).await? {
            return Err(Error::Conflict(DUPLICATE));
        }
        let day: chrono::NaiveDate =
            sqlx::query_scalar("SELECT (clock_timestamp() AT TIME ZONE 'UTC')::date")
                .fetch_one(&mut *tx)
                .await?;
        let (minute,total,reserved):(i64,i64,i64)=sqlx::query_as("SELECT
            count(*) FILTER(WHERE r.reserved_at>statement_timestamp()-interval '60 seconds'),
            coalesce(sum(r.ceiling_micros) FILTER(WHERE r.day=$2),0)::bigint,
            coalesce(sum(greatest(r.gateway_tokens,c.input_tokens+c.output_tokens)) FILTER(WHERE r.day=$2),0)::bigint
            FROM processing_reservations r LEFT JOIN model_calls c ON c.processing_id=r.id
            WHERE r.gateway_service=$1 AND r.day BETWEEN $2::date-1 AND $2")
            .bind(service.id).bind(day).fetch_one(&mut *tx).await?;
        if minute >= i64::from(service.requests_per_minute)
            || total.saturating_add(cost) > service.daily_ceiling
            || reserved.saturating_add(tokens) > service.daily_tokens
            || crate::spend::company_reserved(&mut tx, day)
                .await?
                .saturating_add(cost)
                > cap
        {
            return Err(Error::Conflict(LIMITED));
        }
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO processing_reservations
            (id,profile_id,request_id,purpose,sources,day,ceiling_micros,gateway_service,gateway_key,gateway_alias,gateway_tokens)
            VALUES($1,$2,$3,'gateway',ARRAY[$4::text],$5,$6,$7,$8,$9,$10)")
            .bind(id).bind(profile).bind(req.request_id).bind(SOURCE).bind(day).bind(cost).bind(service.id)
            .bind(service.key_id).bind(req.alias).bind(tokens).execute(&mut *tx).await?;
        sqlx::query("UPDATE gateway_keys SET last_used=clock_timestamp() WHERE id=$1")
            .bind(service.key_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(Permit {
            model,
            max_output_tokens: output,
            reservation: id,
        })
    }

    pub async fn check_gateway_result(&self, permit: &Permit) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let key:Uuid=sqlx::query_scalar("SELECT r.gateway_key FROM processing_reservations r JOIN model_calls c ON c.processing_id=r.id
            WHERE r.id=$1 AND r.profile_id=$2 AND r.purpose='gateway' AND c.status='success'")
            .bind(permit.reservation).bind(permit.model.id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let service = client(&mut tx, key).await?;
        model(&mut tx, service.team_id, permit.model.id).await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) async fn dispatch(tx: &mut Tx<'_>, id: Uuid, profile: Uuid) -> Result<(), Error> {
    let key:Uuid=sqlx::query_scalar("SELECT gateway_key FROM processing_reservations
        WHERE id=$1 AND profile_id=$2 AND purpose='gateway' AND day=(clock_timestamp() AT TIME ZONE 'UTC')::date
        AND reserved_at>clock_timestamp()-interval '2 minutes' FOR SHARE")
        .bind(id).bind(profile).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let service = client(tx, key).await?;
    model(tx, service.team_id, profile).await?;
    Ok(())
}

#[cfg(test)]
mod tests;
