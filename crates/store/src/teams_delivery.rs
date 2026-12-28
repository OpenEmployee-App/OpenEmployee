use openemployee_domain::valid_resource_part;
use serde::Deserialize;
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    Error, Human, Keyring, Store,
    live::controls,
    work::{Tx, can_review, current_human, log},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeamsResultRoute {
    pub object_id: Uuid,
    pub sender_id: Uuid,
    pub chat_id: String,
}

#[derive(PartialEq, Eq, FromRow)]
pub struct TeamsDestination {
    pub endpoint: String,
    pub tenant: Uuid,
    pub object_id: Uuid,
    pub sender_id: Uuid,
    pub chat_id: String,
    pub result: String,
    connection: Uuid,
    credential: Vec<u8>,
    requester: Uuid,
    reviewer: Uuid,
    team: Uuid,
}

pub struct TeamsDelivery {
    pub task_id: Uuid,
    pub destination: TeamsDestination,
    token: Uuid,
}

impl TeamsDelivery {
    pub fn credential(&self, key: Option<&Keyring>) -> Result<Zeroizing<String>, Error> {
        key.ok_or(Error::Invalid("credential key unavailable"))?
            .open(
                "connector",
                self.destination.connection,
                &self.destination.credential,
            )
    }
}

async fn destination(tx: &mut Tx<'_>, task: Uuid) -> Result<Option<TeamsDestination>, Error> {
    let found: Option<TeamsDestination> = sqlx::query_as(
        "SELECT c.endpoint,i.tenant,d.object_id,d.sender_id,d.chat_id,coalesce(o.shared_result,'') AS result,
                c.id AS connection,c.secret AS credential,requester.id AS requester,
                o.reviewed_by AS reviewer,s.team_id AS team
         FROM teams_deliveries j JOIN tasks t ON t.id=j.task_id AND t.revision=j.revision
         JOIN task_outcomes o ON o.task_id=t.id AND o.revision=t.revision
         JOIN seats s ON s.id=t.seat_id JOIN principals worker ON worker.id=s.principal_id
         JOIN principals requester ON requester.id=t.requester_id
         JOIN task_reply_routes r ON r.task_id=t.id
         JOIN teams_ingress i ON i.connection_id=r.connection_id
         JOIN connections c ON c.id=i.connection_id
         JOIN teams_actor_links l ON l.connection_id=c.id AND l.object_id::text=r.external_actor
         JOIN teams_result_routes d ON d.connection_id=c.id AND d.object_id=l.object_id
         WHERE t.id=$1 AND t.state='done' AND r.provider='teams' AND r.withdrawn_at IS NULL AND l.employee_id=requester.id
           AND task_knowledge_readable(t.id,t.requester_id) AND task_knowledge_readable(t.id,o.reviewed_by)
           AND task_knowledge_current(t.id)
           AND NOT s.paused AND worker.enabled AND requester.enabled
           AND c.enabled AND c.secret IS NOT NULL AND (c.team_id IS NULL OR c.team_id=s.team_id)
           AND o.reviewed_by IS NOT NULL",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(mut route) = found
        && controls(tx).await?.allows_effect("chat.result.deliver")
        && can_review(tx, route.reviewer, route.team).await?
    {
        if route.result.is_empty() {
            let Some(message) = crate::result_files::notice(tx, task, "teams").await? else {
                return Ok(None);
            };
            route.result = message;
        }
        return Ok(Some(route));
    }
    Ok(None)
}

pub(crate) async fn enqueue(tx: &mut Tx<'_>, task: Uuid, revision: i64) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO teams_deliveries(task_id,revision,state)
         SELECT $1,$2,CASE WHEN r.withdrawn_at IS NULL THEN 'queued' ELSE 'blocked' END FROM task_reply_routes r
         JOIN teams_result_routes d ON d.connection_id=r.connection_id AND d.object_id::text=r.external_actor
         WHERE r.task_id=$1 AND r.provider='teams' ON CONFLICT DO NOTHING",
    ).bind(task).bind(revision).execute(&mut **tx).await?;
    Ok(())
}

