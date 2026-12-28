use super::*;

const DENIED: &str = "audit.hold_release_denied";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn hold_release_denial_names_the_caller_and_preserves_the_original_review(
    pool: sqlx::PgPool,
) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let token = core
        .bootstrap("Local company", "First admin")
        .await
        .unwrap();
    let owner = core.authenticate(&token).await.unwrap();
    let second: Uuid = sqlx::query_scalar(
        "INSERT INTO principals(id,kind,name) VALUES(gen_random_uuid(),'admin','Second admin') RETURNING id"
    ).fetch_one(&pool).await.unwrap();
    let other = core.recovery_session(second).await.unwrap();
    let employee = core.add_employee(&owner, "Colleague").await.unwrap();
    let ordinary = core.employee_session(&owner, employee.id).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    licenses
        .import(&issue(&issuer, &claims(org, chrono::Utc::now())))
        .await
        .unwrap();
    Delivery::install(&pool).await.unwrap();
    let app = routes()
        .route("/api/v1/enterprise/audit", get(crate::api::audit))
        .with_state(Official { core, licenses });
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let audit = format!(
        "http://{}/api/v1/enterprise/audit",
        tcp.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let change = |who: &str, revision: i64, action: Value| {
        client
            .post(format!("{audit}/retention"))
            .bearer_auth(who)
            .json(&json!({"revision":revision,"change":action}))
            .send()
    };
    let mut holds = Vec::new();
    for revision in [0, 1] {
        let seq: i64 = sqlx::query_scalar(
            "INSERT INTO history(actor_id,event,detail)
            VALUES($1,'identity.review_target','{\"case\":\"PRIVATE-evidence\"}') RETURNING seq",
        )
        .bind(owner.id())
        .fetch_one(&pool)
        .await
        .unwrap();
        let response = change(
            &token,
            revision,
            json!({"action":"hold","reference":"PRIVATE-hold",
            "first_seq":seq,"last_seq":seq}),
        )
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
        let body: Value = response.json().await.unwrap();
        holds.push(body["result"]["hold"].clone());
    }
    let review = |revision, index: usize| {
        change(
            &token,
            revision,
            json!({"action":"review","hold":holds[index]}),
        )
    };
    let release = |who: &str, revision, index: usize, ticket: &Value| {
        change(
            who,
            revision,
            json!({
        "action":"release","hold":holds[index],"reference":"PRIVATE-release",
        "review":ticket["result"]["review"]}),
        )
    };
    let first: Value = review(2, 0)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let decisions = || {
        sqlx::query_as::<_, (Uuid, Value)>(
            "SELECT actor_id,detail FROM history WHERE event=$1 ORDER BY seq",
        )
        .bind(DENIED)
        .fetch_all(&pool)
    };

    // Refusal before an authenticated administrator reaches the decision
    // is not a failed review by the original approver.
    assert_eq!(
        release(&ordinary, 2, 0, &first).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert!(decisions().await.unwrap().is_empty());
    // The wrong person cannot use this review, and the right person
    // cannot substitute another hold, even with an identical record count.
    for (who, index) in [(&other, 0), (&token, 1)] {
        let response = release(who, 2, index, &first).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert!(response.bytes().await.unwrap().is_empty());
    }
    assert_eq!(
        decisions().await.unwrap(),
        [(second, json!({})), (owner.id(), json!({}))]
    );
    let held = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM oe_audit_holds WHERE released_at IS NULL",
        )
        .fetch_one(&pool)
    };
    assert_eq!(held().await.unwrap(), 2);
    release(&token, 2, 0, &first)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(held().await.unwrap(), 1);
    // A lost successful response and a repeated old revision must not
    // generate another release or another review denial.
    assert_eq!(
        release(&token, 2, 0, &first).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(decisions().await.unwrap().len(), 2);

    let expired: Value = review(3, 1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    sqlx::query("UPDATE oe_audit_release_reviews SET expires_at=clock_timestamp()")
        .execute(&pool)
        .await
        .unwrap();
    // An unavailable local journal cannot turn the refusal into a success.
    sqlx::query(
        "ALTER TABLE history ADD CONSTRAINT fixture_missing_journal
        CHECK(event<>'audit.hold_release_denied') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        release(&token, 3, 1, &expired).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(held().await.unwrap(), 1);
    sqlx::query("ALTER TABLE history DROP CONSTRAINT fixture_missing_journal")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        release(&token, 3, 1, &expired).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(held().await.unwrap(), 1);
    let fresh: Value = review(3, 1)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    release(&token, 3, 1, &fresh)
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(held().await.unwrap(), 0);
    assert_eq!(
        decisions().await.unwrap(),
        [
            (second, json!({})),
            (owner.id(), json!({})),
            (owner.id(), json!({}))
        ]
    );
    let page: Vec<Value> = client
        .get(&audit)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let events = page
        .iter()
        .rev()
        .filter(|e| e["event"] == DENIED || e["event"] == "audit.hold_released")
        .map(|e| (e["actor_id"].clone(), e["event"].as_str().unwrap()))
        .collect::<Vec<_>>();
    assert_eq!(
        events,
        [
            (json!(second), DENIED),
            (json!(owner.id()), DENIED),
            (json!(owner.id()), "audit.hold_released"),
            (json!(owner.id()), DENIED),
            (json!(owner.id()), "audit.hold_released")
        ]
    );
    let exported = json!(page).to_string();
    assert!(!exported.contains("PRIVATE-"));
    for sensitive in [
        &holds[0],
        &holds[1],
        &first["result"]["review"],
        &expired["result"]["review"],
        &fresh["result"]["review"],
    ] {
        assert!(!exported.contains(sensitive.as_str().unwrap()));
    }
    server.abort();
}
