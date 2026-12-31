use super::*;
use crate::execute::Runtime;
mod applicability;
mod copying;
mod gaps;
mod guidance;
mod initial;
mod packet_review;
mod procedure;
mod reply;
mod standby;
use openemployee_store::{
    CallOrigin, CallStatus, CollectionGrant, Error, Finding, FindingDecision, FindingIssue, Human,
    Investigation, ResearchPolicy, ResearchSettings, Step, TaskWait, UpdateSources,
};

async fn check_discarded_source(store: &Store, admin: &Human, seat: Uuid, earlier: Uuid) -> Uuid {
    let task = store
        .submit(
            admin,
            seat,
            "Unmatched",
            json!({"research_brief":{"question":"Change focus","fields":["other"]}}),
            "change-focus",
        )
        .await
        .unwrap();
    let search = |query: &str| Investigation::Search {
        query: query.into(),
        collection: None,
        keep: vec![],
    };
    let lease = store.claim_live().await.unwrap().unwrap();
    store.investigate(&lease, search("loan")).await.unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let first = store.plan_live(&lease).await.unwrap();
    let call = store
        .start_model_call(first.model.id, CallOrigin::Task(first.reservation))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    assert_eq!(first.brief_context().unwrap().1["P1"], earlier);
    store.investigate(&lease, search("extra-0")).await.unwrap();

    let lease = store.claim_live().await.unwrap().unwrap();
    let mut plan = store.plan_live(&lease).await.unwrap();
    let (context, labels) = plan.brief_context().unwrap();
    assert_eq!(labels.len(), 1);
    let last = labels["P1"];
    assert_ne!(last, earlier);
    let draft = |id| Finding {
        decision: FindingDecision::Prepare,
        review: None,
        support_review: None,
        facts: [("other".into(), json!("ALT-93"))].into(),
        citations: vec![id],
        support: Default::default(),
    };
    // Neither a successful call from the earlier lease nor an unattempted
    // reservation can produce a finding for this generation.
    assert!(matches!(
        store.submit_finding(&lease, draft(earlier), &first).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.submit_finding(&lease, draft(last), &plan).await,
        Err(Error::Denied)
    ));
    let call = store
        .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
        .await
        .unwrap();
    store
        .finish_model_call(call, CallStatus::Success, None, None)
        .await
        .unwrap();
    let original = plan.knowledge.clone();
    plan.knowledge.as_mut().unwrap()["passages"][0]["text"] = json!("Changed");
    assert!(matches!(
        store.submit_finding(&lease, draft(last), &plan).await,
        Err(Error::Denied)
    ));
    plan.knowledge = original;
    store
        .submit_finding(&lease, draft(last), &plan)
        .await
        .unwrap();
    let (reservation, entries, dependencies): (Uuid, Value, i64) = sqlx::query_as(
        "SELECT b.reservation_id,e.passages,
            (SELECT count(*) FROM task_knowledge_dependencies WHERE task_id=b.task_id)
        FROM research_briefs b JOIN research_call_evidence e USING(reservation_id)
        WHERE b.task_id=$1",
    )
    .bind(task.id)
    .fetch_one(store.postgres())
    .await
    .unwrap();
    assert_eq!(reservation, plan.reservation);
    assert_eq!(dependencies, 2);
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(entries[0]["label"], "P1");
    assert_eq!(entries[0]["citation_id"], json!(last));
    assert_eq!(entries[0]["revision"], 1);
    assert_eq!(
        entries[0]["projection_sha256"],
        openemployee_domain::sha256(&openemployee_domain::canonical_json(
            &context["passages"][0]
        ))
    );
    task.id
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn research_brief_needs_pinned_sources_and_cannot_request_actions(pool: sqlx::PgPool) {
    // Avoid copying this multi-stage executor fixture into the SQLx test runner's stack.
    Box::pin(check_brief_cycle(pool)).await;
}

async fn check_brief_cycle(pool: sqlx::PgPool) {
    // Keep the many executor calls out of the debug test's single stack frame.
    fn step<'a>(runtime: &'a Runtime, store: &'a Store) -> impl Future<Output = Step> + 'a {
        Box::pin(async move { runtime.step(store, None).await.unwrap() })
    }
    let app=Router::new().route("/model",post(|Json(body):Json<Value>|async move{
        if body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Review whether each cited quantity actually supports")
        {
            let review: Value = serde_json::from_str(
                body["messages"][1]["content"].as_str().unwrap(),
            )
            .unwrap();
            let question = review["question"].as_str().unwrap();
            let checks = review["checks"].as_array().unwrap();
            assert!(!checks.is_empty());
            if question == "Incomplete applicability review" {
                return Json(json!({"choices":[{"message":{"content":json!({
                    "verdicts":[]
                }).to_string()}}]}));
            }
            if question == "Approved reimbursement amount" {
                let citation = review["checks"][0]["citation"].as_str().unwrap();
                let source = review["sources"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|source| source["citation"] == citation)
                    .unwrap();
                let text = source["text"].as_str().unwrap();
                assert!(text.contains("Budget estimate: $12.50"));
                assert!(text.contains("reimbursement amount is not recorded"));
                assert_eq!(review["checks"][0]["quantity"], "$12.50");
            }
            let status = if question == "Approved reimbursement amount" {
                "insufficient"
            } else {
                "supported"
            };
            let verdicts: Vec<_> = checks
                .iter()
                .enumerate()
                .map(|(index, _)| json!({"number":index + 1,"status":status}))
                .collect();
            return Json(json!({"choices":[{"message":{"content":json!({
                "verdicts":verdicts
            }).to_string()}}]}));
        }
        let ctx:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
        assert!(ctx.get("allowed_tools").is_none());
        if ctx["request"]["research_brief"]["question"] == "Compare records" {
            assert_eq!(ctx["answer_layout"]["finding"]["facts"],json!({"first":"<record_id>","other":"<record_id>"}));
        }
        if ctx["request"]["research_brief"]["question"] == "Who is responsible?" {
            assert_eq!(ctx["answer_layout"]["finding"]["facts"],json!({"owner":"<value>"}));
        }
        assert!(ctx["request"].get("knowledge_citations").is_none());
        assert!(ctx["request"]["research_brief"].get("review_packet").is_none());
        let guidance=body["messages"][0]["content"].as_str().unwrap();
        assert_eq!(guidance.contains(r#""action":"review_set""#),ctx["knowledge"]["review_set_available"]==true);
        if ctx["knowledge"]["passages"]==json!([]) {
            assert!(!guidance.contains(r#""action":"expand""#));
            assert!(!guidance.contains(r#""keep":["P1"]"#));
        }
        if ctx["request"]["research_brief"]["question"]=="Request records" &&
            ctx["knowledge"]["last_result_count"].is_null() {
            assert_eq!(ctx["knowledge"]["passages"], json!([]));
            assert_eq!(ctx["knowledge"]["review_set_available"], true);
            assert_eq!(ctx["knowledge"]["searches_remaining"], 3);
            let action=json!({"kind":"research","request":{"action":"review_set"}});
            return Json(json!({"choices":[{"message":{"content":action.to_string()}}]}));
        }
        if let Some(question @ ("Compare records" | "Try empty" | "Empty refinement" | "Search limit" | "Bad keep" | "Repeated keep" | "Withdraw before resume")) =
            ctx["request"]["research_brief"]["question"].as_str() {
            let k = &ctx["knowledge"];
            let passages = k["passages"].as_array().unwrap();
            let action = match k["searches_remaining"].as_i64().unwrap() {
                3 => {
                    assert!(passages.is_empty());
                    json!({"kind":"research","request":{"action":"search","query":"loan"}})
                },
                2 => {
                    assert_eq!(passages.len(),1);
                    assert!(passages[0]["text"].as_str().unwrap().contains("REC-41"));
                    if matches!(question, "Empty refinement" | "Withdraw before resume") {
                        let search = json!({"kind":"research","request":{"action":"search","query":"unrelatedword"}});
                        return Json(json!({"choices":[{"message":{"content":search.to_string()}}]}));
                    }
                    let keep = match question {
                        "Bad keep" => json!(["P01"]),
                        "Repeated keep" => json!(["P1","P1"]),
                        _ => json!(["P1"])
                    };
                    let query = if question=="Try empty" { "unrelatedword" } else { "extra-0" };
                    json!({"kind":"research","request":{"action":"search","query":query,"keep":keep}})
                },
                1 => {
                    assert_eq!(k["retained"],json!(["P1"]));
                    assert_eq!(k["opens_remaining"],6);
                    assert!(passages[0]["text"].as_str().unwrap().contains("REC-41"));
                    if question == "Search limit" {
                        json!({"kind":"research","request":{"action":"search","query":"unrelatedword","keep":["P1"]}})
                    } else if matches!(question, "Try empty" | "Empty refinement") {
                        assert_eq!(k["last_result_count"],0);
                        assert_eq!(passages.len(),1);
                        json!({"kind":"brief","finding":{"decision":"escalate","facts":{"first":"REC-41","other":null},"citations":["P1"]}})
                    } else {
                        assert_eq!(question,"Compare records");
                        assert_eq!(k["last_result_count"],1);
                        assert_eq!(passages.len(),2);
                        assert!(passages[1]["text"].as_str().unwrap().contains("ALT-93"));
                        json!({"kind":"brief","finding":{"decision":"prepare","facts":{"first":"REC-41","other":"ALT-93"},"citations":["P1","P2"]}})
                    }
                },
                0 if question == "Search limit" => {
                    assert_eq!(k["last_result_count"],0);
                    assert_eq!(k["opens_remaining"],6);
                    assert_eq!(k["retained"],json!(["P1"]));
                    json!({"kind":"brief","finding":{"decision":"escalate","facts":{"first":"REC-41","other":null},"citations":["P1"]}})
                }
                _ => panic!("search budget changed"),
            };
            return Json(json!({"choices":[{"message":{"content":action.to_string()}}]}));
        }
        if let Some(question @ ("Read next paragraph" | "Invent label")) = ctx["request"]["research_brief"]["question"].as_str() {
            let passages=ctx["knowledge"]["passages"].as_array().unwrap();
            assert_eq!(passages[0]["text"],"Use the receiving reference below.");
            let action=if ctx["knowledge"]["last_result_count"].is_null() {
                assert_eq!(passages.len(),1);
                json!({"kind":"research","request":{"action":"expand",
                    "citation":if question=="Invent label" { "P01" }else{ "P1" }}})
            } else {
                assert_eq!(ctx["knowledge"]["opens_remaining"],4);
                assert_eq!(ctx["knowledge"]["searches_remaining"],3);
                assert_eq!(passages.len(),2);
                assert_eq!(passages[1]["text"],"Receiving reference BOX-17.");
                json!({"kind":"brief","finding":{"decision":"prepare",
                    "facts":{"record":"BOX-17"},"citations":["P2"]}})
            };
            return Json(json!({"choices":[{"message":{"content":action.to_string()}}]}));
        }
        if ctx["request"]["research_brief"]["question"]=="Oversized packet" {
            assert_eq!(ctx["knowledge"]["review_set_available"],false);
            assert!(ctx["knowledge"].get("packet_in_view").is_none());
            assert!(guidance.contains(r#""action":"search""#));
            if let Some(issue) = ctx["knowledge"].get("retry_issue") {
                assert_eq!(issue,"lookup");
                assert!(guidance.contains("last lookup was unavailable"));
                let hold=json!({"kind":"hold"});
                return Json(json!({"choices":[{"message":{"content":hold.to_string()}}]}));
            }
            let action=json!({"kind":"research","request":{"action":"review_set"}});
            return Json(json!({"choices":[{"message":{"content":action.to_string()}}]}));
        }
        if ctx["request"]["research_brief"]["question"]=="Inspect the packet" {
            assert_eq!(ctx["knowledge"]["packet_in_view"],true);
            assert!(!guidance.contains(r#""action":"search""#));
            assert!(!guidance.contains(r#""action":"expand""#));
            assert_eq!(ctx["knowledge"]["last_result_count"],1);
            assert_eq!(ctx["knowledge"]["searches_remaining"],2);
            assert_eq!(ctx["knowledge"]["review_set_available"],false);
            assert_eq!(ctx["knowledge"]["passages"].as_array().unwrap().len(),1);
        }
        let citation=ctx["knowledge"]["passages"][0]["citation"].clone();
        assert_eq!(citation, "P1");
        if let Some(issue) = ctx["knowledge"].get("retry_issue") {
            assert_eq!(issue, "citations");
            assert_eq!(ctx["request"]["research_brief"]["question"],"Invent citation");
            assert!(body["messages"][0]["content"].as_str().unwrap().contains("exact current citation label"));
            assert!(!body.to_string().contains("rejected-private-value"));
            let fixed=json!({"kind":"brief","finding":{"decision":"prepare","facts":{"owner":"Acquisitions"},
                "citations":[citation]}});
            return Json(json!({"choices":[{"message":{"content":fixed.to_string()}}]}));
        }
        let answer=match ctx["request"]["research_brief"]["question"].as_str().unwrap(){
            question @ ("Read receipt" | "Check delivery" | "Check procedure" | "Invent review") => {
                let purpose=&ctx["request"]["research_brief"]["purpose"];
                let guidance=body["messages"][0]["content"].as_str().unwrap();
                if question=="Read receipt" {
                    assert_eq!(*purpose,json!({"kind":"draft"}));
                    assert!(!guidance.contains("\"reconciled\""));
                } else {
                    assert_eq!(*purpose,json!({"kind":"reconcile","outcome_field":"receipt"}));
                    assert!(guidance.contains("outcome_field"));
                }
                assert_eq!(ctx["answer_layout"]["finding"]["facts"],json!({"receipt":"<record_id>"}));
                let code=if question=="Check procedure" { "REC-41" } else { "DEL-80" };
                let mut response=json!({"kind":"brief","finding":{"decision":"reconciled",
                    "facts":{"receipt":code},"citations":[citation],"support":{"receipt":citation}}});
                if question=="Invent review" {
                    response["finding"]["review"]=json!({"purpose":{"kind":"draft"},"proposed_decision":"prepare"});
                }
                response
            },
            question @ ("Derive credit" | "Worker total" | "Worker support") => {
                assert!(ctx["request"]["research_brief"].get("derived").is_none());
                let shape=&ctx["answer_layout"]["finding"];
                assert_eq!(shape["facts"],json!({"units":"<integer>","credit":"<number>"}));
                assert_eq!(shape["support"],json!({"units":"<passage label>","credit":"<passage label>"}));
                let label=ctx["knowledge"]["passages"].as_array().unwrap().iter()
                    .find(|p|p["text"].as_str().unwrap().contains("REC-41")).unwrap()["citation"].clone();
                let mut response=json!({"kind":"brief","finding":{"decision":"prepare",
                    "facts":{"units":4,"credit":-12.5},
                    "citations":[label],"support":{"units":label,"credit":label}}});
                if question=="Worker total" {
                    response["finding"]["facts"]["net"]=json!("-50.00");
                }
                if question=="Worker support" {
                    response["finding"]["support"]["net"]=label;
                }
                response
            },
            question @ ("Signed amount" | "Unrelated amount" | "Extracted year" | "Computed amount" | "Approved reimbursement amount" | "Incomplete applicability review") => {
                let passages=ctx["knowledge"]["passages"].as_array().unwrap();
                let label=|code:&str| passages.iter().find(|p|p["text"].as_str().unwrap().contains(code))
                    .unwrap()["citation"].clone();
                let (a,b)=(label("REC-41"),label("ALT-93"));
                let claim = match question {
                    "Extracted year" => json!(2027),
                    "Computed amount" => json!(-125),
                    "Approved reimbursement amount" => json!(12.5),
                    _ => json!(-12.5),
                };
                let selected = if question == "Unrelated amount" { &b } else { &a };
                json!({"kind":"brief","finding":{"decision":"prepare","facts":{"amount":claim},
                    "citations":[a,b],"support":{"amount":selected}}})
            },
            question @ ("Missing fact" | "Null for known" | "Null for extra") => {
                let (value,support)=match question {
                    "Missing fact"=>(Value::Null,json!({"record":null})),
                    "Null for known"=>(json!("REC-41"),json!({"record":null})),
                    _=>(Value::Null,json!({"other":null}))
                };
                json!({"kind":"brief","finding":{"decision":"escalate","facts":{"record":value},
                    "citations":[citation],"support":support}})
            },
            question @ ("Approved reference" | "Proposed reference" | "Ambiguous reference") => {
                let passage = ctx["knowledge"]["passages"].as_array().unwrap().iter()
                    .find(|p| p["text"].as_str().unwrap().contains("REC-41")).unwrap();
                assert!(passage["text"].as_str().unwrap().contains("PRE-19"));
                let label = &passage["citation"];
                let code = if question == "Proposed reference" { "PRE-19" } else { "REC-41" };
                json!({"kind":"brief","finding":{"decision":"prepare","facts":{"record":code},
                    "citations":[label],"support":{"record":label}}})
            },
            question @ ("Field citation" | "Swapped citation" | "Missing citation" | "Invented citation") => {
                let passages=ctx["knowledge"]["passages"].as_array().unwrap();
                let label=|code:&str| passages.iter().find(|p|p["text"].as_str().unwrap().contains(code))
                    .unwrap()["citation"].clone();
                let (a,b)=(label("REC-41"),label("ALT-93"));
                assert_ne!(a,b);
                let from=match question {
                    "Field citation"=>json!({"record":a}),
                    "Swapped citation"=>json!({"record":b}),
                    "Missing citation"=>json!({}),
                    _=>json!({"record":"P99"})
                };
                json!({"kind":"brief","finding":{"decision":"prepare","facts":{"record":"REC-41"},
                    "citations":[a,b],"support":from}})
            },
            question @ ("Cited ID" | "Uncited ID" | "Date as ID" | "Cited narrative" | "Uncited narrative" | "Invented narrative" | "Free summary") => {
                let spec = &ctx["request"]["research_brief"]["field_specs"]["record"];
                if question == "Free summary" {
                    assert!(spec.is_null());
                } else {
                    assert_eq!(spec["kind"], if question.ends_with("narrative") { "text" } else { "record_id" });
                }
                let passages = ctx["knowledge"]["passages"].as_array().unwrap();
                assert!(passages.iter().any(|p| p["text"].as_str().unwrap().contains("ALT-93")));
                let source=passages.iter().find(|p|p["text"].as_str().unwrap().contains("REC-41")).unwrap();
                let value=match question {
                    "Cited ID"=>"REC-41",
                    "Uncited ID"=>"ALT-93",
                    "Cited narrative"=>"The reference was REC-41.",
                    "Uncited narrative" | "Free summary"=>"REC-41 replaced ALT-93.",
                    "Invented narrative"=>"Use REC-414.",
                    _=>"2027-01-19"
                };
                json!({"kind":"brief","finding":{"decision":"prepare","facts":{"record":value},
                    "citations":[source["citation"]]}})
            },
            "Write instead"=>json!({"kind":"propose","effect":{"capability":"document.read","target":{
                "connection":Uuid::new_v4(),"resource":"unrelated"},"arguments":{}}}),
            question=>json!({"kind":"brief","finding":{"decision":"prepare","facts":{"owner":if question=="Invent citation"{"rejected-private-value"}else{"Acquisitions"}},
                "citations":[if question=="Invent citation"{json!(Uuid::new_v4())}else{citation}]}})
        };
        Json(json!({"choices":[{"message":{"content":answer.to_string()}}]}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (store, admin, seat) =
        crate::workspace::tests::workspace_fixture(pool.clone(), &endpoint, &["document.read"])
            .await;
    let settings = store.research_settings(&admin, seat).await.unwrap();
    let worker = serde_json::from_value(settings["principal_id"].clone()).unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Procedure")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            worker,
            Some(CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let published = store
        .publish_knowledge(
            &admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "loan".into(),
                title: "Loans".into(),
                source_revision: "v1".into(),
                authority: openemployee_store::KnowledgeUse::Procedure,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![openemployee_store::KnowledgeRecord {
                    locator: "owners".into(),
                    text: "Acquisitions is responsible. Record REC-41 issued 2027-01-19. Budget estimate: $12.50. The reimbursement amount is not recorded. Credit: ($12.50). Units: 4.\nProposed: PRE-19\nApproved: REC-41\nOther: PRE-19\nOther: REC-41".into(),
                }],
            },
        )
        .await
        .unwrap();
    let hit = store
        .search_knowledge(
            &admin,
            KnowledgeQuery {
                query: "Loans".into(),
                collection_id: Some(collection),
                limit: None,
            },
        )
        .await
        .unwrap()
        .pop()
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
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    let mut draft = None;
    for (n, question) in ["Write instead", "Invent citation", "Who is responsible?"]
        .iter()
        .enumerate()
    {
        let task = store
            .submit(
                &admin,
                seat,
                "Loans",
                json!({"knowledge_citations":[hit.citation_id],
            "research_brief":{"question":question,"fields":["owner"]}}),
                &format!("brief-{n}"),
            )
            .await
            .unwrap()
            .id;
        assert_eq!(step(&runtime, &store).await, Step::Held { task_id: task });
        let info = store.detail(&admin, task).await.unwrap();
        assert!(info.outcome.is_none() && info.receipts.is_empty() && info.review.is_none());
        assert_eq!(info.task.state, "waiting");
        if n == 2 {
            assert_eq!(info.research_brief.unwrap().facts["owner"], "Acquisitions");
            draft = Some(task);
        } else {
            assert!(info.research_brief.is_none());
            assert_eq!(
                info.wait,
                Some(if n == 1 {
                    TaskWait::FindingRejected {
                        issue: FindingIssue::Citations,
                    }
                } else {
                    TaskWait::InvalidReply
                })
            );
            if n == 1 {
                store
                    .retry_held(&admin, task, info.task.revision)
                    .await
                    .unwrap();
                let reopened = Store::from_pool(pool.clone()).await.unwrap();
                assert_eq!(
                    step(&runtime, &reopened).await,
                    Step::Held { task_id: task }
                );
                let retry = reopened.detail(&admin, task).await.unwrap();
                assert_eq!(retry.research_brief.unwrap().facts["owner"], "Acquisitions");
                assert!(retry.receipts.is_empty() && retry.outcome.is_none());
                let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls c JOIN model_reservations r ON r.id=c.reservation_id WHERE r.task_id=$1")
                    .bind(task).fetch_one(&pool).await.unwrap();
                assert_eq!(calls, 2);
            }
        }
    }
    let manual = store
        .submit(
            &admin,
            seat,
            "Unmatched",
            json!({"research_brief":{"question":"Request records", "fields":["owner"]}}),
            "manual-packet",
        )
        .await
        .unwrap()
        .id;
    assert_eq!(
        step(&runtime, &store).await,
        Step::Yielded { task_id: manual }
    );
    assert_eq!(step(&runtime, &store).await, Step::Held { task_id: manual });
    assert_eq!(
        store
            .detail(&admin, manual)
            .await
            .unwrap()
            .research_brief
            .unwrap()
            .citations,
        [hit.citation_id]
    );
    let windows: Vec<(Value, bool)> = sqlx::query_as(
        "SELECT e.passages, b.reservation_id IS NOT NULL
          FROM research_call_evidence e JOIN model_calls c USING(reservation_id)
          LEFT JOIN research_briefs b USING(reservation_id)
          WHERE e.task_id=$1 ORDER BY e.generation",
    )
    .bind(manual)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0], (json!([]), false));
    assert!(windows[1].1);
    assert_eq!(windows[1].0[0]["citation_id"], json!(hit.citation_id));
    assert!(matches!(
        store.submit(&admin, seat, "Attached", json!({
            "knowledge_citations":[hit.citation_id],
            "research_brief":{"question":"Inspect the packet","fields":["owner"],"review_packet":true}
        }), "conflicting-packet").await, Err(Error::Invalid(_))
    ));
    let packet = store
        .submit(
            &admin,
            seat,
            "Unmatched",
            json!({
                "research_brief":{"question":"Inspect the packet","fields":["owner"],"review_packet":true}
            }),
            "packet",
        )
        .await
        .unwrap()
        .id;
    assert_eq!(step(&runtime, &store).await, Step::Held { task_id: packet });
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let usage: (i32, i64) = sqlx::query_as(
        "SELECT searches,(SELECT count(*) FROM model_calls c
          JOIN model_reservations r ON c.reservation_id=r.id WHERE r.task_id=$1)
         FROM task_research WHERE task_id=$1",
    )
    .bind(packet)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(usage, (1, 1));
    let finding = store
        .detail(&admin, packet)
        .await
        .unwrap()
        .research_brief
        .unwrap();
    assert_eq!(finding.citations, [hit.citation_id]);
    for n in 0..8 {
        store
            .publish_knowledge(
                &admin,
                collection,
                0,
                KnowledgeDocument {
                    external_id: format!("extra-{n}"),
                    title: format!("Other request {n}"),
                    source_revision: "1".into(),
                    authority: openemployee_store::KnowledgeUse::Reference,
                    url: None,
                    effective_from: None,
                    effective_until: None,
                    records: vec![openemployee_store::KnowledgeRecord {
                        locator: "Event".into(),
                        text: format!("Independent record ALT-{}.", 93 + n),
                    }],
                },
            )
            .await
            .unwrap();
        if n == 0 {
            store.set_source_rules(&admin, seat, UpdateSources {
                expected_revision: 0,
                rules: serde_json::from_value(json!([{
                    "id":"omit", "source":"knowledge.search", "mode":"block", "literal":"ALT-93"
                },{
                    "id":"obscure", "source":"knowledge.search", "mode":"redact", "literal":"Independent"
                }])).unwrap(),
            }).await.unwrap();
        }
        if n <= 1 {
            // The first supplement is blocked. Only the second can spend
            // a search, and the blocked ID must never be needed for retry.
            let task = store.submit(&admin, seat, "Loans",
                json!({"research_brief":{"question":"Review available records","fields":["owner"],"review_packet":true}}),
                &format!("filtered-packet-{n}"),
            ).await.unwrap();
            let lease = store.claim_live().await.unwrap().unwrap();
            assert_eq!(lease.task_id(), task.id);
            let plan = store.plan_live(&lease).await.unwrap();
            let knowledge = plan.knowledge.unwrap();
            let passages = knowledge["passages"].as_array().unwrap();
            let entries: Value = sqlx::query_scalar(
                "SELECT passages FROM research_call_evidence WHERE reservation_id=$1",
            )
            .bind(plan.reservation)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(entries.as_array().unwrap().len(), passages.len());
            assert!(!entries.to_string().contains("ALT-"));
            assert!(!entries.to_string().contains("Independent"));
            assert_eq!(entries[0]["text_filtered"], false);
            assert_eq!(passages.len(), n + 1);
            assert!(!knowledge.to_string().contains("ALT-93"));
            assert!(knowledge.get("packet_in_view").is_none());
            assert_eq!(knowledge["review_set_available"], false);
            let chosen: Option<Vec<Uuid>> =
                sqlx::query_scalar("SELECT chosen FROM task_research WHERE task_id=$1")
                    .bind(task.id)
                    .fetch_optional(&pool)
                    .await
                    .unwrap();
            if n == 0 {
                assert_eq!(knowledge["searches_remaining"], 3);
                assert!(knowledge["last_result_count"].is_null());
                assert!(chosen.is_none());
            } else {
                assert_eq!(knowledge["searches_remaining"], 2);
                assert_eq!(knowledge["last_result_count"], 2);
                assert!(passages[1]["text"].as_str().unwrap().contains("ALT-94"));
                let visible = passages[1]["text"].as_str().unwrap();
                assert_eq!(visible, "[redacted] record ALT-94.");
                assert_eq!(entries[1]["text_filtered"], true);
                assert_eq!(entries[1]["text_bytes"], visible.len());
                assert_eq!(
                    entries[1]["text_sha256"],
                    openemployee_domain::sha256(visible.as_bytes())
                );
                assert_eq!(
                    json!(chosen.unwrap()),
                    json!([hit.citation_id, passages[1]["citation"]])
                );
                let resumed = Store::from_pool(pool.clone()).await.unwrap();
                assert_eq!(
                    resumed.plan_live(&lease).await.unwrap().knowledge.unwrap(),
                    knowledge
                );
            }
            store.hold(&lease, "review_requested").await.unwrap();
        }
        if n == 1 {
            store
                .set_source_rules(
                    &admin,
                    seat,
                    UpdateSources {
                        expected_revision: 1,
                        rules: vec![],
                    },
                )
                .await
                .unwrap();
        }
        if n == 6 {
            // A title match plus seven unrelated records fits exactly. A
            // replan must reauthorize the packet without charging it twice.
            let task = store
                .submit(
                    &admin,
                    seat,
                    "Loans",
                    json!({"research_brief":{"question":"Which file changed?","fields":["id"],"review_packet":true}}),
                    "recheck-packet",
                )
                .await
                .unwrap();
            let lease = store.claim_live().await.unwrap().unwrap();
            assert_eq!(lease.task_id(), task.id);
            let first = store.plan_live(&lease).await.unwrap().knowledge.unwrap();
            assert_eq!(first["packet_in_view"], true);
            assert_eq!(first["passages"].as_array().unwrap().len(), 8);
            assert_eq!(
                first["passages"][0]["citation"],
                hit.citation_id.to_string()
            );
            assert_eq!(first["searches_remaining"], 2);
            let resumed = Store::from_pool(pool.clone()).await.unwrap();
            let again = resumed.plan_live(&lease).await.unwrap();
            assert_eq!(again.knowledge.as_ref(), Some(&first));
            let reads: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM history WHERE task_id=$1 AND event='knowledge.investigated'",
            )
            .bind(task.id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(reads, 1);
            // A refinement that only finds a subset keeps three other
            // prior records, without counting them as fresh matches.
            let call = resumed
                .start_model_call(again.model.id, CallOrigin::Task(again.reservation))
                .await
                .unwrap();
            resumed
                .finish_model_call(call, CallStatus::Success, None, None)
                .await
                .unwrap();
            resumed
                .investigate(
                    &lease,
                    Investigation::Search {
                        query: "extra-0".into(),
                        collection: None,
                        keep: vec![],
                    },
                )
                .await
                .unwrap();
            let lease = store.claim_live().await.unwrap().unwrap();
            let plan = store.plan_live(&lease).await.unwrap();
            let (window, labels) = plan.brief_context().unwrap();
            assert!(window.get("packet_in_view").is_none());
            assert_eq!(window["last_result_count"], 1);
            assert_eq!(window["searches_remaining"], 1);
            assert_eq!(window["retained"], json!(["P1", "P2", "P3"]));
            assert_eq!(labels.len(), 4);
            assert_eq!(labels["P1"], hit.citation_id);
            assert!(
                window["passages"][3]["text"]
                    .as_str()
                    .unwrap()
                    .contains("ALT-93")
            );
            store.hold(&lease, "review_requested").await.unwrap();
        }
    }
    let refocused = check_discarded_source(&store, &admin, seat, hit.citation_id).await;
    for question in ["Derive credit", "Worker total", "Worker support"] {
        let id = store.submit(&admin, seat, "ALT-93", json!({
            "knowledge_citations":[hit.citation_id],
            "research_brief":{"question":question,"fields":["units","credit"],
                "field_specs":{"units":{"kind":"integer","support":"source_number"},
                    "credit":{"kind":"number","support":"source_number"}},
                "derived":{"net":{"operator":"multiply","left":"units","right":"credit","places":2}}}
        }), &question.replace(' ', "-")).await.unwrap().id;
        assert_eq!(step(&runtime, &store).await, Step::Held { task_id: id });
        let detail = store.detail(&admin, id).await.unwrap();
        assert!(detail.receipts.is_empty() && detail.outcome.is_none());
        if question == "Derive credit" {
            let finding = detail.research_brief.unwrap();
            assert_eq!(finding.facts["net"], "-50.00");
            assert_eq!(finding.citations, vec![hit.citation_id]);
            assert_eq!(
                serde_json::to_value(&finding.support["net"]).unwrap(),
                json!({"kind":"derived","operator":"multiply","left":"units","right":"credit","places":2})
            );
        } else {
            assert!(detail.research_brief.is_none(), "{question}");
            let issue = if question == "Worker total" {
                FindingIssue::Fields
            } else {
                FindingIssue::Support
            };
            assert_eq!(detail.wait, Some(TaskWait::FindingRejected { issue }));
        }
    }
    for question in [
        "Signed amount",
        "Unrelated amount",
        "Extracted year",
        "Computed amount",
        "Approved reimbursement amount",
        "Incomplete applicability review",
    ] {
        let id = store
            .submit(
                &admin,
                seat,
                "ALT-93",
                json!({
                    "knowledge_citations":[hit.citation_id],
                    "research_brief":{"question":question,"fields":["amount"],
                        "field_specs":{"amount":{"kind":"number","support":"source_number"}}}
                }),
                &question.replace(' ', "-"),
            )
            .await
            .unwrap()
            .id;
        assert_eq!(step(&runtime, &store).await, Step::Held { task_id: id });
        let detail = store.detail(&admin, id).await.unwrap();
        assert!(detail.receipts.is_empty());
        let result = detail
            .research_brief
            .unwrap_or_else(|| panic!("{question}"));
        if question == "Signed amount" {
            assert!(detail.research_gaps.is_empty());
            assert_eq!(result.decision, FindingDecision::Prepare);
            assert_eq!(result.facts["amount"], -12.5);
            assert_eq!(
                result.support["amount"],
                openemployee_store::FieldSupport::SourceNumber {
                    citation: hit.citation_id,
                    raw: "($12.50)".into(),
                    offset: hit.excerpt.find("($12.50)").unwrap()
                }
            );
            assert_eq!(
                result.support_review.as_ref().unwrap().verdicts["amount"],
                openemployee_store::ApplicabilityVerdict::Supported
            );
        } else {
            assert_eq!(result.decision, FindingDecision::Escalate, "{question}");
            assert!(result.facts["amount"].is_null(), "{question}");
            assert!(!result.support.contains_key("amount"), "{question}");
            let reason = if question == "Approved reimbursement amount" {
                "support_insufficient"
            } else {
                "value_unresolved"
            };
            assert_eq!(
                serde_json::to_value(&detail.research_gaps).unwrap(),
                json!([{"stage":"evidence","field":"amount","reason":reason}]),
                "{question}"
            );
            if question == "Approved reimbursement amount" {
                assert_eq!(
                    result.support_review.as_ref().unwrap().verdicts["amount"],
                    openemployee_store::ApplicabilityVerdict::Insufficient
                );
                assert_eq!(
                    result.support_review.as_ref().unwrap().request_sha256.len(),
                    64
                );
            } else {
                assert!(result.support_review.is_none());
            }
        }
    }
    Box::pin(reject_replayed_support_review(
        &store,
        &admin,
        seat,
        hit.citation_id,
        &hit.excerpt,
    ))
    .await;
    for question in [
        "Field citation",
        "Swapped citation",
        "Missing citation",
        "Invented citation",
        "Missing fact",
        "Null for known",
        "Null for extra",
    ] {
        let id = store
            .submit(
                &admin,
                seat,
                "ALT-93",
                json!({
                    "knowledge_citations":[hit.citation_id],
                    "research_brief":{"question":question,"fields":["record"],
                        "field_specs":{"record":{"kind":"record_id","support":"verbatim"}}}
                }),
                &question.replace(' ', "-"),
            )
            .await
            .unwrap()
            .id;
        assert_eq!(step(&runtime, &store).await, Step::Held { task_id: id });
        let detail = store.detail(&admin, id).await.unwrap();
        if question == "Missing fact" {
            assert_eq!(detail.instructions.as_deref(), Some("Missing fact"));
            let result = detail.research_brief.unwrap();
            assert_eq!(result.decision, FindingDecision::Escalate);
            assert!(result.facts["record"].is_null());
            assert!(result.support.is_empty());
        } else if question == "Field citation" {
            let result = detail.research_brief.unwrap();
            assert_eq!(
                result.support["record"],
                openemployee_store::FieldSupport::Verbatim {
                    citation: hit.citation_id
                }
            );
        } else {
            assert!(detail.research_brief.is_none(), "{question}");
            assert_eq!(
                detail.wait,
                Some(TaskWait::FindingRejected {
                    issue: FindingIssue::Support,
                }),
                "{question}"
            );
        }
    }
    Box::pin(check_reference_labels(
        &store,
        &admin,
        seat,
        hit.citation_id,
        &runtime,
    ))
    .await;
    for (n, question) in [
        "Cited ID",
        "Uncited ID",
        "Date as ID",
        "Cited narrative",
        "Uncited narrative",
        "Invented narrative",
        "Free summary",
    ]
    .iter()
    .enumerate()
    {
        let fields = if *question == "Free summary" {
            json!({})
        } else if question.ends_with("narrative") {
            json!({"record":{"kind":"text","description":"Summarize the record."}})
        } else {
            json!({"record":{"kind":"record_id","description":"Exact business identifier."}})
        };
        let task = store
            .submit(
                &admin,
                seat,
                "ALT-93",
                json!({
                    "knowledge_citations":[hit.citation_id],
                    "research_brief":{"question":question,"fields":["record"],
                        "field_specs":fields}
                }),
                &format!("lookup-{n}"),
            )
            .await
            .unwrap()
            .id;
        assert_eq!(step(&runtime, &store).await, Step::Held { task_id: task });
        let info = store.detail(&admin, task).await.unwrap();
        if *question == "Cited narrative" {
            assert_eq!(
                info.research_brief.unwrap().facts["record"],
                "The reference was REC-41."
            );
        } else if *question == "Cited ID" {
            assert_eq!(info.research_brief.unwrap().facts["record"], "REC-41");
        } else {
            assert!(info.research_brief.is_none(), "{question}");
            assert_eq!(
                info.wait,
                Some(TaskWait::FindingRejected {
                    issue: FindingIssue::Value
                })
            );
        }
    }
    check_brief_purpose(&store, &runtime, &admin, seat, collection, hit.citation_id).await;
    store
        .publish_knowledge(
            &admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "Delivery".into(),
                title: "Receiving guide".into(),
                source_revision: "1".into(),
                authority: openemployee_store::KnowledgeUse::Procedure,
                url: None,
                effective_from: None,
                effective_until: None,
                records: [
                    ("Front", "Use the receiving reference below."),
                    ("Front", "Receiving reference BOX-17."),
                    ("Back", "Private appendix."),
                ]
                .into_iter()
                .map(|(locator, text)| openemployee_store::KnowledgeRecord {
                    locator: locator.into(),
                    text: text.into(),
                })
                .collect(),
            },
        )
        .await
        .unwrap();
    let first = store
        .search_knowledge(
            &admin,
            KnowledgeQuery {
                query: "below".into(),
                collection_id: Some(collection),
                limit: Some(1),
            },
        )
        .await
        .unwrap()
        .remove(0);
    for (question, key) in [
        ("Invent label", "bad-expand"),
        ("Read next paragraph", "expand"),
    ] {
        let id = store
            .submit(
                &admin,
                seat,
                "Unmatched",
                json!({
                    "knowledge_citations":[first.citation_id],
                    "research_brief":{"question":question,"fields":["record"],
                        "field_specs":{"record":{"kind":"record_id"}}}
                }),
                key,
            )
            .await
            .unwrap()
            .id;
        if key == "expand" {
            assert_eq!(step(&runtime, &store).await, Step::Yielded { task_id: id });
        }
        let resumed = Store::from_pool(pool.clone()).await.unwrap();
        assert_eq!(step(&runtime, &resumed).await, Step::Held { task_id: id });
        let result = resumed.detail(&admin, id).await.unwrap().research_brief;
        if key == "expand" {
            assert_eq!(result.unwrap().facts["record"], "BOX-17");
        } else {
            assert!(result.is_none());
        }
    }
    let too_large = store
        .submit(
            &admin,
            seat,
            "Unmatched",
            json!({
                "research_brief":{"question":"Oversized packet","fields":["owner"],"review_packet":true}
            }),
            "too-large",
        )
        .await
        .unwrap()
        .id;
    assert_eq!(
        step(&runtime, &store).await,
        Step::Held { task_id: too_large }
    );
    let stopped = store.detail(&admin, too_large).await.unwrap();
    assert_eq!(
        stopped.wait,
        Some(TaskWait::FindingRejected {
            issue: FindingIssue::Lookup
        })
    );
    store
        .retry_held(&admin, too_large, stopped.task.revision)
        .await
        .unwrap();
    assert_eq!(
        step(&runtime, &store).await,
        Step::Held { task_id: too_large }
    );
    let retried = store.detail(&admin, too_large).await.unwrap();
    assert_eq!(retried.wait, Some(TaskWait::ReviewRequested));
    assert!(retried.research_brief.is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM task_knowledge_dependencies WHERE task_id=$1"
        )
        .bind(too_large)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM proposals")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    for question in [
        "Compare records",
        "Try empty",
        "Empty refinement",
        "Search limit",
        "Bad keep",
        "Repeated keep",
        "Withdraw before resume",
    ] {
        let id = store
            .submit(
                &admin,
                seat,
                "Unmatched",
                json!({
                    "research_brief":{"question":question,"fields":["first","other"],
                        "field_specs":{"first":{"kind":"record_id"},"other":{"kind":"record_id"}}}
                }),
                &question.replace(' ', "-"),
            )
            .await
            .unwrap()
            .id;
        assert_eq!(step(&runtime, &store).await, Step::Yielded { task_id: id });
        let resumed = Store::from_pool(pool.clone()).await.unwrap();
        let second = step(&runtime, &resumed).await;
        if matches!(question, "Bad keep" | "Repeated keep") {
            assert_eq!(second, Step::Held { task_id: id });
            assert_eq!(
                resumed.detail(&admin, id).await.unwrap().wait,
                Some(TaskWait::FindingRejected {
                    issue: FindingIssue::Lookup
                })
            );
            let searches: i32 =
                sqlx::query_scalar("SELECT searches FROM task_research WHERE task_id=$1")
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(searches, 1);
            continue;
        }
        assert_eq!(second, Step::Yielded { task_id: id });
        if question == "Search limit" {
            assert_eq!(
                step(&runtime, &resumed).await,
                Step::Yielded { task_id: id }
            );
        }
        if question == "Withdraw before resume" {
            store
                .remove_knowledge(&admin, collection, published.object_id, 1)
                .await
                .unwrap();
        }
        let resumed = Store::from_pool(pool.clone()).await.unwrap();
        assert_eq!(step(&runtime, &resumed).await, Step::Held { task_id: id });
        let detail = resumed.detail(&admin, id).await.unwrap();
        assert_eq!(
            detail.research_limit,
            (question == "Search limit").then_some("searches")
        );
        let result = detail.research_brief;
        if question == "Withdraw before resume" {
            assert!(result.is_none());
            break;
        }
        let result = result.unwrap();
        assert_eq!(result.citations[0], hit.citation_id);
        assert_eq!(result.facts["first"], "REC-41");
        let empty = matches!(question, "Try empty" | "Empty refinement" | "Search limit");
        assert_eq!(result.citations.len(), if empty { 1 } else { 2 });
        assert_eq!(
            result.facts["other"],
            if empty { Value::Null } else { json!("ALT-93") }
        );
    }
    assert!(
        store
            .detail(&admin, draft.unwrap())
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
    // Withdrawal of the uncited earlier record still withholds the draft.
    assert!(
        store
            .detail(&admin, refocused)
            .await
            .unwrap()
            .instructions
            .is_none()
    );
    assert!(
        store
            .detail(&admin, refocused)
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
    assert!(matches!(
        store
            .submit(
                &admin,
                seat,
                "Old record",
                json!({"knowledge_citations":[hit.citation_id]}),
                "stale-ref"
            )
            .await,
        Err(Error::Denied)
    ));
    server.abort();
}

async fn check_reference_labels(
    store: &Store,
    admin: &Human,
    seat: Uuid,
    citation: Uuid,
    runtime: &Runtime,
) {
    for (question, label, accepted) in [
        ("Approved reference", "Approved", true),
        ("Proposed reference", "Approved", false),
        ("Ambiguous reference", "Other", false),
    ] {
        let id = store.submit(admin, seat, "Reference", json!({
            "knowledge_citations":[citation],
            "research_brief":{"question":question,"fields":["record"],
                "field_specs":{"record":{"kind":"record_id","support":"verbatim","source_label":label}}}
        }), &question.replace(' ', "-")).await.unwrap().id;
        assert_eq!(
            runtime.step(store, None).await.unwrap(),
            Step::Held { task_id: id }
        );
        let detail = store.detail(admin, id).await.unwrap();
        if accepted {
            assert_eq!(detail.research_brief.unwrap().facts["record"], "REC-41");
            assert_eq!(json!(detail.research_labels), json!({"record":label}));
        } else {
            assert!(detail.research_brief.is_none());
            assert!(detail.research_labels.is_empty());
            assert_eq!(
                detail.wait,
                Some(TaskWait::FindingRejected {
                    issue: FindingIssue::Support
                })
            );
        }
    }
}

async fn reject_replayed_support_review(
    store: &Store,
    admin: &Human,
    seat: Uuid,
    citation: Uuid,
    excerpt: &str,
) {
    let _task = store
        .submit(
            admin,
            seat,
            "Loans",
            json!({"knowledge_citations":[citation],
                "research_brief":{"question":"What is the credit?","fields":["amount"],
                    "field_specs":{"amount":{"kind":"number","support":"source_number"}}}}),
            "wrong-support-review-digest",
        )
        .await
        .unwrap()
        .id;
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store.plan_live(&lease).await.unwrap();
    let primary = store
        .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
        .await
        .unwrap();
    store
        .finish_model_call(primary, CallStatus::Success, None, None)
        .await
        .unwrap();
    let request = plan
        .quantity_request(
            &[("amount".into(), json!(-12.5))].into(),
            &["P1".into()],
            &[("amount".into(), Some("P1".into()))].into(),
        )
        .unwrap()
        .0
        .unwrap();
    let review_reservation = store
        .reserve_support_review_call(&lease, &request)
        .await
        .unwrap()
        .reservation_id;
    let review_call = store
        .start_model_call(plan.model.id, CallOrigin::Task(review_reservation))
        .await
        .unwrap();
    store
        .finish_model_call(review_call, CallStatus::Success, None, None)
        .await
        .unwrap();
    store
        .finish_support_review_call(
            &lease,
            &request,
            review_reservation,
            &[openemployee_store::ApplicabilityVerdict::Supported],
        )
        .await
        .unwrap();
    let tampered = Finding {
        decision: FindingDecision::Prepare,
        review: None,
        support_review: Some(openemployee_store::SupportReview {
            reservation_id: review_reservation,
            request_sha256: "b".repeat(64),
            verdicts: [(
                "amount".into(),
                openemployee_store::ApplicabilityVerdict::Supported,
            )]
            .into(),
        }),
        facts: [("amount".into(), json!(-12.5))].into(),
        citations: vec![citation],
        support: [(
            "amount".into(),
            openemployee_store::FieldSupport::SourceNumber {
                citation,
                raw: "($12.50)".into(),
                offset: excerpt.find("($12.50)").unwrap(),
            },
        )]
        .into(),
    };
    assert!(matches!(
        store.submit_finding(&lease, tampered, &plan).await,
        Err(Error::Finding(FindingIssue::Support))
    ));
    store.hold(&lease, "support_review_test").await.unwrap();
}

async fn check_brief_purpose(
    store: &Store,
    runtime: &Runtime,
    admin: &Human,
    seat: Uuid,
    collection: Uuid,
    procedure: Uuid,
) {
    use FindingDecision::*;
    let publication = store
        .publish_knowledge(
            admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "receipt".into(),
                title: "Dispatch log".into(),
                source_revision: "1".into(),
                authority: openemployee_store::KnowledgeUse::Record,
                url: None,
                effective_from: None,
                effective_until: None,
                records: vec![openemployee_store::KnowledgeRecord {
                    locator: "Dispatch".into(),
                    text: "Delivery signed: DEL-80.".into(),
                }],
            },
        )
        .await
        .unwrap();
    let record = store
        .search_knowledge(
            admin,
            KnowledgeQuery {
                query: "DEL-80".into(),
                collection_id: Some(collection),
                limit: Some(1),
            },
        )
        .await
        .unwrap()
        .remove(0)
        .citation_id;
    let mut accepted = Vec::new();
    for (question, citation, expected) in [
        ("Read receipt", record, Some(Prepare)),
        ("Check delivery", record, Some(Reconciled)),
        ("Check procedure", procedure, Some(Escalate)),
        ("Invent review", record, None),
    ] {
        let purpose = if question == "Read receipt" {
            json!({"kind":"draft"})
        } else {
            json!({"kind":"reconcile","outcome_field":"receipt"})
        };
        let id = store
            .submit(
                admin,
                seat,
                "Unmatched",
                json!({
                    "knowledge_citations":[citation],
                    "research_brief":{"question":question,"purpose":purpose,"fields":["receipt"],
                        "field_specs":{"receipt":{"kind":"record_id","support":"verbatim"}}}
                }),
                &question.replace(' ', "-"),
            )
            .await
            .unwrap()
            .id;
        assert_eq!(
            runtime.step(store, None).await.unwrap(),
            Step::Held { task_id: id }
        );
        let detail = store.detail(admin, id).await.unwrap();
        assert!(
            detail.receipts.is_empty()
                && detail.outcome.is_none()
                && detail.shared_result.is_none()
        );
        assert_eq!(detail.task.state, "waiting");
        assert_eq!(
            detail.research_brief.as_ref().map(|r| r.decision),
            expected,
            "{question}"
        );
        if question == "Check procedure" {
            assert_eq!(
                serde_json::to_value(&detail.research_gaps).unwrap(),
                json!([{"stage":"disposition","reason":"record_required","field":"receipt"}])
            );
        } else {
            assert!(detail.research_gaps.is_empty(), "{question}");
        }
        if let Some(finding) = detail.research_brief {
            let review = finding.review.unwrap();
            assert_eq!(review.proposed_decision, Reconciled);
            assert_eq!(serde_json::to_value(review.purpose).unwrap(), purpose);
            if citation == record {
                accepted.push(id);
            }
        }
    }
    store
        .remove_knowledge(admin, collection, publication.object_id, 1)
        .await
        .unwrap();
    for id in accepted {
        assert!(
            store
                .detail(admin, id)
                .await
                .unwrap()
                .research_brief
                .is_none()
        );
    }
}
