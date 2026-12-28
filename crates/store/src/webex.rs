//! Creator-owned Webex bot subscriptions. A saved attempt is a fence, not a receipt.
use crate::{
    Error, Human, Keyring, Store,
    chat_routing::{admin, public_origin},
    work::log,
};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

#[derive(Serialize, Deserialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub label: String,
    pub team_id: Option<Uuid>,
    pub org_id: String,
    pub bot_id: String,
    pub origin: String,
}

pub(crate) fn identifier(value: &str) -> bool {
    (1..=256).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

impl Plan {
    pub fn target(&self) -> String {
        format!("{}/api/v1/ingress/webex/{}", self.origin, self.id)
    }

    pub fn name(&self) -> String {
        format!("OpenEmployee-{}", self.id)
    }

    pub fn preview(&self) -> Result<Value, Error> {
        if self.id.is_nil()
            || self.team_id.is_some_and(|t| t.is_nil())
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
            || !(1..=80).contains(&self.label.chars().count())
            || !identifier(&self.org_id)
            || !identifier(&self.bot_id)
            || !public_origin(&self.origin)
        {
            return Err(Error::Invalid("Webex bot details"));
        }
        let review = json!({"plan":self,"webhook":{"name":self.name(),"targetUrl":self.target(),
            "resource":"messages","event":"created","filter":"roomType=direct"}});
        Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
    }
}

#[derive(sqlx::FromRow, Serialize)]
pub struct Registration {
    #[sqlx(flatten)]
    pub plan: Plan,
    pub state: String,
    pub webhook_id: Option<String>,
}

pub struct Access {
    pub plan: Plan,
    pub webhook_id: Option<String>,
    pub token: Zeroizing<String>,
    pub secret: Zeroizing<String>,
}

pub enum Outcome<'a> {
    Confirmed(&'a str),
    Uncertain,
    RejectedBeforePost,
}

const COLUMNS: &str = "SELECT c.id,c.label,c.team_id,w.origin,w.org_id,w.bot_id,w.webhook_id,
    CASE WHEN c.enabled OR w.state='rejected' THEN w.state ELSE 'revoked' END AS state";
const FROM: &str =
    " FROM connections c JOIN webex_ingress w ON w.connection_id=c.id WHERE c.provider='webex'";

impl Store {
    /// Recheck the exact subscription and access after the provider reads.
    pub async fn intake_webex(
        &self,
        access: &Access,
        actor: &str,
        conversation: &str,
        event: &str,
        text: &str,
    ) -> Result<crate::IntakeReceipt, Error> {
        let plan = &access.plan;
        let webhook = access.webhook_id.as_deref().ok_or(Error::Denied)?;
        if ![actor, conversation, event].into_iter().all(identifier)
            || actor == plan.bot_id
            || text.len() > 16_384
            || text.trim().is_empty()
        {
            return Err(Error::Invalid("Webex direct message"));
        }
        let digest = sha256(&canonical_json(&json!([
            plan.org_id,
            plan.bot_id,
            webhook,
            actor,
            conversation,
            event,
            text
        ])));
        let input = crate::chat_routing::direct::Message {
            provider: "webex",
            title: "Request from Webex",
            connection: plan.id,
            actor,
            conversation,
            event,
            text,
            digest,
        };
        let mut tx = self.pool.begin().await?;
        input.lock(&mut tx).await?;
        let (seat,employee)=sqlx::query_as::<_,(Uuid,Uuid)>(
            "SELECT s.id,p.id FROM webex_direct_routes r
             JOIN webex_ingress i ON i.connection_id=r.connection_id
             JOIN connections c ON c.id=i.connection_id JOIN principals p ON p.id=r.employee_id
             JOIN seats s ON s.id=r.seat_id JOIN principals w ON w.id=s.principal_id
             WHERE c.id=$1 AND c.provider='webex' AND c.enabled AND c.secret IS NOT NULL
               AND i.org_id=$2 AND i.bot_id=$3 AND i.state='ready' AND i.webhook_id=$4
               AND r.external_actor=$5 AND r.conversation=$6 AND c.team_id IS NOT DISTINCT FROM $7
               AND i.audience=$8 AND p.enabled AND p.kind IN ('employee','admin') AND w.enabled
               AND (c.team_id IS NULL OR c.team_id=s.team_id)
               AND (s.company_requests OR seat_request_granted(s.id,p.id)) FOR SHARE OF c,i,r,p,s,w")
            .bind(plan.id).bind(&plan.org_id).bind(&plan.bot_id).bind(webhook)
            .bind(actor).bind(conversation).bind(plan.team_id).bind(plan.target())
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        input.save(tx, seat, employee).await
    }

    pub async fn webex_setups(&self, human: &Human) -> Result<Vec<Registration>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let rows = sqlx::QueryBuilder::new(COLUMNS)
            .push(FROM)
            .push(" ORDER BY w.created_at DESC,c.id LIMIT 100")
            .build_query_as()
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// Return a new secret exactly once. An identical completed setup is
    /// idempotent; any other previous attempt can only be read back.
    pub async fn reserve_webex(
        &self,
        human: &Human,
        plan: &Plan,
        digest: &str,
        token: &str,
        key: &Keyring,
    ) -> Result<Option<Zeroizing<String>>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        if plan.preview()?["digest"] != digest {
            return Err(Error::Conflict("Review the current Webex settings again."));
        }
        if !(1..=8192).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Invalid("Webex credential"));
        }
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("webex-bot:{}", plan.bot_id))
            .execute(&mut *tx)
            .await?;
        let previous:Option<(Uuid,String,String)>=sqlx::query_as(
            "SELECT w.connection_id,w.digest,w.state FROM webex_ingress w
             JOIN connections c ON c.id=w.connection_id WHERE w.bot_id=$1 AND c.enabled FOR UPDATE OF c,w")
            .bind(&plan.bot_id).fetch_optional(&mut *tx).await?;
        if let Some((id, old, state)) = previous {
            if id == plan.id && old == digest && state == "ready" {
                tx.commit().await?;
                return Ok(None);
            }
            return Err(Error::Conflict(
                "Check the existing Webex setup before creating another webhook.",
            ));
        }
        let secret = Zeroizing::new(hex::encode(Keyring::generate().as_ref()));
        let credentials = Zeroizing::new(format!("{} {token}", secret.as_str()));
        let encrypted = key.seal("webex-bot", plan.id, &credentials)?;
        let created = sqlx::query(
            "INSERT INTO connections(id,provider,label,team_id,endpoint,secret)
             SELECT $1,'webex',$2,$3,'https://webexapis.com/v1',$4
             WHERE ($3::uuid IS NULL OR EXISTS(SELECT 1 FROM teams WHERE id=$3))
               AND NOT EXISTS(SELECT 1 FROM slack_app_setups WHERE id=$1)
             ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(&plan.label)
        .bind(plan.team_id)
        .bind(encrypted)
        .execute(&mut *tx)
        .await?;
        if created.rows_affected() != 1 {
            return Err(Error::Conflict("Check the Webex connection ID and team."));
        }
        sqlx::query(
            "INSERT INTO webex_ingress(connection_id,org_id,bot_id,origin,audience,digest,state)
             VALUES ($1,$2,$3,$4,$5,$6,'pending')",
        )
        .bind(plan.id)
        .bind(&plan.org_id)
        .bind(&plan.bot_id)
        .bind(&plan.origin)
        .bind(plan.target())
        .bind(digest)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id(),
            None,
            "webex.submission_reserved",
            json!({"connection":plan.id,"digest":digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(Some(secret))
    }

    pub async fn finish_webex(
        &self,
        human: &Human,
        id: Uuid,
        digest: &str,
        outcome: Outcome<'_>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let (state, webhook) = match outcome {
            Outcome::Confirmed(hook) if identifier(hook) => ("ready", Some(hook)),
            Outcome::Confirmed(_) => return Err(Error::Invalid("Webex webhook ID")),
            Outcome::Uncertain => ("uncertain", None),
            Outcome::RejectedBeforePost => ("rejected", None),
        };
        let row: Option<(String,Option<String>)> = sqlx::query_as(
            "SELECT w.state,w.webhook_id FROM webex_ingress w JOIN connections c ON c.id=w.connection_id
             WHERE c.id=$1 AND w.digest=$2 AND c.provider='webex' AND c.enabled AND c.secret IS NOT NULL
             FOR UPDATE OF c,w")
            .bind(id).bind(digest).fetch_optional(&mut *tx).await?;
        match row {
            Some((prior, old)) if prior == state && old.as_deref() == webhook => {
                tx.commit().await?;
                return Ok(());
            }
            Some((prior, _))
                if prior == "pending" || (prior == "uncertain" && webhook.is_some()) => {}
            _ => return Err(Error::Conflict("Check the existing Webex registration.")),
        }
        sqlx::query("UPDATE webex_ingress SET state=$2,webhook_id=$3 WHERE connection_id=$1")
            .bind(id)
            .bind(state)
            .bind(webhook)
            .execute(&mut *tx)
            .await?;
        if state == "rejected" {
            sqlx::query("UPDATE connections SET enabled=false,secret=NULL WHERE id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        log(
            &mut tx,
            human.id(),
            None,
            "webex.submission_checked",
            json!({"connection":id,"state":state}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Only an administrator can recover a pending registration. Ingress
    /// uses a separate query state and cannot act on unconfirmed webhooks.
    pub async fn webex_recovery(
        &self,
        human: &Human,
        id: Uuid,
        key: &Keyring,
    ) -> Result<Access, Error> {
        self.webex_credentials(Some(human), id, key).await
    }

    pub async fn webex_receiver(&self, id: Uuid, key: &Keyring) -> Result<Access, Error> {
        self.webex_credentials(None, id, key).await
    }

    async fn webex_credentials(
        &self,
        recovery: Option<&Human>,
        id: Uuid,
        key: &Keyring,
    ) -> Result<Access, Error> {
        #[derive(sqlx::FromRow)]
        struct Sealed {
            #[sqlx(flatten)]
            item: Registration,
            secret: Vec<u8>,
            digest: String,
            audience: String,
        }
        let mut tx = self.pool.begin().await?;
        if let Some(human) = recovery {
            admin(&mut tx, human).await?;
        }
        let sealed: Sealed = sqlx::QueryBuilder::new(COLUMNS)
            .push(",c.secret,w.digest,w.audience")
            .push(FROM)
            .push(" AND c.enabled AND c.secret IS NOT NULL AND c.id=")
            .push_bind(id)
            .push(if recovery.is_some() {
                " AND w.state IN ('pending','uncertain')"
            } else {
                " AND w.state='ready'"
            })
            .build_query_as()
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let plan = sealed.item.plan;
        if sealed.audience != plan.target() || plan.preview()?["digest"] != sealed.digest {
            return Err(Error::Denied);
        }
        let value = key.open("webex-bot", id, &sealed.secret)?;
        let (secret, token) = value
            .split_once(' ')
            .ok_or(Error::Invalid("Webex credentials"))?;
        tx.commit().await?;
        Ok(Access {
            plan,
            webhook_id: sealed.item.webhook_id,
            token: Zeroizing::new(token.into()),
            secret: Zeroizing::new(secret.into()),
        })
    }
}
