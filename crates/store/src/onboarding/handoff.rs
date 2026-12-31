//! Offer one private handbook edition to a different current owner of its seat.
//! Receiving a proposal does not share the workbook or delegate a source grant.
use super::*;
use crate::{handbook, peer_delegation::authenticated};
use chrono::{DateTime, Utc};
use serde_json::Value;

mod receive;

const STALE: Error = Error::Conflict("the interview, seat or handoff changed; review it again");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OfferRequest {
    request_id: Uuid,
    revision: i64,
    role_digest: String,
    seat_id: Uuid,
    recipient_id: Uuid,
    expected_handbook_revision: i64,
    confirm_share: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acceptance {
    review: String,
    confirm_responsibilities: bool,
}

#[derive(FromRow)]
struct Offer {
    id: Uuid,
    session_id: Uuid,
    revision: i64,
    sender_id: Uuid,
    sender_session: Uuid,
    recipient_id: Uuid,
    seat_id: Uuid,
    role_digest: String,
    policy_revision: i64,
    handbook_revision: i64,
    selection: String,
    expires_at: DateTime<Utc>,
}

impl Offer {
    fn sender(&self) -> Human {
        Human {
            id: self.sender_id,
            session: Some(self.sender_session),
        }
    }

    fn pending(&self) -> Value {
        json!({"id":self.id,"seat_id":self.seat_id,
            "recipient_id":self.recipient_id,"expires_at":self.expires_at})
    }
}

// Only this module constructs the checked, non-serializable adoption argument.
pub(crate) struct Shared(OnboardingSession);

impl Shared {
    pub(crate) fn into_session(self) -> OnboardingSession {
        self.0
    }
}

struct Proposal {
    book: OnboardingSession,
    readers: Readers,
    entries: Vec<handbook::Entry>,
    policy: i64,
    selection: String,
    sender_name: String,
    seat_name: String,
}

struct Readers {
    teacher_sources: Vec<StudySource>,
    worker: Uuid,
    worker_sources: Vec<StudySource>,
    collections: Vec<Uuid>,
}

impl Readers {
    // The seat, interview and recipient memberships are locked. Their
    // deadlines can still pass while the final audit record waits.
    async fn recheck(
        &self,
        tx: &mut Tx<'_>,
        offer: &Offer,
        recipient: Option<&Human>,
    ) -> Result<(), Error> {
        handbook::recheck_adoption(
            tx,
            &offer.sender(),
            self.worker,
            &self.teacher_sources,
            &self.worker_sources,
        )
        .await?;
        if let Some(owner) = recipient {
            if owner.id() != offer.recipient_id {
                return Err(Error::Denied);
            }
            authenticated(tx, owner).await?;
            handbook::passages(tx, owner.id(), &self.teacher_sources, false).await?;
        }
        let current = sqlx::query_scalar::<_, bool>(
            "SELECT clock_timestamp() < $1 AND count(*) = cardinality($3::uuid[])
             FROM knowledge_members WHERE principal_id=$2 AND collection_id=ANY($3)
             AND (expires_at IS NULL OR expires_at>clock_timestamp())",
        )
        .bind(offer.expires_at)
        .bind(offer.recipient_id)
        .bind(&self.collections)
        .fetch_one(&mut **tx)
        .await?;
        if !current {
            return Err(STALE);
        }
        Ok(())
    }
}

fn complete(w: &Workbook) -> bool {
    w.pending.is_empty()
        && w.next_topics().is_empty()
        && w.practice().is_some_and(|p| p["complete"] == true)
}

async fn proposal(
    tx: &mut Tx<'_>,
    sender: &Human,
    id: Uuid,
    seat_id: Uuid,
    recipient: Uuid,
    expected: i64,
) -> Result<Proposal, Error> {
    authenticated(tx, sender).await?;
    let seat = handbook::owner(tx, sender, seat_id).await?;
    let mut book = locked(tx, sender, id).await?;
    if !complete(&book.state) {
        if let Some(draft) = &book.state.draft {
            draft.check_handbook_topics()?;
        }
        return Err(Error::Conflict(
            "complete practice and resolve the open questions before sharing",
        ));
    }
    let draft = book.state.draft.as_ref().ok_or(STALE)?;
    let digest = draft.role.digest();
    let team = book.state.setup.team_id;
    let (name, policy): (String, i64) = sqlx::query_as(
        "SELECT name,policy_revision FROM seats WHERE id=$1 AND team_id=$2 AND role_digest=$3
         AND NOT release_pending AND $4=coalesce((SELECT max(revision) FROM seat_handbook_versions
             WHERE seat_id=$1),0)",
    )
    .bind(seat_id)
    .bind(team)
    .bind(&digest)
    .bind(expected)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(STALE)?;
    let (sender_name, sender_assignment, next_name, next_assignment): (
        String,
        Option<Uuid>,
        String,
        Uuid,
    ) = sqlx::query_as(
        "SELECT s.name,(SELECT assignment_id FROM memberships
                WHERE principal_id=s.id AND team_id=$2 AND role='owner'),p.name,m.assignment_id
            FROM principals s, principals p JOIN memberships m ON m.principal_id=p.id
            WHERE s.id=$1 AND p.id=$3 AND p.id<>s.id AND p.enabled AND p.kind='employee'
                AND m.team_id=$2 AND m.role='owner' FOR SHARE OF p,m",
    )
    .bind(sender.id())
    .bind(team)
    .bind(recipient)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let entries = handbook::proposed_entries(draft)?;
    handbook::validate(&entries)?;
    // Serialize changes to the enrolled sources with acceptance. Verify the
    // recipient's upstream proof later, in their own signed-in context.
    let collections: BTreeSet<_> = book.state.sources.iter().map(|s| s.collection_id).collect();
    let ids: Vec<_> = collections.into_iter().collect();
    let bindings: Vec<(Uuid,Uuid)> = sqlx::query_as(
        "SELECT c.id,m.binding FROM knowledge_collections c JOIN knowledge_members m ON m.collection_id=c.id
         WHERE c.id=ANY($1) AND m.principal_id=$2
            AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
         ORDER BY c.id FOR SHARE OF c,m"
    ).bind(&ids).bind(recipient).fetch_all(&mut **tx).await?;
    if bindings.len() != ids.len() {
        return Err(Error::Denied);
    }
    validate_sources(tx, sender, &mut book.state.sources, false).await?;
    let hits = handbook::passages(tx, seat.principal_id, &book.state.sources, false).await?;
    let worker_sources: Vec<_> = hits.iter().map(StudySource::from).collect();
    let selection = sha256(&canonical_json(&json!([
        "onboarding.offer.v1",
        book.id,
        book.revision,
        team,
        sender.id(),
        sender.session,
        sender_name,
        sender_assignment,
        recipient,
        next_name,
        next_assignment,
        seat_id,
        seat.principal_id,
        name,
        policy,
        expected,
        digest,
        entries,
        book.state.sources,
        bindings,
        worker_sources
    ])));
    Ok(Proposal {
        readers: Readers {
            teacher_sources: book.state.sources.clone(),
            worker: seat.principal_id,
            worker_sources,
            collections: ids,
        },
        book,
        entries,
        policy,
        selection,
        sender_name,
        seat_name: name,
    })
}

