use super::*;
use openemployee_domain::{RolePack, ToolModule, sha256};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn replace_and_roll_back_an_explicit_transform_binding(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let reviewer = store.add_employee(&admin, "Reviewer").await.unwrap().id;
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    store
        .add_membership(&admin, reviewer, team, "reviewer")
        .await
        .unwrap();
    let reviewer = store.employee_session(&admin, reviewer).await.unwrap();
    let task = store
        .submit(&admin, seat, "Check a quantity", json!({}), "quantity")
        .await
        .unwrap();
    let directory = std::env::temp_dir().join(format!("oe-transform-{}", Uuid::new_v4()));
    let files = Artifacts(Some(Arc::new(BlobStore::open(&directory).unwrap())));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let app = crate::api::router(store.clone(), None, files);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |path: &str| {
        client
            .post(format!("{base}/{path}"))
            .bearer_auth(&fixture.admin_token)
    };
    let original: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    let publish = async |bytes: &[u8], caps: &[&str]| {
        let mut role = original.clone();
        role.capabilities.push("compute.transform".into());
        role.tool_modules.push(ToolModule {
            name: "quantity".into(),
            sha256: sha256(bytes),
            input: TransformKind::Integer,
            capabilities: caps.iter().map(|cap| (*cap).to_owned()).collect(),
        });
        let result: Value = post("roles")
            .json(&role)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(result["digest"], role.digest());
        json!({"role": role.role, "role_digest": result["digest"], "name":"quantity"})
    };
    let stage = async |release: &Value, bytes: &[u8]| {
        post("modules")
            .query(release)
            .body(bytes.to_vec())
            .send()
            .await
            .unwrap()
    };
    let pin = async |from: &Value, to: &Value| {
        post(&format!("seats/{seat}/role"))
            .json(&json!({
                "expected_digest":from["role_digest"], "digest":to["role_digest"]
            }))
            .send()
            .await
            .unwrap()
            .status()
    };
    let approve = async |release: &Value, bytes: &[u8], expected: i64| {
        post("modules/approve")
            .json(&json!({
                "release": release, "expected_sha256":sha256(bytes),
                "checks":[{"input":4,"expected":expected}]
            }))
            .send()
            .await
            .unwrap()
            .status()
    };
    let run = async || {
        post(&format!("tasks/{}/transform", task.id))
            .json(&json!({"name":"quantity","input":4}))
            .send()
            .await
            .unwrap()
    };
    let transform = |body: &str| {
        wat::parse_str(format!(
            r#"(module (func (export "transform") (param i64) (result i64) {body}))"#
        ))
        .unwrap()
    };
    let add = transform("local.get 0 i64.const 1 i64.add");
    let double = transform("local.get 0 i64.const 2 i64.mul");
    let bound = ["compute.transform"];
    let starting = json!({"role_digest":original.digest()});
    let a = publish(&add, &bound).await;
    assert_eq!(pin(&starting, &a).await, StatusCode::CONFLICT);
    assert_eq!(stage(&a, &double).await.status(), StatusCode::CONFLICT);
    let staged = stage(&a, &add).await;
    assert_eq!(staged.status(), StatusCode::CREATED);
    assert_eq!(staged.json::<Value>().await.unwrap()["release"], a);
    let unauthorized = client
        .post(format!("{base}/modules/approve"))
        .bearer_auth(&reviewer)
        .json(&json!({"release": a, "expected_sha256":sha256(&add),
            "checks":[{"input":4,"expected":5}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::FORBIDDEN);
    assert_eq!(pin(&starting, &a).await, StatusCode::CONFLICT);
    assert_eq!(approve(&a, &add, 5).await, StatusCode::NO_CONTENT);
    let (evidence, recorded): (Value, Value) = sqlx::query_as(
        "SELECT h.detail,r.replay FROM history h JOIN tool_releases r
         ON h.detail->>'version'=r.role_digest AND h.detail->>'name'=r.name
         WHERE h.event='module.replayed' AND r.role_digest=$1",
    )
    .bind(a["role_digest"].as_str().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(evidence["resources"]["fuel"], 100_000);
    assert_eq!(evidence["resources"]["host_imports"], false);
    assert_eq!(evidence["cases"], 1);
    assert_eq!(
        evidence["replay_sha256"],
        sha256(&openemployee_domain::canonical_json(&recorded))
    );
    // A populated release with damaged legacy evidence cannot be selected.
    let alter = async |replay: &Value| {
        sqlx::query("UPDATE tool_releases SET replay=$1 WHERE role_digest=$2")
            .bind(replay)
            .bind(a["role_digest"].as_str().unwrap())
            .execute(&pool)
            .await
            .unwrap();
    };
    alter(&json!([])).await;
    assert_eq!(pin(&starting, &a).await, StatusCode::CONFLICT);
    alter(&recorded).await;
    assert_eq!(pin(&starting, &a).await, StatusCode::NO_CONTENT);
    alter(&json!([[{"amounts_minor":[4]},5]])).await;
    assert_eq!(run().await.status(), StatusCode::CONFLICT);
    alter(&recorded).await;
    assert_eq!(run().await.json::<Value>().await.unwrap()["value"], 5);
    let held = store
        .select_transform(&admin, task.id, "quantity")
        .await
        .unwrap();
    store
        .revise(
            &admin,
            task.id,
            task.revision,
            "Check the new quantity",
            json!({}),
        )
        .await
        .unwrap();
    assert!(store.record_transform(held).await.is_err());
    let records: Vec<Value> = sqlx::query_scalar(
        "SELECT detail FROM history WHERE task_id=$1 AND event='module.calculated'",
    )
    .bind(task.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["module_sha256"], sha256(&add));
    assert_eq!(records[0]["input"], "integer");
    assert!(records[0].get("value").is_none());

    // A role can describe a module without making its bytes executable.
    for caps in [
        vec![],
        vec!["compute.transform", "compute.transform"],
        vec!["mail.inbox.intake"],
    ] {
        let unbound = publish(&add, &caps).await;
        assert_eq!(
            stage(&unbound, &add).await.status(),
            StatusCode::CONFLICT,
            "{caps:?}"
        );
    }
    // The function would trap if staging ran it. Only review runs the cases.
    let trap = transform("unreachable");
    let inert = publish(&trap, &bound).await;
    assert_eq!(stage(&inert, &trap).await.status(), StatusCode::CREATED);
    assert_eq!(approve(&inert, &trap, 4).await, StatusCode::BAD_REQUEST);
    assert_eq!(pin(&a, &inert).await, StatusCode::CONFLICT);

    let b = publish(&double, &bound).await;
    assert_eq!(stage(&b, &double).await.status(), StatusCode::CREATED);
    assert_eq!(approve(&b, &add, 8).await, StatusCode::CONFLICT);
    assert_eq!(approve(&b, &double, 5).await, StatusCode::BAD_REQUEST);
    assert_eq!(pin(&a, &b).await, StatusCode::CONFLICT);
    assert_eq!(run().await.json::<Value>().await.unwrap()["value"], 5);
    assert_eq!(approve(&b, &double, 8).await, StatusCode::NO_CONTENT);
    assert_eq!(run().await.json::<Value>().await.unwrap()["value"], 5);
    let lease = store.claim().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task.id);
    assert_eq!(pin(&a, &b).await, StatusCode::CONFLICT);
    store
        .wait_until(&lease, chrono::Utc::now() + chrono::Duration::hours(1))
        .await
        .unwrap();
    assert_eq!(pin(&a, &b).await, StatusCode::NO_CONTENT);
    assert_eq!(run().await.json::<Value>().await.unwrap()["value"], 8);
    assert_eq!(
        post("modules/revoke")
            .json(&b)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(run().await.status(), StatusCode::NOT_FOUND);
    let repeated = stage(&b, &double).await.json::<Value>().await.unwrap();
    assert_eq!(repeated["revoked"], true);
    assert_eq!(approve(&b, &double, 8).await, StatusCode::CONFLICT);
    assert_eq!(pin(&a, &b).await, StatusCode::CONFLICT);
    assert_eq!(pin(&b, &a).await, StatusCode::NO_CONTENT);
    assert_eq!(pin(&a, &b).await, StatusCode::CONFLICT);
    assert_eq!(run().await.json::<Value>().await.unwrap()["value"], 5);
    server.abort();
    tokio::fs::remove_dir_all(directory).await.unwrap();
}
