use super::*;
use crate::{
    CallStatus, KnowledgeDocument, KnowledgeQuery, KnowledgeRecord, KnowledgeUse,
    ProcessingPurpose, ProcessingRequest, RegisterModel,
};
use openemployee_domain::integrations::{DataRule, ModelProfile};

#[path = "onboarding/teacher_tests.rs"]
mod teacher_tests;

fn setup(team: Uuid) -> StartOnboarding {
    serde_json::from_value(json!({"team_id":team,"brief":{"title":"Music clearance",
      "inputs":[{"kind":"goal","text":"Check the rights schedule before a broadcast."},
      {"kind":"colleague","text":"Refer disputed terms to the producer."}]}}))
    .unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_membership_refresh_cannot_rebind_a_different_governing_decision(pool: sqlx::PgPool) {
    use crate::precedence::{Attestation, Passage};
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let session = store.bootstrap("Sample library", "Editor").await.unwrap();
    let editor = store.authenticate(&session).await.unwrap();
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Catalog conventions")
        .await
        .unwrap();
    let mut hits = vec![];
    for (code, body) in [
        ("ALB-14", "Use the original language for track listings."),
        ("ALB-19", "Translate track listings to the house language."),
    ] {
        store
            .publish_knowledge(
                &editor,
                collection,
                0,
                KnowledgeDocument {
                    title: code.into(),
                    external_id: code.into(),
                    source_revision: "r1".into(),
                    url: None,
                    authority: KnowledgeUse::Procedure,
                    effective_from: None,
                    effective_until: None,
                    records: vec![KnowledgeRecord {
                        locator: "Heading".into(),
                        text: body.into(),
                    }],
                },
            )
            .await
            .unwrap();
        hits.push(
            store
                .search_knowledge(
                    &editor,
                    KnowledgeQuery {
                        collection_id: Some(collection),
                        query: code.into(),
                        limit: Some(1),
                    },
                )
                .await
                .unwrap()
                .remove(0),
        );
    }
    let mut old = vec![StudySource::from(&hits[0])];
    let id = Uuid::new_v4();
    store
        .attest_precedence(
            &editor,
            collection,
            Attestation {
                id,
                generation: 1,
                governing: Passage::from(&hits[0]),
                alternative: Passage::from(&hits[1]),
            },
        )
        .await
        .unwrap();
    let current = store
        .resolve_knowledge_hit(&editor, hits[0].citation_id)
        .await
        .unwrap();
    let mut approved = vec![StudySource::from(&current)];
    let mut tx = pool.begin().await.unwrap();
    assert!(
        validate_sources(&mut tx, &editor, &mut old, true)
            .await
            .is_err()
    );
    assert!(
        crate::handbook::passages(&mut tx, editor.id(), &old, false)
            .await
            .is_err()
    );
    validate_sources(&mut tx, &editor, &mut approved, true)
        .await
        .unwrap();
    assert_eq!(
        crate::handbook::passages(&mut tx, editor.id(), &approved, false)
            .await
            .unwrap(),
        [current]
    );
    tx.commit().await.unwrap();
    sqlx::query("UPDATE knowledge_precedence SET valid_until=clock_timestamp() WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(
        validate_sources(&mut tx, &editor, &mut approved, true)
            .await
            .is_err()
    );
    assert!(
        crate::handbook::passages(&mut tx, editor.id(), &approved, false)
            .await
            .is_err()
    );
}

fn round(topics: &[Topic], ask: bool) -> OnboardingOutput {
    OnboardingOutput::Recommendations(
        topics
            .iter()
            .map(|&topic| Recommendation {
                topic,
                question: ask.then(|| "Which cut-off applies?".into()),
                recommendation: "Before transmission.".into(),
                evidence: vec!["input:1".into()],
            })
            .collect(),
    )
}

#[test]
fn a_suggested_approach_alone_does_not_resolve_an_interview_topic() {
    let mut w = Workbook {
        setup: setup(Uuid::new_v4()),
        sources: vec![],
        decisions: Default::default(),
        pending: vec![],
        draft: None,
        teacher_draft_revision: None,
        exercise: None,
    };
    w.setup.brief.inputs.push(TeachingInput {
        kind: TeachingKind::Recommendation,
        text: "Maybe rotate shifts weekly.".into(),
    });
    let OnboardingOutput::Recommendations(mut offers) = round(ROUNDS[0], false) else {
        unreachable!()
    };
    offers[2].recommendation = "Rotate shifts weekly.".into();
    offers[2].evidence = vec!["input:3".into()];
    w.accept_output(OnboardingOutput::Recommendations(offers), Uuid::new_v4())
        .unwrap();
    assert!(!w.decisions.contains_key(&Topic::Recurrence));
    assert_eq!(w.decisions.len(), 2);
    assert_eq!(w.pending.len(), 1);
    assert_eq!(w.pending[0].topic, Topic::Recurrence);
    assert!(
        w.pending[0]
            .question
            .as_ref()
            .is_some_and(|q| !q.is_empty())
    );
    assert_eq!(w.pending[0].recommendation, "Rotate shifts weekly.");
    w.answer(
        vec![InterviewAnswer {
            topic: Topic::Recurrence,
            answer: "Use the published holiday calendar.".into(),
        }],
        false,
    )
    .unwrap();
    assert!(w.decisions[&Topic::Recurrence].confirmed);
    assert!(w.decisions[&Topic::Recurrence].evidence.is_empty());
    assert_eq!(w.next_topics(), ROUNDS[1]);
}

#[test]
fn evidence_cannot_set_authority_or_launder_an_unknown_citation() {
    let mut w = Workbook {
        setup: setup(Uuid::new_v4()),
        sources: vec![],
        decisions: Default::default(),
        pending: vec![],
        draft: None,
        teacher_draft_revision: None,
        exercise: None,
    };
    let mut malformed = round(ROUNDS[0], false);
    if let OnboardingOutput::Recommendations(ref mut questions) = malformed {
        questions[0].evidence = vec!["input:42".into()];
    }
    let profile = Uuid::new_v4();
    assert!(w.accept_output(malformed, profile).is_err());
    assert!(w.accept_output(round(ROUNDS[1], true), profile).is_err());
    for round_id in [0, 1] {
        w.accept_output(round(ROUNDS[round_id], false), profile)
            .unwrap();
    }
    assert!(w.accept_output(round(ROUNDS[2], false), profile).is_err());
    assert_eq!(w.next_topics(), ROUNDS[2]);
    w.accept_output(round(ROUNDS[2], true), profile).unwrap();
    assert!(
        w.answer(
            vec![InterviewAnswer {
                topic: Topic::Budget,
                answer: "unlimited".into()
            }],
            false
        )
        .is_err()
    );
    assert!(w.accept_output(round(ROUNDS[3], true), profile).is_err());
    w.answer(
        ROUNDS[2]
            .iter()
            .map(|&topic| InterviewAnswer {
                topic,
                answer: "Escalate before outreach.".into(),
            })
            .collect(),
        false,
    )
    .unwrap();
    assert_eq!(w.next_topics(), ROUNDS[3]);
    w.answer(
        vec![InterviewAnswer {
            topic: Topic::Outputs,
            answer: "Evidence packet".into(),
        }],
        true,
    )
    .unwrap();
    assert_eq!(w.next_topics(), ROUNDS[1]);
    assert!(!w.decisions.contains_key(&Topic::Authority));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn onboarding_survives_restart_but_not_revocation_or_a_stale_editor(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Media", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let editor = Human::internal(store.add_employee(&admin, "Alex").await.unwrap().id);
    let team = store.add_team(&admin, "Broadcast").await.unwrap().id;
    let key = Uuid::new_v4();
    assert!(
        store
            .start_onboarding(&editor, key, setup(team))
            .await
            .is_err()
    );
    store
        .add_membership(&admin, editor.id(), team, "owner")
        .await
        .unwrap();
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Procedure")
        .await
        .unwrap();
    let mut brief = setup(team);
    brief.collections.insert(collection);
    let session = store
        .start_onboarding(&editor, key, brief.clone())
        .await
        .unwrap();
    assert_eq!(
        store
            .start_onboarding(&editor, key, brief)
            .await
            .unwrap()
            .id,
        session.id
    );
    assert!(matches!(
        store.start_onboarding(&editor, key, setup(team)).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.onboarding_session(&admin, session.id).await,
        Err(Error::NotFound)
    ));
    assert!(store.onboarding_sessions(&admin).await.unwrap().is_empty());
    let version = InterviewRevision {
        revision: 1,
        request_id: Uuid::new_v4(),
    };
    store
        .claim_onboarding_round(&editor, session.id, version)
        .await
        .unwrap();
    assert!(
        store
            .claim_onboarding_round(&editor, session.id, version)
            .await
            .is_err()
    );
    let doc = |revision: &str| KnowledgeDocument {
        external_id: "broadcast".into(),
        source_revision: revision.into(),
        title: "Music clearance".into(),
        url: None,
        authority: KnowledgeUse::Procedure,
        effective_from: None,
        effective_until: None,
        records: vec![KnowledgeRecord {
            locator: "Page 1".into(),
            text: format!("Request approval before broadcast, revision {revision}."),
        }],
    };
    store
        .publish_knowledge(&editor, collection, 0, doc("one"))
        .await
        .unwrap();
    let hits = store
        .search_knowledge(
            &editor,
            KnowledgeQuery {
                query: "broadcast".into(),
                collection_id: Some(collection),
                limit: None,
            },
        )
        .await
        .unwrap();
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Local".into(),
                    endpoint: "http://127.0.0.1:4488/".into(),
                    model: "fixture".into(),
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    data: DataRule::AllAuthorized,
                    teams: [team].into(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    store.company_budget(&admin, 0).await.unwrap();
    let permit = store
        .reserve_processing(
            &editor,
            ProcessingRequest {
                profile,
                purpose: ProcessingPurpose::Onboarding,
                team: Some(team),
                request_id: version.request_id,
                sources: vec![
                    "role.onboarding".into(),
                    "knowledge.search".into(),
                    format!("knowledge.collection.{collection}"),
                ],
            },
        )
        .await
        .unwrap();
    let meter = store
        .start_model_call(profile, permit.origin)
        .await
        .unwrap();
    store
        .finish_model_call(meter, CallStatus::Success, None, None)
        .await
        .unwrap();
    let saved = store
        .finish_onboarding_round(
            &editor,
            session.id,
            version,
            vec![StudySource::from(&hits[0])],
            round(ROUNDS[0], true),
            &permit,
        )
        .await
        .unwrap();
    assert_eq!(saved.revision, 2);
    let restarted = Store::from_pool(pool).await.unwrap();
    let resumed = restarted
        .onboarding_session(&editor, session.id)
        .await
        .unwrap();
    assert_eq!(resumed.state.pending.len(), 3);
    let answers = || {
        ROUNDS[0]
            .iter()
            .map(|&topic| InterviewAnswer {
                topic,
                answer: "Before the broadcast.".into(),
            })
            .collect()
    };
    assert!(
        restarted
            .answer_onboarding(&editor, session.id, version, answers(), false)
            .await
            .is_err()
    );
    let next = InterviewRevision {
        revision: 2,
        request_id: Uuid::new_v4(),
    };
    let answered = restarted
        .answer_onboarding(&editor, session.id, next, answers(), false)
        .await
        .unwrap();
    assert_eq!(answered.state.next_topics(), ROUNDS[1]);
    assert!(
        restarted
            .answer_onboarding(&editor, session.id, next, answers(), false)
            .await
            .is_err()
    );
    store
        .add_membership(&admin, editor.id(), team, "member")
        .await
        .unwrap();
    assert!(matches!(
        restarted.onboarding_session(&editor, session.id).await,
        Err(Error::NotFound)
    ));
    store
        .add_membership(&admin, editor.id(), team, "owner")
        .await
        .unwrap();
    store
        .publish_knowledge(&editor, collection, 1, doc("two"))
        .await
        .unwrap();
    assert!(matches!(
        restarted.onboarding_session(&editor, session.id).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        restarted
            .claim_onboarding_round(
                &editor,
                session.id,
                InterviewRevision {
                    revision: 3,
                    request_id: Uuid::new_v4()
                }
            )
            .await,
        Err(Error::Conflict(_))
    ));
    let count:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM seats)+(SELECT count(*) FROM role_versions)+(SELECT count(*) FROM grants)").fetch_one(restarted.postgres()).await.unwrap();
    assert_eq!(count, 0);
}
