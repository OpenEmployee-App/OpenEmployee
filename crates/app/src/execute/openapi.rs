use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use openemployee_domain::{RolePack, openapi::compile};
use openemployee_store::{Human, PendingReview};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const DOCUMENT: &str = include_str!("../../../../fixtures/openapi/invoice.json");

mod report_retry;

mod cited_action;

struct Ledger {
    store: Store,
    admin: Human,
    seat: Uuid,
    connection: Uuid,
}

impl Ledger {
    async fn start(pool: sqlx::PgPool, endpoint: &str) -> Self {
        Self::with_reply_mode(pool, endpoint, false).await
    }

    async fn with_reply_mode(pool: sqlx::PgPool, endpoint: &str, direct: bool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let session = store.bootstrap("Test ledger", "Operator").await.unwrap();
        let admin = store.authenticate(&session).await.unwrap();
        let team = store.add_team(&admin, "Billing").await.unwrap().id;
        let model=store.register_model(&admin,serde_json::from_value(json!({
            "profile":{"label":"Local","endpoint":format!("{endpoint}/model"),"model":"fixture","max_call_micros":0,
                "data":{"scope":"all_authorized"},"direct_task_replies":direct}
        })).unwrap(),None).await.unwrap();
        let spec = serde_json::from_str(DOCUMENT).unwrap();
        let selection = json!({
            "path":"/invoices/{invoice}", "method":"patch", "capability":"billing.reconcile",
            "resource_parameter":"invoice", "body_arguments":["status"],
            "verification":{"kind":"readback","path":[{"kind":"literal","text":"invoices"},{"kind":"resource"}],
                "pointer":"/status","argument":"status"}
        });
        let compiled = compile(&spec, serde_json::from_value(selection.clone()).unwrap()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/v1/connections",
            listener.local_addr().unwrap()
        );
        let router = crate::api::router(store.clone(), None, crate::artifacts::Artifacts(None));
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let http = Client::builder().no_proxy().build().unwrap();
        let raw=http.post(&url).bearer_auth(&session).json(&json!({
            "provider":"http.openapi", "label":"Uncompiled ledger", "team_id":team, "endpoint":endpoint,
            "operations":[compiled]
        })).send().await.unwrap();
        assert_eq!(raw.status(), StatusCode::BAD_REQUEST);
        let registered = http
            .post(format!("{url}/openapi"))
            .bearer_auth(&session)
            .json(&json!({
                "label":"Invoice ledger","team_id":team,"endpoint":endpoint,"document":spec,
                "operations":[selection]
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        server.abort();
        let connection: Uuid = serde_json::from_value(registered["id"].clone()).unwrap();
        let binding = store
            .allow_binding(
                &admin,
                team,
                serde_json::from_value(json!({
                    "connection":connection,"capability":"billing.reconcile","resource":"INV-7",
                    "require_review":true, "arguments":{"status":["matched"]}
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let mut role: RolePack =
            serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
        role.capabilities = vec!["billing.reconcile".into()];
        let digest = store.publish_role(&admin, role.clone()).await.unwrap();
        let seat = store
            .deploy(
                &admin,
                serde_json::from_value(json!({
                    "name":"Invoice clerk","team_id":team,"primary":model.id,"mode":"supervised",
                    "role":role.role,"digest":digest,"bindings":[binding],
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        Self {
            store,
            admin,
            seat,
            connection,
        }
    }

    async fn review(&self) -> (Uuid, PendingReview) {
        let task = self
            .store
            .submit(
                &self.admin,
                self.seat,
                "Reconcile invoice",
                json!({}),
                "invoice-review",
            )
            .await
            .unwrap();
        self.review_task(task.id).await
    }

    async fn review_task(&self, task: Uuid) -> (Uuid, PendingReview) {
        let lease = self.store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task);
        let mut effect:Effect=serde_json::from_value(json!({"capability":"billing.reconcile",
            "target":{"connection":self.connection,"resource":"INV-7"},"arguments":{"status":"matched"}})).unwrap();
        for (key, value) in [("status", "paid"), ("unselected", "extra")] {
            let mut invalid = effect.clone();
            invalid.arguments.insert(key.into(), json!(value));
            assert!(self.store.propose(&lease, invalid).await.is_err());
        }
        effect.target.resource = "INV-8".into();
        assert!(self.store.propose(&lease, effect.clone()).await.is_err());
        effect.target.resource = "INV-7".into();
        let id = self.store.propose(&lease, effect).await.unwrap();
        assert!(matches!(
            self.store.prepare_live(&lease, id).await.unwrap(),
            Preparation::WaitingReview
        ));
        let review = self
            .store
            .detail(&self.admin, task)
            .await
            .unwrap()
            .review
            .unwrap();
        assert_eq!(review.id, id);
        (task, review)
    }
}

async fn teams_actor(ledger: &Ledger, employee: Uuid) -> (Uuid, Uuid, Uuid) {
    use openemployee_domain::presets::Preset;
    use openemployee_store::{NewConnection, TeamsBinding, TeamsConfig};
    let Ledger { store, admin, .. } = ledger;
    let connection = store
        .register_connection(
            admin,
            NewConnection {
                team_id: None,
                label: "Intake".into(),
                provider: "teams".into(),
                credential: None,
                endpoint: Preset::Teams.default_endpoint().unwrap().into(),
                operations: Preset::Teams.operations(),
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let tenant = Uuid::new_v4();
    let actor = Uuid::new_v4();
    store
        .configure_teams(
            admin,
            connection,
            TeamsConfig {
                tenant,
                bot_app_id: Uuid::new_v4(),
                service_url: "https://example.invalid/fixture".into(),
                jwks_endpoint: None,
            },
        )
        .await
        .unwrap();
    store
        .bind_teams_actor(
            admin,
            connection,
            TeamsBinding {
                object_id: actor,
                employee_id: employee,
            },
        )
        .await
        .unwrap();
    (connection, tenant, actor)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn chat_withdrawal_fences_an_approved_invoice_at_dispatch(pool: sqlx::PgPool) {
    use openemployee_store::{Revocable, TeamsIntake, TeamsRoute};
    let ledger = Ledger::start(pool, "http://127.0.0.1:1").await;
    let Ledger {
        store, admin, seat, ..
    } = &ledger;
    let employee = store.add_employee(admin, "Reviewer").await.unwrap().id;
    store
        .set_requester(admin, *seat, employee, true)
        .await
        .unwrap();
    let (connection, tenant, actor) = teams_actor(&ledger, employee).await;
    store
        .route_teams(
            admin,
            connection,
            TeamsRoute {
                conversation: "billing".into(),
                seat_id: *seat,
            },
        )
        .await
        .unwrap();
    let task = store
        .intake_teams(TeamsIntake {
            connection,
            tenant,
            actor,
            conversation: "billing".into(),
            event_id: "request".into(),
            text: "Match this invoice.".into(),
        })
        .await
        .unwrap()
        .task_id;
    let (_, review) = ledger.review_task(task).await;
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let Preparation::Dispatch(permit) = store.prepare_live(&lease, review.id).await.unwrap() else {
        panic!("Expected the exact approved action")
    };
    store.recheck_write_dispatch(&lease, &permit).await.unwrap();
    store
        .revoke(admin, Revocable::Connection, connection)
        .await
        .unwrap();
    assert!(matches!(
        store.recheck_write_dispatch(&lease, &permit).await,
        Err(Error::Denied)
    ));
    assert_eq!(
        store
            .finish_live(&lease, *permit, ProviderResult::NotDispatched)
            .await
            .unwrap(),
        Step::Held { task_id: task }
    );
    // Withdrawal applies to the originating request, not the seat or invoice.
    let (other, fresh) = ledger.review().await;
    assert_ne!(other, task);
    store.approve(admin, fresh.id, &fresh.digest).await.unwrap();
    let direct = store.claim_live().await.unwrap().unwrap();
    assert_eq!(direct.task_id(), other);
    let Preparation::Dispatch(direct_permit) = store.prepare_live(&direct, fresh.id).await.unwrap()
    else {
        panic!("independent direct work must still be eligible");
    };
    store
        .recheck_write_dispatch(&direct, &direct_permit)
        .await
        .unwrap();
    assert_eq!(
        store.detail(admin, task).await.unwrap().task.state,
        "waiting"
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn openapi_changes_invalidate_pending_review_and_approved_dispatch(pool: sqlx::PgPool) {
    let ledger = Ledger::start(pool.clone(), "http://127.0.0.1:1").await;
    let (task, review) = ledger.review().await;
    let Ledger {
        store,
        admin,
        connection,
        ..
    } = &ledger;
    let change = |statement| sqlx::query(statement).bind(connection).execute(&pool);
    // Simulate in-place replacement outside the normal register/revoke flow.
    let changes = [
        (
            "UPDATE connections SET endpoint='http://127.0.0.1:2' WHERE id=$1",
            "UPDATE connections SET endpoint='http://127.0.0.1:1' WHERE id=$1",
        ),
        (
            "UPDATE connections SET secret=decode('010203','hex') WHERE id=$1",
            "UPDATE connections SET secret=NULL WHERE id=$1",
        ),
        (
            "UPDATE operations SET definition=jsonb_set(definition,'{arguments,status,allowed}', '[\"matched\"]') WHERE connection_id=$1",
            "UPDATE operations SET definition=jsonb_set(definition,'{arguments,status,allowed}', '[\"matched\",\"needs_review\"]') WHERE connection_id=$1",
        ),
        (
            "UPDATE eligible_bindings SET grant_spec=jsonb_set(grant_spec,'{resource}','\"INV-8\"') WHERE connection_id=$1",
            "UPDATE eligible_bindings SET grant_spec=jsonb_set(grant_spec,'{resource}','\"INV-7\"') WHERE connection_id=$1",
        ),
    ];
    for (modify, restore) in changes {
        change(modify).await.unwrap();
        assert!(store.detail(admin, task).await.unwrap().review.is_none());
        assert!(
            store
                .decisions(admin, Default::default())
                .await
                .unwrap()
                .items
                .is_empty()
        );
        assert!(
            store
                .approve(admin, review.id, &review.digest)
                .await
                .is_err()
        );
        change(restore).await.unwrap();
    }
    assert_eq!(
        store
            .decisions(admin, Default::default())
            .await
            .unwrap()
            .items[0]
            .task_id,
        task
    );
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    for (modify, restore) in changes {
        change(modify).await.unwrap();
        assert!(store.prepare_live(&lease, review.id).await.is_err());
        change(restore).await.unwrap();
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let Preparation::Dispatch(permit) = store.prepare_live(&lease, review.id).await.unwrap() else {
        panic!("expected the original reviewed request");
    };
    for (modify, restore) in changes {
        change(modify).await.unwrap();
        assert!(store.recheck_write_dispatch(&lease, &permit).await.is_err());
        change(restore).await.unwrap();
    }
    store.recheck_write_dispatch(&lease, &permit).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn openapi_receipt_commit_rechecks_authority_after_a_successful_readback(pool: sqlx::PgPool) {
    let ledger = Ledger::start(pool, "http://127.0.0.1:1").await;
    let (task, review) = ledger.review().await;
    let Ledger {
        store,
        admin,
        connection,
        ..
    } = &ledger;
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let Preparation::Dispatch(permit) = store.prepare_live(&lease, review.id).await.unwrap() else {
        panic!("expected the reviewed request");
    };
    store.recheck_write_dispatch(&lease, &permit).await.unwrap();
    let successful = ProviderResult::Verified {
        evidence: json!({"id":"INV-7","status":"matched"}),
    };
    // A final executor check is not enough if the connection is withdrawn
    // between readback and the transaction that publishes the receipt.
    store.recheck_record(&lease, &permit).await.unwrap();
    store
        .revoke(
            admin,
            openemployee_store::Revocable::Connection,
            *connection,
        )
        .await
        .unwrap();
    let attempt_id = permit.id();
    assert_eq!(
        store
            .finish_live(&lease, *permit, successful)
            .await
            .unwrap(),
        Step::Reconciliation {
            task_id: task,
            attempt_id
        }
    );
    let detail = store.detail(admin, task).await.unwrap();
    assert_eq!(detail.task.state, "needs_reconciliation");
    assert!(detail.receipts.is_empty());
    assert!(store.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn openapi_recovery_requires_the_same_record_and_never_replays_the_patch(pool: sqlx::PgPool) {
    let writes = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route(
        "/invoices/INV-7",
        get({
            let reads = reads.clone();
            move |headers: HeaderMap| {
                assert_eq!(headers["cache-control"], "no-cache");
                let n = reads.fetch_add(1, Ordering::SeqCst);
                async move {
                    let id = if n == 0 { "INV-8" } else { "INV-7" };
                    let code = if n == 1 {
                        StatusCode::PARTIAL_CONTENT
                    } else {
                        StatusCode::OK
                    };
                    let status = if n == 2 { "needs_review" } else { "matched" };
                    (
                        code,
                        Json(json!({"id":id,"status":status,"private_note":"omit"})),
                    )
                }
            }
        })
        .patch({
            let writes = writes.clone();
            move |Json(body): Json<Value>| {
                assert_eq!(body, json!({"status":"matched"}));
                writes.fetch_add(1, Ordering::SeqCst);
                async { StatusCode::ACCEPTED }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let ledger = Ledger::start(pool.clone(), &url).await;
    let (task, review) = ledger.review().await;
    let Ledger {
        store,
        admin,
        connection,
        ..
    } = &ledger;
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    let runtime = Runtime::new(Duration::from_secs(10)).unwrap();
    let Step::Reconciliation { attempt_id, .. } =
        Box::pin(runtime.step(store, None)).await.unwrap()
    else {
        panic!("the other invoice's matching status was not proof");
    };
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert!(matches!(
        Box::pin(runtime.step(&restarted, None)).await.unwrap(),
        Step::Idle
    ));
    sqlx::query("UPDATE connections SET endpoint=endpoint || '/other' WHERE id=$1")
        .bind(connection)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        runtime
            .reconcile(&restarted, admin, attempt_id, None)
            .await
            .is_err()
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    sqlx::query("UPDATE connections SET endpoint=$2 WHERE id=$1")
        .bind(connection)
        .bind(url)
        .execute(&pool)
        .await
        .unwrap();
    for _ in 0..2 {
        assert!(
            !runtime
                .reconcile(&restarted, admin, attempt_id, None)
                .await
                .unwrap()
        );
        let detail = store.detail(admin, task).await.unwrap();
        assert!(detail.receipts.is_empty() && detail.task.state == "needs_reconciliation");
    }
    assert!(
        runtime
            .reconcile(&restarted, admin, attempt_id, None)
            .await
            .unwrap()
    );
    let saved = store.detail(admin, task).await.unwrap();
    assert_eq!(saved.receipts.len(), 1);
    assert_eq!(
        saved.receipts[0].evidence,
        json!({"id":"INV-7","status":"matched"})
    );
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    assert_eq!(reads.load(Ordering::SeqCst), 4);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn openapi_revocation_during_patch_stops_the_following_get(pool: sqlx::PgPool) {
    let calls = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ledger = Ledger::start(
        pool.clone(),
        &format!("http://{}", listener.local_addr().unwrap()),
    )
    .await;
    let Ledger {
        store,
        admin,
        connection,
        ..
    } = &ledger;
    let app = Router::new().route(
        "/invoices/INV-7",
        get({
            let calls = calls.clone();
            move || {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Json(json!({"id":"INV-7","status":"matched"})) }
            }
        })
        .patch({
            let connection = *connection;
            let pool = pool.clone();
            let calls = calls.clone();
            move || {
                let pool = pool.clone();
                let calls = calls.clone();
                async move {
                    let revoked = sqlx::query(
                        "UPDATE eligible_bindings SET enabled=false WHERE connection_id=$1",
                    )
                    .bind(connection)
                    .execute(&pool)
                    .await
                    .unwrap();
                    assert_eq!(revoked.rows_affected(), 1);
                    calls.fetch_add(1, Ordering::SeqCst);
                    StatusCode::ACCEPTED
                }
            }
        }),
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (task, review) = ledger.review().await;
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    let runtime = Runtime::new(Duration::from_secs(10)).unwrap();
    let Step::Reconciliation { attempt_id, .. } =
        Box::pin(runtime.step(store, None)).await.unwrap()
    else {
        panic!("a possible write must remain visible after revocation");
    };
    assert!(
        runtime
            .reconcile(store, admin, attempt_id, None)
            .await
            .is_err()
    );
    assert!(store.detail(admin, task).await.unwrap().receipts.is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    server.abort();
}
