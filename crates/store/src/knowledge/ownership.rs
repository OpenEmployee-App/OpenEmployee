//! A transfer is an offer to an existing publisher, not a source grant.
use super::*;
use crate::peer_delegation::authenticated;
use openemployee_domain::{canonical_json, sha256};
use serde_json::Value;

const STALE: Error = Error::Conflict("collection or offer changed; review it again");

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Offer {
        id: Uuid,
        generation: i64,
        recipient: Uuid,
        selection: String,
    },
    Accept {
        id: Uuid,
        generation: i64,
    },
    Decline {
        id: Uuid,
        generation: i64,
    },
    Cancel {
        id: Uuid,
        generation: i64,
    },
}

#[derive(FromRow)]
struct Offer {
    id: Uuid,
    collection_id: Uuid,
    generation: i64,
    owner_id: Uuid,
    owner_session: Uuid,
    owner_binding: Uuid,
    owner_profile: String,
    recipient_id: Uuid,
    recipient_binding: Uuid,
    selection: String,
    expires_at: DateTime<Utc>,
    state: String,
}

impl Offer {
    fn receipt(&self) -> Value {
        json!({"id":self.id,"state":self.state,"expires_at":self.expires_at,
            "generation":self.generation+i64::from(self.state=="accepted")})
    }
}

#[derive(FromRow)]
struct Collection {
    id: Uuid,
    owner_id: Uuid,
    generation: i64,
}

#[derive(FromRow)]
struct Parties {
    owner_name: String,
    owner_kind: String,
    owner_binding: Uuid,
    recipient_name: String,
    recipient_binding: Uuid,
}

impl Parties {
    fn owner_profile(&self) -> String {
        sha256(&canonical_json(&json!([self.owner_kind, self.owner_name])))
    }
}

async fn verified(tx: &mut Tx<'_>, human: &Human) -> Result<bool, Error> {
    match authenticated(tx, human).await {
        Ok(()) => Ok(true),
        Err(Error::Denied) => Ok(false),
        Err(e) => Err(e),
    }
}

