use super::*;
use crate::{chat_routing::direct, work::Tx};
use zeroize::Zeroizing;

#[derive(sqlx::FromRow)]
struct Due {
    #[sqlx(flatten)]
    plan: Plan,
    digest: String,
    secret: Vec<u8>,
    external_actor: String,
    conversation: String,
    employee_id: Uuid,
    seat_id: Uuid,
    start_ms: i64,
    cursor_ms: i64,
    now_ms: i64,
    allowed: bool,
}

pub struct Lease {
    due: Due,
    lease: Uuid,
    pub token: Zeroizing<String>,
}

pub struct Message {
    pub event: String,
    pub text: String,
    pub created_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Authority,
    Backlog,
    Unavailable,
    Conflict,
}

impl Lease {
    pub fn plan(&self) -> &Plan {
        &self.due.plan
    }
    pub fn actor(&self) -> &str {
        &self.due.external_actor
    }
    pub fn channel(&self) -> &str {
        &self.due.conversation
    }
    pub fn lower_ms(&self) -> i64 {
        // Never replay pre-link history. Revisit five minutes of observed
        // time to admit late arrivals and same-millisecond posts by ID.
        self.due
            .start_ms
            .max(self.due.cursor_ms.saturating_sub(300_000))
    }
    pub fn upper_ms(&self) -> i64 {
        self.due.now_ms
    }

    async fn current(&self, tx: &mut Tx<'_>) -> Result<(), Error> {
        let plan = &self.due.plan;
        sqlx::query(
            "SELECT 1 FROM mattermost_direct_routes r JOIN mattermost_ingress i USING(connection_id)
             JOIN connections c ON c.id=i.connection_id JOIN principals p ON p.id=r.employee_id
             JOIN seats s ON s.id=r.seat_id JOIN principals w ON w.id=s.principal_id
             WHERE c.id=$1 AND r.conversation=$2 AND r.lease_id=$3 AND r.lease_until>clock_timestamp()
               AND r.external_actor=$4 AND r.employee_id=$5 AND r.seat_id=$6 AND c.team_id=$7
               AND c.endpoint=$8 AND i.remote_team=$9 AND i.bot_id=$10 AND i.digest=$11
               AND c.secret=$12 AND c.enabled AND c.provider='mattermost' AND s.team_id=c.team_id
               AND p.enabled AND p.kind IN ('employee','admin') AND w.enabled
               AND (s.company_requests OR seat_request_granted(s.id,p.id))
             FOR UPDATE OF r FOR SHARE OF i,c,p,s,w")
            .bind(plan.id).bind(self.channel()).bind(self.lease).bind(self.actor())
            .bind(self.due.employee_id).bind(self.due.seat_id).bind(plan.team_id)
            .bind(&plan.approved_server).bind(&plan.remote_team).bind(&plan.bot_id)
            .bind(&self.due.digest).bind(&self.due.secret)
            .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
        Ok(())
    }
}

impl Store {
    /// Reauthorize after listing the DM, before opening individual posts.
    pub async fn known_mattermost(
        &self,
        lease: &Lease,
        ids: &[String],
    ) -> Result<Vec<String>, Error> {
        if ids.len() > 400 || ids.iter().any(|id| !identifier(id)) {
            return Err(Error::Invalid("Mattermost message window"));
        }
        let mut tx = self.pool.begin().await?;
        lease.current(&mut tx).await?;
        let seen=sqlx::query_scalar(
            "SELECT event_id FROM intake WHERE provider='mattermost' AND connection=$1 AND event_id=ANY($2)")
            .bind(lease.plan().id).bind(ids).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(seen)
    }

