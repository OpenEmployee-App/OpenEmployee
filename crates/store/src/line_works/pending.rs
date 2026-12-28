//! Check local authority before retaining a message, before sending its
//! actor ID to the provider, and after the asynchronous verification.
use super::*;
use crate::chat_routing::direct::Message;

pub struct Delivery {
    pub access: Access,
    pub actor: String,
    id: Uuid,
    lease: Uuid,
}

pub enum Verification {
    Confirmed,
    Denied,
    Unavailable,
}

#[derive(sqlx::FromRow)]
struct Pending {
    id: Uuid,
    connection_id: Uuid,
    actor: String,
    issued_ms: i64,
    digest: String,
    seat_id: Uuid,
    employee_id: Uuid,
    sealed: Vec<u8>,
}

impl Access {
    async fn route(
        &self,
        tx: &mut Tx<'_>,
        actor: &str,
        issued: i64,
    ) -> Result<Option<(Uuid, Uuid)>, Error> {
        Ok(sqlx::query_as(
            "SELECT s.id,p.id FROM line_works_direct_routes r
            JOIN line_works_ingress i ON i.connection_id=r.connection_id
            JOIN connections c ON i.connection_id=c.id
            JOIN seats s ON r.seat_id=s.id JOIN principals w ON s.principal_id=w.id
            JOIN principals p ON r.employee_id=p.id
            WHERE c.id=$1 AND c.enabled AND c.provider='line_works' AND c.secret IS NOT NULL
              AND i.revision=$2 AND i.digest=$3 AND i.audience=$4 AND i.bot_id=$5 AND i.domain_id=$6
              AND c.team_id IS NOT DISTINCT FROM $7 AND (c.team_id IS NULL OR c.team_id=s.team_id)
              AND r.external_actor=$8 AND floor(extract(epoch FROM r.linked_at)*1000) <= $9::bigint
              AND p.enabled AND p.kind IN ('employee','admin') AND w.enabled
              AND (s.company_requests OR seat_request_granted(s.id,p.id))
            FOR SHARE OF c,i,r,s,w,p",
        )
        .bind(self.id)
        .bind(self.revision)
        .bind(&self.digest)
        .bind(&self.audience)
        .bind(self.bot_id as i64)
        .bind(self.domain_id as i64)
        .bind(self.team_id)
        .bind(actor)
        .bind(issued)
        .fetch_optional(&mut **tx)
        .await?)
    }
}

fn fingerprint(access: &Access, actor: &str, issued: i64, text: &str) -> String {
    sha256(&canonical_json(&json!([
        access.id,
        access.domain_id,
        access.bot_id,
        actor,
        issued,
        text
    ])))
}

async fn close(tx: &mut Tx<'_>, id: Uuid, status: &str) -> Result<(), Error> {
    sqlx::query("UPDATE line_works_pending SET sealed=NULL,lease=NULL,status=$2 WHERE id=$1 AND status='pending'")
        .bind(id).bind(status).execute(&mut **tx).await?;
    Ok(())
}

