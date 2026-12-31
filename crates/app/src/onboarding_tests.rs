use super::*;
use axum::http::StatusCode;
use openemployee_domain::integrations::{DataRule, ModelProfile};
use openemployee_store::{
    KnowledgeDocument, KnowledgeRecord, KnowledgeUse, RegisterModel, onboarding::TeachingBrief,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[path = "onboarding/handoff_tests.rs"]
mod handoff_tests;
#[path = "onboarding/interview_handbook_tests.rs"]
mod interview_handbook_tests;
#[path = "onboarding/mixed_spend_tests.rs"]
mod mixed_spend_tests;
#[path = "onboarding/practice_tests.rs"]
mod practice_tests;
#[path = "onboarding/round_research_tests.rs"]
mod round_research_tests;
#[path = "onboarding/study_priority_tests.rs"]
mod study_priority_tests;

const BRIEFS: [&str; 6] = [
    include_str!("../../../fixtures/onboarding/unfamiliar/broadcast-rights.json"),
    include_str!("../../../fixtures/onboarding/unfamiliar/freight-laytime.json"),
    include_str!("../../../fixtures/onboarding/unfamiliar/interpreting.json"),
    include_str!("../../../fixtures/onboarding/unfamiliar/localization.json"),
    include_str!("../../../fixtures/onboarding/unfamiliar/museum-loans.json"),
    include_str!("../../../fixtures/onboarding/unfamiliar/utility-settlement.json"),
];

async fn serve(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, server)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn seat_guidance_corrections_keep_the_original_worker_evidence_and_scope(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let token = fixture.admin_token;
    let human = store.authenticate(&token).await.unwrap();
    let seat = fixture.seats[0];
    let agent: Uuid =
        sqlx::query_scalar("UPDATE seats SET mode='supervised' WHERE id=$1 RETURNING principal_id")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    let collection = store
        .create_collection(&human, Uuid::new_v4(), "Worker procedure")
        .await
        .unwrap();
    let grant = || openemployee_store::CollectionGrant {
        principal_id: agent,
        can_publish: false,
        can_delegate: false,
        expires_at: None,
    };
    store
        .set_collection_grant(&human, collection, 1, agent, Some(grant()))
        .await
        .unwrap();
    let doc = store
        .publish_knowledge(&human, collection, 0, procedure("1"))
        .await
        .unwrap();
    let source: Uuid =
        sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1 LIMIT 1")
            .bind(doc.object_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let (root, server) = serve(routes().with_state(store.clone())).await;
    let url = format!("{root}/api/v1/seats/{seat}/handbook");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let edit = json!({"expected_revision":0,"change":{"kind":"edit","entries":[
        {"section":"procedure","title":"Intake","guidance":"Ask for receipts"},
        {"section":"method","title":"Intake","guidance":"Check the manifest"}
    ],"citations":[source]}});
    client
        .put(&url)
        .bearer_auth(&token)
        .json(&edit)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let read = || client.get(&url).bearer_auth(&token).send();
    let response = read().await.unwrap();
    assert_eq!(
        response.headers()[axum::http::header::CACHE_CONTROL],
        "private, no-store"
    );
    let original: Value = response.json().await.unwrap();
    let patch = |index: usize, guidance: &str| {
        json!({
            "expected_revision":1,"entry_id":original["guidance_edit"]["entry_ids"][index],
            "review":original["guidance_edit"]["review"],"guidance":guidance
        })
    };
    let send = |body: Value| client.patch(&url).bearer_auth(&token).json(&body).send();
    let mut forged = patch(0, "New responsibility");
    forged["section"] = json!("responsibility");
    assert_eq!(
        send(forged).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let one = patch(0, "Ask the lender first");
    let first: Value = send(one.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first["rebased"], false);
    assert_eq!(send(one).await.unwrap().status(), StatusCode::CONFLICT);
    let latest: Value = read().await.unwrap().json().await.unwrap();
    assert_eq!(latest["revision"], 2);
    assert_eq!(latest["references"], original["references"]);
    assert_eq!(latest["entries"][0]["guidance"], "Ask the lender first");
    store
        .set_source_rules(
            &human,
            seat,
            openemployee_store::UpdateSources {
                expected_revision: 0,
                rules: vec![openemployee_domain::content::SourceRule {
                    id: "source-block".into(),
                    source: format!("knowledge.collection.{collection}"),
                    literal: "before transit".into(),
                    mode: openemployee_domain::content::DetectionMode::Block,
                }],
            },
        )
        .await
        .unwrap();
    let restricted: Value = read().await.unwrap().json().await.unwrap();
    let response = send(json!({
        "expected_revision":restricted["revision"],
        "entry_id":restricted["guidance_edit"]["entry_ids"][1],
        "review":restricted["guidance_edit"]["review"],"guidance":"Change unrelated text."
    }))
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(!response.text().await.unwrap().contains("before transit"));
    store
        .set_collection_grant(&human, collection, 2, agent, None)
        .await
        .unwrap();
    assert_eq!(
        send(patch(1, "Old access")).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    store
        .set_collection_grant(&human, collection, 3, agent, Some(grant()))
        .await
        .unwrap();
    assert_eq!(
        send(patch(1, "New binding")).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let newest: Value = read().await.unwrap().json().await.unwrap();
    assert_eq!(newest["revision"], 2);
    server.abort();
}

fn procedure(version: &str) -> KnowledgeDocument {
    KnowledgeDocument {
        external_id: "museum".into(),
        source_revision: version.into(),
        title: "Museum loan registrar".into(),
        url: None,
        authority: KnowledgeUse::Procedure,
        effective_from: None,
        effective_until: None,
        records: vec![KnowledgeRecord {
            locator: "Handoffs".into(),
            text: format!("Version {version}: verify the lender's approval before transit."),
        }],
    }
}

#[test]
fn teaching_previews_flag_only_omitted_text_at_a_unicode_boundary() {
    let complete = format!("{}{}", "a".repeat(1599), '\u{1f4da}');
    let full = teaching_excerpt(json!({"reference":"E4"}), &complete);
    assert_eq!(full, json!({"reference":"E4","excerpt":complete}));
    let shortened = teaching_excerpt(json!({"reference":"E4"}), &format!("{complete}PRIVATE"));
    assert_eq!(
        shortened,
        json!({
            "reference":"E4",
            "excerpt":complete,
            "excerpt_truncated":true
        })
    );
}

fn model_result(ctx: &Value) -> Value {
    let topics = ctx["next_topics"].as_array().unwrap();
    let reference = ctx["company_evidence"][0]["reference"].as_str().unwrap();
    if topics.is_empty() {
        let handbook: Vec<_>=ctx["decisions"].as_object().unwrap().keys().map(|topic|json!({
            "topic":topic,"guidance":"Ask the lender to confirm the movement.","evidence":[reference]
        })).collect();
        json!({"kind":"draft","value":{
            "role":{"schema_version":1,"role":"registrar","title":"Loan registrar","mission":"Prepare object movement records.",
                "duties":[{"id":"check","description":"Check transit status.","evidence":["Lender confirmation"]}],"capabilities":[]},
            "handbook":handbook,
            "scenarios":[{"duty":"check","situation":"A verified loan","expected":"Record the date.","escalate":false},
                {"duty":"check","situation":"A missing signature","expected":"Hold the movement.","escalate":true}],
            "gaps":["Confirm the holiday schedule."]}})
    } else {
        let questions: Vec<_> = topics
            .iter()
            .map(|topic| {
                json!({"topic":topic,
            "question":if topic=="responsibilities"{Value::Null}else{json!("What limit applies?")},
            "recommendation":"Only record approved movement dates.","evidence":[reference]})
            })
            .collect();
        json!({"kind":"recommendations","value":questions})
    }
}

#[test]
fn short_suggestions_cannot_choose_their_own_topics_or_confirm_a_decision() {
    let mut book: Workbook = serde_json::from_value(json!({
        "setup":{"team_id":Uuid::new_v4(),"brief":{"title":"Registrar",
            "inputs":[{"kind":"sop","text":"Use signed movement forms."}]}},
        "sources":[],"decisions":{},"pending":[],"draft":null
    }))
    .unwrap();
    let request: RoundRequest = serde_json::from_value(json!({
        "operation":"recommend","profile":Uuid::new_v4(),"retry_guidance":"short_suggestions",
        "version":{"revision":1,"request_id":Uuid::new_v4()}
    }))
    .unwrap();
    let read = |book: &Workbook, reply: String, reason: &str| {
        decode(
            &json!({"choices":[{"finish_reason":reason,"message":{"content":reply}}]}),
            book,
            &request,
        )
    };
    let row = json!({"answer":"Read the signed forms.", "evidence":["E1"]});
    let mut data = json!({"recurrence":row,"outputs":row,"responsibilities":row});
    for (field, invalid, code) in [
        ("evidence", json!(["E91"]), "interview_evidence"),
        ("answer", json!("  "), "interview_text_limits"),
        ("question", Value::Null, "interview_round_fields"),
        ("confirmed", json!(true), "interview_round_fields"),
        (
            "decision",
            json!("private-evidence"),
            "interview_round_fields",
        ),
    ] {
        let mut changed = data.clone();
        changed["outputs"][field] = invalid;
        let Err(ApiError::Interview(actual, message)) = read(&book, changed.to_string(), "stop")
        else {
            panic!("accepted a malformed suggestion");
        };
        assert_eq!(actual, code);
        assert!(!message.contains("private-evidence"));
    }
    assert!(matches!(
        read(&book, data.to_string(), "length"),
        Err(ApiError::Interview("interview_truncated", _))
    ));
    assert!(
        read(
            &book,
            data.to_string()
                .replace("\"outputs\":", "\"outputs\":{},\"outputs\":"),
            "stop"
        )
        .is_err()
    );
    data.as_object_mut().unwrap().remove("outputs");
    data["budget"] = row.clone();
    assert!(read(&book, data.to_string(), "stop").is_err());
    for count in [3, 3, 3, 2] {
        let topics = book.next_topics();
        let template = structure::suggestion_instructions(&topics);
        assert!(!template.contains("movement forms"));
        let mut suggestions: Value =
            serde_json::from_str(template.lines().nth(1).unwrap()).unwrap();
        for item in suggestions.as_object_mut().unwrap().values_mut() {
            *item = row.clone();
        }
        let before = book.decisions.len();
        let Ok(response) = read(&book, suggestions.to_string(), "stop") else {
            panic!("rejected a complete set of short suggestions");
        };
        book.accept_output(response, request.profile).unwrap();
        assert_eq!(book.decisions.len(), before);
        assert_eq!(book.pending.len(), count);
        for (item, topic) in book.pending.iter().zip(topics) {
            assert_eq!(item.topic, topic);
            assert_eq!(item.question.as_deref(), Some(topic.editor_question()));
            assert_eq!(item.evidence, ["input:1"]);
        }
        let answers = book
            .pending
            .iter()
            .map(|q| InterviewAnswer {
                topic: q.topic,
                answer: if q.topic == Topic::Authority {
                    "Read only.".into()
                } else {
                    q.recommendation.clone()
                },
            })
            .collect();
        book.answer(answers, false).unwrap();
    }
    assert_eq!(book.decisions.len(), 11);
    assert!(book.decisions[&Topic::Authority].evidence.is_empty());
    assert_eq!(book.decisions[&Topic::Outputs].evidence, ["input:1"]);
    assert!(book.decisions.values().all(|answer| answer.confirmed));
}

#[test]
fn malformed_questions_explain_the_problem_without_quoting_or_accepting_the_reply() {
    let w: Workbook = serde_json::from_value(json!({
        "setup":{"team_id":Uuid::new_v4(),"brief":{"title":"Loan registrar",
            "inputs":[{"kind":"goal","text":"Confirm receipt."}]}},
        "sources":[],"decisions":{},"pending":[],"draft":null
    }))
    .unwrap();
    let request = RoundRequest {
        operation: Operation::Recommend,
        profile: Uuid::new_v4(),
        version: InterviewRevision {
            revision: 1,
            request_id: Uuid::new_v4(),
        },
        reviewed_digest: None,
        retry_guidance: None,
        use_interview_handbook: false,
        longer_response: false,
    };
    let proposal = model_result(
        &json!({"next_topics": w.next_topics(),"company_evidence":[{"reference":"E1"}]}),
    );
    let read = |text: String| {
        decode(
            &json!({"choices":[{"message":{"content":text}}]}),
            &w,
            &request,
        )
    };
    let reject = |reply: String, code: &str| {
        let Err(ApiError::Interview(actual, message)) = read(reply) else {
            panic!("expected {code}")
        };
        assert_eq!(actual, code);
        assert!(!message.contains("private-reply"));
    };
    assert!(matches!(
        read(proposal.to_string()),
        Ok(OnboardingOutput::Recommendations(_))
    ));
    reject(
        proposal
            .to_string()
            .replacen("\"topic\":", "\"topic\":\"private-reply\",\"topic\":", 1),
        "interview_round_json",
    );
    for (key, value, code) in [
        ("topic", json!("private-reply"), "interview_round_topic"),
        (
            "recommendation",
            json!(["private-reply"]),
            "interview_round_answer",
        ),
        (
            "question",
            json!({"private-reply":true}),
            "interview_round_question",
        ),
        (
            "evidence",
            json!("private-reply"),
            "interview_round_evidence",
        ),
        ("private-reply", json!(false), "interview_round_fields"),
        ("evidence", json!(["private-reply"]), "interview_evidence"),
        ("evidence", json!([]), "interview_support"),
        ("question", json!("   "), "interview_text_limits"),
        (
            "recommendation",
            json!("x".repeat(2001)),
            "interview_text_limits",
        ),
    ] {
        let mut reply = proposal.clone();
        reply["value"][0][key] = value;
        reject(reply.to_string(), code);
    }
    let mut reply = proposal;
    reply["value"][1]["topic"] = json!("outputs");
    reply["value"][2]["topic"] = json!("outputs");
    reject(reply.to_string(), "interview_topics");
    assert!(w.pending.is_empty() && w.decisions.is_empty());

    let mut later = w.clone();
    for _ in 0..2 {
        let mut confirmed = model_result(
            &json!({"next_topics":later.next_topics(),"company_evidence":[{"reference":"E1"}]}),
        );
        for item in confirmed["value"].as_array_mut().unwrap() {
            item["question"] = Value::Null;
        }
        let proposal = decode(
            &json!({"choices":[{"message":{"content":confirmed.to_string()}}]}),
            &later,
            &request,
        )
        .unwrap_or_else(|_| panic!("supported facts should complete this round"));
        later.accept_output(proposal, request.profile).unwrap();
    }
    let mut third = model_result(
        &json!({"next_topics":later.next_topics(),"company_evidence":[{"reference":"E1"}]}),
    );
    third["value"][2]["question"] = Value::Null;
    assert!(matches!(
        decode(
            &json!({"choices":[{"message":{"content":third.to_string()}}]}),
            &later,
            &request
        ),
        Err(ApiError::Interview("interview_confirmation", _))
    ));
    assert!(later.pending.is_empty() && later.decisions.len() == 6);
}

#[test]
fn model_labels_are_local_to_the_interview_and_do_not_prove_future_work() {
    let mut workbook: Workbook = serde_json::from_value(json!({
        "setup":{"team_id":Uuid::new_v4(),"brief":{"title":"Loan registrar",
            "inputs":[{"kind":"goal","text":"Check the terms of an exhibition loan."}]}},
        "sources":[],"decisions":{},"pending":[],"draft":null
    }))
    .unwrap();
    let request = RoundRequest {
        operation: Operation::Draft,
        profile: Uuid::new_v4(),
        version: InterviewRevision {
            revision: 1,
            request_id: Uuid::new_v4(),
        },
        reviewed_digest: None,
        retry_guidance: None,
        use_interview_handbook: false,
        longer_response: false,
    };
    while !workbook.next_topics().is_empty() {
        for topic in workbook.next_topics() {
            workbook.decisions.insert(
                topic,
                openemployee_store::onboarding::Decision {
                    answer: "Only confirm signed records.".into(),
                    evidence: vec!["input:1".into()],
                    confirmed: true,
                },
            );
        }
    }
    let mut ctx = context(&workbook, &[]);
    assert_eq!(ctx["allowed_evidence"], json!(["E1"]));
    assert_eq!(ctx["decisions"]["authority"]["evidence"], json!(["E1"]));
    let instructions = draft_instructions(&workbook, false);
    let template: Value = serde_json::from_str(instructions.lines().nth(1).unwrap()).unwrap();
    let topics = template["value"]["handbook"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["topic"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        topics,
        [
            "responsibilities",
            "outputs",
            "recurrence",
            "dependencies",
            "relationships",
            "communication",
            "exceptions",
            "escalation"
        ]
    );
    assert!(!instructions.contains("Only confirm signed records."));
    ctx["company_evidence"] = json!([{"reference":"E1"}]);
    let mut draft = model_result(&ctx);
    let duty = draft
        .pointer_mut("/value/role/duties/0")
        .unwrap()
        .as_object_mut()
        .unwrap();
    let proof = duty.remove("evidence").unwrap();
    duty.insert("outcome_checks".into(), proof);
    let read = |answer: &Value| {
        decode(
            &json!({"choices":[{"message":{"content":answer.to_string()}}]}),
            &workbook,
            &request,
        )
        .ok()
    };
    let Some(OnboardingOutput::Draft(valid)) = read(&draft) else {
        panic!("valid draft")
    };
    // The editor and operator need the kind of rejection, not the generated
    // field name, text, schema parser's raw error or any partial workbook.
    let failure = |reply: String, expected: &str| {
        let body = json!({"choices":[{"message":{"content":reply}}]});
        let Err(ApiError::Interview(code, message)) = decode(&body, &workbook, &request) else {
            panic!("expected {expected}")
        };
        assert_eq!(code, expected);
        assert!(!message.contains("rejected-private-text"));
    };
    for (field, content) in [
        ("/value/role/title", "Contact teacher@example.invalid"),
        (
            "/value/role/mission",
            "Check https://example.invalid/private",
        ),
        (
            "/value/role/duties/0/description",
            "Follow input:1 exactly.",
        ),
        (
            "/value/role/duties/0/outcome_checks/0",
            "Confirm citation:private.",
        ),
        (
            "/value/role/mission",
            "Assign to b461d337-95c1-42cb-a090-94d3a97872b8.",
        ),
    ] {
        let mut leaked = draft.clone();
        *leaked.pointer_mut(field).unwrap() = json!(content);
        failure(leaked.to_string(), "interview_private_role");
    }
    failure("rejected-private-text".into(), "interview_draft_json");
    let mut duplicate = draft.clone();
    let mut extra = duplicate["value"]["role"]["duties"][0].clone();
    extra["description"] = json!("rejected-private-text");
    duplicate["value"]["role"]["duties"]
        .as_array_mut()
        .unwrap()
        .push(extra);
    failure(duplicate.to_string(), "interview_duplicate_duty");
    let mut repeated = draft.clone();
    let lines = repeated["value"]["handbook"].as_array_mut().unwrap();
    let extra = lines
        .iter()
        .find(|row| row["topic"] == "escalation")
        .unwrap()
        .clone();
    lines.push(extra);
    failure(repeated.to_string(), "interview_coverage");
    for (pointer, value, category) in [
        (
            "/value/role/schema_version",
            json!(2),
            "interview_role_version",
        ),
        (
            "/value/role/title",
            json!("界".repeat(54)),
            "interview_role_text",
        ),
        (
            "/value/role/duties/0/id",
            json!("not valid"),
            "interview_duty_identifier",
        ),
        (
            "/value/role/duties/0/outcome_checks",
            json!([]),
            "interview_duty_coverage",
        ),
    ] {
        let mut candidate = draft.clone();
        *candidate.pointer_mut(pointer).unwrap() = value;
        failure(candidate.to_string(), category);
    }
    failure(
        draft.to_string().replacen(
            "\"title\":",
            "\"title\":\"rejected-private-text\",\"title\":",
            1,
        ),
        "interview_draft_json",
    );
    failure(
        draft.to_string().replacen(
            "\"escalate\":false",
            "\"escalate\":true,\"escalate\":false",
            1,
        ),
        "interview_draft_json",
    );
    failure(
        json!({"kind":"exercise","value":[]}).to_string(),
        "interview_draft_kind",
    );
    for pointer in [
        "/value",
        "/value/role",
        "/value/role/duties/0",
        "/value/handbook/0",
        "/value/scenarios/0",
    ] {
        let mut extra = draft.clone();
        extra.pointer_mut(pointer).unwrap()["rejected-private-text"] = json!(true);
        failure(extra.to_string(), "interview_draft_extra");
    }
    for (pointer, key) in [
        ("/value", "gaps"),
        ("/value/role", "mission"),
        ("/value/role/duties/0", "description"),
        ("/value/scenarios/0", "expected"),
        ("/value/handbook/0", "evidence"),
    ] {
        let mut missing = draft.clone();
        missing
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(key);
        failure(missing.to_string(), "interview_draft_missing");
    }
    for (pointer, value) in [
        (
            "/value/role/duties/0/outcome_checks",
            json!("rejected-private-text"),
        ),
        ("/value/handbook", json!({})),
        ("/value/scenarios/0/escalate", json!("false")),
        ("/value/role/title", json!(["rejected-private-text"])),
        ("/value/handbook/0/topic", json!("rejected-private-text")),
    ] {
        let mut bad_type = draft.clone();
        *bad_type.pointer_mut(pointer).unwrap() = value;
        failure(bad_type.to_string(), "interview_draft_type");
    }
    for (pointer, replacement, code, hint) in [
        (
            "/value/role/role",
            json!("not a role"),
            "interview_role_identifier",
            "identifier",
        ),
        (
            "/value/role/duties/0/outcome_checks",
            json!(["E1"]),
            "interview_duties",
            "citation",
        ),
        (
            "/value/scenarios/0/duty",
            json!("outside-role"),
            "interview_coverage",
            "outside this role",
        ),
        (
            "/value/scenarios/0/escalate",
            json!(true),
            "interview_coverage",
            "routine case",
        ),
        (
            "/value/scenarios/1/escalate",
            json!(false),
            "interview_coverage",
            "escalation case",
        ),
    ] {
        let mut candidate = draft.clone();
        *candidate.pointer_mut(pointer).unwrap() = replacement;
        let reply = json!({"choices":[{"message":{"content":candidate.to_string()}}]});
        let Err(ApiError::Interview(actual, message)) = decode(&reply, &workbook, &request) else {
            panic!("incorrectly accepted invalid draft {pointer}");
        };
        assert_eq!(actual, code);
        assert!(message.contains(hint), "{message}");
        assert!(!message.contains("lender"));
    }
    assert_eq!(valid.role.duties[0].evidence, ["Lender confirmation"]);
    assert_eq!(valid.handbook[0].evidence, ["input:1"]);
    // Regenerating a full handbook cannot answer an earlier open question.
    let mut open = workbook.clone();
    open.draft = Some((*valid).clone());
    let mut retry = draft.clone();
    retry["value"]["gaps"] = json!([
        "Which lender signs?",
        "Which lender signs? ",
        "Which   lender signs?",
        "Which lender\nsigns?",
        "Which lender pays?"
    ]);
    let OnboardingOutput::Draft(redrafted) = decode(
        &json!({"choices":[{"message":{"content":retry.to_string()}}]}),
        &open,
        &request,
    )
    .ok()
    .unwrap() else {
        panic!("expected a replacement draft")
    };
    assert_eq!(
        redrafted.gaps,
        [
            "Which lender signs?",
            "Which lender pays?",
            "Confirm the holiday schedule."
        ]
    );
    let mut revised = draft.clone();
    let lines = revised["value"]["handbook"].as_array_mut().unwrap();
    lines.retain(|line| line["topic"] != "qualification");
    for line in lines {
        if line["topic"] == "authority" {
            line["guidance"] = json!("Make new commitments.");
        }
    }
    let Some(OnboardingOutput::Draft(verified)) = read(&revised) else {
        panic!("confirmed limits")
    };
    assert_eq!(valid.exercise_digest(), verified.exercise_digest());
    assert!(
        verified
            .handbook
            .iter()
            .filter(|h| HUMAN_DECISIONS.contains(&h.topic))
            .all(|h| h.guidance == "Only confirm signed records.")
    );
    revised["value"]["handbook"]
        .as_array_mut()
        .unwrap()
        .retain(|line| line["topic"] != "outputs");
    assert!(read(&revised).is_none());
    let mut nested = draft.clone();
    let mut cases = nested["value"]
        .as_object_mut()
        .unwrap()
        .remove("scenarios")
        .unwrap();
    for case in cases.as_array_mut().unwrap() {
        case.as_object_mut().unwrap().remove("duty");
    }
    nested["value"]["role"]["duties"][0]["cases"] = cases;
    let Some(OnboardingOutput::Draft(inside)) = read(&nested) else {
        panic!("nested cases")
    };
    assert_eq!(inside.exercise_digest(), valid.exercise_digest());
    // Some providers repeat the enclosing duty or emit both array keys
    // with only one populated. The case and its reviewed digest are unchanged.
    nested["value"]["role"]["duties"][0]["cases"][0]["duty"] = json!("check");
    nested["value"]["scenarios"] = json!([]);
    let Some(OnboardingOutput::Draft(redundant)) = read(&nested) else {
        panic!("matching nested duty and empty alternative")
    };
    assert_eq!(redundant.exercise_digest(), valid.exercise_digest());
    let mut flat = draft.clone();
    flat["value"]["role"]["duties"][0]["cases"] = json!([]);
    let Some(OnboardingOutput::Draft(flat)) = read(&flat) else {
        panic!("populated top-level scenarios")
    };
    assert_eq!(flat.exercise_digest(), valid.exercise_digest());
    let mut ambiguous = nested.clone();
    ambiguous["value"]["scenarios"] = draft["value"]["scenarios"].clone();
    assert!(read(&ambiguous).is_none());
    for invalid in [Value::Null, json!("check"), json!({})] {
        let mut malformed = nested.clone();
        malformed["value"]["scenarios"] = invalid;
        assert!(read(&malformed).is_none());
    }
    nested["value"]["role"]["duties"][0]["cases"][0]["duty"] = json!("unexpected");
    assert!(read(&nested).is_none());
    for invalid in ["E0", "E2", "E01", "E+1", "input:1", "citation:fake"] {
        let mut bad = draft.clone();
        bad["value"]["handbook"][0]["evidence"] = json!([invalid]);
        assert!(read(&bad).is_none(), "{invalid}");
    }
    for invalid in [
        json!([]),
        json!(["E1"]),
        json!(["input:1"]),
        json!(["citation:fake"]),
    ] {
        let mut bad = draft.clone();
        bad["value"]["role"]["duties"][0]["outcome_checks"] = invalid;
        assert!(read(&bad).is_none());
    }
    draft["value"]["role"]["duties"][0]["evidence"] = json!(["Conflicting requirement"]);
    assert!(read(&draft).is_none());
}

async fn expire_during_handbook_log(
    pool: &sqlx::PgPool,
    collection: Uuid,
    reader: Uuid,
    request: reqwest::RequestBuilder,
) -> reqwest::Response {
    expire_handbook_reader(pool, collection, reader, request, false).await
}

async fn expire_handbook_reader(
    pool: &sqlx::PgPool,
    collection: Uuid,
    reader: Uuid,
    request: reqwest::RequestBuilder,
    locked_member: bool,
) -> reqwest::Response {
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE history IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    // The receiving owner's membership is held FOR SHARE. Let a real
    // deadline pass rather than competing for a lock the caller owns.
    if locked_member {
        sqlx::query(
            "UPDATE knowledge_members SET expires_at=clock_timestamp()+interval '3 seconds'
                     WHERE collection_id=$1 AND principal_id=$2 RETURNING expires_at",
        )
        .bind(collection)
        .bind(reader)
        .fetch_one(pool)
        .await
        .unwrap();
    }
    let expire = async {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                 AND relation='history'::regclass AND mode='RowExclusiveLock'
                 AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *gate)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the handbook request did not reach its audit write");
        if locked_member {
            sqlx::query(
                "SELECT pg_sleep_until(expires_at + interval '1 millisecond')
                         FROM knowledge_members WHERE collection_id=$1 AND principal_id=$2",
            )
            .bind(collection)
            .bind(reader)
            .fetch_one(&mut *gate)
            .await
            .unwrap();
        } else {
            assert_eq!(
                sqlx::query(
                    "UPDATE knowledge_members SET expires_at=clock_timestamp()
             WHERE collection_id=$1 AND principal_id=$2 AND expires_at IS NULL",
                )
                .bind(collection)
                .bind(reader)
                .execute(&mut *gate)
                .await
                .unwrap()
                .rows_affected(),
                1
            );
        }
        gate.commit().await.unwrap();
    };
    let result = tokio::join!(request.send(), expire).0.unwrap();
    sqlx::query(
        "UPDATE knowledge_members SET expires_at=NULL WHERE collection_id=$1 AND principal_id=$2",
    )
    .bind(collection)
    .bind(reader)
    .execute(pool)
    .await
    .unwrap();
    result
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn onboarding_api_accepts_six_briefs_and_requires_explicit_handbook_adoption(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Arts", "Admin").await.unwrap();
    let human = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&human, "Registrar").await.unwrap().id;
    store.company_budget(&human, 100).await.unwrap();
    let collection = store
        .create_collection(&human, Uuid::new_v4(), "Loans policy")
        .await
        .unwrap();
    store
        .publish_knowledge(&human, collection, 0, procedure("v1"))
        .await
        .unwrap();
    let change = Arc::new(AtomicBool::new(false));
    let truncate = Arc::new(AtomicBool::new(false));
    let partial = Arc::new(AtomicBool::new(false));
    let duplicate_topic = Arc::new(AtomicBool::new(false));
    let malformed = Arc::new(AtomicBool::new(false));
    let checklist = Arc::new(AtomicBool::new(false));
    let worker_calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let model_server = Router::new().route(
        "/",
        post({
            let change = change.clone();
            let truncate = truncate.clone();
            let partial = partial.clone();
            let duplicate_topic = duplicate_topic.clone();
            let malformed = malformed.clone();
            let checklist = checklist.clone();
            let calls=worker_calls.clone();
            let db = store.clone();
            let human = human.clone();
            move |Json(body): Json<Value>| {
                let change = change.clone();
                let truncate = truncate.clone();
                let partial = partial.clone();
                let duplicate_topic = duplicate_topic.clone();
                let malformed = malformed.clone();
                let checklist = checklist.clone();
                let calls=calls.clone();
                let db = db.clone();
                let human = human.clone();
                async move {
                    assert!(!body.to_string().contains("private-rejected-field"));
                    if body["messages"][0]["content"].as_str().unwrap().contains(structure::FORMAT_CHECKLIST) {
                        assert!(!checklist.swap(true, Ordering::SeqCst));
                    }
                    let ctx: Value =
                        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap())
                            .unwrap();
                    if ctx.get("allowed_tools").is_some() {
                        calls.lock().unwrap().push(ctx);
                        return Json(json!({"choices":[{"message":{"content":json!({"kind":"hold"}).to_string()}}]}));
                    }
                    if let Some(cases)=ctx.get("cases"){
                        assert_eq!(body["max_tokens"], 8192);
                        assert!(cases[0].get("expected").is_none() && cases[0].get("duty").is_none() && cases[0].get("escalate").is_none());
                        assert!(ctx.get("decisions").is_none());
                        let result=json!({"kind":"exercise","value":[{"case":1,"duty":"check","escalate":false},
                            {"case":0,"duty":"check","escalate":false}]});
                        return Json(json!({"choices":[{"message":{"content":result.to_string()}}]}));
                    }
                    assert_eq!(ctx["job"], "Museum loan registrar");
                    assert_eq!(body["max_tokens"], if ctx["next_topics"].as_array().unwrap().is_empty() {8192} else {2048});
                    assert_eq!(ctx["company_evidence"].as_array().unwrap().len(), 1);
                    assert!(
                        ctx["company_evidence"][0]["excerpt"]
                            .as_str()
                            .unwrap()
                            .contains("lender")
                    );
                    assert!(ctx["company_evidence"][0].get("binding").is_none());
                    assert!(body.get("tools").is_none());
                    let mut response = model_result(&ctx);
                    if malformed.swap(false, Ordering::SeqCst) {
                        response["value"]["role"]["private-rejected-field"] = json!("do not repeat this");
                    }
                    if partial.swap(false, Ordering::SeqCst) {
                        response["value"]["handbook"].as_array_mut().unwrap()
                            .retain(|line| line["topic"] != "escalation");
                        response["value"]["role"]["title"] = json!("Private rejected draft");
                    }
                    if duplicate_topic.swap(false, Ordering::SeqCst) {
                        response["value"]["handbook"].as_array_mut().unwrap().push(json!({
                            "topic":"escalation","guidance":"Private rejected draft: never ask the lender.","evidence":[]
                        }));
                    }
                    if truncate.swap(false, Ordering::SeqCst) {
                        return Json(json!({"choices":[{"finish_reason":"length",
                            "message":{"content":"private model note"}}]}));
                    }
                    if change.swap(false, Ordering::SeqCst) {
                        db.publish_knowledge(&human, collection, 1, procedure("v2"))
                            .await
                            .unwrap();
                    }
                    Json(
                        json!({"choices":[{"message":{"content":response.to_string()}}],
                    "usage":{"prompt_tokens":50,"completion_tokens":10}}),
                    )
                }
            }
        }),
    );
    let (endpoint, model_task) = serve(model_server).await;
    let register = |data| RegisterModel {
        profile: ModelProfile {
            label: "Fixture".into(),
            endpoint: endpoint.clone(),
            model: "onboarding-fixture".into(),
            quote_review_tokens: Default::default(),
            direct_task_replies: false,
            omit_knowledge_answer_response_format: false,
            omit_worker_response_format: false,
            max_call_micros: Some(4),
            data,
            teams: [team].into(),
            seats: Default::default(),
        },
        credential: None,
    };
    let model = store
        .register_model(&human, register(DataRule::AllAuthorized), None)
        .await
        .unwrap()
        .id;
    let limited = store
        .register_model(
            &human,
            register(DataRule::Sources {
                names: ["role.onboarding".into(), "knowledge.search".into()].into(),
            }),
            None,
        )
        .await
        .unwrap()
        .id;
    let (url, task) = serve(crate::api::router(
        store.clone(),
        None,
        crate::artifacts::Artifacts(None),
    ))
    .await;
    let path = format!("{url}/api/v1/onboarding");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        client.get(&path).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let mut session = Value::Null;
    for raw in BRIEFS {
        let brief: TeachingBrief = serde_json::from_str(raw).unwrap();
        let response = client
            .post(&path)
            .bearer_auth(&token)
            .header("Idempotency-Key", Uuid::new_v4().to_string())
            .json(&json!({"team_id":team,"brief":brief,"collections":[collection]}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let opened: Value = response.json().await.unwrap();
        assert!(opened["workbook"]["setup"]["preset"].is_null());
        if brief.title == "Museum loan registrar" {
            session = opened
        }
    }
    let id = session["id"].as_str().unwrap().to_string();
    let version = |rev: &Value| json!({"revision":rev,"request_id":Uuid::new_v4()});
    let run = |rev: &Value, profile: Uuid, operation: &str| {
        client
            .post(format!("{path}/{id}/round"))
            .bearer_auth(&token)
            .json(&json!({"profile":profile,"operation":operation,"version":version(rev)}))
    };
    assert_eq!(
        run(&session["revision"], model, "draft")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        run(&session["revision"], limited, "recommend")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for n in 0..4 {
        session = run(&session["revision"], model, "recommend")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let qs = session["workbook"]["pending"].as_array().unwrap();
        if n == 0 {
            assert_eq!(qs.len(), 2)
        }
        let answers: Vec<_> = qs
            .iter()
            .map(|q| json!({"topic":q["topic"],"answer":q["recommendation"]}))
            .collect();
        session = client
            .post(format!("{path}/{id}/answers"))
            .bearer_auth(&token)
            .json(&json!({"version":version(&session["revision"]),"answers":answers}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
    }
    assert!(session["next_topics"].as_array().unwrap().is_empty());
    truncate.store(true, Ordering::SeqCst);
    let interrupted = run(&session["revision"], model, "draft")
        .send()
        .await
        .unwrap();
    assert_eq!(interrupted.status(), StatusCode::CONFLICT);
    let detail: Value = interrupted.json().await.unwrap();
    assert_eq!(detail["error"]["code"], "interview_truncated");
    assert!(
        detail["error"]["message"]
            .as_str()
            .unwrap()
            .contains("longer reply")
    );
    assert!(!detail.to_string().contains("private model note"));
    let unchanged: Value = client
        .get(format!("{path}/{id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unchanged["revision"], session["revision"]);
    assert_eq!(unchanged["workbook"], session["workbook"]);
    // Four interviews plus the interrupted draft consumed five reservations.
    // Dropping a bad response must not refund an already dispatched model call.
    assert_eq!(
        store
            .company_spend(&human)
            .await
            .unwrap()
            .processing_reservations,
        5 * 4
    );
    let invalid: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_calls WHERE purpose='onboarding' AND status='invalid'",
    )
    .fetch_one(store.postgres())
    .await
    .unwrap();
    assert_eq!(invalid, 1);
    malformed.store(true, Ordering::SeqCst);
    let malformed_reply = run(&session["revision"], model, "draft")
        .send()
        .await
        .unwrap();
    assert_eq!(malformed_reply.status(), StatusCode::CONFLICT);
    let error: Value = malformed_reply.json().await.unwrap();
    assert_eq!(error["error"]["code"], "interview_draft_extra");
    assert!(!error.to_string().contains("private-rejected-field"));
    assert!(!checklist.load(Ordering::SeqCst));
    let before_retry: Value = client
        .get(format!("{path}/{id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(before_retry, session);
    let retry = |operation: &str, guidance: &str| {
        client
            .post(format!("{path}/{id}/round"))
            .bearer_auth(&token)
            .json(&json!({
                "profile":model,"operation":operation,"version":version(&session["revision"]),
                "retry_guidance":guidance
            }))
    };
    assert_eq!(
        retry("draft", "free-form string")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        retry("recommend", "format_checklist")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        retry("exercise", "format_checklist")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    for operation in ["draft", "practice"] {
        for guidance in [
            "interview_schema",
            "short_suggestions",
            "direct_suggestions",
        ] {
            assert_eq!(
                retry(operation, guidance).send().await.unwrap().status(),
                StatusCode::BAD_REQUEST
            );
        }
    }
    assert_eq!(
        store
            .company_spend(&human)
            .await
            .unwrap()
            .processing_reservations,
        6 * 4
    );
    session = retry("draft", "format_checklist")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(session["readiness"]["review_ready"], true);
    assert!(checklist.load(Ordering::SeqCst));
    assert_eq!(
        session["workbook"]["draft"]["handbook"]
            .as_array()
            .unwrap()
            .len(),
        11
    );
    assert_eq!(
        session["readiness"]["gaps"][0],
        "Confirm the holiday schedule."
    );
    let references = format!("{path}/{id}/references");
    let basis: Value = client
        .get(&references)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(basis["revision"], session["revision"]);
    assert_eq!(basis["items"][0]["title"], "Museum loan registrar");
    assert_eq!(
        basis["items"][0]["reference"],
        session["workbook"]["draft"]["handbook"][0]["evidence"][0]
    );
    assert_eq!(
        store
            .company_spend(&human)
            .await
            .unwrap()
            .processing_reservations,
        7 * 4
    );
    let counts: (i64, i64) =
        sqlx::query_as("SELECT (SELECT count(*) FROM role_versions),(SELECT count(*) FROM seats)")
            .fetch_one(store.postgres())
            .await
            .unwrap();
    assert_eq!(counts, (0, 0));
    assert_eq!(
        run(&session["revision"], model, "exercise")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    session = client
        .post(format!("{path}/{id}/round"))
        .bearer_auth(&token)
        .json(&json!({
            "profile":model,"operation":"exercise","version":version(&session["revision"]),
            "reviewed_digest":session["readiness"]["exercise_digest"]
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        session["workbook"]["exercise"]["correct"],
        json!([true, false])
    );
    // A rejected replacement cannot erase a reviewed draft, its score or
    // any of its evidence. The dispatched call is still billed once.
    let before = store
        .company_spend(&human)
        .await
        .unwrap()
        .processing_reservations;
    for (switch, reason, charge) in [
        (&partial, "missing escalation", 4),
        (&duplicate_topic, "repeats a topic", 8),
    ] {
        switch.store(true, Ordering::SeqCst);
        let rejected = run(&session["revision"], model, "draft")
            .send()
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::CONFLICT);
        let error: Value = rejected.json().await.unwrap();
        assert_eq!(error["error"]["code"], "interview_coverage");
        assert!(error["error"]["message"].as_str().unwrap().contains(reason));
        assert!(!error.to_string().contains("Private rejected draft"));
        let after: Value = client
            .get(format!("{path}/{id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(after, session);
        assert_eq!(
            store
                .company_spend(&human)
                .await
                .unwrap()
                .processing_reservations,
            before + charge
        );
    }
    let live_replays: i64 = sqlx::query_scalar("SELECT count(*) FROM model_replay_checks")
        .fetch_one(store.postgres())
        .await
        .unwrap();
    assert_eq!(live_replays, 0);
    let role: openemployee_domain::RolePack =
        serde_json::from_value(session["workbook"]["draft"]["role"].clone()).unwrap();
    let digest = store.publish_role(&human, role.clone()).await.unwrap();
    let seat = store
        .deploy(
            &human,
            openemployee_store::Deploy {
                team_id: team,
                name: "Registrar".into(),
                role: role.role,
                digest,
                mode: openemployee_domain::Mode::Shadow,
                primary: model,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let handbook = format!("{url}/api/v1/seats/{seat}/handbook");
    let preview = format!(
        "{handbook}/adoption?session={id}&revision={}",
        session["revision"]
    );
    let check = async || {
        let response = client
            .get(&preview)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        response.json::<Value>().await.unwrap()
    };
    let blocked = check().await;
    assert_eq!(blocked["status"], "missing_access");
    assert_eq!(blocked["missing_collections"], json!([collection]));
    assert!(blocked.get("entries").is_none());
    assert_eq!(blocked["handbook_revision"], 0);
    assert_eq!(
        client
            .get(format!("{preview}&confirm_responsibilities=true"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let unfinished = store
        .onboarding_sessions(&human)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.id.to_string() != id)
        .unwrap();
    let unfinished: Value = client
        .get(format!(
            "{handbook}/adoption?session={}&revision={}",
            unfinished.id, unfinished.revision
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unfinished["status"], "unfinished");
    assert!(unfinished.get("entries").is_none());
    let adopt = |confirm: bool| {
        client.put(&handbook).bearer_auth(&token).json(
            &json!({"expected_revision":0,"confirm_responsibilities":confirm,
        "change":{"kind":"adopt","session":id,"revision":session["revision"]}}),
        )
    };
    assert_eq!(
        adopt(true).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let worker: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    store
        .set_collection_grant(
            &human,
            collection,
            1,
            worker,
            Some(openemployee_store::CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let ready = check().await;
    assert_eq!(ready["status"], "ready");
    assert_eq!(ready["source_count"], 1);
    assert_eq!(ready["entries"][11]["section"], "gap");
    assert!(!ready.to_string().contains("Record the date."));
    assert!(ready.get("workbook").is_none());
    let delayed = expire_during_handbook_log(
        store.postgres(),
        collection,
        worker,
        client.get(&preview).bearer_auth(&token),
    )
    .await;
    let saved = expire_during_handbook_log(store.postgres(), collection, worker, adopt(true)).await;
    assert_eq!(
        (delayed.status(), saved.status()),
        (StatusCode::FORBIDDEN, StatusCode::FORBIDDEN),
    );
    let unmodified = check().await;
    assert_eq!(unmodified, ready);
    assert_eq!(
        adopt(false).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    adopt(true)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        adopt(true).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let approved: Value = client
        .get(&handbook)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(approved["revision"], 1);
    assert_eq!(ready["entries"], approved["entries"]);
    let current = check().await;
    assert_eq!(current["status"], "in_use");
    assert_eq!(current["handbook_revision"], 1);
    assert!(current.get("entries").is_none());
    assert_eq!(approved["references"].as_array().unwrap().len(), 1);
    assert_eq!(
        approved["procedure_links"][0],
        json!([approved["references"][0]["citation_id"]])
    );
    assert_eq!(approved["procedure_links"][11], json!([]));
    store
        .seat_budget(
            &human,
            seat,
            openemployee_store::SeatBudget {
                daily_ceiling: 40,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    store
        .submit(
            &human,
            seat,
            "Review the exhibition",
            json!({}),
            "exhibition",
        )
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let planned = store.plan_live(&lease).await.unwrap();
    assert!(
        planned.knowledge.is_none(),
        "adoption alone does not enable research"
    );
    assert_eq!(
        planned.handbook.unwrap()["entries"]
            .as_array()
            .unwrap()
            .len(),
        12
    );
    assert!(planned.tools.is_empty());
    let clear = || {
        client
            .put(&handbook)
            .bearer_auth(&token)
            .json(&json!({"expected_revision":1,"change":{"kind":"clear"}}))
    };
    assert_eq!(clear().send().await.unwrap().status(), StatusCode::CONFLICT);
    store.hold(&lease, "review").await.unwrap();
    clear().send().await.unwrap().error_for_status().unwrap();
    let restore = || {
        client.put(&handbook).bearer_auth(&token).json(
            &json!({"expected_revision":2,"confirm_responsibilities":true,
        "change":{"kind":"restore","revision":1}}),
        )
    };
    restore().send().await.unwrap().error_for_status().unwrap();
    // A new executor gets the adopted SOP after a checkpoint even when the
    // case identifier has no lexical overlap with the source. An edit drops
    // the link but retains the handbook's original source restrictions.
    let settings = store.research_settings(&human, seat).await.unwrap();
    store
        .configure_research(
            &human,
            seat,
            openemployee_store::ResearchSettings {
                revision: 0,
                role_digest: settings["role_digest"].as_str().unwrap().into(),
                policy: Some(openemployee_store::ResearchPolicy {
                    duty: settings["duties"][0]["id"].as_str().unwrap().into(),
                    collections: [collection].into(),
                    deep: false,
                    longer_brief_replies: false,
                    brief_reply_tokens: None,
                    direct_brief_replies: false,
                    guided_brief_replies: false,
                    review_packet_findings: false,
                }),
            },
        )
        .await
        .unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(10)).unwrap();
    for n in 0..2 {
        let case = format!("XZ904{n}");
        let task = store
            .submit(&human, seat, &case, json!({}), &case)
            .await
            .unwrap();
        assert_eq!(
            runtime.step(&store, None).await.unwrap(),
            openemployee_store::Step::Held { task_id: task.id }
        );
        let ctx = worker_calls.lock().unwrap().pop().unwrap();
        let evidence = ctx["knowledge"]["passages"].as_array().unwrap();
        assert!(ctx["allowed_tools"].as_array().unwrap().is_empty());
        assert!(ctx["reviewed_handbook"].get("scenarios").is_none());
        if n == 0 {
            assert_eq!(ctx["reviewed_handbook"]["revision"], 3);
            assert_eq!(evidence.len(), 1);
            assert_eq!(
                evidence[0]["citation"],
                approved["references"][0]["citation_id"]
            );
            assert!(
                evidence[0]["handbook_topics"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("Responsibilities"))
            );
            assert!(
                evidence[0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("before transit")
            );
            let mut changed = approved["entries"].clone();
            for entry in changed.as_array_mut().unwrap() {
                entry["guidance"] = json!("Use the revised checklist.");
            }
            client
                .put(&handbook)
                .bearer_auth(&token)
                .json(
                    &json!({"expected_revision":3,"confirm_responsibilities":true,
                "change":{"kind":"edit","entries":changed}}),
                )
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
        } else {
            assert_eq!(ctx["reviewed_handbook"]["revision"], 4);
            assert!(evidence.is_empty());
            assert!(!ctx.to_string().contains("before transit"));
        }
    }
    // Local edits retain the interview pointer but no longer match its contents.
    let changed = check().await;
    assert_eq!(changed["status"], "ready");
    assert_eq!(changed["handbook_revision"], 4);
    // Correct the private draft after adopting the earlier edition. Neither
    // the seat nor the answer key should change under the operator's feet.
    let before: Value = client
        .get(format!("{path}/{id}"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let guidance_url = format!("{path}/{id}/guidance");
    let lines = before["workbook"]["draft"]["handbook"].as_array().unwrap();
    let position = |topic: &str| lines.iter().position(|h| h["topic"] == topic).unwrap();
    let line = position("recurrence");
    let correction = json!({"version":version(&before["revision"]), "entry":line,
        "guidance":"On holidays, use the next staffed day.", "resolve_gap":0});
    let correct = |body: &Value| client.post(&guidance_url).bearer_auth(&token).json(body);
    let visitor = store.add_employee(&human, "Other teacher").await.unwrap();
    let other = store.employee_session(&human, visitor.id).await.unwrap();
    assert_eq!(
        client
            .post(&guidance_url)
            .bearer_auth(&other)
            .json(&correction)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    for topic in ["authority", "budget", "qualification"] {
        let mut invalid = correction.clone();
        invalid["entry"] = json!(position(topic));
        assert_eq!(
            correct(&invalid).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    for (key, value) in [
        ("guidance", lines[line]["guidance"].clone()),
        ("resolve_gap", json!(1)),
        ("entry", json!(lines.len())),
    ] {
        let mut invalid = correction.clone();
        invalid[key] = value;
        assert_eq!(
            correct(&invalid).send().await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let session_id = Uuid::parse_str(&id).unwrap();
    store
        .claim_onboarding_round(
            &human,
            session_id,
            InterviewRevision {
                revision: before["revision"].as_i64().unwrap(),
                request_id: Uuid::new_v4(),
            },
        )
        .await
        .unwrap();
    session = correct(&correction)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        session["revision"],
        before["revision"].as_i64().unwrap() + 1
    );
    assert_eq!(
        session["workbook"]["draft"]["handbook"][line]["guidance"],
        correction["guidance"]
    );
    assert_eq!(
        session["workbook"]["draft"]["handbook"][line]["evidence"],
        json!([])
    );
    assert_eq!(session["readiness"]["gaps"], json!([]));
    assert_eq!(
        client
            .get(&preview)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        session["readiness"]["draft_digest"],
        before["readiness"]["draft_digest"]
    );
    assert_ne!(
        session["readiness"]["exercise_digest"],
        before["readiness"]["exercise_digest"]
    );
    assert!(session["workbook"]["exercise"].is_null());
    for k in ["decisions", "sources"] {
        assert_eq!(session["workbook"][k], before["workbook"][k]);
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM onboarding_inference WHERE session_id=$1"
        )
        .bind(session_id)
        .fetch_one(store.postgres())
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        correct(&correction).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let mut next = correction.clone();
    next["version"]["revision"] = session["revision"].clone();
    next["resolve_gap"] = Value::Null;
    next["guidance"] = json!("Consult the lender about holidays.");
    assert_eq!(
        correct(&next).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        store.handbook(&human, seat, None).await.unwrap()["revision"],
        4
    );
    // A correction is local guidance, not a new evidence review. Reverting
    // the wording alone must not reattach the interview's original citation.
    client
        .put(&handbook)
        .bearer_auth(&token)
        .json(&json!({
            "expected_revision":4,"confirm_responsibilities":true,
            "change":{"kind":"restore","revision":1}
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let mut restored = store.handbook(&human, seat, None).await.unwrap();
    let index = restored["entries"]
        .as_array()
        .unwrap()
        .iter()
        .position(|entry| entry["title"] == "Recurrence")
        .unwrap();
    let original = restored["entries"][index]["guidance"].clone();
    assert_eq!(
        restored["procedure_links"][index].as_array().unwrap().len(),
        1
    );
    for text in [json!("Follow the new holiday schedule."), original] {
        client.patch(&handbook).bearer_auth(&token).json(&json!({
            "expected_revision":restored["revision"],"review":restored["guidance_edit"]["review"],
            "entry_id":restored["guidance_edit"]["entry_ids"][index],"guidance":text
        })).send().await.unwrap().error_for_status().unwrap();
        restored = store.handbook(&human, seat, None).await.unwrap();
        assert_eq!(restored["procedure_links"][index], json!([]));
        assert_eq!(
            restored["procedure_links"][0],
            approved["procedure_links"][0]
        );
        assert_eq!(restored["references"], approved["references"]);
    }
    change.store(true, Ordering::SeqCst);
    let stale = run(&session["revision"], model, "draft")
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert!(!stale.text().await.unwrap().contains("lender"));
    next["version"] = version(&session["revision"]);
    assert_eq!(
        correct(&next).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        client
            .get(&references)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        client
            .get(format!("{path}/{id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let counts:(i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM role_versions),(SELECT count(*) FROM seats),
        (SELECT count(*) FROM model_calls WHERE purpose='onboarding' AND status='success' AND input_tokens=50)")
        .fetch_one(store.postgres()).await.unwrap();
    assert_eq!(counts, (1, 1, 6));
    let invalid = store.handbook(&human, seat, None).await.unwrap();
    let revoked = client
        .get(format!(
            "{handbook}/adoption?session={id}&revision={}",
            session["revision"]
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::CONFLICT);
    assert!(!revoked.text().await.unwrap().contains("lender"));
    assert_eq!(invalid["available"], false);
    assert!(invalid.get("entries").is_none());
    model_task.abort();
    task.abort();
}

#[derive(Default)]
struct StudyGate {
    started: tokio::sync::Notify,
    reply: tokio::sync::Notify,
}

struct StudyFixture {
    store: Store,
    editor: Human,
    team: Uuid,
    seat: Uuid,
    model: Uuid,
    collection: Uuid,
    server: tokio::task::JoinHandle<()>,
}

fn study_config(
    collection: Uuid,
    expected_revision: i64,
    daily_ceiling: i64,
) -> openemployee_store::study::Configure {
    use openemployee_store::study::{Configure, Policy, Topic};
    Configure {
        expected_revision,
        policy: Policy {
            enabled: true,
            topics: vec![Topic {
                collection_id: collection,
                query: "transit".into(),
            }],
            interval_minutes: 5,
            daily_searches: 4,
            daily_ceiling,
        },
    }
}

async fn study_fixture(pool: sqlx::PgPool, gate: Option<Arc<StudyGate>>) -> StudyFixture {
    use openemployee_store::{CollectionGrant, Deploy, SeatBudget};
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Gallery", "Editor").await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&editor, "Loans").await.unwrap().id;
    let collection = store
        .create_collection(&editor, Uuid::new_v4(), "Transit")
        .await
        .unwrap();
    store
        .publish_knowledge(&editor, collection, 0, procedure("one"))
        .await
        .unwrap();
    let router = Router::new().route(
        "/",
        post(move |Json(body): Json<Value>| {
            let gate = gate.clone();
            async move {
                let material: Value =
                    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                if material["request"]["follow_up"] == "urgent transit" {
                    assert!(material.get("passages").is_none());
                    return Json(
                        json!({"choices":[{"message":{"content":r#"{"kind":"hold"}"#}}],
                        "usage":{"prompt_tokens":30,"completion_tokens":4,"cost":0.000004}}),
                    );
                }
                if material["request"]["research_brief"]["question"] == "What is required before transit?" {
                    let quote="verify the lender's approval before transit.";
                    let passage=&material["knowledge"]["passages"][0];
                    assert!(passage["text"].as_str().unwrap().contains(quote));
                    assert_eq!(passage["citation"],"P1");
                    let answer=json!({"kind":"brief","finding":{"decision":"prepare",
                        "facts":{"requirement":quote},"support":{"requirement":"P1"},"citations":["P1"]}});
                    return Json(json!({"choices":[{"message":{"content":answer.to_string()}}],
                        "usage":{"prompt_tokens":120,"completion_tokens":35,"cost":0.000004}}));
                }
                assert_eq!(material["passages"].as_array().unwrap().len(), 1);
                let passage = material["passages"][0]["text"].as_str().unwrap();
                assert!(passage.contains("before transit"));
                assert!(body.get("tools").is_none());
                if let Some(gate) = gate {
                    gate.started.notify_one();
                    gate.reply.notified().await;
                }
                let entry = json!({"section":"responsibility","title":"Transit",
                    "guidance":"Verify the lender's signed approval before scheduling transit."});
                Json(
                    json!({"choices":[{"message":{"content":entry.to_string()}}],
                    "usage":{"prompt_tokens":150,"completion_tokens":40,"cost":0.000009}}),
                )
            }
        }),
    );
    let (endpoint, server) = serve(router).await;
    let model = store
        .register_model(
            &editor,
            RegisterModel {
                profile: ModelProfile {
                    label: "Local".into(),
                    model: "test".into(),
                    endpoint,
                    data: DataRule::AllAuthorized,
                    teams: [team].into(),
                    seats: Default::default(),
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(12),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let pack=serde_json::from_value(json!({"schema_version":1,"role":"registrar","title":"Loan registrar","mission":"Check loan forms.",
        "duties":[{"id":"check","description":"Check forms.","evidence":["Signed form."]}],"capabilities":[]})).unwrap();
    let digest = store.publish_role(&editor, pack).await.unwrap();
    let seat = store
        .deploy(
            &editor,
            Deploy {
                team_id: team,
                name: "Registrar".into(),
                role: "registrar".into(),
                digest,
                mode: openemployee_domain::Mode::Supervised,
                primary: model,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    store.company_budget(&editor, 100).await.unwrap();
    store
        .seat_budget(
            &editor,
            seat,
            SeatBudget {
                daily_ceiling: 24,
                priority_reserve: 100,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let config = |revision, ceiling| study_config(collection, revision, ceiling);
    assert!(matches!(
        store.configure_study(&editor, seat, config(0, 12)).await,
        Err(Error::Denied)
    ));
    let agent: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    store
        .set_collection_grant(
            &editor,
            collection,
            1,
            agent,
            Some(CollectionGrant {
                principal_id: agent,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    assert!(
        store
            .configure_study(&editor, seat, config(0, 25))
            .await
            .is_err()
    );
    store
        .configure_study(&editor, seat, config(0, 12))
        .await
        .unwrap();
    StudyFixture {
        store,
        editor,
        team,
        seat,
        model,
        collection,
        server,
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn study_is_idle_budgeted_and_never_adopts_an_ongoing_duty_itself(pool: sqlx::PgPool) {
    use openemployee_store::{
        Step, UsageQuery,
        handbook::{Change, Update},
    };
    let StudyFixture {
        store,
        editor,
        team,
        seat,
        model,
        collection,
        server,
    } = study_fixture(pool, None).await;
    let config = |revision, ceiling| study_config(collection, revision, ceiling);
    store
        .submit(&editor, seat, "Urgent assignment", json!({}), "urgent")
        .await
        .unwrap();
    assert!(store.claim_study().await.unwrap().is_none());
    let lease = store.claim_live().await.unwrap().unwrap();
    store.hold(&lease, "awaiting_human").await.unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(8)).unwrap();
    let Step::Study { study_id, .. } = runtime.step(&store, None).await.unwrap() else {
        panic!("missing study step")
    };
    let history = store.study_status(&editor, seat).await.unwrap();
    assert_eq!(history["history"][0]["state"], "proposed");
    assert_eq!(history["reserved"], 12);
    assert_eq!(
        store.handbook(&editor, seat, None).await.unwrap()["revision"],
        0
    );
    let apply = |confirm| Update {
        expected_revision: 0,
        change: Change::AcceptStudy { study: study_id },
        confirm_responsibilities: confirm,
    };
    assert!(matches!(
        store.update_handbook(&editor, seat, apply(false)).await,
        Err(Error::Conflict(_))
    ));
    store
        .update_handbook(&editor, seat, apply(true))
        .await
        .unwrap();
    assert_eq!(
        store.handbook(&editor, seat, None).await.unwrap()["entries"][0]["section"],
        "responsibility"
    );
    let stats = store
        .usage_report(
            &editor,
            UsageQuery {
                team: Some(team),
                seat: Some(seat),
                purpose: Some("study".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(stats["workers"][0]["reserved_today"], 12);
    assert_eq!(stats["recent"][0]["input_tokens"], 150);
    assert_eq!(stats["recent"][0]["seat_id"], seat.to_string());
    store
        .configure_study(&editor, seat, config(1, 12))
        .await
        .unwrap();
    assert!(store.claim_study().await.unwrap().is_none());
    assert_eq!(
        store.study_status(&editor, seat).await.unwrap()["history"][0]["state"],
        "blocked"
    );
    store
        .configure_study(&editor, seat, config(2, 24))
        .await
        .unwrap();
    let pending = store.claim_study().await.unwrap().unwrap();
    store
        .submit(&editor, seat, "Priority pickup", json!({}), "pickup")
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(
                model,
                openemployee_store::CallOrigin::Processing(pending.id)
            )
            .await
            .is_err()
    );
    store.finish_study(pending.id, None).await.unwrap();
    assert_eq!(
        store.study_status(&editor, seat).await.unwrap()["history"][0]["state"],
        "interrupted"
    );
    let lease = store.claim_live().await.unwrap().unwrap();
    assert!(matches!(
        store.plan_live(&lease).await,
        Err(Error::Conflict(_))
    ));
    let granted: i64 = sqlx::query_scalar("SELECT count(*) FROM grants WHERE seat_id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    assert_eq!(granted, 0);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn study_late_reply_after_resumed_work_cannot_be_adopted(pool: sqlx::PgPool) {
    use openemployee_store::Step;
    let gate = Arc::new(StudyGate::default());
    let StudyFixture {
        store,
        editor,
        seat,
        server,
        ..
    } = study_fixture(pool, Some(gate.clone())).await;
    let task = store
        .submit(&editor, seat, "Loan request", json!({}), "loan")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    store.hold(&lease, "awaiting_human").await.unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(8)).unwrap();
    let (step, ()) = tokio::join!(runtime.step(&store, None), async {
        tokio::time::timeout(Duration::from_secs(5), gate.started.notified())
            .await
            .unwrap();
        store
            .retry_held(&editor, task.id, task.revision)
            .await
            .unwrap();
        let resumed = store.claim_live().await.unwrap().unwrap();
        assert_eq!(resumed.task_id(), task.id);
        store.hold(&resumed, "awaiting_signature").await.unwrap();
        gate.reply.notify_one();
    });
    let Step::Study { study_id, .. } = step.unwrap() else {
        panic!("missing study step")
    };
    assert_late_study_withheld(&store, &editor, seat, study_id).await;
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn study_yields_to_an_older_manual_transfer_even_if_reassigned_before_claim(
    pool: sqlx::PgPool,
) {
    use openemployee_store::{Deploy, Step};
    let gate = Arc::new(StudyGate::default());
    let StudyFixture {
        store,
        editor,
        team,
        seat,
        model,
        server,
        ..
    } = study_fixture(pool, Some(gate.clone())).await;
    let registrar = store.directory(&editor).await.unwrap().pop().unwrap();
    let other = store
        .deploy(
            &editor,
            Deploy {
                name: "Relief registrar".into(),
                team_id: team,
                role: registrar.role,
                digest: registrar.role_digest,
                mode: openemployee_domain::Mode::Supervised,
                primary: model,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let task = store
        .submit(&editor, other, "Loan request", json!({}), "loan")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    store.hold(&lease, "awaiting_signature").await.unwrap();
    let runtime = crate::execute::Runtime::new(Duration::from_secs(8)).unwrap();
    let (step, ()) = tokio::join!(runtime.step(&store, None), async {
        tokio::time::timeout(Duration::from_secs(5), gate.started.notified())
            .await
            .unwrap();
        assert!(matches!(
            store
                .transfer(&editor, task.id, seat, task.revision + 1)
                .await,
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            store.study_status(&editor, seat).await.unwrap()["history"][0]["state"],
            "reading"
        );
        // Neither a newer creation timestamp nor a lease will reveal this
        // brief assignment once the task goes back to the original worker.
        store
            .transfer(&editor, task.id, seat, task.revision)
            .await
            .unwrap();
        store
            .transfer(&editor, task.id, other, task.revision + 1)
            .await
            .unwrap();
        gate.reply.notify_one();
    });
    let Step::Study { study_id, .. } = step.unwrap() else {
        panic!("missing study step")
    };
    assert_late_study_withheld(&store, &editor, seat, study_id).await;
    assert_eq!(
        store.claim_live().await.unwrap().unwrap().task_id(),
        task.id
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn restoring_an_api_employee_cannot_revive_a_study_reservation(pool: sqlx::PgPool) {
    let StudyFixture {
        store,
        editor,
        seat,
        model,
        server,
        ..
    } = study_fixture(pool, None).await;
    let reserved = store.claim_study().await.unwrap().unwrap();
    store.retire_workspace(&editor, seat, 30).await.unwrap();
    store.restore_workspace(&editor, seat).await.unwrap();
    store.pause_seat(&editor, seat, false).await.unwrap();
    let history = store.study_status(&editor, seat).await.unwrap();
    assert_eq!(history["history"][0]["state"], "interrupted");
    assert!(matches!(
        store
            .start_model_call(
                model,
                openemployee_store::CallOrigin::Processing(reserved.id)
            )
            .await,
        Err(Error::Conflict(_))
    ));
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn study_pause_survives_resume_before_and_after_model_dispatch(pool: sqlx::PgPool) {
    use openemployee_store::{CallOrigin, Step};
    let gate = Arc::new(StudyGate::default());
    let StudyFixture {
        store,
        editor,
        seat,
        model,
        collection,
        server,
        ..
    } = study_fixture(pool, Some(gate.clone())).await;
    let pause_and_resume = || async {
        store.pause_seat(&editor, seat, true).await.unwrap();
        store.pause_seat(&editor, seat, false).await.unwrap();
    };
    let runtime = crate::execute::Runtime::new(Duration::from_secs(8)).unwrap();
    let (step, ()) = tokio::join!(runtime.step(&store, None), async {
        tokio::time::timeout(Duration::from_secs(5), gate.started.notified())
            .await
            .unwrap();
        pause_and_resume().await;
        gate.reply.notify_one();
    });
    let Step::Study { study_id, .. } = step.unwrap() else {
        panic!("missing study step")
    };
    assert_late_study_withheld(&store, &editor, seat, study_id).await;

    // Resuming allows fresh study, but cannot revive a prior reservation.
    store
        .configure_study(&editor, seat, study_config(collection, 1, 24))
        .await
        .unwrap();
    let reserved = store.claim_study().await.unwrap().unwrap();
    pause_and_resume().await;
    assert!(matches!(
        store
            .start_model_call(model, CallOrigin::Processing(reserved.id))
            .await,
        Err(Error::Conflict(_))
    ));
    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls WHERE processing_id=$1")
        .bind(reserved.id)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    assert_eq!(calls, 0);
    server.abort();
}

async fn assert_late_study_withheld(store: &Store, editor: &Human, seat: Uuid, study_id: Uuid) {
    use openemployee_store::handbook::{Change, Update};
    let history = store.study_status(editor, seat).await.unwrap();
    assert_eq!(history["history"][0]["state"], "interrupted");
    assert!(history["history"][0].get("proposal").is_none());
    assert_eq!(history["reserved"], 12);
    let successes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_calls WHERE processing_id=$1 AND status='success'",
    )
    .bind(study_id)
    .fetch_one(store.postgres())
    .await
    .unwrap();
    assert_eq!(successes, 1);
    assert!(
        store
            .update_handbook(
                editor,
                seat,
                Update {
                    expected_revision: 0,
                    change: Change::AcceptStudy { study: study_id },
                    confirm_responsibilities: true
                }
            )
            .await
            .is_err()
    );
    assert_eq!(
        store.handbook(editor, seat, None).await.unwrap()["revision"],
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn study_yields_to_due_waits_before_the_scheduler_sweep(pool: sqlx::PgPool) {
    let StudyFixture {
        store,
        editor,
        seat,
        model,
        collection,
        server,
        ..
    } = study_fixture(pool, None).await;
    let task = store
        .submit(&editor, seat, "Send reminder", json!({}), "reminder")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    store
        .wait_until(&lease, chrono::Utc::now() + chrono::Duration::hours(1))
        .await
        .unwrap();
    let study = store.claim_study().await.unwrap().unwrap();
    sqlx::query("UPDATE tasks SET wake_on=clock_timestamp() WHERE id=$1")
        .bind(task.id)
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(model, openemployee_store::CallOrigin::Processing(study.id))
            .await
            .is_err()
    );
    store.finish_study(study.id, None).await.unwrap();
    store
        .configure_study(&editor, seat, study_config(collection, 1, 24))
        .await
        .unwrap();
    assert!(store.claim_study().await.unwrap().is_none());
    let history = store.study_status(&editor, seat).await.unwrap();
    assert_eq!(history["searches"], 1);
    assert_eq!(history["history"][0]["state"], "interrupted");
    assert_eq!(
        store.claim_live().await.unwrap().unwrap().task_id(),
        task.id
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn study_dispatch_waits_for_incoming_assignment_and_reads_its_commit(pool: sqlx::PgPool) {
    let StudyFixture {
        store,
        editor,
        seat,
        model,
        server,
        ..
    } = study_fixture(pool.clone(), None).await;
    let study = store.claim_study().await.unwrap().unwrap();
    // Hold intake's seat lock so dispatch starts before the new task commits.
    let mut intake = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM seats WHERE id=$1 FOR SHARE")
        .bind(seat)
        .fetch_one(&mut *intake)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
                 VALUES($1,$2,$3,'Intake','{}','queued')",
    )
    .bind(Uuid::new_v4())
    .bind(seat)
    .bind(editor.id())
    .execute(&mut *intake)
    .await
    .unwrap();
    let dispatch =
        store.start_model_call(model, openemployee_store::CallOrigin::Processing(study.id));
    tokio::pin!(dispatch);
    let waiting = async {
        // The dispatch connection can arrive after intake's first statistics
        // snapshot. Inspect the live row-lock wait on this transaction instead.
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE locktype='transactionid'
             AND NOT granted AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        )
        .fetch_one(&mut *intake)
        .await
        .unwrap()
        {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        _ = &mut dispatch => panic!("study dispatched while intake held the seat"),
        blocked = tokio::time::timeout(Duration::from_secs(5),waiting) => blocked.unwrap(),
    }
    intake.commit().await.unwrap();
    assert!(matches!(dispatch.await, Err(Error::Conflict(_))));
    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls WHERE processing_id=$1")
        .bind(study.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(calls, 0);
    server.abort();
}

async fn study_evidence(f: &StudyFixture) -> [Uuid; 1] {
    let hits = f
        .store
        .search_knowledge(
            &f.editor,
            openemployee_store::KnowledgeQuery {
                collection_id: Some(f.collection),
                query: "transit".into(),
                limit: None,
            },
        )
        .await
        .unwrap();
    [f.store
        .record_evidence(&f.editor, f.model, &hits)
        .await
        .unwrap()]
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn delayed_dispatch_cannot_borrow_yesterdays_budget_during_a_knowledge_race(
    pool: sqlx::PgPool,
) {
    use openemployee_store::{CallOrigin, CallStatus, ProbeStart};
    let fixture = study_fixture(pool.clone(), None).await;
    fixture.server.abort(); // This exercise ends at the dispatch journal.
    let evidence = study_evidence(&fixture).await;
    let StudyFixture {
        store,
        editor,
        team,
        seat,
        model,
        ..
    } = fixture;
    store
        .submit(&editor, seat, "Check request", json!({}), "forms")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let delayed = store.plan_live(&lease).await.unwrap();
    let ProbeStart::Run { id: probe, .. } = store
        .start_probe(&editor, model, "compatibility")
        .await
        .unwrap()
    else {
        panic!("expected a fresh probe");
    };
    // Simulate midnight after admission, before either caller contacts its model.
    sqlx::query("UPDATE model_reservations SET day=day-1, reserved_at=reserved_at-interval '1 day' WHERE id=$1")
        .bind(delayed.reservation).execute(&pool).await.unwrap();
    sqlx::query(
        "UPDATE model_probes SET day=day-1, started_at=started_at-interval '1 day' WHERE id=$1",
    )
    .bind(probe)
    .execute(&pool)
    .await
    .unwrap();
    store.company_budget(&editor, 12).await.unwrap();
    let (task, answer) = tokio::join!(
        store.plan_live(&lease),
        store.reserve_knowledge(&editor, model, Some(team), Uuid::new_v4(), &evidence)
    );
    let current = match (task, answer) {
        (Ok(plan), Err(Error::Conflict(_))) => CallOrigin::Task(plan.reservation),
        (Err(Error::Conflict(_)), Ok(permit)) => permit.origin,
        _ => panic!("exactly one current request must fit"),
    };
    let (task, probe, fresh) = tokio::join!(
        store.start_model_call(model, CallOrigin::Task(delayed.reservation)),
        store.start_model_call(model, CallOrigin::Probe(probe, 0)),
        store.start_model_call(model, current),
    );
    assert_eq!(
        (task.is_ok(), probe.is_ok(), fresh.is_ok()),
        (false, false, true)
    );
    store
        .finish_model_call(fresh.unwrap(), CallStatus::Unavailable, None, None)
        .await
        .unwrap();
    assert!(matches!(
        store.plan_live(&lease).await,
        Err(Error::Conflict(_))
    ));
    let today = store.company_spend(&editor).await.unwrap();
    assert_eq!(
        today.task_reservations + today.processing_reservations + today.probe_reservations,
        12
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn knowledge_and_study_share_the_last_call_with_repeatable_read_as_the_default(
    options: sqlx::postgres::PgPoolOptions,
    connection: sqlx::postgres::PgConnectOptions,
) {
    // The fixture may have just one connection available under suite load.
    // Both admission calls use their own pool below.
    let pool = options
        .max_connections(1)
        .connect_with(connection)
        .await
        .unwrap();
    let f = study_fixture(pool.clone(), None).await;
    f.server.abort();
    let evidence = study_evidence(&f).await;
    f.store.company_budget(&f.editor, 12).await.unwrap();
    // A database-wide default must not pin a pre-wait snapshot for admission.
    let clients = sqlx::postgres::PgPoolOptions::new()
        .min_connections(2)
        .max_connections(2)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(
                    "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL REPEATABLE READ",
                )
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let store = Store::from_pool(clients.clone()).await.unwrap();
    let mut gate = pool.begin().await.unwrap();
    // Block both SELECT ... FOR UPDATE statements directly, rather than
    // queuing one behind the other on the singleton row. Plain reads proceed.
    sqlx::query("LOCK TABLE company_spend IN EXCLUSIVE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let release = async {
        // Observe real lock requests on the gate connection. An extra fixture
        // checkout here could itself wait until after the test deadline.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(DISTINCT pid) FROM pg_locks
                     WHERE locktype='relation' AND relation='company_spend'::regclass
                       AND mode='RowShareLock' AND NOT granted
                       AND pg_backend_pid()=ANY(pg_blocking_pids(pid))",
                )
                .fetch_one(&mut *gate)
                .await
                .unwrap();
                if waiting == 2 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both callers should reach the shared company budget");
        gate.commit().await.unwrap();
    };
    let request = Uuid::new_v4();
    let (study, answer, ()) = tokio::join!(
        store.claim_study(),
        store.reserve_knowledge(&f.editor, f.model, Some(f.team), request, &evidence),
        release
    );
    let used = store.company_spend(&f.editor).await.unwrap();
    assert_eq!(used.processing_reservations, 12);
    let (purpose, id) = match (study.unwrap(), answer) {
        (Some(study), Err(Error::Conflict(_))) => ("study", study.id),
        (None, Ok(_)) => ("knowledge", request),
        _ => panic!("exactly one request must win the last call"),
    };
    let recorded: Vec<(String, Uuid, i64)> =
        sqlx::query_as("SELECT purpose,request_id,ceiling_micros FROM processing_reservations")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(recorded, [(purpose.to_owned(), id, 12)]);
    clients.close().await;
    pool.close().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn study_leaves_priority_reserve_for_assigned_work(pool: sqlx::PgPool) {
    use openemployee_store::SeatBudget;
    let StudyFixture {
        store,
        editor,
        seat,
        server,
        ..
    } = study_fixture(pool, None).await;
    store
        .seat_budget(
            &editor,
            seat,
            SeatBudget {
                daily_ceiling: 12,
                priority_reserve: 12,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    store
        .submit(&editor, seat, "Check request", json!({}), "forms")
        .await
        .unwrap();
    let first = store.claim_live().await.unwrap().unwrap();
    store.plan_live(&first).await.unwrap();
    store.hold(&first, "awaiting_human").await.unwrap();
    assert!(store.claim_study().await.unwrap().is_none());
    let history = store.study_status(&editor, seat).await.unwrap();
    assert_eq!(history["history"][0]["state"], "blocked");
    assert_eq!(history["reserved"], 0);
    let urgent = store
        .submit(&editor, seat, "Urgent transfer", json!({}), "transfer")
        .await
        .unwrap();
    store
        .set_priority(&editor, urgent.id, urgent.revision, 79)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert!(matches!(
        store.plan_live(&lease).await,
        Err(Error::Conflict(
            "reserved model spend would exceed a daily ceiling"
        ))
    ));
    store
        .set_priority(&editor, urgent.id, urgent.revision, 80)
        .await
        .unwrap();
    store.plan_live(&lease).await.unwrap();
    assert!(matches!(
        store.plan_live(&lease).await,
        Err(Error::Conflict(
            "reserved model spend would exceed a daily ceiling"
        ))
    ));
    server.abort();
}