    pub async fn finish_mattermost(
        &self,
        lease: &Lease,
        items: &[Message],
        more: bool,
    ) -> Result<usize, Error> {
        let mut tx = self.pool.begin().await?;
        lease.current(&mut tx).await?;
        let plan = lease.plan();
        let mut created = 0;
        if items.len() > 16 || more && items.is_empty() {
            return Err(Error::Invalid("Mattermost batch"));
        }
        for item in items {
            if !identifier(&item.event)
                || item.text.trim().is_empty()
                || item.text.len() > 16_384
                || item.text.contains('\0')
                || item.created_ms <= lease.lower_ms()
                || item.created_ms > lease.upper_ms()
            {
                return Err(Error::Invalid("Mattermost direct message"));
            }
            let input = direct::Message {
                provider: "mattermost",
                title: "Request from Mattermost",
                connection: plan.id,
                actor: lease.actor(),
                conversation: lease.channel(),
                event: &item.event,
                text: &item.text,
                digest: sha256(&canonical_json(&json!([
                    lease.due.digest,
                    lease.actor(),
                    lease.channel(),
                    item.event,
                    item.created_ms,
                    item.text
                ]))),
            };
            input.lock(&mut tx).await?;
            let receipt = input
                .stage(&mut tx, lease.due.seat_id, lease.due.employee_id)
                .await?;
            created += usize::from(!receipt.duplicate);
        }
        let updated=sqlx::query("UPDATE mattermost_direct_routes SET lease_id=NULL,lease_until=NULL,
            cursor_ms=CASE WHEN $4 THEN cursor_ms ELSE greatest(cursor_ms,$5) END,
            next_poll=clock_timestamp()+CASE WHEN $4 THEN interval '0' ELSE interval '30 seconds' END,
            revision=revision+1,failure=NULL WHERE connection_id=$1 AND conversation=$2 AND lease_id=$3
            AND lease_until>clock_timestamp()")
            .bind(plan.id).bind(lease.channel()).bind(lease.lease).bind(more).bind(lease.upper_ms())
            .execute(&mut *tx).await?;
        if updated.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(created)
    }

    pub async fn claim_mattermost(&self, key: &Keyring) -> Result<Option<Lease>, Error> {
        let mut tx = self.pool.begin().await?;
        let due:Option<Due>=sqlx::query_as(
            "SELECT c.id,c.label,c.team_id,c.endpoint AS approved_server,i.remote_team,i.bot_id,
             i.digest,c.secret,r.external_actor,r.conversation,r.seat_id,r.employee_id,r.start_ms,r.cursor_ms,
             floor(extract(epoch FROM clock_timestamp())*1000)::bigint AS now_ms,
             (p.enabled AND p.kind IN ('employee','admin') AND w.enabled AND c.team_id=s.team_id
              AND (s.company_requests OR seat_request_granted(s.id,p.id))) AS allowed
             FROM mattermost_direct_routes r JOIN mattermost_ingress i USING(connection_id)
             JOIN connections c ON c.id=r.connection_id JOIN principals p ON p.id=r.employee_id
             JOIN seats s ON s.id=r.seat_id JOIN principals w ON w.id=s.principal_id
             WHERE c.enabled AND c.provider='mattermost' AND c.secret IS NOT NULL
               AND (r.failure IS NULL OR r.failure='unavailable') AND r.next_poll<=now()
               AND (r.lease_id IS NULL OR r.lease_until<=now())
             ORDER BY r.next_poll,r.connection_id,r.conversation LIMIT 1 FOR UPDATE OF r SKIP LOCKED")
            .fetch_optional(&mut *tx).await?;
        let Some(due) = due else {
            return Ok(None);
        };
        if !due.allowed
            || due.external_actor == due.plan.bot_id
            || !identifier(&due.external_actor)
            || !identifier(&due.conversation)
            || due.plan.preview()?["digest"] != due.digest
        {
            sqlx::query(
                "UPDATE mattermost_direct_routes SET failure='authority',lease_until=NULL,
                lease_id=NULL,revision=revision+1 WHERE connection_id=$1 AND conversation=$2",
            )
            .bind(due.plan.id)
            .bind(&due.conversation)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(None);
        }
        let token = key.open(
            &format!("mattermost/{}", due.digest),
            due.plan.id,
            &due.secret,
        )?;
        let lease = Uuid::new_v4();
        sqlx::query("UPDATE mattermost_direct_routes SET lease_id=$3,lease_until=clock_timestamp()+interval '90 seconds'
            WHERE connection_id=$1 AND conversation=$2")
            .bind(due.plan.id).bind(&due.conversation).bind(lease).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Some(Lease { due, lease, token }))
    }

    pub async fn fail_mattermost(&self, lease: &Lease, reason: Failure) -> Result<(), Error> {
        let failure = match reason {
            Failure::Authority => "authority",
            Failure::Unavailable => "unavailable",
            Failure::Backlog => "backlog",
            Failure::Conflict => "conflict",
        };
        sqlx::query("UPDATE mattermost_direct_routes SET lease_id=NULL,lease_until=NULL,failure=$4,
            revision=revision+1,next_poll=clock_timestamp()+interval '60 seconds'
            WHERE connection_id=$1 AND conversation=$2 AND lease_id=$3 AND lease_until>clock_timestamp()")
            .bind(lease.plan().id).bind(lease.channel()).bind(lease.lease).bind(failure)
            .execute(&self.pool).await?;
        Ok(())
    }
}
