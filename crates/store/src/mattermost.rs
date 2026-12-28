//! A reviewed, encrypted Mattermost receiver. No worker operations or outbound grants.
use crate::{Error, Human, Keyring, Store, chat_routing::admin, work::log};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

mod poll;
#[cfg(test)]
mod tests;
pub use poll::{Failure, Lease, Message};

#[derive(Serialize, Deserialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub label: String,
    pub team_id: Uuid,
    pub approved_server: String,
    pub remote_team: String,
    pub bot_id: String,
}

pub fn identifier(id: &str) -> bool {
    id.len() == 26
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

pub fn approved_server(raw: &str) -> bool {
    let Ok(base) = url::Url::parse(raw) else {
        return false;
    };
    raw.len() <= 2048
        && base.scheme() == "https"
        && base.has_host()
        && base.username().is_empty()
        && base.password().is_none()
        && base.query().is_none()
        && base.fragment().is_none()
        && !base.host_str().is_some_and(|s| s.ends_with('.'))
        && raw == base.as_str().trim_end_matches('/')
        && (base.path() == "/"
            || base.path().split('/').skip(1).all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            }))
}

impl Plan {
    pub fn preview(&self) -> Result<Value, Error> {
        if self.id.is_nil()
            || self.team_id.is_nil()
            || self.label.trim() != self.label
            || !(1..=80).contains(&self.label.chars().count())
            || self.label.chars().any(char::is_control)
            || !identifier(&self.remote_team)
            || !identifier(&self.bot_id)
            || !approved_server(&self.approved_server)
        {
            return Err(Error::Invalid("Mattermost receiver settings"));
        }
        let review = json!({"plan":self,"scope":"mattermost.private_requests.v1"});
        Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
    }

    pub fn validate(&self, digest: &str, token: &str) -> Result<(), Error> {
        if self.preview()?["digest"] != digest {
            return Err(Error::Conflict(
                "Review the current Mattermost settings again.",
            ));
        }
        if !(1..=4096).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Invalid("Mattermost bot credential"));
        }
        Ok(())
    }
}

impl Store {
    pub async fn mattermost_status(&self, human: &Human) -> Result<Vec<Value>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let rows = sqlx::query_scalar(
            "SELECT jsonb_build_object('connection',c.id,'label',c.label,'server',c.endpoint,
              'remote_team',i.remote_team,'team_id',c.team_id,'bot_id',i.bot_id,'enabled',c.enabled,
              'routes',coalesce((SELECT jsonb_agg(jsonb_build_object('actor',r.external_actor,
                'conversation',r.conversation,'employee',r.employee_id,'seat',r.seat_id,
                'failure',r.failure,'revision',r.revision,'cursor_ms',r.cursor_ms,
                'next_poll',r.next_poll) ORDER BY r.conversation)
                FROM mattermost_direct_routes r WHERE r.connection_id=c.id),'[]'::jsonb))
             FROM connections c JOIN mattermost_ingress i ON c.id=i.connection_id
             WHERE c.provider='mattermost' ORDER BY c.enabled DESC,i.created_at DESC LIMIT 100",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    /// An explicit administrator restart excludes messages from the gap.
    pub async fn restart_mattermost(
        &self,
        human: &Human,
        connection: Uuid,
        conversation: &str,
        revision: i64,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let changed=sqlx::query(
            "UPDATE mattermost_direct_routes r SET start_ms=floor(extract(epoch FROM clock_timestamp())*1000),
                cursor_ms=0,lease_id=NULL,lease_until=NULL,failure=NULL,next_poll=now(),revision=r.revision+1
             FROM connections c,seats s,principals p,principals w
             WHERE r.connection_id=$1 AND r.conversation=$2 AND r.revision=$3
               AND r.failure IN ('authority','backlog','conflict','restore') AND c.id=r.connection_id
               AND c.provider='mattermost' AND c.enabled AND c.secret IS NOT NULL
               AND s.id=r.seat_id AND s.team_id=c.team_id AND w.id=s.principal_id AND w.enabled
               AND p.id=r.employee_id AND p.enabled AND p.kind IN ('admin','employee')
               AND (s.company_requests OR seat_request_granted(s.id,p.id))")
            .bind(connection).bind(conversation).bind(revision).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict(
                "Recheck the Mattermost route and requester permission.",
            ));
        }
        log(
            &mut tx,
            human.id(),
            None,
            "mattermost.restarted",
            json!({"connection":connection,"conversation":conversation,"revision":revision}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn register_mattermost(
        &self,
        human: &Human,
        plan: &Plan,
        digest: &str,
        token: &str,
        key: &Keyring,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        plan.validate(digest, token)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!(
                "mattermost:{}:{}",
                plan.approved_server, plan.bot_id
            ))
            .execute(&mut *tx)
            .await?;
        let existing:Option<(Uuid,String)>=sqlx::query_as(
            "SELECT c.id,i.digest FROM mattermost_ingress i JOIN connections c ON c.id=i.connection_id
             WHERE c.endpoint=$1 AND i.bot_id=$2 AND c.enabled FOR UPDATE OF c,i")
            .bind(&plan.approved_server).bind(&plan.bot_id).fetch_optional(&mut *tx).await?;
        if let Some((id, old)) = existing {
            if id == plan.id && old == digest {
                tx.commit().await?;
                return Ok(());
            }
            return Err(Error::Conflict(
                "This Mattermost bot already has an enabled connection.",
            ));
        }
        let sealed = key.seal(&format!("mattermost/{digest}"), plan.id, token)?;
        let created = sqlx::query(
            "INSERT INTO connections(id,provider,label,team_id,endpoint,secret)
            SELECT $1,'mattermost',$2,$3,$4,$5 WHERE EXISTS(SELECT FROM teams WHERE id=$3)
              AND NOT EXISTS(SELECT FROM slack_app_setups WHERE id=$1)
            ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(&plan.label)
        .bind(plan.team_id)
        .bind(&plan.approved_server)
        .bind(sealed)
        .execute(&mut *tx)
        .await?;
        if created.rows_affected() != 1 {
            return Err(Error::Conflict(
                "Check the Mattermost connection ID and team.",
            ));
        }
        sqlx::query("INSERT INTO mattermost_ingress(connection_id,remote_team,bot_id,digest) VALUES($1,$2,$3,$4)")
            .bind(plan.id).bind(&plan.remote_team).bind(&plan.bot_id).bind(digest).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id(),
            None,
            "mattermost.configured",
            json!({"connection":plan.id,"digest":digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
