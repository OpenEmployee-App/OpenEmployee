//! Device access is always a subset of one active Work Desk session.
//! The phone receives neither that session's bearer nor connector credentials.

use crate::{
    Error, Human, Store,
    work::{current_human, log},
};
use chrono::{DateTime, Utc};
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

mod alerts;
mod operations;
pub use alerts::{ManagedAlertCheck, OperatorAlert, OperatorAlertTarget};
pub use operations::Assignment;
pub(crate) use operations::{current_device, current_supervisor};

const MAX_REQUESTS: i64 = 4000;

pub struct DeviceProof<'a> {
    pub device: Uuid,
    pub nonce: Uuid,
    pub timestamp: i64,
    pub signature: &'a [u8],
    pub body: &'a [u8],
}

impl DeviceProof<'_> {
    fn check(&self, public_key: &[u8]) -> Result<(), Error> {
        if self.nonce.is_nil() || Utc::now().timestamp().abs_diff(self.timestamp) > 60 {
            return Err(Error::Denied);
        }
        let mut signed = format!(
            "OpenEmployee mobile v1\n{}\n{}\n{}\n",
            self.device, self.nonce, self.timestamp
        )
        .into_bytes();
        signed.extend_from_slice(self.body);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, public_key)
            .verify(&signed, self.signature)
            .map_err(|_| Error::Denied)
    }
}

