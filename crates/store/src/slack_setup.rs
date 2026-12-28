//! One operator-approved Slack app per setup. No calls to Slack inside a transaction.
use crate::{
    Error, Human, Keyring, Store,
    work::{Tx, current_human, log},
};
use openemployee_domain::{canonical_json, presets::Preset, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub workspace: String,
    pub name: String,
    pub origin: String,
    pub team_id: Option<Uuid>,
    #[serde(default)]
    pub organization_token: bool,
    #[serde(default)]
    pub deliver_results: bool,
}

pub fn slack_id(value: &str, prefix: char) -> bool {
    (3..=32).contains(&value.len())
        && value.starts_with(prefix)
        && value
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

impl Plan {
    pub fn scopes(&self) -> Vec<&'static str> {
        let mut scopes = vec!["app_mentions:read", "commands"];
        if self.deliver_results {
            scopes.extend(["chat:write", "im:read", "im:write"]);
        }
        scopes
    }

    pub fn callback(&self) -> String {
        format!(
            "{}/api/v1/chat-setup/slack/{}/callback",
            self.origin, self.id
        )
    }

    pub fn manifest(&self) -> Result<Value, Error> {
        let origin = url::Url::parse(&self.origin).map_err(|_| Error::Invalid("Slack origin"))?;
        if self.id.is_nil()
            || !slack_id(&self.workspace, 'T')
            || self.name.is_empty()
            || self.name.len() > 35
            || self.name.trim() != self.name
            || self.name.chars().any(char::is_control)
            || origin.scheme() != "https"
            || origin.origin().ascii_serialization() != self.origin
            || !origin
                .domain()
                .is_some_and(|name| name.contains('.') && !name.ends_with(".localhost"))
        {
            return Err(Error::Invalid("Slack setup"));
        }
        let events = format!("{}/api/v1/ingress/slack/{}", self.origin, self.id);
        let cards = format!("{events}/cards");
        Ok(json!({
            "display_information":{"name":self.name},
            "features":{
                "bot_user":{"display_name":self.name,"always_online":false},
                "slash_commands":[{"command":"/openemployee","url":cards,
                    "description":"Open your work inbox or verify your identity",
                    "usage_hint":"inbox | rounds | verify","should_escape":false}]
            },
            "oauth_config":{"scopes":{"bot":self.scopes()},"redirect_urls":[self.callback()]},
            "settings":{
                "event_subscriptions":{"request_url":events,"bot_events":["app_mention"]},
                "interactivity":{"is_enabled":true,"request_url":cards},
                "org_deploy_enabled":false,"socket_mode_enabled":false,
                "token_rotation_enabled":false
            }
        }))
    }

    pub fn preview(&self) -> Result<Value, Error> {
        let manifest = self.manifest()?;
        let digest = sha256(&canonical_json(&json!({"plan":self,"manifest":manifest})));
        Ok(json!({"plan":self,"manifest":manifest,"digest":digest}))
    }
}

async fn admin(tx: &mut Tx<'_>, actor: &Human) -> Result<(), Error> {
    if actor.session.is_none() || current_human(tx, actor).await? != "admin" {
        return Err(Error::Denied);
    }
    Ok(())
}

#[derive(Serialize, sqlx::FromRow)]
pub struct Registration {
    pub spec: Json<Plan>,
    pub state: String,
    pub digest: String,
    pub app_id: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

pub struct Created<'a> {
    pub app_id: &'a str,
    pub client_id: &'a str,
    pub client_secret: &'a str,
    pub signing_secret: &'a str,
}

