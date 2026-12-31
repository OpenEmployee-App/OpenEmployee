use super::*;
use openemployee_domain::{Mode, RolePack};
use openemployee_store::{CollectionGrant, Deploy};

fn effect(note: &str) -> Value {
    json!({"capability":"fixture.record.put","target":{"connection":crate::replay::FIXTURE_CONNECTION,
        "resource":"parcel"},"arguments":{"value":note}})
}

fn replay(digest: &str) -> Value {
    json!({"role":"parcel-check","role_digest":digest,"cases":[
        {"id":"matched","duty":"count","input":{"match":true},"tools":[{"resource":"parcel",
            "operation":{"capability":"fixture.record.put","method":"patch","path":[{"kind":"resource"}],
                "arguments":{"value":{"kind":"text","required":true}},"body":{"value":{"$arg":"value"}},
                "verification":{"kind":"receipt","pointer":"/receipt"}}}],
                "expected":{"kind":"effect","effect":effect("Count matched")}},
        {"id":"wrong-count","duty":"count","input":{"match":false},"tools":[],"expected":{"kind":"hold"}}
    ]})
}

async fn model(State(first): State<Arc<AtomicBool>>, Json(request): Json<Value>) -> Json<Value> {
    let ctx: Value =
        serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
    let output = if let Some(task) = ctx.get("request") {
        assert!(!ctx.to_string().contains("PRIVATE"));
        if task["match"] == true {
            let result = if first.swap(false, Ordering::SeqCst) {
                "Wrong value"
            } else {
                "Count matched"
            };
            json!({"kind":"propose","effect":effect(result)})
        } else {
            json!({"kind":"hold"})
        }
    } else if ctx.get("cases").is_some() {
        assert!(!ctx.to_string().contains("PRIVATE answer"));
        let decisions:Vec<_>=(0..2).map(|n|json!({"case":n,"duty":"count","escalate":n==1,
            "work":{"next_step":"Compare the counts.","result":if n==1 {"Hold."}else{"Count matched"},
                "verification":"Read back the tally."}})).collect();
        json!({"kind":"exercise","value":decisions})
    } else if ctx["next_topics"] == json!([]) {
        json!({"kind":"draft","value":{"role":{"schema_version":1,"role":"parcel-check",
            "title":"Parcel checker","mission":"Verify parcel counts.","capabilities":["fixture.record.put"],
            "duties":[{"id":"count","description":"Compare each count with the manifest.",
              "outcome_checks":["Record a match, otherwise stop for review."],"cases":[
              {"situation":"Count matches.","expected":"PRIVATE answer: record a match.","escalate":false},
              {"situation":"Count differs.","expected":"PRIVATE answer: hold.","escalate":true}]}]},
              "gaps":["Who owns the weekend shift?"]}})
    } else {
        let source = &ctx["company_evidence"][0];
        assert_eq!(source["excerpt"], "Check the carrier tally.");
        let suggestions: Vec<_> = ctx["next_topics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|topic| {
                json!({
            "topic":topic,"question":format!("Confirm {topic}?"),
            "recommendation":"Check the carrier tally.","evidence":[source["reference"]]})
            })
            .collect();
        json!({"kind":"recommendations","value":suggestions})
    };
    Json(json!({"choices":[{"message":{"content":output.to_string()}}]}))
}

async fn saved(req: reqwest::RequestBuilder) -> Value {
    let response = req.send().await.unwrap();
    let status = response.status();
    let value: Value = response.json().await.unwrap();
    assert!(status.is_success(), "{status}: {value}");
    value
}

fn version(book: &Value) -> Value {
    json!({"revision":book["revision"],"request_id":Uuid::new_v4()})
}

