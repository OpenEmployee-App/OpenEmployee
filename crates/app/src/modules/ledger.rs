use super::*;
use openemployee_domain::{RolePack, ToolModule, sha256};

#[path = "selected.rs"]
mod selected;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn ledger_input_requires_its_own_review_and_checked_total(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let task = store
        .submit(&admin, seat, "Check charges", json!({}), "ledger")
        .await
        .unwrap();
    let root = std::env::temp_dir().join(format!("oe-ledger-{}", Uuid::new_v4()));
    let files = Artifacts(Some(Arc::new(BlobStore::open(&root).unwrap())));
    let app = crate::api::router(store.clone(), None, files.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |path: &str| {
        client
            .post(format!("{base}/{path}"))
            .bearer_auth(&fixture.admin_token)
    };
    let bytes = wat::parse_str(include_str!(
        "../../../../fixtures/roles/ledger-charges.wat"
    ))
    .unwrap();
    let digest = sha256(&bytes);
    assert_eq!(
        digest,
        "6f486848139caac2c881f2a42635f5f126b12338b8cd0c6f1dadc3d5544d7ad0"
    );
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    let original = role.digest();
    role.capabilities.push("compute.transform".into());
    role.tool_modules.push(ToolModule {
        name: "charges".into(),
        sha256: digest.clone(),
        input: TransformKind::Integer,
        capabilities: vec!["compute.transform".into()],
    });
    let publish = async |pack: &RolePack| {
        let result = post("roles")
            .json(pack)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(result["digest"], pack.digest());
        let release = json!({"role":"billing","role_digest":pack.digest(),"name":"charges"});
        let staged = post("modules")
            .query(&release)
            .body(bytes.clone())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(staged["approved"], false);
        assert_eq!(staged["sha256"], digest);
        assert_eq!(staged["input"], json!(pack.tool_modules[0])["input"]);
        release
    };
    let approve = async |release: &Value, checks: Value| {
        post("modules/approve")
            .json(&json!({
                "release":release,"expected_sha256":digest,"checks":checks
            }))
            .send()
            .await
            .unwrap()
            .status()
    };
    let pin = async |from: &str, to: &Value| {
        post(&format!("seats/{seat}/role"))
            .json(&json!({
                "expected_digest":from,"digest":to["role_digest"]
            }))
            .send()
            .await
            .unwrap()
            .status()
    };
    let run = async |release: &Value, input: Value| {
        post(&format!("tasks/{}/transform", task.id))
            .json(&json!({
                "name":"charges","expected_role_digest":release["role_digest"],"input":input
            }))
            .send()
            .await
            .unwrap()
    };

    assert!(json!(role)["tool_modules"][0].get("input").is_none());
    let integer = publish(&role).await;
    let old = role.digest();
    let scalar = json!({"input":5,"expected":5});
    assert_eq!(
        approve(&integer, json!([scalar])).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(pin(&original, &integer).await, StatusCode::NO_CONTENT);
    assert_eq!(
        run(&integer, json!({"amounts_minor":[5]})).await.status(),
        StatusCode::BAD_REQUEST
    );
    role.tool_modules[0].input = TransformKind::LedgerSumV1;
    let ledger = publish(&role).await;
    assert_ne!(integer, ledger);
    assert_eq!(pin(&old, &ledger).await, StatusCode::CONFLICT);
    let reference =
        json!({"artifact":{"revision_id":Uuid::new_v4(),"expected_sha256":"a".repeat(64)}});
    assert_eq!(
        run(&integer, reference.clone()).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        approve(&ledger, json!([{"input":reference,"expected":5}])).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let charges = json!({"amounts_minor":[1250,-900,150]});
    let good = json!({"input":charges,"expected":1400});
    for invalid in [
        scalar,
        json!({"input":charges,"expected":500}),
        json!({"input":{"amounts_minor":[i64::MAX,1]},"expected":i64::MIN}),
    ] {
        assert_eq!(
            approve(&ledger, json!([good, invalid])).await,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        approve(
            &ledger,
            json!([good,{"input":{"amounts_minor":[-1,0]},"expected":0}])
        )
        .await,
        StatusCode::NO_CONTENT
    );
    let recorded: Value =
        sqlx::query_scalar("SELECT replay FROM tool_releases WHERE role_digest=$1")
            .bind(role.digest())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        recorded,
        json!([[charges,1400],[{"amounts_minor":[-1,0]},0]])
    );
    assert_eq!(pin(&old, &ledger).await, StatusCode::NO_CONTENT);
    for stale in [&integer, &Value::Null] {
        assert_eq!(
            run(stale, charges.clone()).await.status(),
            StatusCode::CONFLICT
        );
    }
    for invalid in [
        json!(5),
        json!({"amounts_minor":[]}),
        json!({"amounts_minor":vec![1;257]}),
        json!({"amounts_minor":[i64::MAX,1]}),
    ] {
        assert_eq!(
            run(&ledger, invalid).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    let output = run(&ledger, json!({"amounts_minor":[200,-125,75]}))
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(output, json!({"value":275,"sha256":digest}));
    let pending = Box::pin(selected::exercise(
        &store,
        &admin,
        task.id,
        files.0.as_deref().unwrap(),
        &root,
        &base,
    ))
    .await;
    // A rollback to identical bytes must not complete an earlier calculation.
    assert_eq!(pin(&role.digest(), &integer).await, StatusCode::NO_CONTENT);
    assert_eq!(pin(&old, &ledger).await, StatusCode::NO_CONTENT);
    assert!(
        store.recheck_ledger(&pending).await.is_err(),
        "stale ledger permit after rollback"
    );
    let module = store
        .module_for_task(&admin, task.id, "charges")
        .await
        .unwrap();
    let pending = store
        .select_ledger(
            &admin,
            task.id,
            &module,
            pending.file().id,
            &pending.file().sha256,
        )
        .await
        .unwrap();
    assert_eq!(
        post("modules/revoke")
            .json(&ledger)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(run(&ledger, charges).await.status(), StatusCode::NOT_FOUND);
    assert!(
        record_ledger(&store, files.0.as_deref().unwrap(), pending)
            .await
            .is_err()
    );
    assert_eq!(pin(&role.digest(), &integer).await, StatusCode::NO_CONTENT);
    assert_eq!(
        run(&integer, json!(5)).await.json::<Value>().await.unwrap()["value"],
        5
    );
    server.abort();
    tokio::fs::remove_dir_all(root).await.unwrap();
}
