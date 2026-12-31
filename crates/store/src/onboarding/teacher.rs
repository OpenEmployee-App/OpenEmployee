//! A teacher may supply a first role or replace an unusable legacy draft.
//! Only the original workbook supplies handbook text and sources.
use super::*;
use openemployee_domain::Duty;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TeacherDraft {
    pub version: InterviewRevision,
    title: String,
    mission: String,
    duties: Vec<TaughtDuty>,
    #[serde(default)]
    gaps: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaughtDuty {
    description: String,
    check: String,
    routine: Example,
    exception: Example,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Example {
    situation: String,
    expected: String,
}

impl Workbook {
    pub fn accepts_teacher_draft(&self) -> bool {
        self.pending.is_empty()
            && self.next_topics().is_empty()
            && self
                .draft
                .as_ref()
                .is_none_or(|draft| draft.check_handbook_topics().is_err())
    }
}

impl TeacherDraft {
    pub fn role(&self) -> Result<RolePack, Error> {
        if !text(self.title.trim(), 160)
            || !text(self.mission.trim(), 8192)
            || !(1..=8).contains(&self.duties.len())
            || self
                .duties
                .iter()
                .any(|d| !text(d.description.trim(), 4000) || !text(d.check.trim(), 1200))
        {
            return Err(Error::Invalid("teacher role"));
        }
        let duties = self
            .duties
            .iter()
            .enumerate()
            .map(|(i, d)| Duty {
                id: format!("duty-{}", i + 1),
                description: d.description.trim().to_owned(),
                evidence: vec![d.check.trim().to_owned()],
            })
            .collect::<Vec<_>>();
        // Derive the portable identifier only from material deliberately
        // written for the role. Never hash a private case, source or answer.
        let title = self.title.trim().to_owned();
        let mission = self.mission.trim().to_owned();
        let digest = sha256(&canonical_json(&json!([title, mission, duties])));
        let role = RolePack {
            schema_version: 1,
            role: format!("role-{}", &digest[..16]),
            title,
            mission,
            duties,
            capabilities: vec![],
            tool_modules: vec![],
            browser_guides: vec![],
            discovery: None,
            issue_publication: Default::default(),
        };
        role.validate()?;
        Ok(role)
    }

    fn build(self, book: &Workbook) -> Result<OnboardingDraft, Error> {
        if !book.accepts_teacher_draft() {
            return Err(Error::Conflict(
                "Finish the interview before creating a first draft.",
            ));
        }
        for topic in [Topic::Authority, Topic::Budget, Topic::Qualification] {
            if !book
                .decisions
                .get(&topic)
                .is_some_and(|answer| answer.confirmed)
            {
                return Err(Error::Conflict(
                    "Confirm the job limits and qualification first.",
                ));
            }
        }
        let role = self.role()?;
        let mut scenarios = Vec::new();
        let mut seen = BTreeSet::new();
        for (duty, input) in role.duties.iter().zip(self.duties) {
            for (example, escalate) in [(input.routine, false), (input.exception, true)] {
                let situation = example.situation.trim().to_owned();
                if !seen.insert(situation.clone()) {
                    return Err(Error::Invalid("duplicate practice situation"));
                }
                scenarios.push(TrainingCase {
                    duty: duty.id.clone(),
                    situation,
                    expected: example.expected.trim().to_owned(),
                    escalate,
                });
            }
        }
        let handbook = book
            .decisions
            .iter()
            .map(|(&topic, d)| HandbookEntry {
                topic,
                guidance: d.answer.clone(),
                evidence: d.evidence.clone(),
            })
            .collect();
        // Rebuilding a malformed handbook cannot silently close an open question.
        let mut gaps = book
            .draft
            .as_ref()
            .map(|d| d.gaps.clone())
            .unwrap_or_default();
        gaps.extend(self.gaps.into_iter().map(|gap| gap.trim().to_owned()));
        Ok(OnboardingDraft {
            role,
            handbook,
            scenarios,
            gaps,
        })
    }
}

// The session row must already be locked, as it is when claiming inference.
pub(super) async fn idle(tx: &mut Tx<'_>, id: Uuid) -> Result<(), Error> {
    let busy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM onboarding_inference
         WHERE session_id=$1 AND deadline>clock_timestamp())",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    if busy {
        return Err(Error::Conflict("interview round already requested"));
    }
    Ok(())
}

impl Store {
    pub async fn save_teacher_draft(
        &self,
        person: &Human,
        id: Uuid,
        input: TeacherDraft,
        sources: Vec<StudySource>,
    ) -> Result<OnboardingSession, Error> {
        let mut tx = self.pool.begin().await?;
        let mut session = locked(&mut tx, person, id).await?;
        let version = input.version;
        if session.revision != version.revision {
            return Err(Error::Conflict("Refresh the interview before drafting."));
        }
        idle(&mut tx, id).await?;
        session.state.add_sources(sources)?;
        validate_sources(&mut tx, person, &mut session.state.sources, false).await?;
        let draft = input.build(&session.state)?;
        session
            .state
            .accept_output(OnboardingOutput::Draft(Box::new(draft)), Uuid::nil())?;
        session.state.teacher_draft_revision = Some(session.revision + 1);
        save(
            &mut tx,
            person,
            &mut session,
            version.request_id,
            "teacher_draft",
            None,
        )
        .await?;
        tx.commit().await?;
        Ok(session)
    }
}
