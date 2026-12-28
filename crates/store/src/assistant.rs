//! A personal turn is a bounded model run initiated by its verified owner.
//! It never creates a seat or copies a human's permissions into a grant.
use crate::{
    CallOrigin, Error, Human, Keyring, KnowledgeHit, KnowledgeQuery, ProcessingPermit,
    ProcessingPurpose, ProcessingRequest, Store,
    onboarding::StudySource,
    work::{Tx, current_human},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

mod handoff;
pub use handoff::{Destination, DraftSelection, Handoff};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub id: Uuid,
    pub profile: Uuid,
    pub team: Option<Uuid>,
    pub collection: Option<Uuid>,
    pub consent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub expected_revision: i64,
    pub request_id: Uuid,
    pub message: String,
}

#[derive(Serialize, FromRow)]
pub struct Summary {
    pub id: Uuid,
    pub revision: i64,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quote {
    pub citation: Uuid,
    pub quote: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Answer { text: String, citations: Vec<Quote> },
    Draft { text: String },
    Clarify { text: String },
    Insufficient { text: String },
    Escalate { text: String },
}

#[derive(Serialize, Deserialize)]
pub struct Exchange {
    pub message: String,
    pub reply: Reply,
}

#[derive(Serialize)]
pub struct Conversation {
    pub id: Uuid,
    pub revision: i64,
    pub profile: Uuid,
    pub team: Option<Uuid>,
    pub collection: Option<Uuid>,
    pub expires_at: DateTime<Utc>,
    pub turns: Vec<Exchange>,
}

pub struct Turn {
    pub permit: ProcessingPermit,
    pub history: Vec<Exchange>,
    pub evidence: Vec<KnowledgeHit>,
    pub message: String,
    reservation: Uuid,
    thread: Uuid,
}

#[derive(FromRow)]
struct Thread {
    id: Uuid,
    revision: i64,
    profile_id: Uuid,
    team_id: Option<Uuid>,
    collection_id: Option<Uuid>,
    binding: Option<Uuid>,
    expires_at: DateTime<Utc>,
}

impl Thread {
    // A row lock protects the original expiry, but time can pass while
    // waiting for that lock, a model budget, or a task destination.
    async fn check_expiry(&self, tx: &mut Tx<'_>) -> Result<(), Error> {
        sqlx::query("SELECT 1 WHERE $1::timestamptz > clock_timestamp()")
            .bind(self.expires_at)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?;
        Ok(())
    }

