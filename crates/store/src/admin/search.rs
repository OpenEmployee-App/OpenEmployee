//! Search credentials are never shared with public page reads. An old
//! definition must still match the provider's current request contract.
use super::{
    Error, Grant, Human, Keyring, NewConnection, Store, admin, check_label, checked_endpoint, log,
};
use openemployee_domain::{canonical_json, integrations::Operation, presets::Preset, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) const CAP: &str = "web.search";

pub(crate) fn preset(provider: &str) -> Option<Preset> {
    match provider {
        "searxng" => Some(Preset::Searxng),
        "brave.search" => Some(Preset::BraveSearch),
        _ => None,
    }
}

fn endpoint(provider: &str, endpoint: &str, credential: bool) -> bool {
    let Ok(base) = checked_endpoint(endpoint) else {
        return false;
    };
    if endpoint.trim() != endpoint || endpoint.chars().any(char::is_control) {
        return false;
    }
    match provider {
        "brave.search" => {
            credential
                && base.path() == "/"
                && (Preset::BraveSearch
                    .default_endpoint()
                    .is_some_and(|expected| expected == base.origin().ascii_serialization())
                    || matches!(base.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
        }
        "searxng" => true,
        _ => false,
    }
}

pub(crate) fn contract(provider: &str, address: &str, credential: bool, op: &Operation) -> bool {
    endpoint(provider, address, credential)
        && preset(provider).is_some_and(|p| p.operations().as_slice() == std::slice::from_ref(op))
}

pub(super) fn validate(body: &NewConnection) -> Result<(), Error> {
    if preset(&body.provider).is_none() && !body.operations.iter().any(|op| op.capability == CAP) {
        return Ok(());
    }
    if body.operations.len() != 1
        || !contract(
            &body.provider,
            &body.endpoint,
            body.credential.is_some(),
            &body.operations[0],
        )
        || body.credential.as_ref().is_some_and(|v| {
            v.is_empty() || v.len() > 4096 || !v.bytes().all(|b| b.is_ascii_graphic())
        })
    {
        return Err(Error::Invalid("search provider profile"));
    }
    Ok(())
}

pub(crate) fn grant(provider: &str, grant: &Grant) -> bool {
    preset(provider).is_some()
        && grant.capability == CAP
        && grant.resource == "public"
        && !grant.include_children
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case", deny_unknown_fields)]
pub enum Provider {
    BraveSearch {},
    Searxng { endpoint: String },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub team_id: Uuid,
    pub label: String,
    pub search: Provider,
}

impl Plan {
    fn operation(&self) -> Result<(Preset, &str, Operation), Error> {
        check_label(&self.label)?;
        if self.id.is_nil()
            || self.team_id.is_nil()
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
        {
            return Err(Error::Invalid("search setup"));
        }
        let (preset, address) = match &self.search {
            Provider::BraveSearch {} => (
                Preset::BraveSearch,
                Preset::BraveSearch
                    .default_endpoint()
                    .ok_or(Error::Denied)?,
            ),
            Provider::Searxng { endpoint } => (Preset::Searxng, endpoint.as_str()),
        };
        let op = preset.operations().remove(0);
        if address.len() > 2048 || !contract(preset.provider(), address, true, &op) {
            return Err(Error::Invalid("search endpoint"));
        }
        Ok((preset, address, op))
    }

    fn grant(&self) -> Grant {
        Grant {
            connection: self.id,
            capability: CAP.into(),
            resource: "public".into(),
            require_review: true,
            include_children: false,
            expires_at: None,
            arguments: Default::default(),
        }
    }

    async fn review(&self, tx: &mut super::Tx<'_>) -> Result<Value, Error> {
        let (preset, address, op) = self.operation()?;
        let (team, needs_id): (String, bool) = sqlx::query_as(
            "SELECT t.label, EXISTS(SELECT FROM teams n WHERE n.label=t.label AND n.id<>t.id)
             FROM teams t WHERE t.id=$1 FOR SHARE OF t",
        )
        .bind(self.team_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
        let review = json!({"plan":self, "team":team, "team_needs_id":needs_id,
                             "provider":preset.provider(), "endpoint":address,
                             "capability":CAP,"resource":"public","require_review":true});
        let digest = sha256(&canonical_json(&json!(["web.search.v1", review, op])));
        Ok(json!({"review":review,"digest":digest}))
    }
}

#[derive(FromRow)]
struct Saved {
    id: Uuid,
    label: String,
    provider: String,
    endpoint: String,
    team_id: Option<Uuid>,
    team: Option<String>,
    team_needs_id: bool,
    enabled: bool,
    configured: bool,
    operation: Option<Json<Operation>>,
    eligible: i64,
    workers: i64,
}

const CATALOG:&str = "SELECT c.id,c.label,c.provider,c.endpoint,c.team_id,t.label AS team,c.enabled,
    EXISTS(SELECT FROM teams n WHERE n.label=t.label AND n.id<>t.id) AS team_needs_id,
    c.secret IS NOT NULL AS configured,o.definition AS operation,
    (SELECT count(*) FROM eligible_bindings b WHERE b.connection_id=c.id
       AND b.enabled AND b.capability='web.search' AND b.grant_spec->>'resource'='public'
       AND (c.team_id IS NULL OR b.team_id=c.team_id)
       AND (b.grant_spec->>'expires_at' IS NULL OR (b.grant_spec->>'expires_at')::timestamptz>clock_timestamp())) AS eligible,
    (SELECT count(DISTINCT g.seat_id) FROM grants g JOIN eligible_bindings b ON b.id=g.binding_id
       JOIN seats s ON g.seat_id=s.id JOIN principals p ON p.id=s.principal_id
       WHERE b.connection_id=c.id AND b.capability='web.search' AND b.enabled AND p.enabled
         AND s.team_id=b.team_id AND (c.team_id IS NULL OR s.team_id=c.team_id)
         AND g.revoked_at IS NULL AND g.grant_spec->>'resource'='public'
         AND (g.grant_spec->>'expires_at' IS NULL OR (g.grant_spec->>'expires_at')::timestamptz>clock_timestamp())) AS workers
    FROM connections c LEFT JOIN operations o ON o.connection_id=c.id AND o.capability='web.search'
    LEFT JOIN teams t ON t.id=c.team_id WHERE c.provider IN ('searxng','brave.search')";

impl Saved {
    fn summary(self) -> Value {
        let valid = self
            .operation
            .as_ref()
            .is_some_and(|op| contract(&self.provider, &self.endpoint, self.configured, op));
        let origin = checked_endpoint(&self.endpoint)
            .ok()
            .map(|u| u.origin().ascii_serialization());
        json!({"id":self.id, "label":self.label,"provider":self.provider,"team_id":self.team_id,
            "team":self.team, "team_needs_id":self.team_needs_id, "origin":origin, "enabled":self.enabled,
            "configured":self.configured,"valid":valid, "bindings":self.eligible,"workers":self.workers})
    }
}

impl Store {
    pub async fn search_connections(
        &self,
        who: &Human,
        id: Option<Uuid>,
        after: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        if let Some(cursor) = after {
            if id.is_some() {
                return Err(Error::Invalid("search cursor"));
            }
            sqlx::query(
                "SELECT 1 FROM connections WHERE id=$1 AND provider IN ('searxng','brave.search')",
            )
            .bind(cursor)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        }
        let mut rows: Vec<Saved> = sqlx::QueryBuilder::new(CATALOG)
            .push(" AND (")
            .push_bind(id)
            .push("::uuid IS NULL OR c.id=")
            .push_bind(id)
            .push(") AND (")
            .push_bind(after)
            .push("::uuid IS NULL OR c.id>")
            .push_bind(after)
            .push(") ORDER BY c.id LIMIT 26 FOR SHARE OF c")
            .build_query_as()
            .fetch_all(&mut *tx)
            .await?;
        let mut result = if let Some(id) = id {
            let mut row = rows.pop().ok_or(Error::NotFound)?.summary();
            let receipt:Option<String>=sqlx::query_scalar(
                "SELECT h.detail->>'review' FROM history h JOIN eligible_bindings b
                  ON b.connection_id=$1 AND h.detail->>'binding'=b.id::text
                 WHERE h.actor_id=$2 AND h.event='connection.registered' AND h.detail->>'id'=$1::uuid::text
                   AND b.enabled AND b.capability='web.search' LIMIT 1 FOR SHARE OF b"
            ).bind(id).bind(who.id).fetch_optional(&mut *tx).await?;
            row["digest"] = json!(receipt);
            row
        } else {
            let next = (rows.len() > 25).then(|| rows[24].id);
            rows.truncate(25);
            json!({"items":rows.into_iter().map(Saved::summary).collect::<Vec<_>>(),"next_after":next})
        };
        log(
            &mut tx,
            who.id,
            None,
            "admin.search_inspected",
            json!({"id":id}),
        )
        .await?;
        admin(&mut tx, who).await?;
        tx.commit().await?;
        result["review_required"] = json!(true);
        Ok(result)
    }

    pub async fn preview_search(&self, who: &Human, plan: &Plan) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let review = plan.review(&mut tx).await?;
        tx.commit().await?;
        Ok(review)
    }

    /// A stable operator-selected ID makes an interrupted local save
    /// recoverable. Retrying cannot mint a new grant or change a secret.
    pub async fn save_search(
        &self,
        who: &Human,
        plan: &Plan,
        digest: &str,
        credential: Option<String>,
        key: Option<&Keyring>,
    ) -> Result<Value, Error> {
        let credential = credential.map(Zeroizing::new);
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let reviewed = plan.review(&mut tx).await?;
        if reviewed["digest"] != digest {
            return Err(Error::Conflict(
                "Search settings changed. Review the provider again.",
            ));
        }
        let (preset, address, op) = plan.operation()?;
        let managed = matches!(preset, Preset::BraveSearch);
        if managed != credential.is_some()
            || credential.as_ref().is_some_and(|s| {
                s.is_empty()
                    || s.len() > 4096
                    || !s.bytes().all(|b| b.is_ascii_graphic())
                    || plan.label.contains(s.as_str())
            })
        {
            return Err(Error::Invalid("search credential"));
        }
        let secret = credential
            .as_deref()
            .map(|token| {
                key.ok_or(Error::Invalid("credential key unavailable"))?
                    .seal("connector", plan.id, token)
            })
            .transpose()?;
        let grant = plan.grant();
        Self::validate_binding(preset.provider(), &op, &grant)?;
        let inserted = sqlx::query(
            "INSERT INTO connections(id,team_id,label,provider,endpoint,secret)
             SELECT $1,$2,$3,$4,$5,$6 WHERE NOT EXISTS (SELECT FROM slack_app_setups WHERE id=$1)
             ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(plan.team_id)
        .bind(&plan.label)
        .bind(preset.provider())
        .bind(address)
        .bind(secret)
        .execute(&mut *tx)
        .await?;
        let binding = if inserted.rows_affected() == 1 {
            let binding = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO operations (connection_id,capability,definition) VALUES($1,$2,$3)",
            )
            .bind(plan.id)
            .bind(CAP)
            .bind(Json(op))
            .execute(&mut *tx)
            .await?;
            sqlx::query(
                "INSERT INTO eligible_bindings (id,team_id,connection_id,capability,grant_spec)
                VALUES ($1,$2,$3,$4,$5)",
            )
            .bind(binding)
            .bind(plan.team_id)
            .bind(plan.id)
            .bind(CAP)
            .bind(Json(grant))
            .execute(&mut *tx)
            .await?;
            log(
                &mut tx,
                who.id,
                None,
                "connection.registered",
                json!({"id":plan.id,"review":digest,"binding":binding}),
            )
            .await?;
            log(
                &mut tx,
                who.id,
                None,
                "binding.allowed",
                json!({"id":binding,"team_id":plan.team_id}),
            )
            .await?;
            binding
        } else {
            let (binding, stored): (Uuid, Option<Vec<u8>>) = sqlx::query_as(
                "SELECT b.id,c.secret FROM connections c
                 JOIN operations o ON c.id=o.connection_id AND o.capability='web.search'
                 JOIN eligible_bindings b ON b.connection_id=c.id AND b.capability=o.capability
                 JOIN history h ON h.event='connection.registered' AND h.actor_id=$8
                    AND h.detail->>'id'=c.id::text AND h.detail->>'binding'=b.id::text
                 WHERE c.id=$1 AND c.team_id=$2 AND c.label=$3 AND c.provider=$4 AND c.endpoint=$5
                   AND c.enabled AND b.enabled AND b.team_id=c.team_id AND b.grant_spec=$6
                   AND o.definition=$7 AND h.detail->>'review'=$9 FOR SHARE OF c,b,o",
            )
            .bind(plan.id)
            .bind(plan.team_id)
            .bind(&plan.label)
            .bind(preset.provider())
            .bind(address)
            .bind(Json(grant))
            .bind(Json(op))
            .bind(who.id)
            .bind(digest)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict(
                "Check the saved connection before starting another setup.",
            ))?;
            if super::credential(key, "connector", plan.id, stored.as_deref())? != credential {
                return Err(Error::Conflict(
                    "Check the saved connection before starting another setup.",
                ));
            }
            binding
        };
        tx.commit().await?;
        Ok(json!({"id":plan.id,"binding":binding,"digest":digest}))
    }
}