impl Store {
    pub async fn teaching_options(&self, teacher: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        authenticated(&mut tx, teacher).await?;
        let book = locked(&mut tx, teacher, id).await?;
        let team = book.state.setup.team_id;
        let draft = book
            .state
            .draft
            .as_ref()
            .ok_or(Error::Conflict("draft a role first"))?;
        let digest = draft.role.digest();
        let seats: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',s.id,'name',s.name,'handbook_revision',
                coalesce((SELECT max(revision) FROM seat_handbook_versions h WHERE h.seat_id=s.id),0))
             FROM seats s JOIN principals p ON p.id=s.principal_id
             WHERE s.team_id=$1 AND s.role_digest=$2 AND s.mode<>'replay' AND p.enabled AND NOT s.release_pending
             ORDER BY s.name,s.id"
        ).bind(team).bind(&digest).fetch_all(&mut *tx).await?;
        let owners: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',p.id,'name',p.name) FROM memberships m JOIN principals p ON p.id=m.principal_id
             WHERE m.team_id=$1 AND m.role='owner' AND p.id<>$2 AND p.enabled AND p.kind='employee'
             ORDER BY p.name,p.id"
        ).bind(team).bind(teacher.id()).fetch_all(&mut *tx).await?;
        let pending: Option<Offer> = sqlx::query_as(
            "SELECT * FROM onboarding_handbook_offers WHERE session_id=$1 AND state='pending'
             AND expires_at>clock_timestamp()",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let response = json!({"revision":book.revision,"role_digest":digest,
            "practice_complete":complete(&book.state),"owners":owners,"seats":seats,
            "entries":handbook::proposed_entries(draft)?,"pending":pending.as_ref().map(Offer::pending)});
        tx.commit().await?;
        Ok(response)
    }

    pub async fn offer_teaching(
        &self,
        teacher: &Human,
        id: Uuid,
        input: OfferRequest,
    ) -> Result<Value, Error> {
        if !input.confirm_share || input.request_id.is_nil() {
            return Err(STALE);
        }
        let mut tx = self.pool.begin().await?;
        let p = proposal(
            &mut tx,
            teacher,
            id,
            input.seat_id,
            input.recipient_id,
            input.expected_handbook_revision,
        )
        .await?;
        if p.book.revision != input.revision
            || p.book.state.draft.as_ref().ok_or(STALE)?.role.digest() != input.role_digest
        {
            return Err(STALE);
        }
        sqlx::query("UPDATE onboarding_handbook_offers SET state='invalidated',ended_at=clock_timestamp()
            WHERE session_id=$1 AND state='pending' AND (expires_at<=clock_timestamp() OR revision<>$2)")
            .bind(id).bind(input.revision).execute(&mut *tx).await?;
        let inserted: Option<Offer> = sqlx::query_as(
            "INSERT INTO onboarding_handbook_offers(id,session_id,revision,sender_id,sender_session,
                request_id,recipient_id,seat_id,role_digest,policy_revision,handbook_revision,selection)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) ON CONFLICT DO NOTHING RETURNING *"
        ).bind(Uuid::new_v4()).bind(id).bind(input.revision).bind(teacher.id())
            .bind(teacher.session).bind(input.request_id).bind(input.recipient_id).bind(input.seat_id)
            .bind(input.role_digest).bind(p.policy).bind(input.expected_handbook_revision).bind(&p.selection)
            .fetch_optional(&mut *tx).await?;
        let offer = if let Some(row) = inserted {
            record(&mut tx, teacher, &row, "offered").await?;
            row
        } else {
            sqlx::query_as(
                "SELECT * FROM onboarding_handbook_offers WHERE sender_id=$1 AND request_id=$2
                 AND selection=$3 AND state='pending' AND expires_at>clock_timestamp()",
            )
            .bind(teacher.id())
            .bind(input.request_id)
            .bind(p.selection)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(STALE)?
        };
        p.readers.recheck(&mut tx, &offer, None).await?;
        tx.commit().await?;
        Ok(offer.pending())
    }
}

async fn record(tx: &mut Tx<'_>, actor: &Human, row: &Offer, state: &str) -> Result<(), Error> {
    log(
        tx,
        actor.id(),
        None,
        "onboarding.handoff",
        json!({"id":row.id,
        "seat":row.seat_id,"recipient":row.recipient_id,"state":state}),
    )
    .await
}