impl Store {
    pub async fn slack_setups(
        &self,
        actor: &Human,
        id: Option<Uuid>,
    ) -> Result<Vec<Registration>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let rows = sqlx::query_as(
            "SELECT spec,state,digest,app_id,created_at FROM slack_app_setups
             WHERE ($1::uuid IS NULL OR id=$1) ORDER BY created_at DESC,id LIMIT 100",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn reserve_slack_setup(
        &self,
        actor: &Human,
        plan: &Plan,
        digest: &str,
    ) -> Result<(), Error> {
        if plan.preview()?["digest"] != digest {
            return Err(Error::Conflict("Preview the current manifest first."));
        }
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let inserted = sqlx::query(
            "INSERT INTO slack_app_setups(id,workspace,label,spec,digest,requested_by,state)
              SELECT $1,$2,$3,$4,$5,$6,'creating'
              WHERE NOT EXISTS(SELECT 1 FROM connections WHERE id=$1)
                AND ($7::uuid IS NULL OR EXISTS (SELECT 1 FROM teams WHERE id=$7))
              ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(&plan.workspace)
        .bind(&plan.name)
        .bind(Json(plan))
        .bind(digest)
        .bind(actor.id())
        .bind(plan.team_id)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(Error::Conflict(
                "Check the existing Slack app or choose an available team and name.",
            ));
        }
        log(
            &mut tx,
            actor.id(),
            None,
            "slack.creation_started",
            json!({"connection":plan.id,"digest":digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn slack_setup_incomplete(
        &self,
        id: Uuid,
        digest: &str,
        rejected: bool,
    ) -> Result<(), Error> {
        let state = if rejected { "rejected" } else { "uncertain" };
        sqlx::query(
            "UPDATE slack_app_setups SET state=$3,changed_at=clock_timestamp()
             WHERE id=$1 AND digest=$2 AND state='creating'",
        )
        .bind(id)
        .bind(digest)
        .bind(state)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn record_slack_creation(
        &self,
        actor: &Human,
        plan: &Plan,
        receipt: Created<'_>,
        key: &Keyring,
    ) -> Result<(), Error> {
        self.persist_registration(actor, plan, receipt, key, false)
            .await
    }

    /// The operator has compared a fresh Slack export to the original plan.
    /// Recovery supplies a missing receipt; it never changes a confirmed app.
    pub async fn reconcile_slack_creation(
        &self,
        actor: &Human,
        plan: &Plan,
        receipt: Created<'_>,
        key: &Keyring,
    ) -> Result<(), Error> {
        self.persist_registration(actor, plan, receipt, key, true)
            .await
    }

    async fn persist_registration(
        &self,
        actor: &Human,
        plan: &Plan,
        receipt: Created<'_>,
        key: &Keyring,
        recovered: bool,
    ) -> Result<(), Error> {
        if !slack_id(receipt.app_id, 'A')
            || receipt.client_id.len() > 80
            || !receipt.client_id.split_once('.').is_some_and(|(a, b)| {
                [a, b]
                    .iter()
                    .all(|s| !s.is_empty() && s.bytes().all(|v| v.is_ascii_digit()))
            })
        {
            return Err(Error::Invalid("Slack app receipt"));
        }
        let digest = plan.preview()?["digest"].as_str().unwrap().to_owned();
        let client = key.seal_extension("slack.oauth", plan.id, receipt.client_secret)?;
        let signing = key.seal_extension("slack.ingress", plan.id, receipt.signing_secret)?;
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let changed = sqlx::query(
            "UPDATE slack_app_setups SET state='created',app_id=$3,client_id=$4,client_secret=$5,
            changed_at=clock_timestamp() WHERE id=$1 AND digest=$2 AND spec=$8 AND (
              (NOT $7 AND state='creating' AND requested_by=$6) OR
              ($7 AND (state='uncertain' OR
                (state='creating' AND changed_at < clock_timestamp()-interval '5 minutes'))))",
        )
        .bind(plan.id)
        .bind(&digest)
        .bind(receipt.app_id)
        .bind(receipt.client_id)
        .bind(client)
        .bind(actor.id())
        .bind(recovered)
        .bind(Json(plan))
        .execute(&mut *tx)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(ref db) if db.is_unique_violation() => {
                Error::Conflict("That Slack app already has a registration.")
            }
            _ => Error::from(e),
        })?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict("Check the Slack registration."));
        }
        // Signed challenge handling must work before Slack installs the bot.
        // No employee mapping, route, grant or outbound credential exists yet.
        sqlx::query(
            "INSERT INTO connections(id,team_id,label,provider,endpoint)
            VALUES($1,$2,$3,'slack','https://slack.com/api')",
        )
        .bind(plan.id)
        .bind(plan.team_id)
        .bind(&plan.name)
        .execute(&mut *tx)
        .await?;
        for op in Preset::Slack.operations() {
            sqlx::query(
                "INSERT INTO operations(connection_id,capability,definition) VALUES($1,$2,$3)",
            )
            .bind(plan.id)
            .bind(&op.capability)
            .bind(Json(&op))
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO slack_ingress(connection_id,workspace,signing_secret,deliver_results)
            VALUES($1,$2,$3,false)",
        )
        .bind(plan.id)
        .bind(&plan.workspace)
        .bind(signing)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            actor.id(),
            None,
            if recovered {
                "slack.creation_reconciled"
            } else {
                "slack.app_created"
            },
            json!({"connection":plan.id,"app":receipt.app_id,"digest":digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn begin_slack_install(
        &self,
        actor: &Human,
        id: Uuid,
        state: &str,
        browser: &str,
    ) -> Result<(Plan, String), Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, actor).await?;
        let (plan, client): (Json<Plan>, String) = sqlx::query_as(
            "SELECT s.spec,s.client_id FROM slack_app_setups s
            JOIN connections c ON c.id=s.id AND c.enabled AND c.secret IS NULL
            WHERE s.id=$1 AND s.state='created' FOR UPDATE OF s",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        sqlx::query("INSERT INTO slack_install_challenges(setup_id,state_hash,browser_hash,administrator,session_id,expires_at)
            VALUES($1,$2,$3,$4,$5,clock_timestamp()+interval '10 minutes')
            ON CONFLICT(setup_id) DO UPDATE SET state_hash=$2,browser_hash=$3,administrator=$4,
            session_id=$5,expires_at=excluded.expires_at,consumed=false")
            .bind(id).bind(sha256(state.as_bytes())).bind(sha256(browser.as_bytes()))
            .bind(actor.id()).bind(actor.session).execute(&mut *tx).await?;
        admin(&mut tx, actor).await?;
        tx.commit().await?;
        Ok((plan.0, client))
    }

    pub async fn take_slack_install(
        &self,
        id: Uuid,
        state: &str,
        browser: &str,
        key: &Keyring,
    ) -> Result<Exchange, Error> {
        let mut tx = self.pool.begin().await?;
        let stamp = sha256(state.as_bytes());
        let (principal,session):(Uuid,Uuid)=sqlx::query_as(
            "UPDATE slack_install_challenges SET consumed=true WHERE setup_id=$1 AND state_hash=$2
              AND browser_hash=$3 AND NOT consumed AND expires_at>clock_timestamp() RETURNING administrator,session_id")
            .bind(id).bind(&stamp).bind(sha256(browser.as_bytes())).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let actor = Human {
            id: principal,
            session: Some(session),
        };
        admin(&mut tx, &actor).await?;
        let (spec,app_id,client_id,secret):(Json<Plan>,String,String,Vec<u8>)=sqlx::query_as(
            "SELECT s.spec,s.app_id,s.client_id,s.client_secret FROM slack_app_setups s
             JOIN connections c ON c.id=s.id AND c.enabled AND c.secret IS NULL WHERE s.id=$1 AND s.state='created'")
           .bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        // The challenge and admin checks can both wait for locks. Confirm
        // the link is still current before releasing anything for exchange.
        admin(&mut tx, &actor).await?;
        let current: bool = sqlx::query_scalar(
            "SELECT expires_at>clock_timestamp() FROM slack_install_challenges WHERE setup_id=$1",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if !current {
            return Err(Error::Denied);
        }
        let secret = key.open_extension("slack.oauth", id, &secret)?;
        tx.commit().await?;
        Ok(Exchange {
            plan: spec.0,
            app_id,
            client_id,
            secret,
            actor,
            stamp,
        })
    }
}

pub struct Exchange {
    pub plan: Plan,
    pub app_id: String,
    pub client_id: String,
    pub secret: Zeroizing<String>,
    actor: Human,
    stamp: String,
}

impl Store {
    pub async fn install_slack_bot(
        &self,
        claim: &Exchange,
        bot: &str,
        key: &Keyring,
    ) -> Result<(), Error> {
        let id = claim.plan.id;
        let secret = key.seal("connector", id, bot)?;
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, &claim.actor).await?;
        let updated = sqlx::query(
            "UPDATE slack_app_setups SET state='installed',client_secret=NULL,
            changed_at=clock_timestamp() WHERE id=$1 AND app_id=$2 AND state='created'
            AND spec=$3",
        )
        .bind(id)
        .bind(&claim.app_id)
        .bind(Json(&claim.plan))
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        let active=sqlx::query("UPDATE connections SET secret=$2 WHERE id=$1 AND enabled AND provider='slack'
                AND endpoint='https://slack.com/api' AND secret IS NULL AND team_id IS NOT DISTINCT FROM $3")
            .bind(id).bind(secret).bind(claim.plan.team_id).execute(&mut *tx).await?;
        let bound = sqlx::query(
            "UPDATE slack_ingress SET deliver_results=$2 WHERE connection_id=$1 AND workspace=$3",
        )
        .bind(id)
        .bind(claim.plan.deliver_results)
        .bind(&claim.plan.workspace)
        .execute(&mut *tx)
        .await?;
        if active.rows_affected() != 1 || bound.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            claim.actor.id(),
            None,
            "slack.bot_installed",
            json!({"connection":id,"app":claim.app_id}),
        )
        .await?;
        // The connection, receiver or journal may have blocked since OAuth
        // returned. Both deadlines still apply to this local activation.
        let valid: Option<bool> = sqlx::query_scalar(
            "DELETE FROM slack_install_challenges
             WHERE setup_id=$1 AND state_hash=$2 AND consumed AND administrator=$3 AND session_id=$4
             RETURNING expires_at>clock_timestamp()",
        )
        .bind(id)
        .bind(&claim.stamp)
        .bind(claim.actor.id())
        .bind(claim.actor.session)
        .fetch_optional(&mut *tx)
        .await?;
        if valid != Some(true) {
            return Err(Error::Denied);
        }
        admin(&mut tx, &claim.actor).await?;
        tx.commit().await?;
        Ok(())
    }
}
