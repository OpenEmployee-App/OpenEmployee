//! Personal sign-in management. A session reference is random and distinct
//! from the bearer and its digest. Never include either secret in a result.
use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

#[cfg(test)]
mod tests;

const PAGE_SIZE: usize = 20;

#[derive(Serialize, FromRow)]
pub struct SignIn {
    pub id: Uuid,
    method: String,
    issued_at: Option<DateTime<Utc>>,
    expires_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub struct SignIns {
    pub current: SignIn,
    pub independently_verified: bool,
    pub others: Vec<SignIn>,
    pub total_others: usize,
    pub next_after: Option<Uuid>,
    pub revision: String,
}

#[derive(Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case", deny_unknown_fields)]
pub enum EndSignIns {
    One { id: Uuid },
    Others { revision: String },
}

struct Scope {
    current: Uuid,
    verified: bool,
    others: Vec<Uuid>,
}

impl Scope {
    // Bind bulk confirmation to this caller, its authority, and the full
    // reviewed set. Retrying a lost response must not end a new sign-in.
    fn revision(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(self.current);
        hash.update([u8::from(self.verified)]);
        for id in &self.others {
            hash.update(id);
        }
        hex::encode(hash.finalize())
    }
}

async fn scope(tx: &mut Tx<'_>, who: &Human) -> Result<Scope, Error> {
    let current = who.session.ok_or(Error::Denied)?;
    current_human(tx, who).await?;
    // An administrator can issue a local token to an employee. That token
    // must neither enumerate nor end independent chat and SSO sign-ins.
    let (verified, others) = sqlx::query_as::<_, (bool, Vec<Uuid>)>(
        "WITH proof AS (
             SELECT EXISTS (SELECT 1 FROM verified_employee_sessions
                            WHERE principal_id=$1 AND session_id=$2) verified
         )
         SELECT verified, ARRAY(
             SELECT session_id FROM sessions s
             WHERE principal_id=$1 AND session_id<>$2 AND revoked_at IS NULL AND local_session_eligible(s)
               AND expires_at>statement_timestamp() AND (verified OR proof_kind IS NULL)
             ORDER BY issued_at DESC NULLS LAST,session_id
         ) FROM proof",
    )
    .bind(who.id())
    .bind(current)
    .fetch_one(&mut **tx)
    .await?;
    Ok(Scope {
        current,
        verified,
        others,
    })
}

impl Store {
    pub async fn own_sessions(&self, who: &Human, after: Option<Uuid>) -> Result<SignIns, Error> {
        let mut tx = self.pool.begin().await?;
        let scope = scope(&mut tx, who).await?;
        let offset = match after {
            None => 0,
            Some(cursor) => {
                scope
                    .others
                    .iter()
                    .position(|id| *id == cursor)
                    .ok_or(Error::Conflict("Sign-ins changed. Refresh the list."))?
                    + 1
            }
        };
        let end = (offset + PAGE_SIZE).min(scope.others.len());
        let page = &scope.others[offset..end];
        let mut rows = sqlx::query_as::<_, SignIn>(
            "SELECT session_id AS id,CASE WHEN passkey_id IS NOT NULL THEN 'passkey'
               ELSE coalesce(proof_kind,'local') END AS method,issued_at,expires_at
             FROM sessions WHERE principal_id=$1 AND (session_id=$2 OR session_id=ANY($3))
               AND revoked_at IS NULL AND expires_at>clock_timestamp()
               AND ($4=FALSE OR EXISTS (SELECT 1 FROM verified_employee_sessions
                    WHERE principal_id=$1 AND session_id=$2))
             ORDER BY (session_id=$2) DESC,issued_at DESC NULLS LAST,session_id",
        )
        .bind(who.id())
        .bind(scope.current)
        .bind(page)
        .bind(scope.verified)
        .fetch_all(&mut *tx)
        .await?;
        if rows.first().map(|r| r.id) != Some(scope.current) {
            return Err(Error::Denied);
        }
        if rows.len() != page.len() + 1 {
            return Err(Error::Conflict("Sign-ins changed. Refresh the list."));
        }
        tx.commit().await?;
        Ok(SignIns {
            current: rows.remove(0),
            independently_verified: scope.verified,
            others: rows,
            total_others: scope.others.len(),
            next_after: page.last().copied().filter(|_| end < scope.others.len()),
            revision: scope.revision(),
        })
    }

    pub async fn end_other_sessions(&self, who: &Human, request: EndSignIns) -> Result<u64, Error> {
        let mut tx = self.pool.begin().await?;
        // Serialize opposing requests on the account before either caller
        // takes a shared session lock. Recheck the losing caller after waiting.
        sqlx::query("SELECT id FROM principals WHERE id=$1 FOR UPDATE")
            .bind(who.id())
            .execute(&mut *tx)
            .await?;
        let scope = scope(&mut tx, who).await?;
        let (targets, event) = match request {
            EndSignIns::One { id } => {
                if !scope.others.contains(&id) {
                    return Err(Error::NotFound);
                }
                (vec![id], "identity.session_ended")
            }
            EndSignIns::Others { revision } => {
                if revision != scope.revision() {
                    return Err(Error::Conflict("Sign-ins changed. Refresh the list."));
                }
                (scope.others, "identity.other_sessions_ended")
            }
        };
        let ended = sqlx::query(
            "UPDATE sessions SET revoked_at=clock_timestamp()
             WHERE principal_id=$1 AND session_id<>$2 AND session_id=ANY($3)
               AND revoked_at IS NULL AND expires_at>clock_timestamp()
               AND (proof_kind IS NULL OR EXISTS (SELECT 1 FROM verified_employee_sessions
                    WHERE principal_id=$1 AND session_id=$2))",
        )
        .bind(who.id())
        .bind(scope.current)
        .bind(&targets)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if ended != targets.len() as u64 {
            return Err(Error::Conflict("Sign-ins changed. Refresh the list."));
        }
        current_human(&mut tx, who).await?;
        if ended > 0 {
            log(
                &mut tx,
                who.id(),
                None,
                event,
                json!({
                    "current":scope.current, "count":ended,
                    "target":targets.first().filter(|_| ended == 1)
                }),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(ended)
    }
}