// Serialize decisions with grants, publishing, and competing offers. Recheck
// the viewer's grant after acquiring the collection lock, even on a retry.
async fn active(tx: &mut Tx<'_>, actor: &Human, id: Uuid) -> Result<Collection, Error> {
    current_human(tx, actor).await?;
    let c = sqlx::query_as(
        "SELECT id,owner_id,generation FROM knowledge_collections WHERE id=$1
         AND origin='published' AND owner_withdrawn_at IS NULL AND NOT paused
         AND EXISTS(SELECT FROM knowledge_members WHERE collection_id=$1 AND principal_id=$2
           AND can_publish AND expires_at IS NULL) FOR UPDATE",
    )
    .bind(id)
    .bind(actor.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    sqlx::query(
        "SELECT 1 FROM knowledge_members WHERE collection_id=$1 AND principal_id=$2
        AND can_publish AND expires_at IS NULL FOR SHARE",
    )
    .bind(id)
    .bind(actor.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(c)
}

async fn parties(tx: &mut Tx<'_>, c: &Collection, recipient: Uuid) -> Result<Parties, Error> {
    // Departure locks a principal before changing its collections. Do not
    // wait on a departing person while already holding a collection lock.
    sqlx::query_as(
        "SELECT p.name AS owner_name,p.kind AS owner_kind,a.binding AS owner_binding,
                q.name AS recipient_name,b.binding AS recipient_binding
         FROM knowledge_members a JOIN knowledge_members b USING (collection_id)
         JOIN principals p ON p.id=a.principal_id JOIN principals q ON q.id=b.principal_id
         WHERE a.collection_id=$1 AND p.id=$2 AND q.id=$3 AND p.id<>q.id
             AND p.enabled AND q.enabled AND p.kind IN ('admin','employee')
             AND q.kind IN ('admin','employee') AND a.can_publish AND b.can_publish
             AND a.expires_at IS NULL AND b.expires_at IS NULL
         FOR SHARE OF p,q,a,b NOWAIT",
    )
    .bind(c.id)
    .bind(c.owner_id)
    .bind(recipient)
    .fetch_optional(&mut **tx)
    .await
    .map_err(busy)?
    .ok_or(Error::Denied)
}

fn busy(error: sqlx::Error) -> Error {
    if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("55P03") {
        Error::Conflict("another operation is in progress; try again")
    } else {
        error.into()
    }
}

async fn pending(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<Offer>, Error> {
    Ok(sqlx::query_as(
        "SELECT * FROM knowledge_ownership_offers
        WHERE collection_id=$1 AND state='pending'",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn recheck(tx: &mut Tx<'_>, c: &Collection, row: &Offer) -> Result<Option<Parties>, Error> {
    if row.owner_id != c.owner_id || row.generation != c.generation || row.expires_at <= Utc::now()
    {
        return Ok(None);
    }
    let pair = match parties(tx, c, row.recipient_id).await {
        Ok(pair) => pair,
        Err(Error::Denied) => return Ok(None),
        Err(e) => return Err(e),
    };
    let owner = Human {
        id: row.owner_id,
        session: Some(row.owner_session),
    };
    if pair.owner_binding != row.owner_binding
        || pair.recipient_binding != row.recipient_binding
        || pair.owner_profile() != row.owner_profile
        || !verified(tx, &owner).await?
    {
        return Ok(None);
    }
    match directory::verify(
        tx,
        &owner,
        c.id,
        c.generation,
        row.recipient_id,
        &row.selection,
    )
    .await
    {
        Ok(()) => Ok(Some(pair)),
        Err(Error::Denied | Error::Conflict(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

async fn record(tx: &mut Tx<'_>, actor: &Human, offer: &Offer) -> Result<(), Error> {
    log(
        tx,
        actor.id,
        None,
        "knowledge.ownership_changed",
        json!({"collection":offer.collection_id,"owner":offer.owner_id,
            "recipient":offer.recipient_id,"offer":offer.receipt()}),
    )
    .await
}

async fn propose(
    tx: &mut Tx<'_>,
    actor: &Human,
    c: &Collection,
    id: Uuid,
    generation: i64,
    recipient: Uuid,
    selection: &str,
) -> Result<Value, Error> {
    if actor.id != c.owner_id || actor.id == recipient {
        return Err(Error::Denied);
    }
    if generation != c.generation {
        return Err(STALE);
    }
    if id.is_nil() || selection.len() != 64 {
        return Err(Error::Invalid("ownership offer"));
    }
    let pair = parties(tx, c, recipient).await?;
    directory::verify(tx, actor, c.id, generation, recipient, selection).await?;
    if let Some(row) = pending(tx, c.id).await? {
        if recheck(tx, c, &row).await?.is_some() {
            if row.id == id
                && row.recipient_id == recipient
                && row.selection == selection
                && Some(row.owner_session) == actor.session
            {
                return Ok(row.receipt());
            }
            return Err(Error::Conflict("review or cancel the open offer first"));
        }
        sqlx::query(
            "UPDATE knowledge_ownership_offers SET state='invalidated',ended_at=clock_timestamp()
            WHERE id=$1 AND state='pending'",
        )
        .bind(row.id)
        .execute(&mut **tx)
        .await?;
    }
    let row: Offer = sqlx::query_as(
        "INSERT INTO knowledge_ownership_offers(id,collection_id,generation,owner_id,owner_session,
             owner_binding,owner_profile,recipient_id,recipient_binding,selection,expires_at)
         SELECT $1,$2,$3,$4,s.session_id,$6,$7,$8,$9,$10,
                least(s.expires_at,statement_timestamp()+interval '15 minutes')
         FROM sessions s WHERE s.session_id=$5 AND s.principal_id=$4 AND s.revoked_at IS NULL
             AND s.expires_at>clock_timestamp() AND local_session_eligible(s)
         ON CONFLICT DO NOTHING RETURNING *",
    )
    .bind(id)
    .bind(c.id)
    .bind(generation)
    .bind(actor.id)
    .bind(actor.session)
    .bind(pair.owner_binding)
    .bind(pair.owner_profile())
    .bind(recipient)
    .bind(pair.recipient_binding)
    .bind(selection)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(STALE)?;
    record(tx, actor, &row).await?;
    Ok(row.receipt())
}

async fn transfer(tx: &mut Tx<'_>, row: &Offer) -> Result<(), Error> {
    // Approval normally locks the handbook rule before the collection.
    // If a rule is being applied, retry rather than reversing that order.
    sqlx::query(
        "SELECT id FROM knowledge_term_rules WHERE collection_id=$1
        AND ended_at IS NULL FOR UPDATE NOWAIT",
    )
    .bind(row.collection_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(busy)?;
    sqlx::query(
        "UPDATE knowledge_term_rules SET ended_at=clock_timestamp(),outcome='revoked'
        WHERE collection_id=$1 AND ended_at IS NULL",
    )
    .bind(row.collection_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE knowledge_corrections SET expires_at=least(expires_at,clock_timestamp())
        WHERE collection_id=$1 AND state='pending'",
    )
    .bind(row.collection_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE knowledge_precedence SET ended_at=least(clock_timestamp(),valid_until),
           end_reason=CASE WHEN valid_until<=statement_timestamp() THEN 'expired' ELSE 'owner_changed' END
        WHERE collection_id=$1 AND ended_at IS NULL",
    )
    .bind(row.collection_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE knowledge_publishers SET revoked_at=clock_timestamp()
        WHERE collection_id=$1 AND issued_by=$2 AND revoked_at IS NULL",
    )
    .bind(row.collection_id)
    .bind(row.owner_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM knowledge_members WHERE collection_id=$1 AND principal_id=$2
        AND binding=$3 RETURNING binding",
    )
    .bind(row.collection_id)
    .bind(row.owner_id)
    .bind(row.owner_binding)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(STALE)?;
    // Keep the recipient's existing binding and delegation flag. No other
    // reader, evidence, employee identity or upstream consent is reassigned.
    sqlx::query(
        "UPDATE knowledge_collections SET owner_id=$4,generation=generation+1
        WHERE id=$1 AND owner_id=$2 AND generation=$3 AND origin='published'
          AND owner_withdrawn_at IS NULL AND NOT paused RETURNING id",
    )
    .bind(row.collection_id)
    .bind(row.owner_id)
    .bind(row.generation)
    .bind(row.recipient_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(STALE)?;
    Ok(())
}

async fn resolve(
    tx: &mut Tx<'_>,
    actor: &Human,
    c: &Collection,
    id: Uuid,
    generation: i64,
    state: &str,
) -> Result<Value, Error> {
    let mut row: Offer = sqlx::query_as(
        "SELECT * FROM knowledge_ownership_offers
            WHERE id=$1 AND collection_id=$2 AND (recipient_id=$3 OR owner_id=$3)",
    )
    .bind(id)
    .bind(c.id)
    .bind(actor.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(STALE)?;
    if (state == "canceled") != (actor.id == row.owner_id) {
        return Err(Error::Denied);
    }
    if row.generation != generation {
        return Err(STALE);
    }
    if row.state == state {
        return Ok(row.receipt());
    }
    if row.state != "pending" || recheck(tx, c, &row).await?.is_none() {
        return Err(STALE);
    }
    if state == "accepted" {
        transfer(tx, &row).await?;
    }
    // A lock wait may have outlasted either idle or interactive session.
    authenticated(
        tx,
        &Human {
            id: row.owner_id,
            session: Some(row.owner_session),
        },
    )
    .await?;
    authenticated(tx, actor).await?;
    sqlx::query(
        "UPDATE knowledge_ownership_offers SET state=$2,ended_at=clock_timestamp()
            WHERE id=$1 AND state='pending' AND expires_at>clock_timestamp() RETURNING id",
    )
    .bind(id)
    .bind(state)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(STALE)?;
    row.state = state.to_owned();
    record(tx, actor, &row).await?;
    Ok(row.receipt())
}

impl Store {
    pub async fn change_collection_ownership(
        &self,
        actor: &Human,
        id: Uuid,
        request: Request,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        authenticated(&mut tx, actor).await?;
        let c = active(&mut tx, actor, id).await?;
        let result = match request {
            Request::Offer {
                id,
                generation,
                recipient,
                selection,
            } => propose(&mut tx, actor, &c, id, generation, recipient, &selection).await?,
            Request::Accept { id, generation } => {
                resolve(&mut tx, actor, &c, id, generation, "accepted").await?
            }
            Request::Decline { id, generation } => {
                resolve(&mut tx, actor, &c, id, generation, "declined").await?
            }
            Request::Cancel { id, generation } => {
                resolve(&mut tx, actor, &c, id, generation, "canceled").await?
            }
        };
        tx.commit().await?;
        Ok(result)
    }

    pub async fn collection_ownership(&self, actor: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let c = active(&mut tx, actor, id).await?;
        let owned = c.owner_id == actor.id;
        let verified = verified(&mut tx, actor).await?;
        let offer = if verified
            && let Some(row) = pending(&mut tx, id).await?
            && (owned || row.recipient_id == actor.id)
            && let Some(pair) = recheck(&mut tx, &c, &row).await?
        {
            Some(json!({"id":row.id,"expires_at":row.expires_at,
                "owner":{"id":row.owner_id,"name":pair.owner_name},
                "recipient":{"id":row.recipient_id,"name":pair.recipient_name}}))
        } else {
            None
        };
        tx.commit().await?;
        Ok(json!({"generation":c.generation,"owned":owned,"verified":verified,"offer":offer}))
    }
}
