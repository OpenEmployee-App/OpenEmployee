use super::*;
use crate::execute::Runtime;
use openemployee_store::{
    CallOrigin, Error, Human, KnowledgeRecord, KnowledgeUse, ResearchPolicy, ResearchSettings,
    Step, UpdateSources,
    calculation::{Proof, Review},
};

struct Fixture {
    store: Store,
    owner: Human,
    seat: Uuid,
    worker: Uuid,
    model: Uuid,
    collection: Uuid,
    hits: Vec<KnowledgeHit>,
}

impl Fixture {
    async fn new(pool: sqlx::PgPool, endpoint: &str) -> Self {
        let (store, owner, seat) =
            crate::workspace::tests::workspace_fixture(pool, endpoint, &["document.read"]).await;
        let settings = store.research_settings(&owner, seat).await.unwrap();
        let worker = serde_json::from_value(settings["principal_id"].clone()).unwrap();
        let model = sqlx::query_scalar("SELECT primary_model FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(store.postgres())
            .await
            .unwrap();
        let collection = store
            .create_collection(&owner, Uuid::new_v4(), "Reviewed accounts")
            .await
            .unwrap();
        store
            .set_collection_grant(
                &owner,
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
        store
            .configure_research(
                &owner,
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
        let mut hits = vec![];
        for (key, text) in [
            ("net", "128.45 before fees."),
            ("fee", "0.35 processing fee."),
            ("rules", "Figures are in euros."),
        ] {
            store
                .publish_knowledge(
                    &owner,
                    collection,
                    0,
                    KnowledgeDocument {
                        external_id: key.into(),
                        title: key.into(),
                        source_revision: "v1".into(),
                        authority: KnowledgeUse::Reference,
                        url: None,
                        effective_from: None,
                        effective_until: None,
                        records: vec![KnowledgeRecord {
                            locator: "Total".into(),
                            text: text.into(),
                        }],
                    },
                )
                .await
                .unwrap();
            hits.push(
                store
                    .search_knowledge(
                        &owner,
                        KnowledgeQuery {
                            query: key.into(),
                            collection_id: Some(collection),
                            limit: None,
                        },
                    )
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|h| h.external_id == key)
                    .unwrap(),
            );
        }
        Self {
            store,
            owner,
            seat,
            worker,
            model,
            collection,
            hits,
        }
    }

    async fn review(&self) -> Review {
        let manifest = self
            .store
            .record_evidence(&self.owner, self.model, &self.hits)
            .await
            .unwrap();
        let spec = serde_json::from_value(json!({
            "inputs":[{"citation_id":self.hits[0].citation_id,"offset":0},
                      {"citation_id":self.hits[1].citation_id,"offset":0}],
            "manifests":[manifest],
            "formula":{"places":2,"steps":[{"operator":"subtract","arguments":[{"input":0},{"input":1}]}]}
        })).unwrap();
        self.store
            .preview_calculation(&self.owner, Uuid::new_v4(), spec)
            .await
            .unwrap()
    }

    async fn approve(&self, draft: Review) -> Proof {
        self.store
            .approve_calculation(&self.owner, draft.id, &draft.digest)
            .await
            .unwrap()
    }

    fn input(&self, id: Uuid, digest: &str) -> Value {
        json!({"research_brief":{"question":"What remains?","fields":["net"]},
            "reviewed_calculation":{"id":id,"digest":digest,"seat_id":self.seat}})
    }

    async fn submit(&self, input: Value, key: &str) -> Result<openemployee_store::TaskView, Error> {
        self.store
            .submit(&self.owner, self.seat, "Review figures", input, key)
            .await
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calculation_handoff_is_private_labeled_and_read_only(pool: sqlx::PgPool) {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(2);
    let app=Router::new().route("/model",post(move |Json(body):Json<Value>| {
        let tx=tx.clone();
        async move {
            let text=body["messages"][1]["content"].as_str().unwrap();
            tx.send(text.into()).await.unwrap();
            let ctx:Value=serde_json::from_str(text).unwrap();
            let citations=if ctx["request"]["research_brief"]["question"]=="Omit context" {
                json!(["P1","P2"])
            } else {json!(["P1","P2","P3"])};
            let req=&ctx["request"]["research_brief"];
            let mut answer=json!({"kind":"brief","finding":{"decision":"prepare","facts":{"net":"128.10"},"citations":citations}});
            if req["field_specs"]["net"]["support"]=="calculation" {
                answer["finding"]["support"]=json!({"net":"calculation"});
                answer["finding"]["facts"]["net"] = match req["question"].as_str().unwrap() {
                    "Percentage" => json!("36600.00%"),
                    "Bare percentage" => json!("36600.00"),
                    "Wrong result" => json!("128.11"),
                    "Numeric result" => json!(128.1),
                    "Wrong number" => json!(128.11),
                    "Fractional count" => json!(128.1),
                    _ => json!("128.10"),
                };
            }
            Json(json!({"choices":[{"message":{"content":answer.to_string()}}]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/model", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let f = Fixture::new(pool.clone(), &endpoint).await;
    let draft = f.review().await;
    assert!(
        f.submit(f.input(draft.id, &draft.digest), "unconfirmed")
            .await
            .is_err()
    );
    let proof = f.approve(draft).await;
    let input = f.input(proof.review.id, &proof.digest);
    let mut wrong_seat = input.clone();
    wrong_seat["reviewed_calculation"]["seat_id"] = json!(Uuid::new_v4());
    let mut forged = input.clone();
    forged["reviewed_calculation"]["total"] = json!("1000000000");
    let mut mixed = input.clone();
    mixed["knowledge_citations"] = json!([f.hits[0].citation_id]);
    for invalid in [
        wrong_seat,
        forged,
        mixed,
        f.input(proof.review.id, &proof.review.digest),
        json!({"reviewed_calculation":input["reviewed_calculation"]}),
    ] {
        assert!(f.submit(invalid, "invalid").await.is_err());
    }
    let task = f.submit(input.clone(), "valid").await.unwrap();
    assert_eq!(task.id, f.submit(input.clone(), "valid").await.unwrap().id);
    assert!(matches!(
        f.store
            .transfer(&f.owner, task.id, f.seat, task.revision)
            .await,
        Err(Error::Conflict(_))
    ));
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(
        runtime.step(&restarted, None).await.unwrap(),
        Step::Held { task_id: task.id }
    );
    let detail = restarted.detail(&f.owner, task.id).await.unwrap();
    assert!(detail.receipts.is_empty() && detail.outcome.is_none() && detail.review.is_none());
    let finding = detail.research_brief.unwrap();
    assert_eq!(finding.facts["net"], "128.10");
    assert_eq!(finding.citations.len(), 3);
    let text = rx.try_recv().unwrap();
    for id in [
        proof.review.id,
        f.seat,
        f.owner.id(),
        f.worker,
        f.collection,
        proof.review.specification.manifests[0],
    ] {
        assert!(!text.contains(&id.to_string()));
    }
    assert!(!text.contains(&proof.digest));
    let ctx: Value = serde_json::from_str(&text).unwrap();
    assert!(ctx["request"].get("reviewed_calculation").is_none());
    let calc = &ctx["knowledge"]["reviewed_calculation"];
    assert_eq!(calc["dependencies"], json!(["P1", "P2", "P3"]));
    assert_eq!(calc["steps"][0]["display"], "128.10");
    assert_eq!(calc["formula"]["steps"][0]["operator"], "subtract");
    for (i, source) in f.hits.iter().enumerate() {
        assert!(!text.contains(&source.citation_id.to_string()));
        assert!(finding.citations.contains(&source.citation_id));
        let passage = ctx["knowledge"]["passages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["text"] == source.excerpt)
            .unwrap();
        if i < 2 {
            assert_eq!(calc["inputs"][i]["citation"], passage["citation"]);
        }
    }
    for (question, kind, accepted) in [
        ("Copied result", "text", true),
        ("Wrong result", "text", false),
        ("Numeric result", "number", true),
        ("Wrong number", "number", false),
        ("Fractional count", "integer", false),
    ] {
        let mut with_support = input.clone();
        with_support["research_brief"]["field_specs"] =
            json!({"net":{"kind":kind,"support":"calculation"}});
        with_support["research_brief"]["question"] = json!(question);
        let reviewed = f
            .submit(with_support, &question.replace(' ', "-"))
            .await
            .unwrap();
        assert_eq!(
            runtime.step(&f.store, None).await.unwrap(),
            Step::Held {
                task_id: reviewed.id
            }
        );
        assert!(rx.try_recv().is_ok());
        let result = f
            .store
            .detail(&f.owner, reviewed.id)
            .await
            .unwrap()
            .research_brief;
        if accepted {
            assert_eq!(
                result.unwrap().support["net"],
                openemployee_store::FieldSupport::Calculation
            );
        } else {
            assert!(
                result.is_none(),
                "all citations cannot compensate for an incorrect result"
            );
        }
    }
    let mut missing = input.clone();
    missing["research_brief"]["question"] = json!("Omit context");
    let bad = f.submit(missing, "incomplete").await.unwrap();
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::Held { task_id: bad.id }
    );
    assert!(rx.try_recv().is_ok());
    assert!(
        f.store
            .detail(&f.owner, bad.id)
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
    let mut relative = proof.review.specification.clone();
    relative.formula.steps[0].operator =
        openemployee_domain::calculation::Operator::PercentageChange;
    let draft = f
        .store
        .preview_calculation(&f.owner, Uuid::new_v4(), relative)
        .await
        .unwrap();
    let percent = f.approve(draft).await;
    let mut marked = f.input(percent.review.id, &percent.digest);
    let spec = &mut marked["research_brief"]["field_specs"]["net"];
    *spec = json!({"kind":"number","support":"calculation"});
    assert!(f.submit(marked.clone(), "numeric-percent").await.is_err());
    marked["research_brief"]["field_specs"]["net"]["kind"] = json!("text");
    for (question, accepted) in [("Bare percentage", false), ("Percentage", true)] {
        marked["research_brief"]["question"] = json!(question);
        let requested = f
            .submit(marked.clone(), &question.replace(' ', "-"))
            .await
            .unwrap();
        assert_eq!(
            runtime.step(&restarted, None).await.unwrap(),
            Step::Held {
                task_id: requested.id
            }
        );
        let call: Value = serde_json::from_str(&rx.try_recv().unwrap()).unwrap();
        let shown = &call["knowledge"]["reviewed_calculation"];
        assert_eq!(shown["percentage_display"], "36600.00%");
        assert_eq!(shown["inputs"][0]["number"]["raw"], "128.45");
        assert_eq!(shown["inputs"][1]["number"]["raw"], "0.35");
        let saved = f
            .store
            .detail(&f.owner, requested.id)
            .await
            .unwrap()
            .research_brief;
        assert_eq!(saved.is_some(), accepted);
        if let Some(answer) = saved {
            assert_eq!(answer.facts["net"], "36600.00%");
        }
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM proposals")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    f.store
        .remove_knowledge(&f.owner, f.collection, f.hits[2].object_id, 1)
        .await
        .unwrap();
    assert!(
        f.store
            .detail(&f.owner, task.id)
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
    assert!(f.submit(input, "stale").await.is_err());
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calculation_handoff_rechecks_access_on_dispatch_and_revision(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone(), "http://127.0.0.1:1").await;
    let proof = f.approve(f.review().await).await;
    let request = f.input(proof.review.id, &proof.digest);
    let original = f.submit(request.clone(), "fenced").await.unwrap();
    let lease = f.store.claim_live().await.unwrap().unwrap();
    let old = f.store.plan_live(&lease).await.unwrap();
    let revised = f
        .store
        .revise(
            &f.owner,
            original.id,
            original.revision,
            "Changed",
            json!({}),
        )
        .await
        .unwrap();
    assert!(
        f.store
            .start_model_call(f.model, CallOrigin::Task(old.reservation))
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM task_calculations")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    f.store
        .revise(
            &f.owner,
            revised.id,
            revised.revision,
            "Reattached",
            request.clone(),
        )
        .await
        .unwrap();
    let lease = f.store.claim_live().await.unwrap().unwrap();
    let before = f.store.plan_live(&lease).await.unwrap();
    sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{data}',$1) WHERE id=$2")
        .bind(json!({"scope":"sources","names":["human.request","knowledge.search"]}))
        .bind(f.model)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        f.store
            .start_model_call(f.model, CallOrigin::Task(before.reservation))
            .await
            .is_err()
    );
    assert!(f.store.plan_live(&lease).await.is_err());
    sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{data}',$1) WHERE id=$2")
        .bind(json!({"scope":"all_authorized"}))
        .bind(f.model)
        .execute(&pool)
        .await
        .unwrap();
    let before = f.store.plan_live(&lease).await.unwrap();
    f.store.set_source_rules(&f.owner,f.seat,UpdateSources{
        expected_revision:0,
        rules:serde_json::from_value(json!([{"id":"mask","source":"knowledge.search","mode":"redact","literal":"0.35"}])).unwrap(),
    }).await.unwrap();
    assert!(
        f.store
            .start_model_call(f.model, CallOrigin::Task(before.reservation))
            .await
            .is_err()
    );
    assert!(f.store.plan_live(&lease).await.is_err());
    f.store
        .set_source_rules(
            &f.owner,
            f.seat,
            UpdateSources {
                expected_revision: 1,
                rules: vec![],
            },
        )
        .await
        .unwrap();
    let before = f.store.plan_live(&lease).await.unwrap();
    f.store
        .remove_knowledge(&f.owner, f.collection, f.hits[2].object_id, 1)
        .await
        .unwrap();
    assert!(
        f.store
            .start_model_call(f.model, CallOrigin::Task(before.reservation))
            .await
            .is_err()
    );
    assert!(f.store.plan_live(&lease).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    f.store.hold(&lease, "stale_knowledge").await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calculation_handoff_rechecks_unselected_synchronized_context(pool: sqlx::PgPool) {
    use openemployee_store::{
        BindSource, Keyring, NewSource, SelectSource, worker_sources::Refresh,
    };
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::channel(5);
    let issue = json!({"number":37,"state":"open","title":"Exception","body":"Confidential pricing exception",
        "updated_at":"2026-11-15T13:00:00Z"});
    let snapshot = issue.clone();
    let provider = Router::new()
        .route(
            "/repos/billing/cases/issues",
            get(move |headers: HeaderMap| async move {
                assert_eq!(headers[header::AUTHORIZATION], "Bearer fixture-index");
                Json(vec![repository_tests::github_row(
                    &headers,
                    "billing/cases",
                    snapshot,
                )])
            }),
        )
        .route(
            "/repos/billing/cases/issues/37",
            get(move |headers: HeaderMap| {
                let body = issue.clone();
                let tx = tx.clone();
                async move {
                    tx.send(headers[header::AUTHORIZATION].clone())
                        .await
                        .unwrap();
                    Json(repository_tests::github_row(
                        &headers,
                        "billing/cases",
                        body,
                    ))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!(
        "http://{}/repos/billing/cases",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });

    let mut f = Fixture::new(pool.clone(), "http://127.0.0.1:1").await;
    let store = &f.store;
    let owner = &f.owner;
    let app = store
        .register_knowledge_source(
            owner,
            NewSource {
                label: "Fixture issues".into(),
                endpoint,
                provider: "github.issues".into(),
                index_credential: Some("fixture-index".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let collection = store
        .select_source(
            owner,
            app,
            SelectSource {
                label: "Billing exceptions".into(),
                external_id: "issues".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    assert!(poll(store, &key).await.unwrap());
    store
        .set_collection_grant(
            owner,
            collection,
            1,
            f.worker,
            Some(CollectionGrant {
                principal_id: f.worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let config = store.research_settings(owner, f.seat).await.unwrap();
    store
        .configure_research(
            owner,
            f.seat,
            ResearchSettings {
                revision: 1,
                role_digest: config["role_digest"].as_str().unwrap().into(),
                policy: Some(ResearchPolicy {
                    duty: config["duties"][0]["id"].as_str().unwrap().into(),
                    collections: [collection, f.collection].into(),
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
    // Stand in for independent employee proof. An ordinary local session
    // alone cannot be used for a personal source.
    let bind = |principal_id, credential: &str| BindSource {
        principal_id,
        subject: credential.into(),
        credential: credential.into(),
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    assert!(
        store
            .bind_source_identity(owner, app, bind(owner.id(), "fixture-person"), &key)
            .await
            .is_err()
    );
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    store
        .bind_source_identity(owner, app, bind(owner.id(), "fixture-person"), &key)
        .await
        .unwrap();
    let (access, items) = store
        .source_candidates(owner, collection, "Confidential")
        .await
        .unwrap();
    let (item, version) = items.first().unwrap();
    let check = store
        .begin_source_read(owner, &access, item, version)
        .await
        .unwrap();
    let client = openemployee_connectors::Client::new(
        &access.provider,
        &access.endpoint,
        &access.credential(Some(&key)).unwrap(),
    )
    .unwrap();
    let read = client.read("issues", item).await.unwrap();
    assert!(
        store
            .confirm_source_read(
                owner,
                &access,
                check,
                &sync::normalize(read, "issues").unwrap()
            )
            .await
            .unwrap()
    );
    assert_eq!(rx.try_recv().unwrap(), "Bearer fixture-person");
    f.hits.push(
        store
            .search_knowledge(
                owner,
                KnowledgeQuery {
                    query: "Confidential".into(),
                    collection_id: Some(collection),
                    limit: None,
                },
            )
            .await
            .unwrap()
            .pop()
            .unwrap(),
    );
    let proof = f.approve(f.review().await).await;
    let input = f.input(proof.review.id, &proof.digest);
    let employee_call = store
        .reserve_knowledge(
            owner,
            f.model,
            None,
            Uuid::new_v4(),
            &proof.review.specification.manifests,
        )
        .await
        .unwrap();
    f.submit(input.clone(), "no-worker-account").await.unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert!(store.plan_live(&lease).await.is_err());
    store.hold(&lease, "missing_worker_grant").await.unwrap();
    assert!(rx.try_recv().is_err());
    store
        .bind_source_identity(owner, app, bind(f.worker, "fixture-worker"), &key)
        .await
        .unwrap();
    f.submit(input, "independent-account").await.unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    worker_sources::refresh(store, &lease, Some(&key), Refresh::Dependencies)
        .await
        .unwrap();
    assert_eq!(rx.try_recv().unwrap(), "Bearer fixture-worker");
    let plan = store.plan_live(&lease).await.unwrap();
    assert_eq!(
        plan.knowledge.unwrap()["reviewed_calculation"]["dependencies"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    // An embedding query against a different collection can contain
    // derived figures. Only the dispatch fence is exercised here.
    sqlx::query("INSERT INTO knowledge_hybrid_indexes(id,collection_id,created_by,state,configuration,backend_ready)
        VALUES($1,$2,$3,'active',$4,true)")
        .bind(Uuid::new_v4()).bind(f.collection).bind(owner.id())
        .bind(json!({"backend":{"kind":"pgvector"},"dimensions":3,"embedding_profile":f.model}))
        .execute(&pool).await.unwrap();
    let scope = store
        .begin_worker_search(&lease, Some(f.collection), "Pricing exceptions on 128.10")
        .await
        .unwrap()
        .unwrap();
    let query = store
        .reserve_worker_search(
            &scope,
            &lease,
            openemployee_store::ProcessingPurpose::Embedding,
            &[],
        )
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(f.model, employee_call.origin)
            .await
            .is_err()
    );
    assert!(
        store
            .start_model_call(f.model, CallOrigin::Task(plan.reservation))
            .await
            .is_err()
    );
    assert!(
        store
            .start_model_call(query.model.id, query.origin)
            .await
            .is_err()
    );
    assert!(store.plan_live(&lease).await.is_err());
    assert!(rx.try_recv().is_err());
    server.abort();
}