impl Store {
    pub async fn claim_line_works(&self, key: &Keyring) -> Result<Option<Delivery>, Error> {
        let mut tx = self.pool.begin().await?;
        let pending: Option<Pending> = sqlx::query_as(
            "SELECT * FROM line_works_pending
            WHERE status='pending' AND due_at<=clock_timestamp()
            ORDER BY due_at,id LIMIT 1 FOR UPDATE SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = pending else { return Ok(None) };
        let lease = Uuid::new_v4();
        let claimed = sqlx::query(
            "UPDATE line_works_pending SET lease=$2,attempts=attempts+1,
                due_at=least(expires_at,clock_timestamp()+interval '45 seconds')
            WHERE id=$1 AND attempts<6 AND expires_at>clock_timestamp()",
        )
        .bind(row.id)
        .bind(lease)
        .execute(&mut *tx)
        .await?;
        if claimed.rows_affected() == 0 {
            close(&mut tx, row.id, "expired").await?;
            tx.commit().await?;
            return Ok(None);
        }
        let access = load(&mut tx, row.connection_id, key).await?;
        if access.route(&mut tx, &row.actor, row.issued_ms).await?
            != Some((row.seat_id, row.employee_id))
        {
            close(&mut tx, row.id, "denied").await?;
            tx.commit().await?;
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(Delivery {
            access,
            actor: row.actor,
            id: row.id,
            lease,
        }))
    }

    pub async fn finish_line_works(
        &self,
        delivery: &Delivery,
        verification: Verification,
        key: &Keyring,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let row: Pending = sqlx::query_as(
            "SELECT * FROM line_works_pending WHERE id=$1 AND lease=$2
            AND status='pending' AND due_at>clock_timestamp() FOR UPDATE",
        )
        .bind(delivery.id)
        .bind(delivery.lease)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("LINE WORKS verification lease ended."))?;
        let app = &delivery.access;
        if row.connection_id != app.id || row.actor != delivery.actor {
            return Err(Error::Denied);
        }
        let current = load(&mut tx, row.connection_id, key).await?;
        if current.route(&mut tx, &row.actor, row.issued_ms).await?
            != Some((row.seat_id, row.employee_id))
        {
            close(&mut tx, row.id, "denied").await?;
        } else if current.revision != app.revision
            || matches!(verification, Verification::Unavailable)
        {
            // The next attempt uses fresh credentials and repeats all reads.
            sqlx::query(
                "UPDATE line_works_pending SET lease=NULL,
                due_at=least(expires_at,clock_timestamp()+interval '5 seconds' * (1 << attempts))
                WHERE id=$1",
            )
            .bind(row.id)
            .execute(&mut *tx)
            .await?;
        } else if matches!(verification, Verification::Denied) {
            close(&mut tx, row.id, "denied").await?;
        } else {
            let wire = key.open("line-works-pending", row.id, &row.sealed)?;
            let text: Zeroizing<String> = Zeroizing::new(serde_json::from_str(&wire)?);
            if row.digest != fingerprint(&current, &row.actor, row.issued_ms, &text) {
                return Err(Error::Denied);
            }
            let event = format!("{}:{}", row.actor, row.issued_ms);
            let message = Message {
                provider: "line_works",
                title: "Request from LINE WORKS",
                connection: row.connection_id,
                actor: &row.actor,
                conversation: &row.actor,
                event: &event,
                text: &text,
                digest: row.digest,
            };
            message.lock(&mut tx).await?;
            message.stage(&mut tx, row.seat_id, row.employee_id).await?;
            close(&mut tx, row.id, "received").await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Called only after verifying the raw callback. No remote reads,
    /// worker access or execution are granted by the acknowledgment.
    pub async fn stage_line_works(
        &self,
        access: &Access,
        actor: &str,
        issued: i64,
        text: &str,
        key: &Keyring,
    ) -> Result<(), Error> {
        if !user_id(actor)
            || chrono::Utc::now().timestamp_millis().abs_diff(issued) > 300_000
            || text.trim().is_empty()
            || text.chars().count() > 220
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        {
            return Err(Error::Invalid("LINE WORKS message"));
        }
        let mut tx = self.pool.begin().await?;
        let (seat, employee) = access
            .route(&mut tx, actor, issued)
            .await?
            .ok_or(Error::Denied)?;
        let digest = fingerprint(access, actor, issued, text);
        let id = Uuid::new_v4();
        let body = Zeroizing::new(serde_json::to_string(text)?);
        let sealed = key.seal("line-works-pending", id, &body)?;
        let result = sqlx::query(
            "INSERT INTO line_works_pending
            (id,connection_id,actor,issued_ms,employee_id,seat_id,digest,sealed)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(access.id)
        .bind(actor)
        .bind(issued)
        .bind(employee)
        .bind(seat)
        .bind(&digest)
        .bind(sealed)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            // Preserve any previous task. A collision can never dispatch the
            // replacement body or restart a rejected message.
            let (prior, hash): (Uuid, String) = sqlx::query_as(
                "SELECT id,digest FROM line_works_pending
                WHERE connection_id=$1 AND actor=$2 AND issued_ms=$3 FOR UPDATE",
            )
            .bind(access.id)
            .bind(actor)
            .bind(issued)
            .fetch_one(&mut *tx)
            .await?;
            if hash != digest {
                close(&mut tx, prior, "conflict").await?;
                tx.commit().await?;
                return Err(Error::Conflict("Conflicting LINE WORKS message."));
            }
        }
        tx.commit().await?;
        Ok(())
    }
}
