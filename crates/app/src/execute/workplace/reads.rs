//! Native workplace reads through the adapter and receipt transaction.
use super::*;
use openemployee_store::{Revocable, TaskWait};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn drive_version_cannot_regress(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::Drive, Check::Revisions)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn graph_etag_is_opaque_but_stable(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::GraphFile, Check::Revisions)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn drive_source_restricted_before_receipt(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::Drive, Check::Source)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn graph_connection_revoked_before_receipt(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::GraphFile, Check::Connection)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn graph_message_binding_revoked_before_receipt(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::GraphMessage, Check::Binding)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gmail_message_source_restricted_before_receipt(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::Gmail, Check::Source)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn graph_event_source_restricted_before_receipt(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::GraphEvent, Check::Source)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn google_event_source_restricted_before_receipt(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::GoogleEvent, Check::Source)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn google_event_binding_revoked_before_receipt(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::GoogleEvent, Check::Binding)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn graph_event_connection_revoked_before_receipt(pool: sqlx::PgPool) {
    Box::pin(run(pool, Item::GraphEvent, Check::Connection)).await;
}

enum Item {
    GraphFile,
    Drive,
    GraphMessage,
    Gmail,
    GraphEvent,
    GoogleEvent,
}

enum Check {
    Revisions,
    Source,
    Connection,
    Binding,
}

