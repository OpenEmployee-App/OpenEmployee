use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    Error, Keyring, Store,
    live::controls,
    work::{Tx, can_review, log},
};

#[derive(FromRow, PartialEq, Eq)]
pub struct DeliveryRoute {
    pub endpoint: String,
    pub channel: String,
    pub thread: String,
    pub external_actor: String,
    pub result: String,
    connection: Uuid,
    credential: Vec<u8>,
    reviewer: Uuid,
    team: Uuid,
}

pub struct SlackDelivery {
    pub task_id: Uuid,
    pub route: DeliveryRoute,
    token: Uuid,
}

impl SlackDelivery {
    pub fn credential(&self, key: Option<&Keyring>) -> Result<Zeroizing<String>, Error> {
        key.ok_or(Error::Invalid("credential key unavailable"))?
            .open("connector", self.route.connection, &self.route.credential)
    }

    pub fn client_message_id(&self) -> Uuid {
        self.task_id
    }
}

async fn route(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<DeliveryRoute>, Error> {
    let current: Option<DeliveryRoute> = sqlx::query_as("SELECT c.endpoint,r.channel,r.thread_id AS thread,r.external_actor,coalesce(o.shared_result,'') AS result,
        c.id AS connection,c.secret AS credential,o.reviewed_by AS reviewer,s.team_id AS team
        FROM tasks t JOIN seats s ON s.id=t.seat_id JOIN task_outcomes o ON o.task_id=t.id AND o.revision=t.revision
        JOIN task_reply_routes r ON r.task_id=t.id JOIN principals requester ON requester.id=t.requester_id
        JOIN slack_ingress i ON i.connection_id=r.connection_id JOIN connections c ON c.id=i.connection_id
        JOIN slack_actor_links a ON a.connection_id=c.id AND a.external_id=r.external_actor AND a.employee_id=t.requester_id
        JOIN slack_deliveries j ON j.task_id=t.id AND j.revision=t.revision
        WHERE t.id=$1 AND t.state='done' AND requester.enabled AND o.reviewed_by IS NOT NULL
        AND task_knowledge_readable(t.id,t.requester_id) AND task_knowledge_readable(t.id,o.reviewed_by)
        AND task_knowledge_current(t.id)
        AND r.provider='slack' AND r.withdrawn_at IS NULL AND i.deliver_results AND c.enabled AND c.secret IS NOT NULL AND NOT s.paused
        AND (c.team_id IS NULL OR c.team_id=s.team_id)")
        .bind(id).fetch_optional(&mut **tx).await?;
    let Some(mut route) = current else {
        return Ok(None);
    };
    if route.result.is_empty() {
        let Some(message) = crate::result_files::notice(tx, id, "slack").await? else {
            return Ok(None);
        };
        route.result = message;
    }
    Ok(Some(route))
}

async fn still_authorized(tx: &mut Tx<'_>, item: &SlackDelivery) -> Result<bool, Error> {
    Ok(route(tx, item.task_id).await?.as_ref() == Some(&item.route)
        && controls(tx).await?.allows_effect("chat.result.deliver")
        && can_review(tx, item.route.reviewer, item.route.team).await?)
}

pub(crate) async fn enqueue(tx: &mut Tx<'_>, task: Uuid, revision: i64) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO slack_deliveries(task_id,revision,state)
        SELECT $1,$2,CASE WHEN r.withdrawn_at IS NULL THEN 'queued' ELSE 'blocked' END FROM task_reply_routes r
        JOIN slack_ingress s ON s.connection_id=r.connection_id
        WHERE r.task_id=$1 AND r.provider='slack' AND s.deliver_results ON CONFLICT DO NOTHING",
    )
    .bind(task)
    .bind(revision)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

impl Store {
    pub async fn claim_slack_delivery(&self) -> Result<Option<SlackDelivery>, Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE slack_deliveries SET state='uncertain',token=NULL
            WHERE state='sending' AND lease_until<=clock_timestamp()",
        )
        .execute(&mut *tx)
        .await?;
        let id:Option<Uuid>=sqlx::query_scalar("SELECT task_id FROM slack_deliveries
            WHERE (state='queued' AND ready_at<=clock_timestamp()) OR (state='reserved' AND lease_until<=clock_timestamp())
            ORDER BY ready_at,task_id FOR UPDATE SKIP LOCKED LIMIT 1").fetch_optional(&mut *tx).await?;
        let Some(task_id) = id else {
            // A quiet queue can still have expired sends to reconcile.
            tx.commit().await?;
            return Ok(None);
        };
        let current = route(&mut tx, task_id).await?;
        let token = Uuid::new_v4();
        let Some(route) = current else {
            sqlx::query("UPDATE slack_deliveries SET state='blocked',token=NULL WHERE task_id=$1")
                .bind(task_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(None);
        };
        sqlx::query("UPDATE slack_deliveries SET state='reserved',token=$2,lease_until=clock_timestamp()+interval '75 seconds'
            WHERE task_id=$1").bind(task_id).bind(token).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Some(SlackDelivery {
            task_id,
            route,
            token,
        }))
    }

    pub async fn authorize_slack_chat(&self, item: &SlackDelivery) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        let queued: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM slack_deliveries WHERE task_id=$1 AND token=$2
            AND state='reserved' AND lease_until>clock_timestamp())",
        )
        .bind(item.task_id)
        .bind(item.token)
        .fetch_one(&mut *tx)
        .await?;
        let granted = queued && still_authorized(&mut tx, item).await?;
        tx.commit().await?;
        Ok(granted)
    }

    pub async fn journal_slack_post(
        &self,
        item: &SlackDelivery,
        channel: &str,
    ) -> Result<bool, Error> {
        if !openemployee_domain::valid_id(channel) || !channel.starts_with('D') {
            return Err(Error::Invalid("verified direct channel"));
        }
        let mut tx = self.pool.begin().await?;
        if !still_authorized(&mut tx, item).await? {
            return Ok(false);
        }
        let changed=sqlx::query("UPDATE slack_deliveries SET state='sending',channel=$3,
            lease_until=clock_timestamp()+interval '45 seconds' WHERE task_id=$1 AND token=$2 AND state='reserved'
            AND lease_until>clock_timestamp()")
            .bind(item.task_id).bind(item.token).bind(channel).execute(&mut *tx).await?;
        if changed.rows_affected() == 1 {
            log(
                &mut tx,
                item.route.reviewer,
                Some(item.task_id),
                "slack.result_journaled",
                json!({}),
            )
            .await?;
            // Both the reservation update and the journal can wait on locks.
            // Return false without committing if either outlasted the grant.
            if !still_authorized(&mut tx, item).await?
                || !sqlx::query_scalar::<_, bool>(
                    "SELECT lease_until>clock_timestamp() FROM slack_deliveries
                     WHERE task_id=$1 AND token=$2 AND state='sending'",
                )
                .bind(item.task_id)
                .bind(item.token)
                .fetch_one(&mut *tx)
                .await?
            {
                return Ok(false);
            }
        }
        tx.commit().await?;
        Ok(changed.rows_affected() == 1)
    }

    pub async fn defer_slack_delivery(
        &self,
        item: &SlackDelivery,
        reason: crate::ChatDeferral,
    ) -> Result<(), Error> {
        sqlx::query(
            "UPDATE slack_deliveries SET state=CASE WHEN $3::bigint IS NULL THEN 'blocked' ELSE 'queued' END,
             ready_at=clock_timestamp()+coalesce($3,0)*interval '1 second',token=NULL
             WHERE task_id=$1 AND token=$2 AND state='reserved'",
        )
        .bind(item.task_id)
        .bind(item.token)
        .bind(reason.delay())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn settle_slack_delivery(
        &self,
        item: SlackDelivery,
        message_ts: Option<String>,
    ) -> Result<(), Error> {
        if message_ts
            .as_deref()
            .is_some_and(|ts| !openemployee_domain::valid_id(ts))
        {
            return Err(Error::Invalid("Slack receipt"));
        }
        let mut tx = self.pool.begin().await?;
        let result=sqlx::query("UPDATE slack_deliveries SET state=CASE WHEN $3::text IS NULL THEN 'uncertain' ELSE 'verified' END,
            message_ts=$3,token=NULL WHERE task_id=$1 AND token=$2 AND state='sending'")
            .bind(item.task_id).bind(item.token).bind(&message_ts).execute(&mut *tx).await?;
        if result.rows_affected() != 1 {
            return Err(Error::Conflict("Slack delivery was fenced"));
        }
        log(
            &mut tx,
            item.route.reviewer,
            Some(item.task_id),
            if message_ts.is_some() {
                "slack.result_verified"
            } else {
                "slack.result_uncertain"
            },
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