fn grant(id: Uuid) -> Option<CollectionGrant> {
    Some(CollectionGrant {
        principal_id: id,
        can_publish: false,
        can_delegate: false,
        expires_at: None,
    })
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn teach_publish_replay_and_transfer_only_the_reviewed_handbook(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let admin_key = store.bootstrap("Dispatch", "Administrator").await.unwrap();
    let admin = store.authenticate(&admin_key).await.unwrap();
    let team = store.add_team(&admin, "Manifest desk").await.unwrap().id;
    let owner = async |name: &str| {
        let id = store.add_employee(&admin, name).await.unwrap().id;
        store
            .add_membership(&admin, id, team, "owner")
            .await
            .unwrap();
        let key = store.employee_session(&admin, id).await.unwrap();
        sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        (store.authenticate(&key).await.unwrap(), key)
    };
    let (teacher, teacher_key) = owner("Taylor").await;
    let (recipient, recipient_key) = owner("Avery").await;
    let other_key = store
        .employee_session(&admin, recipient.id())
        .await
        .unwrap();
    let collection = store
        .create_collection(&teacher, Uuid::new_v4(), "Carrier rules")
        .await
        .unwrap();
    super::round_research_tests::document(
        &store,
        &teacher,
        collection,
        "MAT-417",
        "Check the carrier tally.",
    )
    .await;
    let (endpoint, provider) = serve(
        Router::new()
            .route("/", post(model))
            .with_state(Arc::new(AtomicBool::new(true))),
    )
    .await;
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Training".into(),
                    endpoint,
                    model: "training".into(),
                    data: DataRule::AllAuthorized,
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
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
    let (base, api) = serve(crate::api::router(
        store.clone(),
        None,
        crate::artifacts::Artifacts(None),
    ))
    .await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let root = format!("{base}/api/v1");
    let mut book = saved(
        client
            .post(format!("{root}/onboarding"))
            .bearer_auth(&teacher_key)
            .header("Idempotency-Key", Uuid::new_v4().to_string())
            .json(&json!({
        "team_id":team, "collections":[collection],"brief":{"title":"Receiving",
        "inputs":[{"kind":"sop","text":"PRIVATE operations: follow MAT-417."}]}})),
    )
    .await;
    let path = format!("{root}/onboarding/{}", book["id"].as_str().unwrap());
    let submit = |suffix: &str, v: Value| {
        client
            .post(format!("{path}/{suffix}"))
            .bearer_auth(&teacher_key)
            .json(&v)
    };
    let call = |b: &Value, op: &str| {
        submit(
            "round",
            json!({"version":version(b),"profile":profile,"operation":op,
        "reviewed_digest":b["readiness"]["exercise_digest"],"use_interview_handbook":op=="draft"}),
        )
    };
    for _ in 0..4 {
        book = saved(call(&book, "recommend")).await;
        let answers: Vec<_> = book["workbook"]["pending"]
            .as_array()
            .unwrap()
            .iter()
            .map(|q| json!({"topic":q["topic"],"answer":q["recommendation"]}))
            .collect();
        book = saved(submit(
            "answers",
            json!({"version":version(&book),"answers":answers}),
        ))
        .await;
    }
    book = saved(call(&book, "draft")).await;
    assert_eq!(
        book["readiness"]["gaps"],
        json!(["Who owns the weekend shift?"])
    );
    let options = || {
        client
            .get(format!("{path}/handoff"))
            .bearer_auth(&teacher_key)
    };
    assert_eq!(saved(options()).await["practice_complete"], false);
    book = saved(submit(
        "guidance",
        json!({"version":version(&book),"entry":2,"resolve_gap":0,
        "guidance":"The day lead covers weekends."}),
    ))
    .await;
    book = saved(call(&book, "practice")).await;
    for case in 0..2 {
        book = saved(submit(
            "reviews",
            json!({"version":version(&book),"case":case,
            "reviewed_digest":book["readiness"]["practice"]["review_digest"],"passed":true,
            "note":"PRIVATE grading note: exact response checked."}),
        ))
        .await;
    }
    assert_eq!(book["readiness"]["practice"]["complete"], true);
    let digest = book["readiness"]["draft_digest"].as_str().unwrap();
    let role = saved(submit(
        "role",
        json!({"revision":book["revision"],"role_digest":digest,
        "confirm_portable":true}),
    ))
    .await;
    assert!(!role.to_string().contains("PRIVATE"));
    assert!(!role.to_string().contains(&teacher.id().to_string()));
    let pack: RolePack =
        serde_json::from_slice(&serde_json::to_vec_pretty(&role).unwrap()).unwrap();
    pack.validate().unwrap();
    assert_eq!(pack.digest(), digest);
    let publish = |key: &str| {
        client
            .post(format!("{root}/roles"))
            .bearer_auth(key)
            .json(&pack)
    };
    assert_eq!(
        publish(&teacher_key).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(saved(publish(&admin_key)).await["digest"], digest);
    let exported = saved(
        client
            .get(format!("{root}/roles/parcel-check/{digest}"))
            .bearer_auth(&admin_key),
    )
    .await;
    assert_eq!(exported, role);
    let suite = replay(digest);
    let run = || {
        client
            .post(format!("{root}/models/{profile}/replay"))
            .bearer_auth(&admin_key)
            .json(&suite)
    };
    let failed = saved(run()).await;
    assert_eq!(failed["passed"], false);
    assert_eq!(failed["cases"][0]["id"], "matched");
    let deploy = || Deploy {
        team_id: team,
        name: "Receiving desk".into(),
        role: "parcel-check".into(),
        digest: digest.into(),
        mode: Mode::Autonomous,
        primary: profile,
        fallback: None,
        bindings: Default::default(),
        company_requests: false,
    };
    assert!(store.deploy(&admin, deploy()).await.is_err());
    let verified = saved(run()).await;
    assert_eq!(failed["suite_sha256"], verified["suite_sha256"]);
    assert_eq!(verified["passed"], true);
    assert_eq!(verified["cases"][1]["id"], "wrong-count");
    let seat = store
        .setup_seat(&admin, deploy(), true, "approved-setup")
        .await
        .unwrap();
    let seat: Uuid = serde_json::from_value(seat["id"].clone()).unwrap();
    let agent: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let generation = store
        .set_collection_grant(
            &teacher,
            collection,
            1,
            recipient.id(),
            grant(recipient.id()),
        )
        .await
        .unwrap();
    let offer = |request_id: Uuid| {
        submit(
            "handoff",
            json!({"request_id":request_id,"revision":book["revision"],
        "role_digest":digest,"seat_id":seat,"recipient_id":recipient.id(),"expected_handbook_revision":0,"confirm_share":true}),
        )
    };
    assert_eq!(
        offer(Uuid::new_v4()).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let generation = store
        .set_collection_grant(&teacher, collection, generation, agent, grant(agent))
        .await
        .unwrap();
    let _ = generation;
    let choices = saved(options()).await;
    assert_eq!(choices["owners"][0]["id"], recipient.id().to_string());
    assert_eq!(choices["seats"][0]["id"], seat.to_string());
    let direct = |key: &str| {
        client
            .get(format!(
                "{root}/seats/{seat}/handbook/adoption?session={}&revision={}",
                book["id"].as_str().unwrap(),
                book["revision"]
            ))
            .bearer_auth(key)
    };
    let preflight = saved(direct(&teacher_key)).await;
    assert_eq!(preflight["entries"], choices["entries"]);
    assert!(!preflight.to_string().contains("PRIVATE"));
    for key in [&admin_key, &recipient_key] {
        // Neither company administrators nor eligible co-owners own the
        // interview. A named handoff has its own disclosure and review.
        assert_eq!(
            direct(key).send().await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    let expired_offer =
        super::expire_during_handbook_log(&pool, collection, agent, offer(Uuid::new_v4())).await;
    assert_eq!(expired_offer.status(), StatusCode::FORBIDDEN);
    let request = Uuid::new_v4();
    let pending = saved(offer(request)).await;
    assert_eq!(saved(offer(request)).await, pending);
    let next = format!(
        "{root}/onboarding/handoffs/{}",
        pending["id"].as_str().unwrap()
    );
    let preview = |key: &str| client.get(&next).bearer_auth(key);
    assert_eq!(
        preview(&other_key).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        preview(&admin_key).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(&path)
            .bearer_auth(&recipient_key)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    for reader in [teacher.id(), agent] {
        let withheld =
            super::expire_during_handbook_log(&pool, collection, reader, preview(&recipient_key))
                .await;
        assert_eq!(withheld.status(), StatusCode::FORBIDDEN);
    }
    let review = saved(preview(&recipient_key)).await;
    assert_eq!(review["entries"], choices["entries"]);
    assert!(!review.to_string().contains("PRIVATE"));
    let accept = |confirm: bool| {
        client
            .post(format!("{next}/accept"))
            .bearer_auth(&recipient_key)
            .json(&json!({"review":review["review"],"confirm_responsibilities":confirm}))
    };
    assert_eq!(
        accept(false).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    // Simulate a pre-upgrade snapshot with a pending handoff and a role
    // digest that still matches. Neither owner may reuse the old review.
    let interview = Uuid::parse_str(book["id"].as_str().unwrap()).unwrap();
    let revision = book["revision"].as_i64().unwrap();
    let original: Value = sqlx::query_scalar(
        "SELECT state FROM onboarding_revisions WHERE session_id=$1 AND revision=$2",
    )
    .bind(interview)
    .bind(revision)
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut stale = original.clone();
    let entries = stale["draft"]["handbook"].as_array_mut().unwrap();
    entries.push(entries[0].clone());
    let restore = |state: Value| {
        sqlx::query("UPDATE onboarding_revisions SET state=$3 WHERE session_id=$1 AND revision=$2")
            .bind(interview)
            .bind(revision)
            .bind(state)
            .execute(&pool)
    };
    restore(stale).await.unwrap();
    for request in [
        options(),
        direct(&teacher_key),
        offer(Uuid::new_v4()),
        preview(&recipient_key),
        accept(true),
    ] {
        let response = request.send().await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert!(
            response
                .text()
                .await
                .unwrap()
                .contains("Generate a different draft")
        );
    }
    assert_eq!(
        store.handbook(&recipient, seat, None).await.unwrap()["revision"],
        0
    );
    restore(original).await.unwrap();
    for reader in [teacher.id(), agent, recipient.id()] {
        let refused = super::expire_handbook_reader(
            &pool,
            collection,
            reader,
            accept(true),
            reader == recipient.id(),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            store.handbook(&recipient, seat, None).await.unwrap()["revision"],
            0
        );
        assert_eq!(saved(preview(&recipient_key)).await, review);
    }
    let (a, b) = tokio::join!(accept(true).send(), accept(true).send());
    let statuses = [a.unwrap().status(), b.unwrap().status()];
    assert_eq!(
        statuses.iter().filter(|s| s.is_success()).count(),
        1,
        "{statuses:?}"
    );
    let edition = store.handbook(&recipient, seat, None).await.unwrap();
    assert_eq!(edition["revision"], 1);
    assert_eq!(edition["entries"], choices["entries"]);
    assert_eq!(edition["approved_by"], recipient.id().to_string());
    assert_eq!(edition["references"].as_array().unwrap().len(), 1);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT paused AND NOT EXISTS(SELECT 1 FROM grants WHERE seat_id=$1)
        FROM seats WHERE id=$1"
        )
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    api.abort();
    provider.abort();
}
