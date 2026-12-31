use super::*;
use openemployee_store::{
    ApplicabilityVerdict, Correction, FeedbackScope, FieldSupport, Planning, QuantityRequest,
};
use std::sync::{Arc, Mutex};

mod completion;
mod fences;
mod incomplete;
mod scope;

const TEXT: &str = "Caf\u{e9} manifest. North crate in May: 42 kg. South crate in June: 17 kg.";
const QUESTION: &str = "How many kilograms did the North crate weigh in May?";
const NOTE: &str = "Use the South crate in June instead.";
const LOCATOR: &str = "Warehouse / weighbridge";
const BOTH: &str = "List the North crate weight in May and the South crate weight in June.";
const PARTIAL: &str = "Report the shipment weights for the North crate and South crate.";
const DUPLICATE: &str = "Compare the North and South crate weights.";
const MISSING: &str = "Check all shipped crate weights.";

struct Fixture {
    store: Store,
    admin: Human,
    seat: Uuid,
    citation: Uuid,
    collection: Uuid,
    reviews: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_same_exact_token_needs_the_right_item_period_and_unit(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    let questions = [
        QUESTION,
        "How many kilograms did the South crate weigh in May?",
        "How many kilograms did the North crate weigh in June?",
        "How many pounds did the North crate weigh in May?",
    ];
    for (index, q) in questions.into_iter().enumerate() {
        let task = f.submit(q).await;
        assert_eq!(
            runtime.step(&f.store, None).await.unwrap(),
            Step::Held { task_id: task }
        );
        let data = f.reviews.lock().unwrap()[index].clone();
        assert_eq!(data["question"], q);
        assert_eq!(data["sources"][0]["text"], TEXT);
        assert_eq!(data["checks"][0]["quantity"], "42");
        let offset = TEXT.find("42").unwrap();
        assert_eq!(data["checks"][0]["offset"], offset);
        assert_eq!(cost(&f, task).await, (2, 2, 2000));
        let detail = f.store.detail(&f.admin, task).await.unwrap();
        assert!(
            detail.receipts.is_empty()
                && detail.outcome.is_none()
                && detail.shared_result.is_none()
        );
        let result = detail.research_brief.unwrap();
        let review = result.support_review.unwrap();
        assert_eq!(
            review.request_sha256,
            openemployee_domain::sha256(&openemployee_domain::canonical_json(&data))
        );
        if index == 0 {
            assert_eq!(result.decision, FindingDecision::Prepare);
            assert_eq!(result.facts["weight"], 42);
            assert_eq!(
                result.support["weight"],
                FieldSupport::SourceNumber {
                    citation: f.citation,
                    raw: "42".into(),
                    offset
                }
            );
        } else {
            assert_eq!(result.decision, FindingDecision::Escalate);
            assert!(result.facts["weight"].is_null() && !result.support.contains_key("weight"));
            assert_eq!(
                review.verdicts["weight"],
                ApplicabilityVerdict::Insufficient
            );
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn labeled_quantity_must_match_before_the_independent_review(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    let text = "North in May: 42 kg\nSouth in May: 17 lb\nReference: weigh-slip-981";
    let mut slip = document("labeled", text);
    slip.external_id = "weigh-slip-981".into();
    f.store
        .publish_knowledge(&f.admin, f.collection, 0, slip)
        .await
        .unwrap();
    let slip = f
        .store
        .search_knowledge(
            &f.admin,
            KnowledgeQuery {
                collection_id: Some(f.collection),
                query: "weigh-slip-981".into(),
                limit: Some(4),
            },
        )
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.external_id == "weigh-slip-981")
        .unwrap();
    for (label, unit, question, reviewed, applicable) in [
        ("South in May", "kg", QUESTION, false, false),
        ("North in May", "lb", QUESTION, false, false),
        ("North in May", "KG", QUESTION, false, false),
        (
            "North in May",
            "kg",
            "How many pounds did the North crate weigh?",
            true,
            false,
        ),
        ("North in May", "kg", QUESTION, true, true),
    ] {
        let mut input = request(slip.citation_id, question);
        input["research_brief"]["field_specs"]["weight"]["source_label"] = json!(label);
        input["research_brief"]["field_specs"]["weight"]["source_unit"] = json!(unit);
        let task = f
            .store
            .submit(
                &f.admin,
                f.seat,
                "Check freight",
                input,
                &Uuid::new_v4().to_string(),
            )
            .await
            .unwrap()
            .id;
        let before = f.reviews.lock().unwrap().len();
        assert_eq!(
            runtime.step(&f.store, None).await.unwrap(),
            Step::Held { task_id: task }
        );
        let detail = f.store.detail(&f.admin, task).await.unwrap();
        let result = detail.research_brief.unwrap();
        if applicable {
            assert_eq!(result.facts["weight"], 42);
            assert_eq!(detail.research_labels["weight"], label);
            assert_eq!(detail.research_units["weight"], unit);
            assert_eq!(
                result.support["weight"],
                FieldSupport::SourceNumber {
                    citation: slip.citation_id,
                    raw: "42".into(),
                    offset: text.find("42").unwrap(),
                }
            );
        } else {
            assert_eq!(result.decision, FindingDecision::Escalate);
            assert!(result.facts["weight"].is_null() && result.support.is_empty());
            assert!(detail.research_labels.is_empty());
            assert!(detail.research_units.is_empty());
        }
        if !reviewed {
            assert_eq!(cost(&f, task).await, (1, 1, 1000));
            assert_eq!(f.reviews.lock().unwrap().len(), before);
            assert!(result.support_review.is_none());
        } else {
            assert_eq!(cost(&f, task).await, (2, 2, 2000));
            let reviews = f.reviews.lock().unwrap();
            assert_eq!(reviews.len(), before + 1);
            assert_eq!(reviews[before]["checks"][0]["source_label"], label);
            assert_eq!(reviews[before]["checks"][0]["source_unit"], unit);
            assert_eq!(reviews[before]["checks"][0]["quantity"], "42");
            assert_eq!(
                result.support_review.unwrap().verdicts["weight"]
                    == ApplicabilityVerdict::Supported,
                applicable
            );
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_checked_weight_still_needs_agreement_with_the_other_slip(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let mut slips = Vec::new();
    // Automatic research can also find records not named by the requester.
    // Publish the disagreement only after verifying the two controls.
    for (external, period, weight, expected) in [
        ("original", "May", "42 kg", true),
        ("same", "May", "42.00 kg", true),
        ("different-period", "June", "48 kg", true),
        ("other", "May", "48 kg", false),
    ] {
        let mut slip = document("1", &format!("North crate: {period}\nWeight: {weight}"));
        slip.external_id = external.into();
        let record = f
            .store
            .publish_knowledge(&f.admin, f.collection, 0, slip)
            .await
            .unwrap();
        let citation: Uuid =
            sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1")
                .bind(record.object_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        slips.push(citation);
        if slips.len() == 1 {
            continue;
        }
        let mut input = request(slips[0], QUESTION);
        input["knowledge_citations"] = json!([slips[0], citation]);
        let spec = &mut input["research_brief"]["field_specs"]["weight"];
        spec["source_label"] = json!("Weight");
        spec["source_unit"] = json!("kg");
        let task = f
            .store
            .submit(
                &f.admin,
                f.seat,
                "Verify weight",
                input,
                &Uuid::new_v4().to_string(),
            )
            .await
            .unwrap()
            .id;
        let (lease, plan) = f.planned().await;
        let (_, labels) = plan.brief_context().unwrap();
        assert!(labels.values().any(|id| *id == citation));
        let label = labels
            .into_iter()
            .find_map(|(label, id)| (id == slips[0]).then_some(label))
            .unwrap();
        let (checked, missing) = plan
            .quantity_request(
                &[("weight".into(), json!(42))].into(),
                std::slice::from_ref(&label),
                &[("weight".into(), Some(label.clone()))].into(),
            )
            .unwrap();
        assert!(missing.is_empty());
        let checked = checked.unwrap();
        let reservation = f
            .store
            .reserve_support_review_call(&lease, &checked)
            .await
            .unwrap()
            .reservation_id;
        f.meter(plan.model.id, reservation).await;
        let review = f
            .store
            .finish_support_review_call(
                &lease,
                &checked,
                reservation,
                &[ApplicabilityVerdict::Supported],
            )
            .await
            .unwrap();
        let draft = Finding {
            decision: FindingDecision::Prepare,
            review: None,
            support_review: Some(review),
            facts: [("weight".into(), json!(42))].into(),
            citations: vec![slips[0]],
            support: [("weight".into(), checked.proof("weight").unwrap().clone())].into(),
        };
        f.store.submit_finding(&lease, draft, &plan).await.unwrap();
        let detail = json!(f.store.detail(&f.admin, task).await.unwrap());
        let saved = &detail["research_brief"];
        assert_eq!(saved["citations"], json!([slips[0]]));
        assert_eq!(saved["support_review"]["verdicts"]["weight"], "supported");
        if expected {
            assert_eq!(saved["facts"]["weight"], 42);
            assert_eq!(detail["research_units"]["weight"], "kg");
            assert!(detail.get("research_gaps").is_none());
        } else {
            assert_eq!(saved["decision"], "escalate");
            assert!(saved["facts"]["weight"].is_null());
            assert!(saved.get("support").is_none() && detail.get("research_units").is_none());
            assert_eq!(
                detail["research_gaps"],
                json!([{
                    "stage":"evidence","reason":"other_record_differs","field":"weight",
                    "sources":{"cited":1, "other": citation}
                }])
            );
        }
        assert_eq!(cost(&f, task).await, (2, 2, 2000));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn multi_field_checks_are_batched_and_require_one_verdict_per_number(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    for q in [PARTIAL, DUPLICATE, MISSING, BOTH] {
        let mut input = request(f.citation, q);
        let brief = &mut input["research_brief"];
        brief["fields"] = json!(["weight", "other"]);
        brief["field_specs"]["other"] = json!({"kind":"integer","support":"source_number"});
        let task = f
            .store
            .submit(
                &f.admin,
                f.seat,
                "Compare crates",
                input,
                &Uuid::new_v4().to_string(),
            )
            .await
            .unwrap()
            .id;
        assert_eq!(
            runtime.step(&f.store, None).await.unwrap(),
            Step::Held { task_id: task }
        );
        let result = f
            .store
            .detail(&f.admin, task)
            .await
            .unwrap()
            .research_brief
            .unwrap();
        assert_eq!(cost(&f, task).await, (2, 2, 2000));
        assert_eq!(result.decision, FindingDecision::Escalate);
        assert!(result.facts["other"].is_null() && !result.support.contains_key("other"));
        if q == BOTH {
            assert_eq!(result.facts["weight"], 42);
            assert_eq!(
                result.support["weight"],
                FieldSupport::SourceNumber {
                    citation: f.citation,
                    raw: "42".into(),
                    offset: TEXT.find("42").unwrap()
                }
            );
            assert_eq!(
                result.support_review.unwrap().verdicts["other"],
                ApplicabilityVerdict::Insufficient
            );
        } else {
            assert!(result.facts["weight"].is_null() && result.support.is_empty());
            assert!(result.support_review.is_none());
        }
    }
    let reviews = f.reviews.lock().unwrap();
    assert_eq!(reviews.len(), 4);
    assert!(
        reviews
            .iter()
            .all(|r| r["checks"].as_array().unwrap().len() == 2
                && r["sources"].as_array().unwrap().len() == 1)
    );
}

fn request(citation: Uuid, question: &str) -> Value {
    json!({"knowledge_citations":[citation],"research_brief":{
        "question":question,"fields":["weight"],"purpose":{"kind":"draft"},
        "field_specs":{"weight":{"kind":"integer","support":"source_number","description":"Shipping weight in the requested unit"}}
    }})
}
impl Fixture {
    async fn new(pool: sqlx::PgPool) -> Self {
        let reviews = Arc::<Mutex<Vec<Value>>>::default();
        let observed = reviews.clone();
        let model=Router::new().route("/model",post(move|Json(envelope):Json<Value>|async move{
            let data:Value=serde_json::from_str(envelope["messages"][1]["content"].as_str().unwrap()).unwrap();
            let reply=if let Some(checks)=data["checks"].as_array(){
                assert!(envelope.get("reasoning_effort").is_none());
                assert_eq!(envelope["response_format"],json!({"type":"json_object"}));
                assert!(data.get("answer_fields").is_none());
                observed.lock().unwrap().push(data.clone());
                let status=if data["question"]==QUESTION && data.get("review_notes").is_none() {"supported"} else {"insufficient"};
                match data["question"].as_str().unwrap() {
                    scope::QUESTION => scope::review(checks),
                    MISSING=>json!({}),
                    PARTIAL=>json!({"verdicts":[{"number":1,"status":"supported"}]}),
                    DUPLICATE=>json!({"verdicts":[{"number":1,"status":"supported"},{"number":1,"status":"insufficient"}]}),
                    BOTH=>json!({"verdicts":[{"number":2,"status":"supported"},{"number":1,"status":"insufficient"}]}),
                    _=>json!({"verdicts":checks.iter().map(|check|json!({"number":check["number"],"status":status})).collect::<Vec<_>>()})
                }
            } else if data["request"]["research_brief"]["question"] == scope::QUESTION {
                assert_eq!(envelope["reasoning_effort"], "none");
                assert_eq!(envelope["response_format"]["type"],"json_schema");
                assert_eq!(data["answer_fields"],json!({"F1":"group","F2":"sponsors","F3":"total"}));
                scope::draft()
            } else if data["request"]["research_brief"]["fields"].as_array().unwrap().len()==2 {
                json!({"kind":"brief","finding":{"decision":"prepare","facts":{"weight":42,"other":17},
                    "citations":["P1"],"support":{"weight":"P1","other":"P1"}}})
            } else {
                json!({"kind":"brief","finding":{"decision":"prepare","facts":{"weight":42},
                    "citations":["P1"],"support":{"weight":"P1"}}})
            };
            Json(json!({"choices":[{"message":{"content":reply.to_string()}}],
                "usage":{"prompt_tokens":17,"completion_tokens":4,"total_tokens":21,"cost":0.000001}}))
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
        let (store, admin, seat) =
            crate::workspace::tests::workspace_fixture(pool, &endpoint, &["document.read"]).await;
        let settings = store.research_settings(&admin, seat).await.unwrap();
        let principal = serde_json::from_value(settings["principal_id"].clone()).unwrap();
        let collection = store
            .create_collection(&admin, Uuid::new_v4(), "Weigh slips")
            .await
            .unwrap();
        store
            .set_collection_grant(
                &admin,
                collection,
                1,
                principal,
                Some(CollectionGrant {
                    principal_id: principal,
                    can_publish: false,
                    can_delegate: false,
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
        store
            .configure_research(
                &admin,
                seat,
                ResearchSettings {
                    revision: 0,
                    role_digest: settings["role_digest"].as_str().unwrap().into(),
                    policy: Some(ResearchPolicy {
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
        store
            .publish_knowledge(&admin, collection, 0, document("v1", TEXT))
            .await
            .unwrap();
        let citation = store
            .search_knowledge(
                &admin,
                KnowledgeQuery {
                    collection_id: Some(collection),
                    query: "WS-987".into(),
                    limit: Some(1),
                },
            )
            .await
            .unwrap()[0]
            .citation_id;
        Self {
            store,
            admin,
            seat,
            citation,
            collection,
            reviews,
            server,
        }
    }

    async fn submit(&self, question: &str) -> Uuid {
        self.store
            .submit(
                &self.admin,
                self.seat,
                "Shipping",
                request(self.citation, question),
                &Uuid::new_v4().to_string(),
            )
            .await
            .unwrap()
            .id
    }

    async fn planned(&self) -> (openemployee_store::Lease, openemployee_store::Planning) {
        let lease = self.store.claim_live().await.unwrap().unwrap();
        let plan = self.store.plan_live(&lease).await.unwrap();
        self.meter(plan.model.id, plan.reservation).await;
        (lease, plan)
    }

    async fn meter(&self, profile: Uuid, reservation: Uuid) {
        let call = self
            .store
            .start_model_call(profile, CallOrigin::Task(reservation))
            .await
            .unwrap();
        self.store
            .finish_model_call(call, CallStatus::Success, None, Some(1000))
            .await
            .unwrap();
    }
}

fn document(revision: &str, text: &str) -> KnowledgeDocument {
    KnowledgeDocument {
        external_id: "WS-987".into(),
        source_revision: revision.into(),
        title: "Shipment weights".into(),
        authority: openemployee_store::KnowledgeUse::Record,
        effective_from: None,
        effective_until: None,
        url: None,
        records: vec![openemployee_store::KnowledgeRecord {
            locator: LOCATOR.into(),
            text: text.into(),
        }],
    }
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_review_sees_the_same_locator_and_current_filtered_correction(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let task = f.submit(QUESTION).await;
    f.store
        .correct(
            &f.admin,
            task,
            Correction {
                revision: 1,
                scope: FeedbackScope::Task,
                note: NOTE.into(),
            },
        )
        .await
        .unwrap();
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::Held { task_id: task }
    );
    let data = f.reviews.lock().unwrap()[0].clone();
    assert_eq!(
        (
            &data["sources"][0]["locator"],
            &data["review_notes"][0]["note"]
        ),
        (&json!(LOCATOR), &json!(NOTE))
    );
    let draft = f
        .store
        .detail(&f.admin, task)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert!(draft.facts["weight"].is_null());
    assert_eq!(draft.decision, FindingDecision::Escalate);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn concurrent_review_retries_share_one_reservation(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    f.submit(QUESTION).await;
    let (lease, plan) = f.planned().await;
    let checked = check(&plan, 42);
    let reserve = || f.store.reserve_support_review_call(&lease, &checked);
    let (a, b) = tokio::join!(reserve(), reserve());
    let id = a.unwrap().reservation_id;
    assert_eq!(id, b.unwrap().reservation_id);
    f.meter(plan.model.id, id).await;
    assert_eq!(reserve().await.unwrap().reservation_id, id);
    assert!(
        f.store
            .start_model_call(plan.model.id, CallOrigin::Task(id))
            .await
            .is_err()
    );
    let verdict = f
        .store
        .finish_support_review_call(&lease, &checked, id, &[ApplicabilityVerdict::Supported])
        .await
        .unwrap();
    let reopened = Store::from_pool(f.store.postgres().clone()).await.unwrap();
    let prior = reopened
        .reserve_support_review_call(&lease, &checked)
        .await
        .unwrap();
    assert_eq!(prior.completed, Some(verdict));
    assert!(
        reopened
            .finish_support_review_call(&lease, &checked, id, &[ApplicabilityVerdict::Insufficient])
            .await
            .is_err()
    );
    assert!(
        reopened
            .reserve_support_review_call(&lease, &check(&plan, 17))
            .await
            .is_err()
    );
    assert_eq!(cost(&f, lease.task_id()).await, (2, 2, 2000));
}

async fn cost(f: &Fixture, task: Uuid) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT count(r.id),count(c.id),coalesce(sum(c.cost_nanos),0)::bigint
        FROM model_reservations r LEFT JOIN model_calls c ON c.reservation_id=r.id
        WHERE r.task_id=$1",
    )
    .bind(task)
    .fetch_one(f.store.postgres())
    .await
    .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_valid_review_does_not_cover_another_quantity_in_the_same_passage(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    f.submit(QUESTION).await;
    let (lease, plan) = f.planned().await;
    let checked = check(&plan, 42);
    let reservation_id = f
        .store
        .reserve_support_review_call(&lease, &checked)
        .await
        .unwrap()
        .reservation_id;
    f.meter(plan.model.id, reservation_id).await;
    let review = f
        .store
        .finish_support_review_call(
            &lease,
            &checked,
            reservation_id,
            &[ApplicabilityVerdict::Supported],
        )
        .await
        .unwrap();
    let switched = Finding {
        decision: FindingDecision::Prepare,
        review: None,
        support_review: Some(review),
        facts: [("weight".into(), json!(17))].into(),
        citations: vec![f.citation],
        support: [(
            "weight".into(),
            FieldSupport::SourceNumber {
                citation: f.citation,
                raw: "17".into(),
                offset: TEXT.find("17").unwrap(),
            },
        )]
        .into(),
    };
    assert!(matches!(
        f.store.submit_finding(&lease, switched, &plan).await,
        Err(Error::Finding(FindingIssue::Support))
    ));
}

fn check(plan: &Planning, weight: i64) -> QuantityRequest {
    plan.quantity_request(
        &[("weight".into(), json!(weight))].into(),
        &["P1".into()],
        &[("weight".into(), Some("P1".into()))].into(),
    )
    .unwrap()
    .0
    .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_review_requires_the_pinned_question_projection_and_current_source(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let task = f.submit(QUESTION).await;
    let (lease, mut plan) = f.planned().await;
    let original = check(&plan, 42);
    plan.input["research_brief"]["question"] = json!("How many pounds?");
    assert!(
        f.store
            .reserve_support_review_call(&lease, &check(&plan, 42))
            .await
            .is_err()
    );
    plan.input["research_brief"]["question"] = json!(QUESTION);
    plan.knowledge.as_mut().unwrap()["passages"][0]["text"] = json!("Different crate: 42 kg.");
    assert!(
        f.store
            .reserve_support_review_call(&lease, &check(&plan, 42))
            .await
            .is_err()
    );
    assert_eq!(cost(&f, task).await, (1, 1, 1000));
    let id = f
        .store
        .reserve_support_review_call(&lease, &original)
        .await
        .unwrap()
        .reservation_id;
    f.meter(plan.model.id, id).await;
    f.store
        .publish_knowledge(
            &f.admin,
            f.collection,
            1,
            document("v2", "Corrected North crate in May: 17 kg."),
        )
        .await
        .unwrap();
    assert!(
        f.store
            .finish_support_review_call(&lease, &original, id, &[ApplicabilityVerdict::Supported])
            .await
            .is_err()
    );
    assert!(
        f.store
            .reserve_support_review_call(&lease, &original)
            .await
            .is_err()
    );
    assert!(
        f.store
            .detail(&f.admin, task)
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
    assert_eq!(cost(&f, task).await, (2, 2, 2000));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn neither_withdrawn_feedback_nor_a_revised_request_can_reuse_a_review(pool: sqlx::PgPool) {
    let f = Fixture::new(pool).await;
    let task = f.submit(QUESTION).await;
    let note = f
        .store
        .correct(
            &f.admin,
            task,
            Correction {
                revision: 1,
                scope: FeedbackScope::Task,
                note: NOTE.into(),
            },
        )
        .await
        .unwrap();
    let (lease, plan) = f.planned().await;
    let original = check(&plan, 42);
    let id = f
        .store
        .reserve_support_review_call(&lease, &original)
        .await
        .unwrap()
        .reservation_id;
    f.meter(plan.model.id, id).await;
    let verdict = [ApplicabilityVerdict::Insufficient];
    let review = f
        .store
        .finish_support_review_call(&lease, &original, id, &verdict)
        .await
        .unwrap();
    f.store.revoke_feedback(&f.admin, note).await.unwrap();
    assert!(
        f.store
            .reserve_support_review_call(&lease, &original)
            .await
            .is_err()
    );
    assert!(
        f.store
            .finish_support_review_call(&lease, &original, id, &verdict)
            .await
            .is_err()
    );
    assert_eq!(cost(&f, task).await, (2, 2, 2000));
    f.store
        .revise(
            &f.admin,
            task,
            2,
            "New shipment",
            request(f.citation, "How many pounds?"),
        )
        .await
        .unwrap();
    let (new_lease, new_plan) = f.planned().await;
    assert!(
        f.store
            .reserve_support_review_call(&new_lease, &original)
            .await
            .is_err()
    );
    let stale = Finding {
        decision: FindingDecision::Escalate,
        review: None,
        support_review: Some(review),
        facts: [("weight".into(), Value::Null)].into(),
        citations: vec![f.citation],
        support: Default::default(),
    };
    assert!(
        f.store
            .submit_finding(&new_lease, stale, &new_plan)
            .await
            .is_err()
    );
    assert_eq!(cost(&f, task).await, (3, 3, 3000));
    assert!(
        f.store
            .detail(&f.admin, task)
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
}
