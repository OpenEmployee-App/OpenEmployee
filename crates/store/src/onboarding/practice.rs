//! Synthetic work is assessed in the private workbook. A model can propose a
//! sample, but only the editor can judge it. No live replay gate consumes it.
use super::*;
use serde_json::Value;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkSample {
    pub next_step: String,
    pub result: String,
    pub verification: String,
}

impl WorkSample {
    pub(super) fn valid(&self) -> bool {
        text(&self.next_step, 800) && text(&self.result, 1600) && text(&self.verification, 800)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Review {
    passed: bool,
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExerciseReview {
    version: InterviewRevision,
    reviewed_digest: String,
    case: usize,
    passed: bool,
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PracticeChange {
    version: InterviewRevision,
    case: Option<usize>,
    scenario: TrainingCase,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Status {
    NotRun,
    ClassificationOnly,
    WrongDecision,
    NeedsReview,
    Passed,
    Failed,
}

impl Assessment {
    fn review_digest(&self) -> String {
        sha256(&canonical_json(&json!([
            "onboarding.work.v1",
            self.profile,
            self.digest,
            self.decisions
        ])))
    }
}

impl Workbook {
    fn review_work(&mut self, change: ExerciseReview) -> Result<(), Error> {
        if let Some(draft) = &self.draft {
            draft.check_handbook_topics()?;
        }
        let sample = self
            .samples()
            .ok_or(Error::Conflict("run the practice cases first"))?;
        if sample.review_digest() != change.reviewed_digest {
            return Err(Error::Conflict(
                "the practice results changed; review them again",
            ));
        }
        let decision = sample
            .decisions
            .get(change.case)
            .ok_or(Error::Invalid("practice case"))?;
        let key = self
            .draft
            .as_ref()
            .and_then(|d| d.scenarios.get(change.case))
            .ok_or(Error::Invalid("practice case"))?;
        if decision.duty != key.duty || decision.escalate != key.escalate {
            return Err(Error::Conflict(
                "a wrong duty or escalation choice cannot pass review",
            ));
        }
        let note = change.note.trim();
        if !text(note, 1200) {
            return Err(Error::Invalid("practice review note"));
        }
        let exercise = self
            .exercise
            .as_mut()
            .ok_or(Error::Invalid("practice review"))?;
        exercise.reviews.insert(
            change.case,
            Review {
                passed: change.passed,
                note: note.to_owned(),
            },
        );
        Ok(())
    }

    fn change_scenario(&mut self, change: PracticeChange) -> Result<(), Error> {
        let mut draft = self
            .draft
            .clone()
            .ok_or(Error::Conflict("draft a role first"))?;
        draft.check_handbook_topics()?;
        let mut scenario = change.scenario;
        scenario.situation = scenario.situation.trim().to_owned();
        scenario.expected = scenario.expected.trim().to_owned();
        if draft
            .scenarios
            .iter()
            .enumerate()
            .any(|(i, s)| Some(i) != change.case && s.situation.trim() == scenario.situation)
        {
            return Err(Error::Conflict(
                "this situation is already in the practice set",
            ));
        }
        if let Some(index) = change.case {
            let old = draft
                .scenarios
                .get_mut(index)
                .ok_or(Error::Invalid("practice case"))?;
            if old.duty == scenario.duty
                && old.escalate == scenario.escalate
                && old.situation == scenario.situation
                && old.expected == scenario.expected
            {
                return Err(Error::Invalid("change the practice case before saving"));
            }
            *old = scenario;
        } else {
            draft.scenarios.push(scenario);
        }
        // Reuse all role, size, source, and minimum coverage checks, and
        // retire the entire score when even one reviewed expectation changes.
        self.accept_output(OnboardingOutput::Draft(Box::new(draft)), Uuid::nil())
    }

    fn samples(&self) -> Option<&Assessment> {
        let draft = self.draft.as_ref()?;
        let exercise = self.exercise.as_ref()?;
        (exercise.digest == draft.exercise_digest()
            && exercise.decisions.len() == draft.scenarios.len()
            && exercise
                .decisions
                .iter()
                .enumerate()
                .all(|(i, p)| p.case == i && p.work.as_ref().is_some_and(WorkSample::valid)))
        .then_some(exercise)
    }

    pub(super) fn practice(&self) -> Option<Value> {
        let draft = self.draft.as_ref()?;
        let samples = self.samples();
        let states: Vec<_> = draft
            .scenarios
            .iter()
            .enumerate()
            .map(|(i, key)| {
                let Some(exercise) = samples else {
                    return if self.exercise.is_some() {
                        Status::ClassificationOnly
                    } else {
                        Status::NotRun
                    };
                };
                let choice = &exercise.decisions[i];
                if choice.duty != key.duty || choice.escalate != key.escalate {
                    return Status::WrongDecision;
                }
                match exercise.reviews.get(&i) {
                    None => Status::NeedsReview,
                    Some(r) if r.passed => Status::Passed,
                    Some(_) => Status::Failed,
                }
            })
            .collect();
        let mut covered = 0;
        let mut duties = Vec::new();
        for duty in &draft.role.duties {
            let mut routine = 0;
            let mut escalation = 0;
            let mut passed = 0;
            for (scenario, state) in draft
                .scenarios
                .iter()
                .zip(&states)
                .filter(|(s, _)| s.duty == duty.id)
            {
                if scenario.escalate {
                    escalation += 1;
                } else {
                    routine += 1;
                }
                if *state == Status::Passed {
                    passed += 1;
                }
            }
            let complete = routine > 0 && escalation > 0 && passed == routine + escalation;
            if complete {
                covered += 1;
            }
            duties.push(json!({"duty":duty.id,"routine":routine,"escalation":escalation,"passed":passed,"complete":complete}));
        }
        Some(json!({"cases":states, "duties":duties, "covered":covered,
            "review_digest":samples.map(Assessment::review_digest),
            "passed":states.iter().filter(|s|**s==Status::Passed).count(),
            "failed":states.iter().filter(|s|matches!(s,Status::WrongDecision|Status::Failed)).count(),
            "unreviewed":states.iter().filter(|s|**s==Status::NeedsReview).count(),
            "complete":covered==duties.len() && !duties.is_empty() && draft.gaps.is_empty()
                && draft.check_handbook_topics().is_ok()}))
    }
}

impl Store {
    pub async fn review_practice(
        &self,
        person: &Human,
        id: Uuid,
        change: ExerciseReview,
    ) -> Result<OnboardingSession, Error> {
        let mut tx = self.pool.begin().await?;
        let mut session = locked(&mut tx, person, id).await?;
        let version = change.version;
        if session.revision != version.revision {
            return Err(Error::Conflict(
                "refresh the interview before reviewing this result",
            ));
        }
        session.state.review_work(change)?;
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

    pub async fn change_practice(
        &self,
        person: &Human,
        id: Uuid,
        change: PracticeChange,
    ) -> Result<OnboardingSession, Error> {
        let mut tx = self.pool.begin().await?;
        let mut session = locked(&mut tx, person, id).await?;
        let version = change.version;
        if session.revision != version.revision {
            return Err(Error::Conflict(
                "refresh the interview before editing examples",
            ));
        }
        session.state.change_scenario(change)?;
        save(
            &mut tx,
            person,
            &mut session,
            version.request_id,
            "correct",
            None,
        )
        .await?;
        tx.commit().await?;
        Ok(session)
    }
}
