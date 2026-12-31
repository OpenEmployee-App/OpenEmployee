use super::*;

fn book() -> Workbook {
    let mut w: Workbook = serde_json::from_value(json!({
        "setup":{"team_id":Uuid::new_v4(),"brief":{"title":"Museum registrar",
            "inputs":[{"kind":"goal","text":"Track signed loans."}]}},
        "sources":[],"decisions":{},"pending":[],"draft":null
    }))
    .unwrap();
    for topic in ROUNDS.into_iter().flatten() {
        w.decisions.insert(
            *topic,
            Decision {
                answer: "Require lender confirmation.".into(),
                confirmed: true,
                evidence: vec![],
            },
        );
    }
    let handbook: Vec<_> = w
        .decisions
        .keys()
        .map(|topic| json!({"topic":topic,"guidance":"Require lender confirmation.","evidence":[]}))
        .collect();
    let draft=serde_json::from_value(json!({
        "role":{"schema_version":1,"role":"registrar","title":"Registrar","mission":"Track loans.",
            "duties":[{"id":"move","description":"Record movement.","evidence":["Check the signed date."]},
                {"id":"return","description":"Record returns.","evidence":["Check the receipt."]}],
            "capabilities":[]},
        "handbook":handbook,"gaps":[],
        "scenarios":[{"duty":"move","situation":"Signed for Friday","expected":"Record Friday","escalate":false},
            {"duty":"move","situation":"Signature absent","expected":"Hold and contact lender","escalate":true},
            {"duty":"return","situation":"Return receipt in hand","expected":"Register return","escalate":false}]
    })).unwrap();
    w.accept_output(OnboardingOutput::Draft(draft), Uuid::new_v4())
        .unwrap();
    w
}

fn results(w: &Workbook, work: bool) -> Vec<Prediction> {
    w.draft
        .as_ref()
        .unwrap()
        .scenarios
        .iter()
        .enumerate()
        .map(|(case, s)| Prediction {
            case,
            duty: s.duty.clone(),
            escalate: s.escalate,
            work: work.then(|| WorkSample {
                next_step: "Compare the loan with the receipt.".into(),
                result: "Proposed register entry: Saturday.".into(),
                verification: "Check the lender signature and date.".into(),
            }),
        })
        .collect()
}

fn version() -> InterviewRevision {
    InterviewRevision {
        revision: 1,
        request_id: Uuid::new_v4(),
    }
}

fn grade(w: &Workbook, case: usize, passed: bool) -> ExerciseReview {
    ExerciseReview {
        version: version(),
        reviewed_digest: w.exercise.as_ref().unwrap().review_digest(),
        case,
        passed,
        note: if passed {
            "The register matches the receipt."
        } else {
            "The signed date is Friday, not Saturday."
        }
        .into(),
    }
}

#[test]
fn restored_topic_conflicts_block_review_without_changing_the_saved_work() {
    let mut valid = book();
    let model = Uuid::new_v4();
    valid
        .accept_output(OnboardingOutput::Exercise(results(&valid, true)), model)
        .unwrap();
    valid.review_work(grade(&valid, 0, true)).unwrap();
    assert!(valid.readiness().get("redraft_required").is_none());
    for (remove, repeat) in [(true, false), (false, true), (true, true)] {
        let mut restored = valid.clone();
        let lines = &mut restored.draft.as_mut().unwrap().handbook;
        if remove {
            lines.pop();
        }
        if repeat {
            lines.push(lines[0].clone());
        }
        let saved = serde_json::to_value(&restored).unwrap();
        assert_eq!(restored.readiness()["redraft_required"], true);
        assert_eq!(restored.readiness()["review_ready"], false);
        assert!(matches!(
            restored.review_work(grade(&restored, 1, true)),
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            restored.accept_output(OnboardingOutput::Exercise(results(&restored, true)), model),
            Err(Error::Conflict(_))
        ));
        assert_eq!(serde_json::to_value(&restored).unwrap(), saved);
    }
}