impl Store {
    pub async fn bind_teams_result(
        &self,
        human: &Human,
        connection: Uuid,
        input: TeamsResultRoute,
    ) -> Result<(), Error> {
        if !valid_resource_part(&input.chat_id)
            || input.object_id.is_nil()
            || input.sender_id.is_nil()
            || input.object_id == input.sender_id
        {
            return Err(Error::Invalid("Teams private chat binding"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let saved = sqlx::query(
            "INSERT INTO teams_result_routes(connection_id,object_id,sender_id,chat_id)
             SELECT c.id,l.object_id,$3,$4 FROM connections c JOIN teams_actor_links l ON l.connection_id=c.id
             WHERE c.id=$1 AND l.object_id=$2 AND c.enabled AND c.secret IS NOT NULL AND c.provider='teams'
             ON CONFLICT(connection_id,object_id) DO UPDATE SET sender_id=excluded.sender_id,chat_id=excluded.chat_id",
        ).bind(connection).bind(input.object_id).bind(input.sender_id).bind(input.chat_id).execute(&mut *tx).await?;
        if saved.rows_affected() != 1 {
            return Err(Error::NotFound);
        }
        log(
            &mut tx,
            human.id,
            None,
            "teams.result_route_bound",
            json!({"connection_id":connection,"object_id":input.object_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn unbind_teams_result(
        &self,
        human: &Human,
        connection: Uuid,
        object: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        sqlx::query("DELETE FROM teams_result_routes WHERE connection_id=$1 AND object_id=$2")
            .bind(connection)
            .bind(object)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            None,
            "teams.result_route_unbound",
            json!({"connection_id":connection,"object_id":object}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn claim_teams_delivery(&self) -> Result<Option<TeamsDelivery>, Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "UPDATE teams_deliveries SET state='uncertain',token=NULL
            WHERE state='sending' AND lease_until<=clock_timestamp()",
        )
        .execute(&mut *tx)
        .await?;
        let ready: Option<Uuid> = sqlx::query_scalar(
            "SELECT task_id FROM teams_deliveries
             WHERE (state='queued' AND ready_at<=clock_timestamp()) OR (state='reserved' AND lease_until<=clock_timestamp())
             ORDER BY ready_at,task_id FOR UPDATE SKIP LOCKED LIMIT 1",
        ).fetch_optional(&mut *tx).await?;
        let Some(task_id) = ready else {
            tx.commit().await?;
            return Ok(None);
        };
        let Some(destination) = destination(&mut tx, task_id).await? else {
            sqlx::query("UPDATE teams_deliveries SET state='blocked',token=NULL WHERE task_id=$1")
                .bind(task_id)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            return Ok(None);
        };
        let token = Uuid::new_v4();
        sqlx::query("UPDATE teams_deliveries SET state='reserved',token=$2,lease_until=clock_timestamp()+interval '60 seconds'
            WHERE task_id=$1").bind(task_id).bind(token).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Some(TeamsDelivery {
            task_id,
            destination,
            token,
        }))
    }

    pub async fn journal_teams_post(&self, item: &TeamsDelivery) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "SELECT s.id FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1 FOR UPDATE OF s",
        )
        .bind(item.task_id)
        .execute(&mut *tx)
        .await?;
        if destination(&mut tx, item.task_id).await?.as_ref() != Some(&item.destination) {
            return Ok(false);
        }
        let saved = sqlx::query(
            "UPDATE teams_deliveries SET state='sending',lease_until=clock_timestamp()+interval '30 seconds'
             WHERE task_id=$1 AND token=$2 AND state='reserved' AND lease_until>clock_timestamp()",
        ).bind(item.task_id).bind(item.token).execute(&mut *tx).await?;
        if saved.rows_affected() == 1 {
            log(
                &mut tx,
                item.destination.reviewer,
                Some(item.task_id),
                "teams.result_journaled",
                json!({}),
            )
            .await?;
            // Recheck the approved file, route and lease after the last write.
            if destination(&mut tx, item.task_id).await?.as_ref() != Some(&item.destination)
                || !sqlx::query_scalar::<_, bool>(
                    "SELECT lease_until>clock_timestamp() FROM teams_deliveries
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
        Ok(saved.rows_affected() == 1)
    }

    pub async fn defer_teams_delivery(
        &self,
        item: &TeamsDelivery,
        reason: crate::ChatDeferral,
    ) -> Result<(), Error> {
        sqlx::query(
            "UPDATE teams_deliveries SET state=CASE WHEN $3::bigint IS NULL THEN 'blocked' ELSE 'queued' END,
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

    pub async fn settle_teams_delivery(
        &self,
        item: TeamsDelivery,
        receipt: Option<String>,
    ) -> Result<(), Error> {
        if receipt
            .as_deref()
            .is_some_and(|id| !valid_resource_part(id))
        {
            return Err(Error::Invalid("Teams message receipt"));
        }
        let mut tx = self.pool.begin().await?;
        let saved=sqlx::query("UPDATE teams_deliveries SET state=CASE WHEN $3::text IS NULL THEN 'uncertain' ELSE 'verified' END,
            message_id=$3,token=NULL WHERE task_id=$1 AND token=$2 AND state='sending'")
            .bind(item.task_id).bind(item.token).bind(&receipt).execute(&mut *tx).await?;
        if saved.rows_affected() != 1 {
            return Err(Error::Conflict("Teams delivery was fenced"));
        }
        let event = if receipt.is_some() {
            "teams.result_verified"
        } else {
            "teams.result_uncertain"
        };
        log(
            &mut tx,
            item.destination.reviewer,
            Some(item.task_id),
            event,
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