    async fn commit_live(&self, mut tx: Tx<'_>) -> Result<(), Error> {
        self.check_expiry(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    fn request(&self, request_id: Uuid) -> ProcessingRequest {
        let mut sources = vec!["assistant.private".into()];
        if let Some(id) = self.collection_id {
            sources.extend([
                "knowledge.search".into(),
                format!("knowledge.collection.{id}"),
            ]);
        }
        ProcessingRequest {
            purpose: ProcessingPurpose::Assistant,
            profile: self.profile_id,
            team: self.team_id,
            request_id,
            sources,
        }
    }

    fn view(&self, turns: Vec<Exchange>) -> Conversation {
        Conversation {
            id: self.id,
            revision: self.revision,
            profile: self.profile_id,
            team: self.team_id,
            collection: self.collection_id,
            expires_at: self.expires_at,
            turns,
        }
    }
}

async fn owner(tx: &mut Tx<'_>, actor: &Human) -> Result<(), Error> {
    current_human(tx, actor).await?;
    crate::knowledge::sources::verified(tx, actor).await
}

async fn binding(tx: &mut Tx<'_>, actor: &Human, id: Option<Uuid>) -> Result<Option<Uuid>, Error> {
    let Some(id) = id else { return Ok(None) };
    let binding=sqlx::query_scalar("SELECT m.binding FROM knowledge_members m
        JOIN knowledge_collections c ON c.id=m.collection_id
        WHERE m.collection_id=$1 AND m.principal_id=$2 AND NOT c.paused AND c.origin IN ('published','synchronized')
          AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()) FOR SHARE OF m,c")
        .bind(id).bind(actor.id()).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    Ok(Some(binding))
}

async fn locked(tx: &mut Tx<'_>, actor: &Human, id: Uuid) -> Result<Thread, Error> {
    owner(tx, actor).await?;
    let thread: Thread = sqlx::query_as(
        "SELECT * FROM assistant_threads
        WHERE id=$1 AND owner_id=$2 AND expires_at>clock_timestamp() FOR UPDATE",
    )
    .bind(id)
    .bind(actor.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    if binding(tx, actor, thread.collection_id).await? != thread.binding {
        return Err(Error::Denied);
    }
    crate::processing::check_profile(tx, actor.id(), thread.request(Uuid::nil())).await?;
    // Profile authorization uses the operator ID without an interactive
    // session. Rebind this transaction to the verified evidence reader.
    owner(tx, actor).await?;
    Ok(thread)
}

// Validate every previous input, not just the passages a model chose to cite.
async fn dependencies(
    tx: &mut Tx<'_>,
    actor: &Human,
    thread: Uuid,
    include: Option<Uuid>,
) -> Result<Vec<KnowledgeHit>, Error> {
    let rows:Vec<KnowledgeHit>=sqlx::query_as("WITH expected AS (
        SELECT e.* FROM assistant_turns t CROSS JOIN LATERAL jsonb_to_recordset(t.dependencies)
            AS e(citation_id uuid, collection_id uuid, binding uuid, revision bigint, generation bigint, digest text, precedence_id uuid)
        WHERE t.thread_id=$1 AND (t.ciphertext IS NOT NULL OR t.reservation_id=$3)
    ) SELECT p.*,p.content excerpt FROM expected e JOIN readable_passages p
        USING(citation_id,collection_id,binding,revision,generation,digest)
        WHERE p.principal_id=$2 AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM e.precedence_id
        ORDER BY p.citation_id")
        .bind(thread).bind(actor.id()).bind(include).fetch_all(&mut **tx).await?;
    let n: i64 = sqlx::query_scalar(
        "SELECT coalesce(sum(jsonb_array_length(dependencies)),0)::bigint FROM assistant_turns
        WHERE thread_id=$1 AND (ciphertext IS NOT NULL OR reservation_id=$2)",
    )
    .bind(thread)
    .bind(include)
    .fetch_one(&mut **tx)
    .await?;
    if rows.len() != n as usize {
        return Err(Error::Conflict(
            "assistant source access or revision changed",
        ));
    }
    Ok(rows)
}

async fn history(tx: &mut Tx<'_>, thread: &Thread, key: &Keyring) -> Result<Vec<Exchange>, Error> {
    let encrypted: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT reservation_id,ciphertext FROM assistant_turns
        WHERE thread_id=$1 AND ciphertext IS NOT NULL ORDER BY position",
    )
    .bind(thread.id)
    .fetch_all(&mut **tx)
    .await?;
    if encrypted.len() != thread.revision as usize {
        return Err(Error::Conflict("assistant history changed"));
    }
    encrypted
        .into_iter()
        .map(|(id, bytes)| {
            let data = key.open_extension("assistant.turn", id, &bytes)?;
            Ok(serde_json::from_str(&data)?)
        })
        .collect()
}

const EXPIRE_BATCH: &str = "DELETE FROM assistant_threads WHERE id IN (
    SELECT id FROM assistant_threads WHERE expires_at<=statement_timestamp()
    ORDER BY expires_at,id FOR UPDATE SKIP LOCKED LIMIT 64)";

impl Store {
    pub(crate) async fn expire_assistant_threads(&self) -> Result<(), Error> {
        sqlx::query(EXPIRE_BATCH).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn assistant_threads(
        &self,
        actor: &Human,
        before: Option<Uuid>,
    ) -> Result<Vec<Summary>, Error> {
        let mut tx = self.pool.begin().await?;
        owner(&mut tx, actor).await?;
        sqlx::query(EXPIRE_BATCH).execute(&mut *tx).await?;
        let rows = sqlx::query_as(
            "SELECT * FROM assistant_threads WHERE owner_id=$1 AND expires_at>clock_timestamp()
            AND ($2::uuid IS NULL OR (created_at,id)<(SELECT created_at,id FROM assistant_threads
                WHERE id=$2 AND owner_id=$1)) ORDER BY created_at DESC,id DESC LIMIT 50",
        )
        .bind(actor.id())
        .bind(before)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn start_assistant(&self, actor: &Human, req: Start) -> Result<Uuid, Error> {
        if !req.consent || req.id.is_nil() {
            return Err(Error::Invalid("personal consent or thread id"));
        }
        let mut tx = self.pool.begin().await?;
        owner(&mut tx, actor).await?;
        let bound = binding(&mut tx, actor, req.collection).await?;
        sqlx::query("INSERT INTO assistant_threads(id,owner_id,profile_id,team_id,collection_id,binding)
            SELECT $1,$2,$3,$4,$5,$6 WHERE EXISTS(SELECT 1 FROM model_profiles WHERE id=$3 AND enabled)
                AND ($4::uuid IS NULL OR EXISTS(SELECT 1 FROM teams WHERE id=$4)) ON CONFLICT DO NOTHING")
            .bind(req.id).bind(actor.id()).bind(req.profile).bind(req.team).bind(req.collection).bind(bound)
            .execute(&mut *tx).await?;
        let row = locked(&mut tx, actor, req.id).await?;
        if row.profile_id != req.profile
            || row.team_id != req.team
            || row.collection_id != req.collection
        {
            return Err(Error::Conflict("assistant id already used"));
        }
        row.commit_live(tx).await?;
        Ok(req.id)
    }

    pub async fn assistant_conversation(
        &self,
        actor: &Human,
        id: Uuid,
        key: &Keyring,
    ) -> Result<Conversation, Error> {
        let mut tx = self.pool.begin().await?;
        let thread = locked(&mut tx, actor, id).await?;
        dependencies(&mut tx, actor, id, None).await?;
        let data = history(&mut tx, &thread, key).await?;
        thread.commit_live(tx).await?;
        Ok(thread.view(data))
    }

    pub async fn forget_assistant(&self, actor: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        owner(&mut tx, actor).await?;
        sqlx::query("DELETE FROM assistant_threads WHERE owner_id=$1 AND id=$2")
            .bind(actor.id())
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn begin_assistant_turn(
        &self,
        actor: &Human,
        id: Uuid,
        ask: Ask,
        key: &Keyring,
    ) -> Result<Turn, Error> {
        if ask.request_id.is_nil()
            || ask.message.trim().is_empty()
            || ask.message.len() > 4096
            || ask
                .message
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
        {
            return Err(Error::Invalid("assistant request"));
        }
        let mut tx = self.begin_reservation().await?;
        let thread = locked(&mut tx, actor, id).await?;
        if thread.revision != ask.expected_revision || thread.revision >= 24 {
            return Err(Error::Conflict(
                "assistant revision changed or thread is full",
            ));
        }
        // An abandoned call keeps its budget and request ID. Only its
        // unpublished slot can be reclaimed, and late responses are fenced.
        sqlx::query(
            "DELETE FROM assistant_turns WHERE thread_id=$1 AND ciphertext IS NULL
            AND opened_at<=clock_timestamp()-interval '2 minutes'",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        let history = history(&mut tx, &thread, key).await?;
        let mut evidence = dependencies(&mut tx, actor, id, None).await?;
        let previous = evidence.len();
        if let Some(collection) = thread.collection_id
            && previous < 24
        {
            let mut query = ask.message.split_whitespace().collect::<Vec<_>>().join(" ");
            while query.len() > 512 {
                query.pop();
            }
            let found = crate::knowledge::search::search(
                &mut tx,
                actor.id(),
                KnowledgeQuery {
                    query: query.trim_end().into(),
                    collection_id: Some(collection),
                    limit: Some(5),
                },
            )
            .await?;
            for hit in found {
                if evidence.len() >= 24 {
                    break;
                }
                if !evidence.iter().any(|h| h.citation_id == hit.citation_id) {
                    evidence.push(hit);
                }
            }
        }
        let permit =
            Self::reserve_processing_in(&mut tx, actor, thread.request(ask.request_id)).await?;
        let CallOrigin::Processing(reservation) = permit.origin else {
            return Err(Error::Denied);
        };
        let sources = evidence[previous..]
            .iter()
            .map(StudySource::from)
            .collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO assistant_turns(reservation_id,thread_id,session_id,position,dependencies)
            VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING RETURNING reservation_id",
        )
        .bind(reservation)
        .bind(id)
        .bind(actor.session)
        .bind(thread.revision + 1)
        .bind(Json(sources))
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("another turn is already in progress"))?;
        thread.commit_live(tx).await?;
        Ok(Turn {
            permit,
            history,
            evidence,
            message: ask.message,
            reservation,
            thread: id,
        })
    }

    pub async fn discard_assistant_turn(&self, turn: &Turn) -> Result<(), Error> {
        sqlx::query("DELETE FROM assistant_turns WHERE reservation_id=$1 AND ciphertext IS NULL")
            .bind(turn.reservation)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn finish_assistant_turn(
        &self,
        actor: &Human,
        turn: &Turn,
        reply: &Reply,
        key: &Keyring,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let thread = locked(&mut tx, actor, turn.thread).await?;
        let inputs = dependencies(&mut tx, actor, turn.thread, Some(turn.reservation)).await?;
        validate_reply(reply, &inputs)?;
        let text =
            serde_json::to_string(&serde_json::json!({"message":turn.message,"reply":reply}))?;
        if text.len() > 16384 {
            return Err(Error::Invalid("assistant output too large"));
        }
        let ciphertext = key.seal_extension("assistant.turn", turn.reservation, &text)?;
        sqlx::query(
            "UPDATE assistant_turns t SET ciphertext=$1 FROM model_calls c
            WHERE c.processing_id=t.reservation_id AND c.status='success' AND c.purpose='assistant'
            AND t.thread_id=$2 AND t.reservation_id=$3 AND t.session_id=$4 AND t.position=$5
            AND t.ciphertext IS NULL AND t.opened_at>clock_timestamp()-interval '2 minutes'
            RETURNING t.position",
        )
        .bind(ciphertext)
        .bind(thread.id)
        .bind(turn.reservation)
        .bind(actor.session)
        .bind(thread.revision + 1)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("assistant turn no longer current"))?;
        sqlx::query("UPDATE assistant_threads SET revision=revision+1 WHERE id=$1")
            .bind(thread.id)
            .execute(&mut *tx)
            .await?;
        thread.commit_live(tx).await
    }
}

fn validate_reply(reply: &Reply, inputs: &[KnowledgeHit]) -> Result<(), Error> {
    let text = match reply {
        Reply::Answer { text, citations } => {
            if citations.is_empty()
                || citations.len() > 6
                || crate::precedence::missing_governing(
                    inputs,
                    citations.iter().map(|q| q.citation),
                )
                .is_some()
                || citations.iter().any(|q| {
                    !inputs
                        .iter()
                        .any(|h| h.citation_id == q.citation && h.contains_quote(&q.quote))
                })
                || !crate::knowledge::record_keys::supported(
                    text,
                    citations.iter().map(|q| q.quote.as_str()),
                )
            {
                return Err(Error::Invalid("unsupported assistant citation"));
            }
            text
        }
        Reply::Draft { text }
        | Reply::Insufficient { text }
        | Reply::Clarify { text }
        | Reply::Escalate { text } => text,
    };
    if text.trim().is_empty() || text.len() > 6000 {
        return Err(Error::Invalid("assistant response"));
    }
    Ok(())
}

pub(crate) async fn dispatch(tx: &mut Tx<'_>, id: Uuid, person: Uuid) -> Result<(), Error> {
    let (thread, session): (Uuid, Uuid) = sqlx::query_as(
        "SELECT a.thread_id,a.session_id
        FROM assistant_turns a JOIN assistant_threads t ON a.thread_id=t.id AND t.owner_id=$2
        WHERE a.reservation_id=$1 AND a.position=t.revision+1 AND a.ciphertext IS NULL
        AND a.opened_at>clock_timestamp()-interval '2 minutes' FOR UPDATE OF t",
    )
    .bind(id)
    .bind(person)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let actor = Human {
        id: person,
        session: Some(session),
    };
    let current = locked(tx, &actor, thread).await?;
    dependencies(tx, &actor, thread, Some(id)).await?;
    current.check_expiry(tx).await
}

#[cfg(test)]
mod tests;
