//! Single-editor job interviews. Source evidence, accepted answers, private
//! workbooks and suggested packs are separate from published role versions.
use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};
use openemployee_domain::{RolePack, canonical_json, sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub mod handoff;
mod practice;
mod teacher;
pub use practice::{ExerciseReview, PracticeChange, WorkSample};
pub use teacher::TeacherDraft;

#[cfg(test)]
#[path = "onboarding_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TeachingKind {
    Goal,
    JobDescription,
    Responsibility,
    Sop,
    Example,
    Demonstration,
    Workflow,
    Colleague,
    Recommendation,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeachingInput {
    pub kind: TeachingKind,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeachingBrief {
    pub title: String,
    pub inputs: Vec<TeachingInput>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartOnboarding {
    pub team_id: Uuid,
    pub brief: TeachingBrief,
    #[serde(default)]
    pub preset: Option<RolePack>,
    #[serde(default)]
    pub collections: BTreeSet<Uuid>,
}

fn text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.contains('\0')
}

impl StartOnboarding {
    pub fn validate(&self) -> Result<(), Error> {
        if !text(&self.brief.title, 160)
            || self.brief.inputs.len() > 24
            || self.brief.inputs.iter().any(|i| !text(&i.text, 16_384))
            || self.brief.inputs.is_empty() && self.preset.is_none()
            || self.collections.len() > 8
            || self.collections.iter().any(Uuid::is_nil)
            || serde_json::to_vec(self)?.len() > 48 * 1024
        {
            return Err(Error::Invalid("onboarding brief"));
        }
        if let Some(role) = &self.preset {
            role.validate()?
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Responsibilities,
    Outputs,
    Recurrence,
    Dependencies,
    Relationships,
    Communication,
    Exceptions,
    Escalation,
    Authority,
    Budget,
    Qualification,
}

impl Topic {
    /// Use the same prompts for a teacher writing from scratch or reviewing
    /// short suggestions. Neither path lets the model decide what to skip.
    pub fn editor_question(self) -> &'static str {
        match self {
            Self::Responsibilities => "What work should this employee own from start to finish?",
            Self::Outputs => "What should they deliver, and how will you know it is right?",
            Self::Recurrence => "What starts the work, and when is it due?",
            Self::Dependencies => {
                "What information, tools or approvals do they need before they can finish?"
            }
            Self::Relationships => "Who do they work with, and what does each person own?",
            Self::Communication => "Who needs updates, when and through which channel?",
            Self::Exceptions => "What can go wrong, and how should they handle it?",
            Self::Escalation => "When should they stop and ask a person? Who should they ask?",
            Self::Authority => "What can they do on their own, and what needs approval?",
            Self::Budget => "What time or spending limits should they follow?",
            Self::Qualification => "What would you check before trusting them with the job?",
        }
    }
}

const ROUNDS: [&[Topic]; 4] = [
    &[Topic::Responsibilities, Topic::Outputs, Topic::Recurrence],
    &[
        Topic::Dependencies,
        Topic::Relationships,
        Topic::Communication,
    ],
    &[Topic::Exceptions, Topic::Escalation, Topic::Authority],
    &[Topic::Budget, Topic::Qualification],
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recommendation {
    pub topic: Topic,
    /// Omit a question when the fact can be established from cited evidence.
    pub question: Option<String>,
    pub recommendation: String,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub answer: String,
    pub evidence: Vec<String>,
    pub confirmed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StudySource {
    pub citation_id: Uuid,
    pub collection_id: Uuid,
    pub binding: Uuid,
    pub digest: String,
    pub revision: i64,
    pub generation: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precedence_id: Option<Uuid>,
}

impl From<&crate::KnowledgeHit> for StudySource {
    fn from(hit: &crate::KnowledgeHit) -> Self {
        Self {
            citation_id: hit.citation_id,
            collection_id: hit.collection_id,
            binding: hit.binding,
            digest: hit.digest.clone(),
            revision: hit.revision,
            generation: hit.generation,
            precedence_id: hit.precedence.as_ref().map(|marker| marker.decision_id),
        }
    }
}

async fn validate_sources(
    tx: &mut Tx<'_>,
    person: &Human,
    sources: &mut [StudySource],
    refresh: bool,
) -> Result<(), Error> {
    if sources.is_empty() {
        return Ok(());
    }
    let valid: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT p.citation_id,p.generation FROM readable_passages p
        JOIN jsonb_to_recordset($1::jsonb) AS e(citation_id uuid, collection_id uuid, binding uuid,
            revision bigint, generation bigint, digest text, precedence_id uuid)
        USING (citation_id,collection_id,binding,revision,digest)
        WHERE p.principal_id=$2 AND ($3 OR p.generation=e.generation)
          AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM e.precedence_id",
    )
    .bind(Json(&*sources))
    .bind(person.id())
    .bind(refresh)
    .fetch_all(&mut **tx)
    .await?;
    if valid.len() != sources.len() {
        return Err(Error::Conflict(
            "research access or evidence changed; restart from the original brief",
        ));
    }
    // Adding a seat can advance a collection generation without changing
    // this editor's binding. Refresh on open, never during an active call.
    for source in sources {
        source.generation = valid
            .iter()
            .find(|(id, _)| *id == source.citation_id)
            .ok_or(Error::Denied)?
            .1;
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HandbookEntry {
    pub topic: Topic,
    pub guidance: String,
    pub evidence: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainingCase {
    pub duty: String,
    pub situation: String,
    pub expected: String,
    pub escalate: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OnboardingDraft {
    pub role: RolePack,
    pub handbook: Vec<HandbookEntry>,
    pub scenarios: Vec<TrainingCase>,
    pub gaps: Vec<String>,
}

impl OnboardingDraft {
    /// Old interviews may predate topic uniqueness checks. Validate the
    /// typed draft on use, never the titles of manually edited seat books.
    pub fn check_handbook_topics(&self) -> Result<(), Error> {
        let topics: BTreeSet<_> = self.handbook.iter().map(|entry| entry.topic).collect();
        if topics.len() != self.handbook.len()
            || topics != ROUNDS.into_iter().flatten().copied().collect()
        {
            return Err(Error::Conflict(
                "This draft has missing or repeated handbook topics. Generate a different draft from the saved interview answers.",
            ));
        }
        Ok(())
    }

    pub fn exercise_digest(&self) -> String {
        sha256(&canonical_json(
            &json!({"role":self.role.digest(),"handbook":self.handbook,"scenarios":self.scenarios}),
        ))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prediction {
    pub case: usize,
    pub duty: String,
    pub escalate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkSample>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assessment {
    pub profile: Uuid,
    pub digest: String,
    pub decisions: Vec<Prediction>,
    pub correct: Vec<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    reviews: BTreeMap<usize, practice::Review>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workbook {
    pub setup: StartOnboarding,
    pub sources: Vec<StudySource>,
    pub decisions: BTreeMap<Topic, Decision>,
    pub pending: Vec<Recommendation>,
    pub draft: Option<OnboardingDraft>,
    /// Preserve human intervention through practice and handbook edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teacher_draft_revision: Option<i64>,
    #[serde(default)]
    pub exercise: Option<Assessment>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum OnboardingOutput {
    Recommendations(Vec<Recommendation>),
    Draft(Box<OnboardingDraft>),
    Exercise(Vec<Prediction>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterviewAnswer {
    pub topic: Topic,
    pub answer: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuidanceCorrection {
    pub version: InterviewRevision,
    pub entry: usize,
    pub guidance: String,
    pub resolve_gap: Option<usize>,
}

impl Workbook {
    /// Edit a local draft only. Callers enforce editor rights, source scope and revision.
    pub fn correct_guidance(
        &mut self,
        entry: usize,
        guidance: String,
        resolve_gap: Option<usize>,
    ) -> Result<(Topic, Option<String>), Error> {
        let mut draft = self
            .draft
            .clone()
            .ok_or(Error::Conflict("draft a role first"))?;
        draft.check_handbook_topics()?;
        let line = draft
            .handbook
            .get_mut(entry)
            .ok_or(Error::Invalid("handbook entry"))?;
        let topic = line.topic;
        if matches!(
            topic,
            Topic::Authority | Topic::Budget | Topic::Qualification
        ) {
            return Err(Error::Denied);
        }
        if !text(&guidance, 3200) || guidance.trim() == line.guidance.trim() {
            return Err(Error::Invalid("enter new guidance"));
        }
        line.guidance = guidance.trim().to_owned();
        // Human replacements are not quotations from the model's earlier sources.
        line.evidence.clear();
        let resolved = match resolve_gap {
            Some(index) if index < draft.gaps.len() => Some(draft.gaps.remove(index)),
            Some(_) => return Err(Error::Invalid("open question")),
            None => None,
        };
        self.accept_output(OnboardingOutput::Draft(Box::new(draft)), Uuid::nil())?;
        Ok((topic, resolved))
    }

    pub fn next_topics(&self) -> Vec<Topic> {
        if !self.pending.is_empty() {
            return Vec::new();
        }
        for group in ROUNDS {
            let topics: Vec<_> = group
                .iter()
                .filter(|topic| !self.decisions.contains_key(*topic))
                .copied()
                .collect();
            if !topics.is_empty() {
                return topics;
            }
        }
        Vec::new()
    }

    pub fn readiness(&self) -> serde_json::Value {
        let unresolved: Vec<_> = ROUNDS
            .into_iter()
            .flatten()
            .filter(|t| !self.decisions.contains_key(*t))
            .collect();
        let needs_redraft = self
            .draft
            .as_ref()
            .is_some_and(|draft| draft.check_handbook_topics().is_err());
        let mut report = json!({
            "unresolved":unresolved,
            "gaps":self.draft.as_ref().map(|d| &d.gaps),
            "review_ready":self.draft.is_some() && unresolved.is_empty() && !needs_redraft,
            "draft_digest":self.draft.as_ref().map(|d|d.role.digest()),
            "exercise_digest":self.draft.as_ref().map(OnboardingDraft::exercise_digest),
            "practice":self.practice(),
            "checks_required":["human_review","role_publication","verified_replay","model_and_grants","seat_owner_activation"]
        });
        if needs_redraft {
            report["redraft_required"] = json!(true);
        }
        report
    }

    pub fn references(&self) -> BTreeSet<String> {
        let inputs = (1..=self.setup.brief.inputs.len()).map(|n| format!("input:{n}"));
        let sources = self
            .sources
            .iter()
            .map(|s| format!("citation:{}", s.citation_id));
        let mut refs: BTreeSet<_> = inputs.chain(sources).collect();
        if self.setup.preset.is_some() {
            refs.insert("preset".into());
        }
        refs
    }

    pub fn add_sources(&mut self, sources: Vec<StudySource>) -> Result<(), Error> {
        for source in sources {
            if !self.setup.collections.contains(&source.collection_id)
                || source.citation_id.is_nil()
                || !text(&source.digest, 128)
            {
                return Err(Error::Invalid("onboarding source"));
            }
            if let Some(old) = self
                .sources
                .iter()
                .find(|s| s.citation_id == source.citation_id)
            {
                if old != &source {
                    return Err(Error::Conflict("research evidence has changed"));
                }
            } else {
                self.sources.push(source);
            }
        }
        if self.sources.len() > 24 {
            return Err(Error::Invalid("onboarding research limit"));
        }
        Ok(())
    }

    pub fn accept_output(&mut self, output: OnboardingOutput, profile: Uuid) -> Result<(), Error> {
        if !self.pending.is_empty() {
            return Err(Error::Conflict("answer this round first"));
        }
        let expected = self.next_topics();
        let refs = self.references();
        let invalid_references =
            |evidence: &[String]| evidence.len() > 12 || evidence.iter().any(|r| !refs.contains(r));
        match output {
            OnboardingOutput::Recommendations(items) => {
                let actual: BTreeSet<_> = items.iter().map(|q| q.topic).collect();
                if items.is_empty()
                    || items.len() != expected.len()
                    || actual != expected.into_iter().collect()
                {
                    return Err(Error::Invalid("interview topic coverage"));
                }
                for item in &items {
                    if !text(&item.recommendation, 2000)
                        || item
                            .question
                            .as_ref()
                            .is_some_and(|question| !text(question, 800))
                    {
                        return Err(Error::Invalid("interview text limits"));
                    }
                    if item.question.is_none()
                        && matches!(
                            item.topic,
                            Topic::Authority | Topic::Budget | Topic::Qualification
                        )
                    {
                        return Err(Error::Invalid("missing human decision"));
                    }
                    if invalid_references(&item.evidence)
                        || item.question.is_none() && item.evidence.is_empty()
                    {
                        return Err(Error::Invalid("unsupported interview guidance"));
                    }
                }
                let suggestions: BTreeSet<_> = self
                    .setup
                    .brief
                    .inputs
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.kind == TeachingKind::Recommendation)
                    .map(|(index, _)| format!("input:{}", index + 1))
                    .collect();
                for mut item in items {
                    // A suggestion can be discussed, but citing it back to
                    // the teacher is not independent support for an answer.
                    if item.question.is_none()
                        && item.evidence.iter().all(|key| suggestions.contains(key))
                    {
                        item.question = Some(item.topic.editor_question().into());
                    }
                    if item.question.is_none() {
                        self.decisions.insert(
                            item.topic,
                            Decision {
                                answer: item.recommendation,
                                evidence: item.evidence,
                                confirmed: false,
                            },
                        );
                    } else {
                        self.pending.push(item)
                    }
                }
            }
            OnboardingOutput::Draft(draft) => {
                if !expected.is_empty() {
                    return Err(Error::Conflict("complete the interview before drafting"));
                }
                draft.role.validate()?;
                let duties: BTreeSet<_> = draft.role.duties.iter().map(|d| d.id.as_str()).collect();
                let covered: BTreeSet<_> = draft
                    .scenarios
                    .iter()
                    .map(|test| test.duty.as_str())
                    .collect();
                if !draft.role.tool_modules.is_empty()
                    || !draft.role.browser_guides.is_empty()
                    || draft.role.discovery.is_some()
                    || draft.scenarios.len() > 64
                    || duties != covered
                    || !draft.scenarios.iter().any(|t| t.escalate)
                    || !draft.scenarios.iter().any(|t| !t.escalate)
                    || draft.scenarios.iter().any(|t| {
                        !valid_id(&t.duty) || !text(&t.situation, 1600) || !text(&t.expected, 1600)
                    })
                    || draft.check_handbook_topics().is_err()
                    || draft
                        .handbook
                        .iter()
                        .any(|h| !text(&h.guidance, 3200) || invalid_references(&h.evidence))
                    || draft.gaps.len() > 24
                    || draft.gaps.iter().any(|gap| !text(gap, 1000))
                    || serde_json::to_vec(&draft)?.len() > 72 * 1024
                {
                    return Err(Error::Invalid(
                        "invalid draft, handbook or scenario coverage",
                    ));
                }
                self.draft = Some(*draft);
                self.exercise = None;
            }
            OnboardingOutput::Exercise(mut predictions) => {
                let draft = self
                    .draft
                    .as_ref()
                    .ok_or(Error::Invalid("draft exercise"))?;
                draft.check_handbook_topics()?;
                predictions.sort_by_key(|p| p.case);
                let has_work = predictions.iter().any(|p| p.work.is_some());
                if predictions.len() != draft.scenarios.len()
                    || predictions.iter().enumerate().any(|(i, p)| {
                        p.case != i
                            || !draft.role.duties.iter().any(|d| d.id == p.duty)
                            || has_work && !p.work.as_ref().is_some_and(WorkSample::valid)
                    })
                {
                    return Err(Error::Invalid("incomplete or invalid draft decisions"));
                }
                let correct = predictions
                    .iter()
                    .zip(&draft.scenarios)
                    .map(|(p, expected)| p.duty == expected.duty && p.escalate == expected.escalate)
                    .collect();
                self.exercise = Some(Assessment {
                    profile,
                    digest: draft.exercise_digest(),
                    decisions: predictions,
                    correct,
                    reviews: BTreeMap::new(),
                });
            }
        }
        Ok(())
    }

    fn answer_topics(answers: &[InterviewAnswer]) -> Result<BTreeSet<Topic>, Error> {
        let topics: BTreeSet<_> = answers.iter().map(|a| a.topic).collect();
        if answers.is_empty()
            || topics.len() != answers.len()
            || answers.iter().any(|a| !text(&a.answer, 2400))
        {
            return Err(Error::Invalid("onboarding answers"));
        }
        Ok(topics)
    }

    /// Direct answers belong to the next unresolved group, never to a
    /// different round or to questions already awaiting confirmation.
    pub fn check_direct_answers(&self, answers: &[InterviewAnswer]) -> Result<(), Error> {
        if Self::answer_topics(answers)? != self.next_topics().into_iter().collect() {
            return Err(Error::Conflict("answer only the next interview topics"));
        }
        Ok(())
    }

    fn retained_rounds(topic: Topic) -> Option<&'static [&'static [Topic]]> {
        let changed = ROUNDS.iter().position(|round| round.contains(&topic))?;
        Some(&ROUNDS[..=changed])
    }

    /// True only when editing this answer leaves all other work intact.
    /// This describes dependencies, not the editor's permissions.
    pub fn isolated_correction(&self, topic: Topic) -> bool {
        self.decisions.contains_key(&topic)
            && self.pending.is_empty()
            && self.draft.is_none()
            && self.teacher_draft_revision.is_none()
            && self.exercise.is_none()
            && Self::retained_rounds(topic).is_some_and(|rounds| {
                self.decisions
                    .keys()
                    .all(|key| rounds.iter().any(|round| round.contains(key)))
            })
    }

    /// Apply one round to a local workbook. This does not authorize or persist a session edit.
    pub fn answer(&mut self, answers: Vec<InterviewAnswer>, correct: bool) -> Result<(), Error> {
        let topics = Self::answer_topics(&answers)?;
        if correct {
            let [correction] = answers.as_slice() else {
                return Err(Error::Invalid("unknown answer"));
            };
            let Some(previous) = self.decisions.get(&correction.topic) else {
                return Err(Error::Invalid("unknown answer"));
            };
            if previous.answer.trim() == correction.answer.trim() {
                return Err(Error::Invalid("enter a different interview answer"));
            }
            // Later rounds and the draft may depend on the edited answer.
            let retained =
                Self::retained_rounds(correction.topic).ok_or(Error::Invalid("topic"))?;
            self.decisions
                .retain(|t, _| retained.iter().any(|round| round.contains(t)));
            self.draft = None;
            self.teacher_draft_revision = None;
            self.exercise = None;
        } else if topics != self.pending.iter().map(|r| r.topic).collect() {
            return Err(Error::Conflict(
                "answer the outstanding questions in this round",
            ));
        }
        self.confirm_answers(answers);
        Ok(())
    }

    fn confirm_answers(&mut self, answers: Vec<InterviewAnswer>) {
        for a in answers {
            let evidence = self
                .pending
                .iter()
                .find(|r| r.topic == a.topic && r.recommendation == a.answer)
                .map(|r| r.evidence.clone())
                .unwrap_or_default();
            self.decisions.insert(
                a.topic,
                Decision {
                    answer: a.answer,
                    evidence,
                    confirmed: true,
                },
            );
        }
        self.pending.clear();
    }
}

#[derive(Clone, Debug, Serialize, FromRow)]
pub struct OnboardingSession {
    pub id: Uuid,
    pub revision: i64,
    pub state: Json<Workbook>,
}

#[derive(Debug, Serialize, FromRow)]
pub struct OnboardingSummary {
    pub id: Uuid,
    pub team_id: Uuid,
    pub title: String,
    pub revision: i64,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InterviewRevision {
    pub revision: i64,
    pub request_id: Uuid,
}

async fn editor(tx: &mut Tx<'_>, person: &Human, team: Uuid) -> Result<(), Error> {
    let kind = current_human(tx, person).await?;
    if kind == "admin" {
        sqlx::query_scalar::<_, Uuid>("SELECT id FROM teams WHERE id=$1 FOR SHARE")
            .bind(team)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?;
    } else {
        sqlx::query_scalar::<_,Uuid>("SELECT team_id FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner' FOR SHARE")
            .bind(team).bind(person.id()).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)?;
    }
    Ok(())
}

pub(crate) async fn locked(
    tx: &mut Tx<'_>,
    person: &Human,
    id: Uuid,
) -> Result<OnboardingSession, Error> {
    let mut session: OnboardingSession = sqlx::query_as(
        "SELECT s.id,s.revision,r.state FROM onboarding_sessions s JOIN onboarding_revisions r
         ON r.session_id=s.id AND r.revision=s.revision
         WHERE s.id=$1 AND s.editor_id=$2 FOR UPDATE OF s",
    )
    .bind(id)
    .bind(person.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    editor(tx, person, session.state.setup.team_id).await?;
    validate_sources(tx, person, &mut session.state.sources, true).await?;
    Ok(session)
}

async fn save(
    tx: &mut Tx<'_>,
    person: &Human,
    session: &mut OnboardingSession,
    request_id: Uuid,
    kind: &str,
    profile: Option<Uuid>,
) -> Result<(), Error> {
    if request_id.is_nil() {
        return Err(Error::Invalid("request id"));
    }
    session.revision += 1;
    let updated=sqlx::query("INSERT INTO onboarding_revisions(session_id,revision,request_id,change_kind,profile_id,state)
        VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
        .bind(session.id).bind(session.revision).bind(request_id).bind(kind).bind(profile).bind(&session.state)
        .execute(&mut **tx).await?;
    if updated.rows_affected() != 1 {
        return Err(Error::Conflict("onboarding request already applied"));
    }
    sqlx::query(
        "UPDATE onboarding_sessions SET revision=$2,updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(session.id)
    .bind(session.revision)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM onboarding_inference WHERE session_id=$1")
        .bind(session.id)
        .execute(&mut **tx)
        .await?;
    log(
        tx,
        person.id(),
        None,
        "onboarding.revised",
        json!({"session":session.id,"revision":session.revision,"change":kind,"profile":profile}),
    )
    .await?;
    Ok(())
}

impl Store {
    pub async fn start_onboarding(
        &self,
        person: &Human,
        key: Uuid,
        setup: StartOnboarding,
    ) -> Result<OnboardingSession, Error> {
        setup.validate()?;
        if key.is_nil() {
            return Err(Error::Invalid("request id"));
        }
        let digest = sha256(&canonical_json(&serde_json::to_value(&setup)?));
        let mut tx = self.pool.begin().await?;
        editor(&mut tx, person, setup.team_id).await?;
        let id = Uuid::new_v4();
        let created = sqlx::query(
            "INSERT INTO onboarding_sessions(id,editor_id,team_id,create_key,brief_digest)
            VALUES($1,$2,$3,$4,$5) ON CONFLICT(editor_id,create_key) DO NOTHING",
        )
        .bind(id)
        .bind(person.id())
        .bind(setup.team_id)
        .bind(key)
        .bind(&digest)
        .execute(&mut *tx)
        .await?;
        let session = if created.rows_affected() == 0 {
            let existing:Uuid=sqlx::query_scalar("SELECT id FROM onboarding_sessions WHERE editor_id=$1 AND create_key=$2 AND brief_digest=$3")
                .bind(person.id()).bind(key).bind(digest).fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("onboarding request has different content"))?;
            locked(&mut tx, person, existing).await?
        } else {
            let mut session = OnboardingSession {
                id,
                revision: 0,
                state: Json(Workbook {
                    setup,
                    sources: Vec::new(),
                    decisions: BTreeMap::new(),
                    pending: Vec::new(),
                    draft: None,
                    teacher_draft_revision: None,
                    exercise: None,
                }),
            };
            save(&mut tx, person, &mut session, key, "create", None).await?;
            session
        };
        tx.commit().await?;
        Ok(session)
    }

    pub async fn onboarding_sessions(
        &self,
        person: &Human,
    ) -> Result<Vec<OnboardingSummary>, Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, person).await? == "admin";
        // The title is supplied by the editor and never edited by inference.
        let rows = sqlx::query_as(
            "SELECT s.id,s.team_id,s.revision,s.updated_at,
            r.state#>>'{setup,brief,title}' AS title FROM onboarding_sessions s
            JOIN onboarding_revisions r ON r.session_id=s.id AND r.revision=1
            WHERE s.editor_id=$1 AND ($2 OR EXISTS(SELECT 1 FROM memberships m
              WHERE m.team_id=s.team_id AND m.principal_id=$1 AND m.role='owner'))
            ORDER BY s.updated_at DESC,s.id LIMIT 100",
        )
        .bind(person.id())
        .bind(admin)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn onboarding_session(
        &self,
        person: &Human,
        id: Uuid,
    ) -> Result<OnboardingSession, Error> {
        let mut tx = self.pool.begin().await?;
        let session = locked(&mut tx, person, id).await?;
        tx.commit().await?;
        Ok(session)
    }

    pub async fn answer_onboarding(
        &self,
        person: &Human,
        id: Uuid,
        version: InterviewRevision,
        answers: Vec<InterviewAnswer>,
        correct: bool,
    ) -> Result<OnboardingSession, Error> {
        let mut tx = self.pool.begin().await?;
        let mut session = locked(&mut tx, person, id).await?;
        if session.revision != version.revision {
            return Err(Error::Conflict("refresh the interview before answering"));
        }
        session.state.answer(answers, correct)?;
        save(
            &mut tx,
            person,
            &mut session,
            version.request_id,
            if correct { "correct" } else { "answer" },
            None,
        )
        .await?;
        tx.commit().await?;
        Ok(session)
    }

    pub async fn answer_onboarding_directly(
        &self,
        person: &Human,
        id: Uuid,
        version: InterviewRevision,
        answers: Vec<InterviewAnswer>,
        sources: Vec<StudySource>,
    ) -> Result<OnboardingSession, Error> {
        let mut tx = self.pool.begin().await?;
        let mut session = locked(&mut tx, person, id).await?;
        if session.revision != version.revision {
            return Err(Error::Conflict("refresh the interview before answering"));
        }
        session.state.check_direct_answers(&answers)?;
        teacher::idle(&mut tx, id).await?;
        session.state.add_sources(sources)?;
        validate_sources(&mut tx, person, &mut session.state.sources, false).await?;
        session.state.confirm_answers(answers);
        save(
            &mut tx,
            person,
            &mut session,
            version.request_id,
            "answer",
            None,
        )
        .await?;
        tx.commit().await?;
        Ok(session)
    }

    pub async fn correct_onboarding_guidance(
        &self,
        person: &Human,
        id: Uuid,
        change: GuidanceCorrection,
    ) -> Result<OnboardingSession, Error> {
        let mut tx = self.pool.begin().await?;
        let mut session = locked(&mut tx, person, id).await?;
        if session.revision != change.version.revision {
            return Err(Error::Conflict("refresh the draft before editing"));
        }
        session
            .state
            .correct_guidance(change.entry, change.guidance, change.resolve_gap)?;
        save(
            &mut tx,
            person,
            &mut session,
            change.version.request_id,
            "correct",
            None,
        )
        .await?;
        tx.commit().await?;
        Ok(session)
    }

    pub async fn claim_onboarding_round(
        &self,
        person: &Human,
        id: Uuid,
        version: InterviewRevision,
    ) -> Result<OnboardingSession, Error> {
        let mut tx = self.pool.begin().await?;
        let session = locked(&mut tx, person, id).await?;
        if version.request_id.is_nil() {
            return Err(Error::Invalid("request id"));
        }
        if session.revision != version.revision || !session.state.pending.is_empty() {
            return Err(Error::Conflict(
                "refresh or answer the current interview round",
            ));
        }
        let held=sqlx::query("INSERT INTO onboarding_inference(session_id,revision,request_id,deadline)
            SELECT $1,$2,$3,clock_timestamp()+interval '2 minutes'
            WHERE NOT EXISTS(SELECT 1 FROM onboarding_revisions WHERE session_id=$1 AND request_id=$3)
            ON CONFLICT(session_id) DO UPDATE SET revision=excluded.revision,request_id=excluded.request_id,
            deadline=excluded.deadline WHERE onboarding_inference.deadline<=clock_timestamp()")
            .bind(id).bind(version.revision).bind(version.request_id).execute(&mut *tx).await?;
        if held.rows_affected() != 1 {
            return Err(Error::Conflict("interview round already requested"));
        }
        tx.commit().await?;
        Ok(session)
    }

    pub async fn abandon_onboarding_round(
        &self,
        person: &Human,
        id: Uuid,
        version: InterviewRevision,
    ) -> Result<(), Error> {
        sqlx::query(
            "DELETE FROM onboarding_inference i USING onboarding_sessions s WHERE s.id=i.session_id
            AND s.editor_id=$1 AND i.session_id=$2 AND i.revision=$3 AND i.request_id=$4",
        )
        .bind(person.id())
        .bind(id)
        .bind(version.revision)
        .bind(version.request_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn finish_onboarding_round(
        &self,
        person: &Human,
        id: Uuid,
        version: InterviewRevision,
        sources: Vec<StudySource>,
        output: OnboardingOutput,
        permit: &crate::ProcessingPermit,
    ) -> Result<OnboardingSession, Error> {
        self.check_processing(person, permit).await?;
        let crate::CallOrigin::Processing(reservation) = permit.origin else {
            return Err(Error::Denied);
        };
        let mut tx = self.pool.begin().await?;
        let mut session = locked(&mut tx, person, id).await?;
        let fence:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM onboarding_inference i
            JOIN processing_reservations r ON r.id=$4 AND r.request_id=i.request_id AND r.purpose='onboarding'
            AND r.team_id=$5 WHERE i.session_id=$1 AND i.revision=$2 AND i.request_id=$3 AND i.deadline>clock_timestamp())")
            .bind(id).bind(version.revision).bind(version.request_id).bind(reservation).bind(session.state.setup.team_id)
            .fetch_one(&mut *tx).await?;
        if !fence || session.revision != version.revision {
            return Err(Error::Conflict("interview changed during inference"));
        }
        let kind = match &output {
            OnboardingOutput::Draft(_) => {
                session.state.teacher_draft_revision = None;
                "draft"
            }
            OnboardingOutput::Recommendations(_) => "recommend",
            OnboardingOutput::Exercise(_) => "exercise",
        };
        session.state.add_sources(sources)?;
        validate_sources(&mut tx, person, &mut session.state.sources, false).await?;
        session.state.accept_output(output, permit.model.id)?;
        save(
            &mut tx,
            person,
            &mut session,
            version.request_id,
            kind,
            Some(permit.model.id),
        )
        .await?;
        tx.commit().await?;
        Ok(session)
    }
}