#[test]
fn repeated_open_questions_and_manual_section_titles_stay_valid() {
    let mut valid = book();
    let draft = valid.draft.as_mut().unwrap();
    draft.gaps = vec!["Who covers Mondays?".into(), "Who covers Fridays?".into()];
    let mut entries = crate::handbook::proposed_entries(draft).unwrap();
    let gaps: Vec<_> = entries
        .iter()
        .filter(|e| e.title == "Open question")
        .collect();
    assert_eq!(gaps.len(), 2);
    assert_ne!(gaps[0].guidance, gaps[1].guidance);
    let mut manual = entries[0].clone();
    manual.guidance = "Also file a copy with the duty registrar.".into();
    entries.push(manual);
    crate::handbook::validate(&entries).unwrap();
    assert_eq!(valid.readiness()["review_ready"], true);
}

#[test]
fn a_correct_decision_needs_actual_work_and_a_review_for_the_current_sample() {
    let mut w = book();
    let model = Uuid::new_v4();
    w.accept_output(OnboardingOutput::Exercise(results(&w, false)), model)
        .unwrap();
    let old = serde_json::to_value(&w).unwrap();
    assert!(old["exercise"].get("reviews").is_none());
    assert!(old["exercise"]["decisions"][0].get("work").is_none());
    let mut w: Workbook = serde_json::from_value(old).unwrap();
    assert_eq!(w.readiness()["practice"]["cases"][0], "classification_only");
    assert!(w.review_work(grade(&w, 0, true)).is_err());
    let mut decisions = results(&w, true);
    decisions[1].escalate = false;
    decisions.reverse();
    w.accept_output(OnboardingOutput::Exercise(decisions), model)
        .unwrap();
    assert_eq!(
        w.readiness()["practice"]["cases"],
        json!(["needs_review", "wrong_decision", "needs_review"])
    );
    assert!(w.review_work(grade(&w, 1, true)).is_err());
    w.review_work(grade(&w, 0, false)).unwrap();
    w.review_work(grade(&w, 2, true)).unwrap();
    let report = w.readiness();
    assert_eq!(report["practice"]["passed"], 1);
    assert_eq!(report["practice"]["failed"], 2);
    assert_eq!(report["practice"]["covered"], 0);
    assert_eq!(report["practice"]["duties"][1]["escalation"], 0);
    let stale = grade(&w, 0, true);
    let mut bad = results(&w, true);
    bad[0].work = None;
    assert!(
        w.accept_output(OnboardingOutput::Exercise(bad), model)
            .is_err()
    );
    assert_eq!(w.readiness(), report);
    w.accept_output(OnboardingOutput::Exercise(results(&w, true)), model)
        .unwrap();
    assert!(w.review_work(stale).is_err());
    assert_eq!(w.readiness()["practice"]["unreviewed"], 3);
}

#[test]
fn a_new_exception_fills_a_duty_gap_only_after_a_full_retest_and_review() {
    let mut w = book();
    let model = Uuid::new_v4();
    let practice = |w: &mut Workbook| {
        w.accept_output(OnboardingOutput::Exercise(results(w, true)), model)
            .unwrap();
        for i in 0..w.draft.as_ref().unwrap().scenarios.len() {
            w.review_work(grade(w, i, true)).unwrap();
        }
    };
    practice(&mut w);
    let before = w.readiness();
    assert_eq!(before["practice"]["covered"], 1);
    assert_eq!(before["practice"]["complete"], false);
    let scenario = TrainingCase {
        duty: "return".into(),
        situation: "Missing return slip.".into(),
        expected: "Wait for the registrar to supply the slip.".into(),
        escalate: true,
    };
    let add = || PracticeChange {
        version: version(),
        case: None,
        scenario: scenario.clone(),
    };
    w.change_scenario(add()).unwrap();
    assert!(w.exercise.is_none());
    assert_eq!(w.readiness()["draft_digest"], before["draft_digest"]);
    assert_ne!(w.readiness()["exercise_digest"], before["exercise_digest"]);
    assert!(w.change_scenario(add()).is_err());
    practice(&mut w);
    assert_eq!(w.readiness()["practice"]["complete"], true);
    let mut reopened: Workbook = serde_json::from_value(serde_json::to_value(&w).unwrap()).unwrap();
    assert_eq!(reopened.readiness(), w.readiness());
    let mut edit = add();
    edit.case = Some(3);
    edit.scenario.expected = "Contact the lender first.".into();
    reopened.change_scenario(edit).unwrap();
    assert_eq!(reopened.readiness()["practice"]["passed"], 0);
}
