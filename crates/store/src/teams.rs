use openemployee_domain::{canonical_json, sha256};
use serde::Deserialize;
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    Error, Human, IntakeReceipt, Store,
    admin::checked_endpoint,
    work::{Tx, current_human, log},
};

const DEFAULT_KEYS: &str = "https://login.botframework.com/v1/.well-known/keys";

mod setup;
pub use setup::TeamsSetup;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamsConfig {
    pub tenant: Uuid,
    pub bot_app_id: Uuid,
    pub service_url: String,
    pub jwks_endpoint: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamsBinding {
    pub object_id: Uuid,
    pub employee_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamsRoute {
    pub conversation: String,
    pub seat_id: Uuid,
}

#[derive(FromRow)]
pub struct TeamsAccess {
    pub tenant: Uuid,
    pub bot_app_id: Uuid,
    pub service_url: String,
    pub jwks_endpoint: String,
}

pub struct TeamsIntake {
    pub connection: Uuid,
    pub tenant: Uuid,
    pub actor: Uuid,
    pub event_id: String,
    pub conversation: String,
    pub text: String,
}

fn sane(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

async fn require_admin(tx: &mut Tx<'_>, who: &Human) -> Result<(), Error> {
    if current_human(tx, who).await? != "admin" {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Store {
    pub async fn configure_teams(
        &self,
        human: &Human,
        connection: Uuid,
        body: TeamsConfig,
    ) -> Result<(), Error> {
        checked_endpoint(&body.service_url)?;
        let keys = checked_endpoint(body.jwks_endpoint.as_deref().unwrap_or(DEFAULT_KEYS))?;
        if body.tenant.is_nil() || body.bot_app_id.is_nil() {
            return Err(Error::Invalid("Teams tenant or bot application"));
        }
        let mut tx = self.pool.begin().await?;
        require_admin(&mut tx, human).await?;
        let changed=sqlx::query("INSERT INTO teams_ingress(connection_id,tenant,bot_app_id,service_url,jwks_endpoint)
            SELECT c.id,$2,$3,$4,$5 FROM connections c WHERE c.id=$1 AND c.enabled AND c.provider='teams'
            ON CONFLICT(connection_id) DO UPDATE SET service_url=excluded.service_url,jwks_endpoint=excluded.jwks_endpoint
            WHERE teams_ingress.tenant=excluded.tenant AND teams_ingress.bot_app_id=excluded.bot_app_id")
            .bind(connection).bind(body.tenant).bind(body.bot_app_id).bind(body.service_url).bind(keys.as_str())
            .execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict(
                "connection is unavailable or bound to a different Teams bot",
            ));
        }
        log(
            &mut tx,
            human.id,
            None,
            "teams.ingress_configured",
            json!({"connection_id":connection}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn bind_teams_actor(
        &self,
        human: &Human,
        connection: Uuid,
        body: TeamsBinding,
    ) -> Result<(), Error> {
        if body.object_id.is_nil() {
            return Err(Error::Invalid("Teams object ID"));
        }
        let mut tx = self.pool.begin().await?;
        require_admin(&mut tx, human).await?;
        crate::cards::fence_rebind(
            &mut tx,
            connection,
            &body.object_id.to_string(),
            body.employee_id,
        )
        .await?;
        let change=sqlx::query("INSERT INTO teams_actor_links(connection_id,object_id,employee_id)
          SELECT $1,$2,p.id FROM principals p WHERE p.id=$3 AND p.enabled AND p.kind IN ('admin','employee') FOR SHARE
          ON CONFLICT(connection_id,object_id) DO UPDATE SET employee_id=excluded.employee_id")
            .bind(connection).bind(body.object_id).bind(body.employee_id).execute(&mut *tx).await?;
        if change.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            human.id,
            None,
            "teams.actor_bound",
            json!({"connection_id":connection,"employee_id":body.employee_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn route_teams(
        &self,
        human: &Human,
        connection: Uuid,
        body: TeamsRoute,
    ) -> Result<(), Error> {
        if !sane(&body.conversation) {
            return Err(Error::Invalid("Teams conversation"));
        }
        let mut tx = self.pool.begin().await?;
        require_admin(&mut tx, human).await?;
        crate::channels::prepare_route(&mut tx, connection, &body.conversation, body.seat_id)
            .await?;
        let changed=sqlx::query("INSERT INTO teams_intake_routes(connection_id,conversation,seat_id)
            SELECT c.id,$2,s.id FROM connections c CROSS JOIN seats s WHERE c.id=$1 AND c.enabled AND s.id=$3
              AND (c.team_id IS NULL OR c.team_id=s.team_id)
            ON CONFLICT(connection_id,conversation) DO UPDATE SET seat_id=excluded.seat_id")
            .bind(connection).bind(body.conversation).bind(body.seat_id).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            human.id,
            None,
            "teams.conversation_routed",
            json!({"connection_id":connection,"seat_id":body.seat_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn teams_access(&self, connection: Uuid) -> Result<TeamsAccess, Error> {
        sqlx::query_as(
            "SELECT t.tenant,t.bot_app_id,t.service_url,t.jwks_endpoint FROM teams_ingress t
          JOIN connections c ON c.id=t.connection_id WHERE t.connection_id=$1 AND c.enabled AND c.provider='teams'",
        )
        .bind(connection)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::NotFound)
    }

    pub async fn intake_teams(&self, input: TeamsIntake) -> Result<IntakeReceipt, Error> {
        if !sane(&input.event_id)
            || !sane(&input.conversation)
            || input.text.trim().is_empty()
            || input.text.len() > 16_384
        {
            return Err(Error::Invalid("Teams activity"));
        }
        let identity = sha256(&canonical_json(&json!([
            input.tenant,
            input.actor,
            input.conversation,
            input.event_id,
            input.text
        ])));
        let event_key = sha256(&canonical_json(&json!([
            input.conversation,
            input.event_id
        ])));
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("teams:{}:{event_key}", input.connection))
            .execute(&mut *tx)
            .await?;
        if let Some((before, id)) = sqlx::query_as::<_, (String, Uuid)>(
            "SELECT input_digest,task_id FROM intake WHERE provider='teams'
            AND connection=$1 AND event_id=$2",
        )
        .bind(input.connection)
        .bind(&event_key)
        .fetch_optional(&mut *tx)
        .await?
        {
            if before != identity {
                return Err(Error::Conflict("Teams activity ID has different content"));
            }
            tx.commit().await?;
            return Ok(IntakeReceipt {
                task_id: id,
                duplicate: true,
            });
        }
        let (seat,human):(Uuid,Uuid)=sqlx::query_as("SELECT s.id,p.id FROM teams_intake_routes r
            JOIN teams_ingress i ON i.connection_id=r.connection_id
            JOIN connections c ON c.id=i.connection_id JOIN teams_actor_links a ON a.connection_id=c.id
            JOIN principals p ON p.id=a.employee_id JOIN seats s ON s.id=r.seat_id JOIN principals worker ON worker.id=s.principal_id
            WHERE c.id=$1 AND i.tenant=$2 AND r.conversation=$3 AND a.object_id=$4 AND c.enabled AND worker.enabled AND p.enabled
              AND p.kind IN ('admin','employee') AND (c.team_id IS NULL OR c.team_id=s.team_id)
              AND (s.company_requests OR seat_request_granted(s.id,p.id))
            FOR SHARE OF c,p,s")
            .bind(input.connection).bind(input.tenant).bind(&input.conversation).bind(input.actor)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let id = Uuid::new_v4();
        let mut task: crate::TaskView = sqlx::query_as(
            "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
            VALUES($1,$2,$3,'Request from Teams',$4,'queued')
            RETURNING id,seat_id,title,state,revision,created_at,updated_at",
        )
        .bind(id)
        .bind(seat)
        .bind(human)
        .bind(json!({"source":"teams","request":input.text}))
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO intake(provider,connection,event_id,input_digest,task_id) VALUES('teams',$1,$2,$3,$4)")
            .bind(input.connection).bind(event_key).bind(identity).bind(id).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO task_reply_routes VALUES($1,'teams',$2,$3,$4,$5)")
            .bind(id)
            .bind(input.connection)
            .bind(input.conversation)
            .bind(input.event_id)
            .bind(input.actor.to_string())
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human,
            Some(id),
            "task.assigned",
            json!({"source":"teams","seat_id":seat}),
        )
        .await?;
        crate::issue_publication::on_assignment(&mut tx, &mut task).await?;
        tx.commit().await?;
        Ok(IntakeReceipt {
            task_id: id,
            duplicate: false,
        })
    }
}
