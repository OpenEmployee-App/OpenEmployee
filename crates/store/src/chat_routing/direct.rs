//! Persist a verified one-to-one message, including its transport-owned route.
use crate::{
    Error, IntakeReceipt,
    work::{Tx, log},
};
use serde_json::json;
use uuid::Uuid;

pub(crate) struct Message<'a> {
    pub provider: &'static str,
    pub title: &'static str,
    pub connection: Uuid,
    pub actor: &'a str,
    pub conversation: &'a str,
    pub event: &'a str,
    pub text: &'a str,
    pub digest: String,
}

impl Message<'_> {
    pub async fn lock(&self, tx: &mut Tx<'_>) -> Result<(), Error> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!(
                "{}:{}:{}",
                self.provider, self.connection, self.event
            ))
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// Call only after locking this event and rechecking the current route,
    /// employee and seat in the same transaction, including on redelivery.
    pub async fn save(
        self,
        mut tx: Tx<'_>,
        seat: Uuid,
        employee: Uuid,
    ) -> Result<IntakeReceipt, Error> {
        let receipt = self.stage(&mut tx, seat, employee).await?;
        tx.commit().await?;
        Ok(receipt)
    }

    /// A polling adapter commits the page and its cursor together.
    pub async fn stage(
        self,
        tx: &mut Tx<'_>,
        seat: Uuid,
        employee: Uuid,
    ) -> Result<IntakeReceipt, Error> {
        if let Some((prior,id))=sqlx::query_as::<_,(String,Uuid)>(
            "SELECT input_digest,task_id FROM intake WHERE provider=$1 AND connection=$2 AND event_id=$3")
            .bind(self.provider).bind(self.connection).bind(self.event).fetch_optional(&mut **tx).await? {
            if prior!=self.digest {return Err(Error::Conflict("Direct message changed after intake."));}
            return Ok(IntakeReceipt{task_id:id,duplicate:true});
        }
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO tasks(id,seat_id,requester_id,title,input,state) VALUES($1,$2,$3,$4,$5,'queued')")
            .bind(id).bind(seat).bind(employee).bind(self.title)
            .bind(json!({"source":self.provider,"request":self.text})).execute(&mut **tx).await?;
        sqlx::query("INSERT INTO intake(provider,connection,event_id,input_digest,task_id) VALUES($1,$2,$3,$4,$5)")
            .bind(self.provider).bind(self.connection).bind(self.event).bind(self.digest).bind(id)
            .execute(&mut **tx).await?;
        sqlx::query("INSERT INTO task_reply_routes(task_id,provider,connection_id,channel,thread_id,external_actor)
            VALUES($1,$2,$3,$4,$5,$6)")
            .bind(id).bind(self.provider).bind(self.connection).bind(self.conversation).bind(self.event)
            .bind(self.actor).execute(&mut **tx).await?;
        log(
            tx,
            employee,
            Some(id),
            "task.assigned",
            json!({"source":self.provider,"seat_id":seat}),
        )
        .await?;
        Ok(IntakeReceipt {
            task_id: id,
            duplicate: false,
        })
    }
}