async fn run(pool: sqlx::PgPool, subject: Item, check: Check) {
    let (preset, path, route, revisions, mut item) = match subject {
        Item::GraphFile => (
            Preset::MicrosoftGraph,
            "/graph/v1.0",
            "/graph/v1.0/me/drive/items/check-7",
            Some(("eTag", "z", "a")),
            json!({"id":"check-7","name":"Checklist","size":19,"file":{"mimeType":"text/plain"}}),
        ),
        Item::Drive => (
            Preset::GoogleDrive,
            "/drive/v3",
            "/drive/v3/files/check-7",
            Some(("version", "10", "11")),
            json!({"id":"check-7","name":"Checklist","size":"19","mimeType":"text/plain","trashed":false}),
        ),
        Item::GraphMessage => (
            Preset::MicrosoftGraph,
            "/graph/v1.0",
            "/graph/v1.0/me/messages/remit-7",
            None,
            json!({"id":"remit-7","isDraft":false,"body":{"content":"Invoice INV-7"}}),
        ),
        Item::Gmail => (
            Preset::GoogleGmail,
            "/gmail/v1",
            "/gmail/v1/users/me/messages/remit-7",
            None,
            json!({"id":"remit-7","labelIds":["INBOX"],"snippet":"Invoice INV-7"}),
        ),
        Item::GraphEvent => (
            Preset::MicrosoftGraph,
            "/graph/v1.0",
            "/graph/v1.0/me/events/start-7",
            None,
            json!({"id":"start-7","subject":"Onboarding","isCancelled":false}),
        ),
        Item::GoogleEvent => (
            Preset::GoogleCalendar,
            "/calendar/v3",
            "/calendar/v3/calendars/primary/events/start-7",
            None,
            json!({"id":"start-7","summary":"Onboarding","status":"confirmed"}),
        ),
    };
    let (role, capability) = match subject {
        Item::GraphFile | Item::Drive => (
            include_str!("../../../../../fixtures/roles/operations.json"),
            "file.metadata.read",
        ),
        Item::GraphMessage | Item::Gmail => (
            include_str!("../../../../../fixtures/roles/billing.json"),
            "mail.message.read",
        ),
        Item::GraphEvent | Item::GoogleEvent => (
            include_str!("../../../../../fixtures/roles/operations.json"),
            "calendar.event.read",
        ),
    };
    let reply = Arc::new(Mutex::new(item.clone()));
    let data = reply.clone();
    let app = Router::new().route(
        route,
        get(move || {
            let item = data.lock().unwrap().clone();
            async move { Json(item) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Operations", "Operator").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let requester = cycle::employee(&store, &admin, "Requester").await;
    let team = store.add_team(&admin, "Reference company").await.unwrap();
    let primary = workplace_model(&store, &admin, &root).await;
    let connection = bind_provider(&store, &admin, &root, preset, path).await;
    let mut role: RolePack = serde_json::from_str(role).unwrap();
    if matches!(subject, Item::GraphEvent | Item::GoogleEvent) {
        // This fixture publishes a read-only calendar role; it cannot schedule a meeting.
        role.capabilities = vec![capability.into()];
    }
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let effect = Effect {
        capability: capability.into(),
        target: openemployee_domain::Target {
            connection,
            resource: item["id"].as_str().unwrap().into(),
        },
        arguments: Default::default(),
    };
    let grant = store
        .allow_binding(
            &admin,
            team.id,
            Grant {
                capability: effect.capability.clone(),
                connection,
                resource: effect.target.resource.clone(),
                include_children: false,
                require_review: false,
                expires_at: None,
                arguments: Default::default(),
            },
        )
        .await
        .unwrap();
    let seat = cycle::deploy(
        &store,
        &admin,
        Deploy {
            team_id: team.id,
            name: role.title,
            role: role.role,
            digest,
            mode: Mode::Supervised,
            primary,
            fallback: None,
            bindings: [grant].into(),
            company_requests: false,
        },
    )
    .await;
    store
        .set_requester(&admin, seat, requester.id(), true)
        .await
        .unwrap();
    let task = store
        .submit(
            &requester,
            seat,
            "Check the source item",
            json!({}),
            "check-source",
        )
        .await
        .unwrap()
        .id;
    let runtime = Runtime::new(Duration::from_secs(5)).unwrap();
    let read = async |value: Value| {
        *reply.lock().unwrap() = value;
        let lease = store.claim_live().await.unwrap().unwrap();
        let id = store.propose(&lease, effect.clone()).await.unwrap();
        runtime
            .dispatch_proposal(&store, &lease, None, id)
            .await
            .unwrap()
    };
    assert!(matches!(read(item.clone()).await, Step::Verified { .. }));
    let unversioned = item.clone();
    if let Some((field, version, _)) = revisions {
        item[field] = json!(version);
    }
    assert!(matches!(read(item.clone()).await, Step::Verified { .. }));
    let prior = store.detail(&admin, task).await.unwrap().receipts;
    assert_eq!(prior.len(), 2);
    let held = Step::Held { task_id: task };
    let verify_held = async || {
        assert!(store.claim_live().await.unwrap().is_none());
        let detail = store.detail(&admin, task).await.unwrap();
        assert_eq!(detail.receipts.len(), prior.len());
        for (kept, original) in detail.receipts.iter().zip(&prior) {
            assert_eq!(kept.attempt_id, original.attempt_id);
            assert_eq!(kept.evidence, original.evidence);
        }
        detail
    };
    match check {
        Check::Revisions => {
            let (field, _, next) = revisions.unwrap();
            let mut renamed = item.clone();
            renamed["name"] = json!("Other");
            let mut resized = item.clone();
            let mut retyped = item.clone();
            let mime = if matches!(preset, Preset::GoogleDrive) {
                resized["size"] = json!("20");
                "/mimeType"
            } else {
                resized["size"] = json!(20);
                "/file/mimeType"
            };
            *retyped.pointer_mut(mime).unwrap() = json!("image/png");
            let mut conflicts = vec![renamed, resized, retyped, unversioned];
            if matches!(preset, Preset::GoogleDrive) {
                let mut stale = item.clone();
                stale[field] = json!("9");
                conflicts.insert(0, stale);
            }
            for record in conflicts {
                assert_eq!(read(record).await, held);
                let detail = verify_held().await;
                assert_eq!(detail.wait, Some(TaskWait::ConflictingRead));
                store
                    .retry_held(&admin, task, detail.task.revision)
                    .await
                    .unwrap();
            }
            assert!(matches!(read(item.clone()).await, Step::Verified { .. }));
            // Missing optional size is not a contradiction, and MIME type
            // names are case insensitive.
            let mut equivalent = item.clone();
            equivalent.as_object_mut().unwrap().remove("size");
            *equivalent.pointer_mut(mime).unwrap() = json!("TEXT/PLAIN");
            assert!(matches!(read(equivalent).await, Step::Verified { .. }));
            item[field] = json!(next);
            item["name"] = json!("Updated checklist");
            assert!(matches!(read(item).await, Step::Verified { .. }));
            let detail = store.detail(&admin, task).await.unwrap();
            assert!(detail.wait.is_none());
            assert_eq!(detail.receipts.len(), 5);
        }
        Check::Source | Check::Connection | Check::Binding => {
            // Withdraw access after a successful HTTP response, before commit.
            let lease = store.claim_live().await.unwrap().unwrap();
            let id = store.propose(&lease, effect.clone()).await.unwrap();
            let Preparation::Dispatch(permit) = store.prepare_live(&lease, id).await.unwrap()
            else {
                panic!("expected dispatch for {capability}");
            };
            let result = runtime.exchange(&store, &lease, &permit, None).await;
            assert!(matches!(result, ProviderResult::Verified { .. }));
            if matches!(check, Check::Binding) {
                store
                    .revoke(&admin, Revocable::Binding, grant)
                    .await
                    .unwrap();
            } else if matches!(check, Check::Connection) {
                store
                    .revoke(&admin, Revocable::Connection, connection)
                    .await
                    .unwrap();
            } else {
                sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
                    .bind(json!({"deny_model_sources":[format!("connection.{}", connection.simple())]}))
                    .bind(admin.id()).execute(store.postgres()).await.unwrap();
            }
            assert_eq!(
                store.finish_live(&lease, *permit, result).await.unwrap(),
                held
            );
            let detail = verify_held().await;
            if matches!(check, Check::Source) {
                store
                    .retry_held(&admin, task, detail.task.revision)
                    .await
                    .unwrap();
                let lease = store.claim_live().await.unwrap().unwrap();
                let id = store.propose(&lease, effect.clone()).await.unwrap();
                assert!(matches!(
                    store.prepare_live(&lease, id).await,
                    Err(Error::Denied)
                ));
                sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(2,'{}',$1)")
                    .bind(admin.id()).execute(store.postgres()).await.unwrap();
                assert!(matches!(
                    runtime
                        .dispatch_proposal(&store, &lease, None, id)
                        .await
                        .unwrap(),
                    Step::Verified { .. }
                ));
                assert_eq!(store.detail(&admin, task).await.unwrap().receipts.len(), 3);
            }
        }
    }
    server.abort();
}