impl Store {
    pub async fn reject_mobile_review(
        &self,
        human: &Human,
        device: Uuid,
        task: Uuid,
        proposal: Uuid,
        revision: i64,
        digest: &str,
    ) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        let row = crate::jobs::lock_task(&mut tx, task).await?;
        if row.revision != revision || row.state != "waiting_approval" {
            return Err(Error::Conflict("This action is no longer pending."));
        }
        if !admin {
            sqlx::query(
                "SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2
                AND role IN ('owner','reviewer') FOR SHARE",
            )
            .bind(row.team_id)
            .bind(human.id())
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Denied)?;
        }
        if !crate::task_evidence::readable(&mut tx, task, human.id()).await?
            || !crate::live::reply_access(&mut tx, task, row.seat_id, true).await?
        {
            return Err(Error::Denied);
        }
        crate::task_evidence::validate(&mut tx, task).await?;
        crate::peer_delegation::approval(&mut tx, human, task).await?;
        sqlx::query("UPDATE proposals p SET state='rejected' FROM seats s WHERE p.id=$1 AND
            p.task_id=$2 AND p.digest=$3 AND p.revision=$4 AND p.state='proposed' AND s.id=$5
            AND p.policy_revision=s.policy_revision AND NOT EXISTS(SELECT 1 FROM attempts WHERE proposal_id=p.id)
            RETURNING p.id").bind(proposal).bind(task).bind(digest).bind(revision).bind(row.seat_id)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("The proposal changed."))?;
        sqlx::query("UPDATE tasks SET state='waiting',wake_on=NULL,updated_at=clock_timestamp() WHERE id=$1")
            .bind(task).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id(),
            Some(task),
            "effect.rejected",
            json!({"proposal_id":proposal}),
        )
        .await?;
        current_device(&mut tx, human, device).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn mobile_push(
        &self,
        human: &Human,
        device: Uuid,
        key: &crate::Keyring,
        channel: &str,
        token: &str,
    ) -> Result<(), Error> {
        if !matches!(channel, "apns" | "apns_sandbox" | "fcm")
            || !(32..=4096).contains(&token.len())
            || !token.bytes().all(|b| b.is_ascii_graphic())
            || (channel != "fcm"
                && (token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit())))
        {
            return Err(Error::Invalid("Invalid notification registration."));
        }
        let mut tx = self.postgres().begin().await?;
        current_human(&mut tx, human).await?;
        let sealed = key.seal_extension("operator.push", device, token)?;
        sqlx::query(
            "UPDATE operator_devices SET push_channel=$3,push_token=$4 WHERE parent_session=$1
            AND id=$2 AND expires_at>clock_timestamp() AND revoked_at IS NULL RETURNING id",
        )
        .bind(human.session)
        .bind(device)
        .bind(channel)
        .bind(sealed)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn authorize_device(&self, human: &Human, challenge: &[u8]) -> Result<Uuid, Error> {
        self.authorize_device_with_lifetime(human, challenge)
            .await
            .map(|(id, _)| id)
    }

    /// Remaining milliseconds at issue, bounded by the actual parent session.
    /// Only the one-use exchange in the database can establish device access.
    pub async fn authorize_device_with_lifetime(
        &self,
        human: &Human,
        challenge: &[u8],
    ) -> Result<(Uuid, i64), Error> {
        if challenge.len() != 32 {
            return Err(Error::Invalid("mobile challenge"));
        }
        let session = human.session.ok_or(Error::Denied)?;
        let mut tx = self.postgres().begin().await?;
        current_human(&mut tx, human).await?;
        sqlx::query("DELETE FROM operator_devices WHERE expires_at<=clock_timestamp() OR revoked_at IS NOT NULL")
            .execute(&mut *tx).await?;
        let (id, remaining_ms): (Uuid, i64) = sqlx::query_as(
            "INSERT INTO operator_devices(parent_session,challenge,expires_at)
             SELECT session_id,$2,least(expires_at,clock_timestamp()+interval '2 minutes') FROM sessions
             WHERE session_id=$1 AND (SELECT count(*) FROM operator_devices WHERE parent_session=$1)<8
             ON CONFLICT DO NOTHING RETURNING id,
               floor(extract(epoch FROM (expires_at-clock_timestamp())) * 1000)::bigint")
            .bind(session).bind(challenge).fetch_optional(&mut *tx).await?
            .ok_or(Error::Conflict("Pairing request already used or device limit reached"))?;
        log(
            &mut tx,
            human.id(),
            None,
            "device.pairing_approved",
            json!({"device":id}),
        )
        .await?;
        tx.commit().await?;
        Ok((id, remaining_ms.clamp(0, 120_000)))
    }

    pub async fn pair_device(
        &self,
        device: Uuid,
        verifier: &str,
        public_key: &[u8],
    ) -> Result<DateTime<Utc>, Error> {
        if public_key.len() != 65
            || public_key.first() != Some(&4)
            || verifier.len() != 43
            || !verifier
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return Err(Error::Denied);
        }
        let mut tx = self.postgres().begin().await?;
        let (id,session): (Uuid,Uuid) = sqlx::query_as(
            "SELECT s.principal_id,s.session_id FROM sessions s JOIN operator_devices d ON s.session_id=d.parent_session
                WHERE d.id=$1 AND d.public_key IS NULL AND d.challenge=$2 AND d.expires_at>clock_timestamp()")
            .bind(device).bind(Sha256::digest(verifier.as_bytes()).to_vec())
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let human = Human {
            id,
            session: Some(session),
        };
        current_human(&mut tx, &human).await?;
        let expires = sqlx::query_scalar(
            "UPDATE operator_devices d SET public_key=$2,
            expires_at=least(s.expires_at,clock_timestamp()+interval '15 minutes')
            FROM sessions s WHERE d.id=$1 AND d.parent_session=s.session_id AND d.revoked_at IS NULL
              AND d.public_key IS NULL AND d.expires_at>clock_timestamp() RETURNING d.expires_at",
        )
        .bind(device)
        .bind(public_key)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        log(&mut tx, id, None, "device.paired", json!({"device":device})).await?;
        tx.commit().await?;
        Ok(expires)
    }

    // Every command consumes a unique nonce, including identical readbacks.
    // Failed commands are never replayed by the server.
    pub async fn device_actor(&self, proof: DeviceProof<'_>) -> Result<Human, Error> {
        let mut tx = self.postgres().begin().await?;
        let (id,session,key): (Uuid,Uuid,Vec<u8>) = sqlx::query_as(
            "SELECT s.principal_id,s.session_id,d.public_key FROM operator_devices d
             JOIN sessions s ON d.parent_session=s.session_id
             WHERE d.id=$1 AND d.public_key IS NOT NULL AND d.revoked_at IS NULL AND d.expires_at>clock_timestamp()")
            .bind(proof.device).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        proof.check(&key)?;
        let human = Human {
            id,
            session: Some(session),
        };
        current_human(&mut tx, &human).await?;
        sqlx::query(
            "SELECT id FROM operator_devices WHERE id=$1 AND revoked_at IS NULL FOR UPDATE",
        )
        .bind(proof.device)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        sqlx::query(
            "INSERT INTO operator_request_nonces(device_id,nonce)
            SELECT id,$2 FROM operator_devices d WHERE id=$1 AND d.expires_at>clock_timestamp()
            AND (SELECT count(*) FROM operator_request_nonces WHERE device_id=d.id)<$3
            ON CONFLICT DO NOTHING RETURNING nonce",
        )
        .bind(proof.device)
        .bind(proof.nonce)
        .bind(MAX_REQUESTS)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        tx.commit().await?;
        Ok(human)
    }

    pub async fn revoke_device(&self, human: &Human, device: Uuid) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        current_human(&mut tx, human).await?;
        sqlx::query("DELETE FROM operator_devices WHERE parent_session=$1 AND id=$2 RETURNING id")
            .bind(human.session)
            .bind(device)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Denied)?;
        log(
            &mut tx,
            human.id(),
            None,
            "device.disconnected",
            json!({"device":device}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn mobile_runs(&self, human: &Human) -> Result<Vec<Value>, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        let list=sqlx::query_scalar("SELECT jsonb_build_object('id',r.id,'title',p.plan->>'title',
            'topology',p.plan->>'topology','status',r.status,'revision',p.revision,
            'spent_micros',r.spent_micros,'active_children',r.active_children,
            'owner',s.name,'nodes',(SELECT jsonb_agg(jsonb_build_object('id',n->>'id','title',n->>'title',
            'depends_on',coalesce(n->'depends_on','[]'::jsonb),'state',coalesce(c.state,'waiting')) ORDER BY ord)
              FROM jsonb_array_elements(p.plan->'nodes') WITH ORDINALITY AS node(n,ord)
              LEFT JOIN swarm_children c ON c.run_id=r.id AND c.node_id=n->>'id' AND c.retired_at IS NULL))
            FROM swarm_runs r JOIN swarm_plans p ON p.id=r.plan_id AND p.revision=r.plan_revision
            JOIN seats s ON s.id=p.parent_seat WHERE ($1 OR EXISTS (SELECT FROM memberships m WHERE
                m.team_id=s.team_id AND m.principal_id=$2 AND m.role IN ('owner','reviewer')))
              AND (p.task_id IS NULL OR task_knowledge_readable(p.task_id,$2))
            ORDER BY r.created_at DESC,r.id LIMIT 50")
            .bind(admin).bind(human.id()).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(list)
    }

    pub async fn mobile_browser_handoffs(&self, human: &Human) -> Result<Vec<Value>, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        let list=sqlx::query_scalar("SELECT jsonb_build_object('id',h.id,'task_id',t.id,
            'title',t.title,'state',h.state,'expires_at',h.expires_at)
            FROM browser_handoffs h JOIN tasks t ON t.id=h.task_id AND t.seat_id=h.seat_id
            JOIN seats s ON s.id=h.seat_id WHERE h.assigned_human=$1
              AND ($2 OR EXISTS(SELECT FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=$1
                  AND m.role IN ('owner','reviewer')))
              AND task_knowledge_readable(t.id,$1) AND t.revision=h.task_revision
              AND h.state IN ('pending','human_active','reconciliation') AND h.expires_at>clock_timestamp()
            ORDER BY h.expires_at,h.id LIMIT 50")
            .bind(human.id()).bind(admin).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(list)
    }
}
