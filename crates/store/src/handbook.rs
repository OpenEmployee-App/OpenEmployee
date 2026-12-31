//! Reviewed, seat-local instructions. Reading upstream material and changing
//! an agent's authority remain separate operations.
use crate::{
    Error, Human, KnowledgeHit, Lease, ModelAccess, Store,
    onboarding::{HandbookEntry, StudySource, Topic},
    releases::{at_checkpoint, invalidate_proposed, owns},
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use openemployee_domain::{
    content::{Detection, SourceRule, filter_sources},
    controls::CompanyControls,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use std::collections::BTreeSet;
use uuid::Uuid;

mod corrections;
pub use corrections::Correction;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Section {
    Responsibility,
    Procedure,
    Term,
    Contact,
    System,
    Exception,
    Method,
    Decision,
    Gap,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub section: Section,
    pub title: String,
    pub guidance: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct Edition {
    pub id: Uuid,
    pub revision: i64,
    pub role_digest: String,
    pub approved_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub entries: Json<Vec<Entry>>,
    pub sources: Json<Vec<StudySource>>,
    pub interview_id: Option<Uuid>,
    pub interview_revision: Option<i64>,
    pub from_study: bool,
    #[serde(skip)]
    #[sqlx(default)]
    correction_anchor: Option<Uuid>,
    #[serde(skip)]
    #[sqlx(default)]
    correction_entry: Option<i16>,
    #[serde(skip)]
    #[sqlx(default)]
    correction_base: Option<i64>,
    #[serde(skip)]
    #[sqlx(default)]
    corrected_entries: Vec<i16>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    AcceptStudy {
        study: Uuid,
    },
    Edit {
        entries: Vec<Entry>,
        #[serde(default)]
        citations: BTreeSet<Uuid>,
    },
    Adopt {
        session: Uuid,
        revision: i64,
    },
    Restore {
        revision: i64,
    },
    Clear,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Update {
    pub expected_revision: i64,
    pub change: Change,
    #[serde(default)]
    pub confirm_responsibilities: bool,
}

#[derive(FromRow)]
pub(crate) struct Seat {
    team_id: Uuid,
    pub(crate) principal_id: Uuid,
    pub(crate) role_digest: String,
}

pub(crate) async fn owner(tx: &mut Tx<'_>, human: &Human, id: Uuid) -> Result<Seat, Error> {
    let kind = current_human(tx, human).await?;
    let seat:Seat=sqlx::query_as("SELECT s.team_id,s.principal_id,s.role_digest FROM seats s JOIN principals p ON p.id=s.principal_id
        WHERE s.id=$1 AND p.enabled AND s.mode<>'replay' FOR UPDATE OF s")
        .bind(id).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)?;
    owns(tx, human, &kind, seat.team_id).await?;
    Ok(seat)
}

async fn edition(
    tx: &mut Tx<'_>,
    seat: Uuid,
    revision: Option<i64>,
) -> Result<Option<Edition>, Error> {
    Ok(sqlx::query_as("SELECT * FROM seat_handbook_versions WHERE seat_id=$1 AND ($2::bigint IS NULL OR revision=$2)
        ORDER BY revision DESC LIMIT 1").bind(seat).bind(revision).fetch_optional(&mut **tx).await?)
}

// Resolve through the actual reader's principal. A source owner and the seat
// can have different bindings, but must see the same revision and content.
pub(crate) async fn passages(
    tx: &mut Tx<'_>,
    reader: Uuid,
    sources: &[StudySource],
    own_binding: bool,
) -> Result<Vec<KnowledgeHit>, Error> {
    let rows = matching_passages(tx, reader, sources, own_binding).await?;
    if rows.len() != sources.len() {
        return Err(Error::Denied);
    }
    Ok(rows)
}

// Only the editor's preflight may inspect coverage of a partial match.
// Handbook readers and writers must resolve every source through passages().
async fn matching_passages(
    tx: &mut Tx<'_>,
    reader: Uuid,
    sources: &[StudySource],
    own_binding: bool,
) -> Result<Vec<KnowledgeHit>, Error> {
    if sources.is_empty() {
        return Ok(vec![]);
    }
    let rows:Vec<KnowledgeHit>=sqlx::query_as("SELECT p.*,p.content AS excerpt FROM readable_passages p
        JOIN jsonb_to_recordset($2::jsonb) AS e(citation_id uuid,collection_id uuid,revision bigint,digest text,
            binding uuid,generation bigint,precedence_id uuid) USING (citation_id,collection_id,revision,digest)
        WHERE p.principal_id=$1 AND (NOT $3 OR (p.binding=e.binding AND p.generation=e.generation))
          AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM e.precedence_id ORDER BY p.citation_id")
        .bind(reader).bind(Json(sources)).bind(own_binding).fetch_all(&mut **tx).await?;
    Ok(rows)
}

async fn new_sources(
    tx: &mut Tx<'_>,
    human: &Human,
    agent: Uuid,
    ids: &BTreeSet<Uuid>,
) -> Result<Vec<StudySource>, Error> {
    if ids.len() > 32 {
        return Err(Error::Invalid("handbook citations"));
    }
    let hits:Vec<KnowledgeHit>=sqlx::query_as("SELECT p.*,p.content AS excerpt FROM readable_passages p
        WHERE p.principal_id=$1 AND p.citation_id=ANY($2) AND EXISTS(SELECT 1 FROM readable_passages h
            WHERE h.principal_id=$3 AND h.citation_id=p.citation_id AND h.digest=p.digest) ORDER BY p.citation_id")
        .bind(agent).bind(ids.iter().copied().collect::<Vec<_>>()).bind(human.id()).fetch_all(&mut **tx).await?;
    if hits.len() != ids.len() {
        return Err(Error::Denied);
    }
    Ok(hits.iter().map(StudySource::from).collect())
}

pub(crate) fn validate(entries: &[Entry]) -> Result<(), Error> {
    if entries.len() > 64
        || serde_json::to_vec(entries)?.len() > 48 * 1024
        || entries.iter().any(|e| {
            e.title.trim().is_empty()
                || e.title.len() > 180
                || e.guidance.trim().is_empty()
                || e.guidance.len() > 3200
                || e.title.contains('\0')
                || e.guidance.contains('\0')
        })
    {
        return Err(Error::Invalid("handbook entries"));
    }
    Ok(())
}

fn section(topic: Topic) -> Section {
    match topic {
        Topic::Responsibilities => Section::Responsibility,
        Topic::Outputs | Topic::Recurrence => Section::Procedure,
        Topic::Dependencies => Section::System,
        Topic::Relationships | Topic::Communication => Section::Contact,
        Topic::Exceptions | Topic::Escalation => Section::Exception,
        Topic::Authority | Topic::Budget | Topic::Qualification => Section::Decision,
    }
}

impl From<&HandbookEntry> for Entry {
    fn from(line: &HandbookEntry) -> Self {
        Self {
            section: section(line.topic),
            title: format!("{:?}", line.topic),
            guidance: line.guidance.clone(),
        }
    }
}

pub(crate) fn proposed_entries(
    draft: &crate::onboarding::OnboardingDraft,
) -> Result<Vec<Entry>, Error> {
    draft.check_handbook_topics()?;
    let mut entries: Vec<_> = draft.handbook.iter().map(Entry::from).collect();
    entries.extend(draft.gaps.iter().map(|gap| Entry {
        section: Section::Gap,
        title: "Open question".into(),
        guidance: gap.clone(),
    }));
    Ok(entries)
}

// An adoption pins an immutable interview revision. Reconstruct only exact,
// unambiguous links; an edited entry cannot inherit the old entry's evidence.
async fn procedure_links(
    tx: &mut Tx<'_>,
    book: &Edition,
    hits: &[KnowledgeHit],
) -> Result<Vec<Vec<Uuid>>, Error> {
    let mut links = vec![vec![]; book.entries.len()];
    let (Some(id), Some(revision)) = (book.interview_id, book.interview_revision) else {
        return Ok(links);
    };
    let candidates = hits
        .iter()
        .filter(|hit| hit.authority == "procedure")
        .map(|hit| hit.citation_id)
        .collect::<BTreeSet<_>>();
    if candidates.is_empty() {
        return Ok(links);
    }
    let original: Json<Vec<HandbookEntry>> = sqlx::query_scalar(
        "SELECT state #> '{draft,handbook}' FROM onboarding_revisions WHERE session_id=$1 AND revision=$2"
    ).bind(id).bind(revision).fetch_one(&mut **tx).await?;
    let lines = original.iter().map(Entry::from).collect::<Vec<_>>();
    for (index, (entry, refs)) in book.entries.iter().zip(&mut links).enumerate() {
        // Even if the wording changes back, a corrected line cannot silently
        // recover the original interview's procedure citation.
        if book.corrected_entries.contains(&(index as i16)) {
            continue;
        }
        let mut matches = lines
            .iter()
            .zip(original.iter())
            .filter(|(line, _)| *line == entry);
        let Some((_, line)) = matches.next() else {
            continue;
        };
        if matches.next().is_some()
            || book.entries.iter().filter(|other| *other == entry).count() != 1
        {
            continue;
        }
        for reference in &line.evidence {
            if let Some(id) = reference
                .strip_prefix("citation:")
                .and_then(|s| s.parse::<Uuid>().ok())
                && candidates.contains(&id)
                && !refs.contains(&id)
            {
                refs.push(id);
            }
        }
    }
    Ok(links)
}

impl Store {
    /// Check one of the editor's own interviews. This does not approve the
    /// change or lend the editor's source permissions to the employee.
    pub async fn preview_adoption(
        &self,
        human: &Human,
        id: Uuid,
        session: Uuid,
        revision: i64,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let seat = owner(&mut tx, human, id).await?;
        let interview = crate::onboarding::locked(&mut tx, human, session).await?;
        if interview.revision != revision || interview.state.setup.team_id != seat.team_id {
            return Err(Error::Conflict("interview is not current for this team"));
        }
        let current = edition(&mut tx, id, None).await?;
        let handbook_revision = current.as_ref().map_or(0, |b| b.revision);
        let mut view = json!({"seat":id, "session":session, "revision":revision,
            "handbook_revision":handbook_revision});
        let mut employee_sources = Vec::new();
        let status = match &interview.state.draft {
            None => "unfinished",
            Some(draft) if draft.role.digest() != seat.role_digest => "different_role",
            Some(draft) => {
                let entries = proposed_entries(draft)?;
                validate(&entries)?;
                let sources = &interview.state.sources;
                let hits = matching_passages(&mut tx, seat.principal_id, sources, false).await?;
                employee_sources.extend(hits.iter().map(StudySource::from));
                if hits.len() != sources.len() {
                    let missing: BTreeSet<_> = sources
                        .iter()
                        .filter(|s| !hits.iter().any(|hit| hit.citation_id == s.citation_id))
                        .map(|s| s.collection_id)
                        .collect();
                    view["missing_collections"] = json!(missing);
                    "missing_access"
                } else if current.as_ref().is_some_and(|book| {
                    // Editing preserves the interview ID, but a correction,
                    // new binding or changed guidance needs a fresh review.
                    book.interview_id == Some(session)
                        && book.interview_revision == Some(revision)
                        && book.role_digest == seat.role_digest
                        && book.corrected_entries.is_empty()
                        && book.entries.0 == entries
                        && book.sources.0 == employee_sources
                }) {
                    "in_use"
                } else if !at_checkpoint(&mut tx, id).await? {
                    "busy"
                } else {
                    view["entries"] = json!(entries);
                    view["source_count"] = json!(sources.len());
                    "ready"
                }
            }
        };
        view["status"] = json!(status);
        log(
            &mut tx,
            human.id(),
            None,
            "handbook.adoption_previewed",
            json!({"seat":id,"revision":handbook_revision}),
        )
        .await?;
        recheck_adoption(
            &mut tx,
            human,
            seat.principal_id,
            &interview.state.sources,
            &employee_sources,
        )
        .await?;
        tx.commit().await?;
        Ok(view)
    }

    pub async fn handbook_seats(&self, human: &Human) -> Result<Vec<Value>, Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        let seats = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',s.id,'name',s.name,'team_id',s.team_id,
                'principal_id',p.id,'role_digest',s.role_digest)
            FROM seats s JOIN principals p ON p.id=s.principal_id AND p.enabled
            WHERE s.mode<>'replay' AND ($2 OR EXISTS(SELECT 1 FROM memberships m
                WHERE m.team_id=s.team_id AND m.principal_id=$1 AND m.role='owner'))
            ORDER BY s.name,s.id",
        )
        .bind(human.id())
        .bind(admin)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(seats)
    }

    pub async fn handbook(
        &self,
        human: &Human,
        id: Uuid,
        revision: Option<i64>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let seat = owner(&mut tx, human, id).await?;
        let book = edition(&mut tx, id, revision).await?;
        if revision.is_some() && book.is_none() {
            return Err(Error::NotFound);
        }
        let mut value = if let Some(book) = book {
            match passages(&mut tx, human.id(), &book.sources, false).await {
                Ok(hits) => {
                    let links = procedure_links(&mut tx, &book, &hits).await?;
                    let refs: Vec<Value> = hits
                        .iter()
                        .map(|h| {
                            json!({"citation_id":h.citation_id,"title":h.title,"locator":h.locator,
                        "revision":h.source_revision})
                        })
                        .collect();
                    let mut view = json!({"revision":book.revision,"available":true,"matches_role":book.role_digest==seat.role_digest,
                        "entries":book.entries,"references":refs,"procedure_links":links,"approved_by":book.approved_by,"created_at":book.created_at});
                    // Share only the origin of the adopted edition. Owners may
                    // read the handbook without access to the private interview.
                    if let (Some(session), Some(version)) =
                        (book.interview_id, book.interview_revision)
                        && sqlx::query_scalar::<_, bool>(
                            "SELECT state ? 'teacher_draft_revision' FROM onboarding_revisions
                             WHERE session_id=$1 AND revision=$2",
                        )
                        .bind(session)
                        .bind(version)
                        .fetch_one(&mut *tx)
                        .await?
                    {
                        view["started_from_teacher_draft"] = json!(true);
                    }
                    view["correction"] = book.provenance();
                    if revision.is_none()
                        && book.role_digest == seat.role_digest
                        && human.session.is_some()
                    {
                        view["guidance_edit"] =
                            corrections::describe(&mut tx, human, id, &seat, &book, &hits).await?;
                    }
                    view
                }
                Err(Error::Denied) => json!({"revision":book.revision,"available":false}),
                Err(other) => return Err(other),
            }
        } else {
            json!({"revision":0,"available":true,"matches_role":true,"entries":[],"references":[]})
        };
        value["term_refresh_pending"]=json!(sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT 1 FROM knowledge_term_rules WHERE seat_id=$1 AND ended_at IS NULL AND expires_at>clock_timestamp())"
        ).bind(id).fetch_one(&mut *tx).await?);
        log(
            &mut tx,
            human.id(),
            None,
            "handbook.inspected",
            json!({"seat":id,"revision":value["revision"]}),
        )
        .await?;
        tx.commit().await?;
        Ok(value)
    }

    pub async fn update_handbook(
        &self,
        human: &Human,
        id: Uuid,
        input: Update,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        let revision = Self::update_handbook_in(&mut tx, human, id, input, None).await?;
        tx.commit().await?;
        Ok(revision)
    }

    pub(crate) async fn update_handbook_in(
        tx: &mut Tx<'_>,
        human: &Human,
        id: Uuid,
        input: Update,
        shared: Option<crate::onboarding::handoff::Shared>,
    ) -> Result<i64, Error> {
        let seat = owner(tx, human, id).await?;
        let current = edition(tx, id, None).await?;
        let revision = current.as_ref().map_or(0, |b| b.revision);
        if revision != input.expected_revision || !at_checkpoint(tx, id).await? {
            return Err(Error::Conflict(
                "refresh the handbook and wait for a safe checkpoint",
            ));
        }
        let refresh = matches!(
            &input.change,
            Change::Edit { .. } | Change::AcceptStudy { .. }
        );
        let mut interview = None;
        let mut interview_revision = None;
        let mut direct_adoption = None;
        let mut from_study = false;
        let (entries, sources) = match input.change {
            Change::Clear => (vec![], vec![]),
            Change::AcceptStudy { study } => {
                from_study = true;
                let (entry, mut citations) =
                    crate::study::accept(tx, human, study, id, seat.principal_id, revision).await?;
                let mut entries = Vec::new();
                if let Some(existing) = &current {
                    if existing.role_digest != seat.role_digest {
                        return Err(Error::Conflict("review the current role handbook first"));
                    }
                    passages(tx, human.id(), &existing.sources, false).await?;
                    passages(tx, seat.principal_id, &existing.sources, true).await?;
                    entries = existing.entries.0.clone();
                    citations.extend(existing.sources.iter().cloned());
                    interview = existing.interview_id;
                    interview_revision = existing.interview_revision;
                }
                citations.sort_by_key(|s| s.citation_id);
                citations.dedup_by_key(|s| s.citation_id);
                if citations.len() > 32 {
                    return Err(Error::Invalid("handbook citations"));
                }
                entries.push(entry);
                (entries, citations)
            }
            Change::Adopt { session, revision } => {
                let draft = if let Some(shared) = shared {
                    shared.into_session()
                } else {
                    let draft = crate::onboarding::locked(tx, human, session).await?;
                    direct_adoption = Some(draft.state.sources.clone());
                    draft
                };
                if draft.id != session
                    || draft.revision != revision
                    || draft.state.setup.team_id != seat.team_id
                {
                    return Err(Error::Conflict("interview is not current for this team"));
                }
                let role = draft
                    .state
                    .draft
                    .as_ref()
                    .ok_or(Error::Invalid("unfinished interview"))?;
                if role.role.digest() != seat.role_digest {
                    return Err(Error::Conflict("publish and pin the reviewed role first"));
                }
                let entries = proposed_entries(role)?;
                let hits = passages(tx, seat.principal_id, &draft.state.sources, false).await?;
                interview = Some(session);
                interview_revision = Some(revision);
                (entries, hits.iter().map(StudySource::from).collect())
            }
            Change::Edit {
                entries,
                mut citations,
            } => {
                if entries.is_empty() {
                    return Err(Error::Invalid("use clear for an empty handbook"));
                }
                if let Some(existing) = &current {
                    if existing.role_digest != seat.role_digest {
                        return Err(Error::Conflict(
                            "clear or replace the previous role's handbook first",
                        ));
                    }
                    passages(tx, human.id(), &existing.sources, false).await?;
                    citations.extend(existing.sources.iter().map(|s| s.citation_id));
                    interview = existing.interview_id;
                    interview_revision = existing.interview_revision;
                    from_study = existing.from_study;
                }
                (
                    entries,
                    new_sources(tx, human, seat.principal_id, &citations).await?,
                )
            }
            Change::Restore { revision } => {
                let old = edition(tx, id, Some(revision))
                    .await?
                    .ok_or(Error::NotFound)?;
                if old.role_digest != seat.role_digest {
                    return Err(Error::Conflict(
                        "that handbook belongs to another role version",
                    ));
                }
                passages(tx, human.id(), &old.sources, false).await?;
                let hits = passages(tx, seat.principal_id, &old.sources, false).await?;
                interview = old.interview_id;
                interview_revision = old.interview_revision;
                from_study = old.from_study;
                (old.entries.0, hits.iter().map(StudySource::from).collect())
            }
        };
        validate(&entries)?;
        if !input.confirm_responsibilities
            && entries.iter().any(|e| {
                e.section == Section::Responsibility
                    && !current.as_ref().is_some_and(|b| b.entries.contains(e))
            })
        {
            return Err(Error::Conflict(
                "confirm the new ongoing responsibilities explicitly",
            ));
        }
        let revision = revision + 1;
        sqlx::query("INSERT INTO seat_handbook_versions(id,seat_id,revision,role_digest,approved_by,entries,sources,interview_id,interview_revision,from_study)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)").bind(Uuid::new_v4()).bind(id).bind(revision).bind(seat.role_digest)
            .bind(human.id()).bind(Json(entries)).bind(Json(&sources)).bind(interview).bind(interview_revision).bind(from_study).execute(&mut **tx).await?;
        activate(tx, human, id, revision, interview, None).await?;
        crate::corrections::after_approval(tx, human, id, revision, refresh).await?;
        if let Some(editor_sources) = direct_adoption {
            recheck_adoption(tx, human, seat.principal_id, &editor_sources, &sources).await?;
        }
        Ok(revision)
    }
}

// An audit write can wait beyond a session or grant deadline. Each reader
// must still have the same binding it used to prepare the preview or edition.
pub(crate) async fn recheck_adoption(
    tx: &mut Tx<'_>,
    editor: &Human,
    employee: Uuid,
    editor_sources: &[StudySource],
    employee_sources: &[StudySource],
) -> Result<(), Error> {
    current_human(tx, editor).await?;
    passages(tx, editor.id(), editor_sources, true).await?;
    passages(tx, employee, employee_sources, true).await?;
    Ok(())
}

async fn activate(
    tx: &mut Tx<'_>,
    human: &Human,
    id: Uuid,
    revision: i64,
    interview: Option<Uuid>,
    correction: Option<Value>,
) -> Result<(), Error> {
    sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    invalidate_proposed(tx, id).await?;
    let mut detail = json!({"seat":id,"revision":revision,"interview":interview});
    if let Some(change) = correction {
        detail["correction"] = change;
    }
    log(tx, human.id(), None, "handbook.approved", detail).await
}

/// The caller has validated the exact current reference, replacement record
/// and single-term edition under the locked seat. Never carry text from a
/// superseded citation into the replacement edition.
pub(crate) async fn replace_reference_term(
    tx: &mut Tx<'_>,
    editor: &Human,
    id: Uuid,
    expected: i64,
    entry: Entry,
    evidence: Uuid,
) -> Result<i64, Error> {
    let seat = owner(tx, editor, id).await?;
    let current = edition(tx, id, None).await?;
    if current.as_ref().map_or(0, |v|v.revision) != expected
        || !at_checkpoint(tx, id).await?
        || entry.section != Section::Term
        || current.is_some_and(|v| !v.entries.is_empty() && !matches!(v.entries.as_slice(), [e] if e.section==Section::Term && e.title==entry.title))
    {
        return Err(Error::Conflict("review the current handbook term"));
    }
    validate(std::slice::from_ref(&entry))?;
    let sources = new_sources(tx, editor, seat.principal_id, &[evidence].into()).await?;
    let revision = expected + 1;
    sqlx::query("INSERT INTO seat_handbook_versions(id,seat_id,revision,role_digest,approved_by,entries,sources,from_study)
        VALUES($1,$2,$3,$4,$5,$6,$7,false)")
        .bind(Uuid::new_v4()).bind(id).bind(revision).bind(seat.role_digest)
        .bind(editor.id()).bind(Json([entry])).bind(Json(sources)).execute(&mut **tx).await?;
    activate(tx, editor, id, revision, None, None).await?;
    Ok(revision)
}

impl Edition {
    fn tags(&self) -> BTreeSet<String> {
        let mut tags = BTreeSet::from(["role.handbook".to_string()]);
        if self.from_study {
            tags.insert("learning.study".into());
        }
        if self.interview_id.is_some() {
            tags.insert("role.onboarding".into());
        }
        if !self.sources.is_empty() {
            tags.insert("knowledge.search".into());
        }
        tags.extend(
            self.sources
                .iter()
                .map(|s| format!("knowledge.collection.{}", s.collection_id)),
        );
        tags
    }
}

/// Before planning, a synchronized source may have no fresh read proof yet.
/// Name only the exact pinned objects. The read broker independently checks
/// the worker identity, selected research collections and remaining allowance.
pub(crate) async fn upstream_dependencies(
    tx: &mut Tx<'_>,
    lease: &Lease,
    model: &ModelAccess,
) -> Result<Vec<Uuid>, Error> {
    let Some(book) = edition(tx, lease.seat_id, None)
        .await?
        .filter(|b| !b.entries.is_empty() && !b.sources.is_empty())
    else {
        return Ok(vec![]);
    };
    let controls = crate::live::controls(tx).await?;
    if book
        .tags()
        .iter()
        .any(|s| !model.profile.data.permits(s) || !controls.allows_source(s))
    {
        return Err(Error::Conflict("model data policy excludes the handbook"));
    }
    Ok(sqlx::query_scalar("SELECT p.id FROM jsonb_to_recordset($1::jsonb)
        AS e(citation_id uuid,collection_id uuid,revision bigint,digest text,binding uuid,generation bigint)
        JOIN seats s ON s.id=$2 AND s.role_digest=$3
        JOIN knowledge_members m ON m.collection_id=e.collection_id AND m.principal_id=s.principal_id AND m.binding=e.binding
        JOIN knowledge_collections c ON c.id=m.collection_id AND c.generation=e.generation AND c.origin='synchronized'
        JOIN knowledge_passages p ON p.id=e.citation_id AND p.revision=e.revision
        JOIN knowledge_objects o ON o.id=p.object_id AND o.collection_id=c.id AND o.revision=p.revision AND NOT o.removed
        JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision AND r.digest=e.digest
        WHERE (r.effective_from IS NULL OR r.effective_from<=statement_timestamp())
          AND (r.effective_until IS NULL OR r.effective_until>statement_timestamp())")
        .bind(book.sources).bind(lease.seat_id).bind(book.role_digest).fetch_all(&mut **tx).await?)
}

/// An entry is guidance. Its source must independently pass research checks
/// before any of the underlying text can be shown to the worker.
pub(crate) struct Procedure {
    pub source: KnowledgeHit,
    pub topics: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Applied {
    pub guidance: Option<Value>,
    pub procedures: Vec<Procedure>,
}

pub(crate) async fn for_plan(
    tx: &mut Tx<'_>,
    lease: &Lease,
    model: &ModelAccess,
    controls: &CompanyControls,
    rules: &[SourceRule],
    detections: &mut Vec<Detection>,
) -> Result<Applied, Error> {
    let book = edition(tx, lease.seat_id, None).await?;
    let id = book
        .as_ref()
        .filter(|b| !b.entries.is_empty())
        .map(|b| b.id);
    sqlx::query(
        "UPDATE tasks SET plan_handbook=$2 WHERE id=$1 AND plan_handbook IS DISTINCT FROM $2",
    )
    .bind(lease.task_id)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    let Some(book) = book.filter(|b| !b.entries.is_empty()) else {
        return Ok(Applied::default());
    };
    let seat: Seat =
        sqlx::query_as("SELECT team_id,principal_id,role_digest FROM seats WHERE id=$1")
            .bind(lease.seat_id)
            .fetch_one(&mut **tx)
            .await?;
    if book.role_digest != seat.role_digest {
        return Err(Error::Conflict("review the handbook for the new role"));
    }
    let mut tags = book.tags().into_iter().collect::<Vec<_>>();
    tags.extend(crate::knowledge::connection_tags(tx, &tags).await?);
    if tags
        .iter()
        .any(|s| !model.profile.data.permits(s) || !controls.allows_source(s))
    {
        return Err(Error::Conflict("model data policy excludes the handbook"));
    }
    let hits = passages(tx, seat.principal_id, &book.sources, true).await?;
    crate::task_evidence::pin(tx, lease.task_id, seat.principal_id, &hits).await?;
    let mut entries = serde_json::to_value(&book.entries)?;
    if !filter_sources(
        &mut entries,
        &tags.iter().map(String::as_str).collect::<Vec<_>>(),
        rules,
        detections,
    ) {
        return Err(Error::Conflict("handbook content was blocked"));
    }
    let links = procedure_links(tx, &book, &hits).await?;
    let mut procedures = Vec::<Procedure>::new();
    for (index, (line, ids)) in book.entries.iter().zip(links).enumerate() {
        if ids.is_empty() || entries[index] != json!(line) {
            continue;
        }
        for id in ids {
            if let Some(procedure) = procedures.iter_mut().find(|p| p.source.citation_id == id) {
                if !procedure.topics.contains(&line.title) {
                    procedure.topics.push(line.title.clone());
                }
            } else if let Some(hit) = hits
                .iter()
                .find(|h| h.citation_id == id && h.precedence.is_none())
            {
                procedures.push(Procedure {
                    source: hit.clone(),
                    topics: vec![line.title.clone()],
                });
            }
        }
    }
    Ok(Applied {
        guidance: Some(json!({"revision":book.revision,"entries":entries})),
        procedures,
    })
}

pub(crate) async fn for_dispatch(
    tx: &mut Tx<'_>,
    lease: &Lease,
    controls: &CompanyControls,
) -> Result<Option<Uuid>, Error> {
    let id: Option<Uuid> = sqlx::query_scalar("SELECT plan_handbook FROM tasks WHERE id=$1")
        .bind(lease.task_id)
        .fetch_one(&mut **tx)
        .await?;
    let Some(id) = id else { return Ok(None) };
    let book = edition(tx, lease.seat_id, None)
        .await?
        .filter(|b| b.id == id)
        .ok_or(Error::Conflict("the handbook changed"))?;
    let profile: Json<openemployee_domain::integrations::ModelProfile> = sqlx::query_scalar(
        "SELECT m.profile FROM tasks t
        JOIN seats s ON s.id=t.seat_id JOIN model_profiles m ON m.id=t.pinned_model
        WHERE t.id=$1 AND s.role_digest=$2 AND m.enabled FOR SHARE OF m",
    )
    .bind(lease.task_id)
    .bind(&book.role_digest)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if book
        .tags()
        .iter()
        .any(|s| !profile.data.permits(s) || !controls.allows_source(s))
    {
        return Err(Error::Denied);
    }
    Ok(Some(id))
}
