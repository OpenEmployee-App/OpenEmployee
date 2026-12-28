use super::*;
use crate::ChatActor;
use sha2::{Digest, Sha256};

impl Store {
    /// Called only by a verified, private transport callback. Return the
    /// one-time value directly to that actor, never to the issuing admin.
    pub async fn employee_challenge(
        &self,
        actor: &ChatActor,
        event: &str,
    ) -> Result<String, Error> {
        if !valid(event, 1024) {
            return Err(Error::Invalid("challenge event"));
        }
        let mut tx = self.pool.begin().await?;
        let employee: Uuid = sqlx::query_scalar(
            "SELECT a.employee_id FROM chat_actor_directory a
            JOIN connections c ON c.id=a.connection_id AND c.enabled AND c.provider=a.provider
            JOIN principals p ON p.id=a.employee_id AND p.enabled AND p.kind IN ('admin','employee')
            WHERE a.connection_id=$1 AND a.provider=$2 AND a.external_actor=$3 AND a.realm=$4
            FOR SHARE OF p,c",
        )
        .bind(actor.connection)
        .bind(actor.provider)
        .bind(&actor.external_actor)
        .bind(&actor.realm)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        sqlx::query(
            "DELETE FROM knowledge_challenges WHERE expires_at<clock_timestamp()-interval '1 day'",
        )
        .execute(&mut *tx)
        .await?;
        let code = Uuid::new_v4().simple().to_string();
        sqlx::query("INSERT INTO knowledge_challenges(connection_id,event_digest,principal_id,realm,
            external_actor,secret_digest,expires_at) VALUES ($1,$2,$3,$4,$5,$6,clock_timestamp()+interval '5 minutes')
            ON CONFLICT DO NOTHING RETURNING connection_id")
            .bind(actor.connection).bind(Sha256::digest(event.as_bytes()).as_slice()).bind(employee)
            .bind(&actor.realm).bind(&actor.external_actor).bind(Sha256::digest(code.as_bytes()).as_slice())
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("verification already requested"))?;
        tx.commit().await?;
        Ok(code)
    }

    pub async fn verify_employee(&self, human: &Human, code: &str) -> Result<String, Error> {
        if code.len() != 32 {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        // Rotate a passkey session when it gains chat proof. Serialize with
        // privilege changes and competing confirmations on this account.
        sqlx::query("SELECT id FROM principals WHERE id=$1 FOR UPDATE")
            .bind(human.id)
            .execute(&mut *tx)
            .await?;
        current_human(&mut tx, human).await?;
        let token = format!("oe_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        // Never elevate the old bearer; copies of an operator-issued token
        // must not gain the employee's consent capability.
        sqlx::query("WITH consumed AS (
            UPDATE knowledge_challenges k SET used_at=clock_timestamp()
            FROM chat_actor_directory a JOIN connections c ON c.id=a.connection_id AND c.enabled AND c.provider=a.provider
            WHERE k.secret_digest=$1 AND k.principal_id=$2 AND k.used_at IS NULL AND k.expires_at>clock_timestamp()
                AND k.connection_id=a.connection_id AND a.employee_id=k.principal_id
                AND k.realm=a.realm AND k.external_actor=a.external_actor
            RETURNING k.connection_id,k.realm,k.external_actor
        ) INSERT INTO sessions(digest,principal_id,expires_at,proof_kind,proof_connection,proof_realm,proof_actor,
                    passkey_id,passkey_parent,last_used_at,issued_at)
        SELECT $3,$2,least(s.expires_at,clock_timestamp()+interval '1 hour'),'chat',k.connection_id,k.realm,k.external_actor,
            s.passkey_id,s.passkey_parent,s.last_used_at,
            CASE WHEN s.passkey_id IS NOT NULL THEN s.issued_at ELSE clock_timestamp() END
        FROM consumed k JOIN sessions s ON s.principal_id=$2 AND s.session_id=$4
        AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() RETURNING session_id")
            .bind(Sha256::digest(code.as_bytes()).as_slice()).bind(human.id)
            .bind(Sha256::digest(token.as_bytes()).as_slice()).bind(human.session)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        sqlx::query(
            "UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1
            AND principal_id=$2 AND passkey_id IS NOT NULL AND revoked_at IS NULL",
        )
        .bind(human.session)
        .bind(human.id)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id,
            None,
            "identity.employee_verified",
            json!({"method":"chat"}),
        )
        .await?;
        tx.commit().await?;
        Ok(token)
    }

    pub async fn independently_verified(&self, human: &Human) -> Result<bool, Error> {
        Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM verified_employee_sessions WHERE principal_id=$1 AND session_id=$2)")
            .bind(human.id).bind(human.session).fetch_one(&self.pool).await?)
    }
}
