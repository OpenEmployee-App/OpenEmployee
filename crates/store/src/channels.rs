use openemployee_domain::{canonical_json, sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    Error, Human, Keyring, Store, TaskView,
    work::{current_human, log},
};

/// Pre-dispatch only. Journaled messages must instead be settled or reconciled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatDeferral {
    Blocked,
    RetryAfter(u32),
}

impl ChatDeferral {
    pub(crate) fn delay(self) -> Option<i64> {
        match self {
            Self::Blocked => None,
            Self::RetryAfter(seconds) => Some(i64::from(seconds.max(30))),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlackConfig {
    pub workspace: String,
    pub signing_secret: String,
    #[serde(default)]
    pub deliver_results: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlackBinding {
    pub external_user: String,
    pub employee_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlackRoute {
    pub channel: String,
    pub seat_id: Uuid,
}

#[derive(FromRow)]
pub struct SlackAccess {
    pub workspace: String,
    signing_secret: Vec<u8>,
}

impl SlackAccess {
    pub fn secret(&self, key: &Keyring, connection: Uuid) -> Result<Zeroizing<String>, Error> {
        key.open_extension("slack.ingress", connection, &self.signing_secret)
    }
}

// Created by the trusted transport after verifying the signature and event schema.
pub struct SlackIntake {
    pub connection: Uuid,
    pub workspace: String,
    pub event_id: String,
    pub actor: String,
    pub channel: String,
    pub thread: String,
    pub text: String,
}

#[derive(Serialize)]
pub struct IntakeReceipt {
    pub task_id: Uuid,
    pub duplicate: bool,
}

// Keep provenance, but do not allow a later remapping to reactivate an old thread.
pub(crate) async fn prepare_route(
    tx: &mut crate::work::Tx<'_>,
    connection: Uuid,
    channel: &str,
    seat: Uuid,
) -> Result<(), Error> {
    sqlx::query("SELECT id FROM connections WHERE id=$1 AND enabled FOR UPDATE")
        .bind(connection)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    sqlx::query(
        "UPDATE task_reply_routes r SET withdrawn_at=clock_timestamp() FROM tasks t
         WHERE t.id=r.task_id AND r.connection_id=$1 AND r.channel=$2 AND t.seat_id<>$3
           AND r.withdrawn_at IS NULL AND r.provider IN ('slack','teams')",
    )
    .bind(connection)
    .bind(channel)
    .bind(seat)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

impl Store {
    /// Check the transport-owned route before using an employee's request.
    /// Callers hold the current seat and task for the duration of the decision.
    pub async fn request_connection_in(
        tx: &mut crate::work::Tx<'_>,
        task: Uuid,
        seat: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        // The route and original authenticated event must agree. If only the
        // event survives, the transport-specific join below still denies use.
        let mut origins: Vec<(String, Uuid)> = sqlx::query_as(
            "SELECT provider,connection_id FROM task_reply_routes WHERE task_id=$1
             UNION SELECT provider,connection FROM intake
             WHERE task_id=$1 AND provider IN ('slack','teams') LIMIT 2",
        )
        .bind(task)
        .fetch_all(&mut **tx)
        .await?;
        let Some((provider, connection)) = origins.pop() else {
            return Ok(None);
        };
        if !origins.is_empty() {
            return Err(Error::Denied);
        }
        if !matches!(provider.as_str(), "slack" | "teams") {
            return Ok(Some(connection));
        }
        // Lock the connection before the transport mapping, like a rebind.
        sqlx::query(
            "SELECT 1 FROM connections c JOIN seats s ON s.id=$2
                JOIN tasks t ON t.seat_id=s.id JOIN principals h ON h.id=t.requester_id
                JOIN principals worker ON worker.id=s.principal_id AND worker.enabled
             WHERE c.id=$1 AND c.enabled AND c.provider=$3 AND t.id=$4
               AND (c.team_id IS NULL OR c.team_id=s.team_id)
               AND h.enabled AND h.kind IN ('admin','employee')
               AND (s.company_requests OR seat_request_granted(s.id,h.id))
             FOR SHARE OF c,h,worker",
        )
        .bind(connection)
        .bind(seat)
        .bind(&provider)
        .bind(task)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        let query = if provider == "slack" {
            "SELECT 1 FROM task_reply_routes r JOIN tasks t ON t.id=r.task_id
             JOIN slack_ingress i ON i.connection_id=r.connection_id
             JOIN slack_actor_links a ON a.connection_id=r.connection_id
                  AND a.external_id=r.external_actor AND a.employee_id=t.requester_id
             JOIN slack_intake_routes p ON p.connection_id=r.connection_id
                  AND p.channel=r.channel AND p.seat_id=t.seat_id
             WHERE r.task_id=$1 AND r.connection_id=$2 AND r.provider='slack'
               AND r.withdrawn_at IS NULL FOR SHARE OF r,a,p,i"
        } else {
            "SELECT 1 FROM task_reply_routes r JOIN tasks t ON t.id=r.task_id
             JOIN teams_ingress i ON i.connection_id=r.connection_id
             JOIN teams_actor_links a ON a.connection_id=r.connection_id
                  AND a.object_id::text=r.external_actor AND a.employee_id=t.requester_id
             JOIN teams_intake_routes p ON p.connection_id=r.connection_id
                  AND p.conversation=r.channel AND p.seat_id=t.seat_id
             WHERE r.task_id=$1 AND r.connection_id=$2 AND r.provider='teams'
               AND r.withdrawn_at IS NULL FOR SHARE OF r,a,p,i"
        };
        sqlx::query(query)
            .bind(task)
            .bind(connection)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::Denied)?;
        Ok(Some(connection))
    }

    pub async fn configure_slack(
        &self,
        human: &Human,
        id: Uuid,
        mut cfg: SlackConfig,
        key: &Keyring,
    ) -> Result<(), Error> {
        if !valid_id(&cfg.workspace) {
            return Err(Error::Invalid("Slack workspace"));
        }
        let value = Zeroizing::new(std::mem::take(&mut cfg.signing_secret));
        let secret = key.seal_extension("slack.ingress", id, &value)?;
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let changed = sqlx::query(
            "INSERT INTO slack_ingress(connection_id,workspace,signing_secret,deliver_results)
            SELECT id,$2,$3,$4 FROM connections WHERE id=$1 AND provider='slack' AND enabled
            ON CONFLICT(connection_id) DO UPDATE SET signing_secret=excluded.signing_secret,
                deliver_results=excluded.deliver_results
            WHERE slack_ingress.workspace=excluded.workspace",
        )
        .bind(id)
        .bind(cfg.workspace)
        .bind(secret)
        .bind(cfg.deliver_results)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict(
                "connection is unavailable or bound to a different workspace",
            ));
        }
        log(
            &mut tx,
            human.id,
            None,
            "slack.ingress_configured",
            json!({"connection":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn bind_slack_actor(
        &self,
        human: &Human,
        id: Uuid,
        cfg: SlackBinding,
    ) -> Result<(), Error> {
        if !valid_id(&cfg.external_user) {
            return Err(Error::Invalid("Slack user identifier"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        crate::cards::fence_rebind(&mut tx, id, &cfg.external_user, cfg.employee_id).await?;
        let changed = sqlx::query(
            "INSERT INTO slack_actor_links(connection_id,external_id,employee_id)
            SELECT $1,$2,id FROM principals WHERE id=$3 AND enabled AND kind IN ('employee','admin') FOR SHARE
            ON CONFLICT(connection_id,external_id) DO UPDATE SET employee_id=excluded.employee_id",
        )
        .bind(id)
        .bind(&cfg.external_user)
        .bind(cfg.employee_id)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            human.id,
            None,
            "slack.actor_linked",
            json!({"connection":id,"employee":cfg.employee_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn route_slack(&self, human: &Human, id: Uuid, cfg: SlackRoute) -> Result<(), Error> {
        if !valid_id(&cfg.channel) {
            return Err(Error::Invalid("Slack channel identifier"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        prepare_route(&mut tx, id, &cfg.channel, cfg.seat_id).await?;
        let changed = sqlx::query(
            "INSERT INTO slack_intake_routes(connection_id,channel,seat_id)
            SELECT c.id,$2,s.id FROM connections c CROSS JOIN seats s
            WHERE c.id=$1 AND c.enabled AND s.id=$3 AND (c.team_id IS NULL OR c.team_id=s.team_id)
            ON CONFLICT(connection_id,channel) DO UPDATE SET seat_id=excluded.seat_id",
        )
        .bind(id)
        .bind(&cfg.channel)
        .bind(cfg.seat_id)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            human.id,
            None,
            "slack.channel_routed",
            json!({"connection":id,"seat":cfg.seat_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn slack_access(&self, connection: Uuid) -> Result<SlackAccess, Error> {
        sqlx::query_as(
            "SELECT s.workspace,s.signing_secret FROM slack_ingress s
            JOIN connections c ON c.id=s.connection_id WHERE c.id=$1 AND c.enabled",
        )
        .bind(connection)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::NotFound)
    }

    pub async fn intake_slack(&self, input: SlackIntake) -> Result<IntakeReceipt, Error> {
        if ![
            &input.workspace,
            &input.event_id,
            &input.actor,
            &input.channel,
            &input.thread,
        ]
        .into_iter()
        .all(|id| valid_id(id))
            || input.text.trim().is_empty()
            || input.text.len() > 16_384
        {
            return Err(Error::Invalid("Slack intake"));
        }
        let digest = sha256(&canonical_json(&json!([
            input.workspace,
            input.actor,
            input.channel,
            input.thread,
            input.text
        ])));
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("slack:{}:{}", input.connection, input.event_id))
            .execute(&mut *tx)
            .await?;
        if let Some((found, id)) = sqlx::query_as::<_, (String, Uuid)>(
            "SELECT input_digest,task_id FROM intake
            WHERE provider='slack' AND connection=$1 AND event_id=$2",
        )
        .bind(input.connection)
        .bind(&input.event_id)
        .fetch_optional(&mut *tx)
        .await?
        {
            if found != digest {
                return Err(Error::Conflict("Slack event ID has different content"));
            }
            tx.commit().await?;
            return Ok(IntakeReceipt {
                task_id: id,
                duplicate: true,
            });
        }
        let (seat, human): (Uuid, Uuid) = sqlx::query_as(
            "SELECT s.id,p.id FROM slack_intake_routes r
            JOIN slack_ingress i ON i.connection_id=r.connection_id
            JOIN connections c ON c.id=i.connection_id
            JOIN slack_actor_links a ON a.connection_id=c.id
            JOIN principals p ON p.id=a.employee_id
            JOIN seats s ON s.id=r.seat_id JOIN principals executor ON executor.id=s.principal_id
            WHERE c.id=$1 AND i.workspace=$2 AND r.channel=$3 AND a.external_id=$4
            AND c.enabled AND executor.enabled AND p.enabled AND p.kind IN ('admin','employee')
            AND (c.team_id IS NULL OR c.team_id=s.team_id)
            AND (s.company_requests OR seat_request_granted(s.id,p.id)) FOR SHARE OF c,p,s",
        )
        .bind(input.connection)
        .bind(input.workspace)
        .bind(&input.channel)
        .bind(&input.actor)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let id = Uuid::new_v4();
        let summary = "Request from Slack";
        let mut task:TaskView=sqlx::query_as("INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
            VALUES($1,$2,$3,$4,$5,'queued') RETURNING id,seat_id,title,state,revision,created_at,updated_at")
            .bind(id).bind(seat).bind(human).bind(summary)
            .bind(json!({"source":"slack","request":input.text})).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO intake(provider,connection,event_id,input_digest,task_id) VALUES('slack',$1,$2,$3,$4)")
            .bind(input.connection).bind(input.event_id).bind(digest).bind(id).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO task_reply_routes VALUES($1,'slack',$2,$3,$4,$5)")
            .bind(id)
            .bind(input.connection)
            .bind(input.channel)
            .bind(input.thread)
            .bind(input.actor)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human,
            Some(task.id),
            "task.assigned",
            json!({"source":"slack","seat_id":seat}),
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
