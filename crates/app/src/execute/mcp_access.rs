use super::*;
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
use openemployee_domain::RolePack;
use openemployee_store::{
    Human, NewConnection, Revocable, SeatBudget,
    mcp_access::{Change, Query, Tool},
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::sync::Notify;

struct Team {
    store: Store,
    admin: Human,
    owner: Human,
    connection: Uuid,
    seats: [Uuid; 2],
    scopes: [Uuid; 3],
}

#[test]
fn mcp_record_exposes_only_the_approved_fields_of_the_exact_resource() {
    let server: NewConnection =
        serde_json::from_str(include_str!("../../../../fixtures/mcp/order-lookup.json")).unwrap();
    let op = &server.operations[0];
    assert_eq!(op.effect_kind(), openemployee_domain::EffectKind::Write);
    let effect: Effect = serde_json::from_value(json!({"capability":"orders.lookup",
        "target":{"connection":Uuid::new_v4(),"resource":"ORD-42"},"arguments":{}}))
    .unwrap();
    let response = json!({"result":{"content":[{"type":"text","text":"unrelated"}],
        "structuredContent":{"order_id":"ORD-42","revision":"r3","packages":2,"status":"In transit",
            "delayed":false,"internal_notes":"not for disclosure"}}});
    let proof = op.mcp_record(&effect, &response).unwrap();
    assert_eq!(
        proof,
        json!({"resource":"ORD-42","provider_receipt":"r3",
        "fields":{"status":"In transit","packages":2,"delayed":false}})
    );
    for (field, value) in [
        ("order_id", json!("ORD-99")),
        ("status", json!(["In transit"])),
        ("revision", json!(" ")),
        ("delayed", Value::Null),
        ("packages", json!(2.5)),
        ("status", json!("a".repeat(4097))),
    ] {
        let mut bad = response.clone();
        bad["result"]["structuredContent"][field] = value;
        assert!(op.mcp_record(&effect, &bad).is_none());
    }
    for field in ["revision", "order_id", "packages"] {
        let mut bad = response.clone();
        bad["result"]["structuredContent"]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(op.mcp_record(&effect, &bad).is_none());
    }
    let mut error = response.clone();
    error["result"]["isError"] = json!(true);
    assert!(op.mcp_record(&effect, &error).is_none());
    let mut extra = proof.clone();
    extra["fields"]["internal_notes"] = json!("private");
    assert!(!op.valid_mcp_record(&effect, &extra));
    let mut wrong = proof;
    wrong["resource"] = json!("ORD-99");
    assert!(!op.valid_mcp_record(&effect, &wrong));
}

#[test]
fn mcp_record_requires_a_bound_resource_and_distinct_result_fields() {
    let server: NewConnection =
        serde_json::from_str(include_str!("../../../../fixtures/mcp/order-lookup.json")).unwrap();
    let op = &server.operations[0];
    op.validate().unwrap();
    let mut unbound = op.clone();
    unbound.mcp.as_mut().unwrap().resource_argument = None;
    assert!(unbound.validate().is_err());
    unbound.mcp = None;
    assert!(unbound.validate().is_err());
    for fields in [
        vec![],
        vec!["status", "status"],
        vec!["order_id"],
        vec!["revision"],
        vec!["nested/field"],
    ] {
        let mut bad = op.clone();
        bad.verification = Verification::McpRecord {
            resource_field: "order_id".into(),
            receipt_field: "revision".into(),
            fields: fields.into_iter().map(String::from).collect(),
        };
        assert!(bad.validate().is_err());
    }
}

#[test]
fn mcp_proof_must_come_from_the_tool_not_the_request_envelope() {
    let server: NewConnection = serde_json::from_str(include_str!(
        "../../../../fixtures/mcp/invoice-connection.json"
    ))
    .unwrap();
    let mut operation = server.operations[0].clone();
    operation.validate().unwrap();
    operation.path = vec![Segment::Resource];
    assert!(operation.validate().is_err());
    operation.path = server.operations[0].path.clone();
    for pointer in ["/id", "/jsonrpc", "/result", "/result/"] {
        operation.verification = Verification::Receipt {
            pointer: pointer.into(),
        };
        assert!(operation.validate().is_err());
        operation.verification = Verification::ResponseMatch {
            receipt: "/result/receipt".into(),
            pointer: pointer.into(),
            argument: "status".into(),
        };
        assert!(operation.validate().is_err());
    }
}

async fn setup(pool: sqlx::PgPool, endpoint: String) -> Team {
    let store = Store::from_pool(pool).await.unwrap();
    let admin = store
        .authenticate(&store.bootstrap("Orders", "Administrator").await.unwrap())
        .await
        .unwrap();
    let team = store.add_team(&admin, "Operations").await.unwrap().id;
    let lead = store
        .add_employee(&admin, "Operations lead")
        .await
        .unwrap()
        .id;
    store
        .add_membership(&admin, lead, team, "owner")
        .await
        .unwrap();
    let owner = store
        .authenticate(&store.employee_session(&admin, lead).await.unwrap())
        .await
        .unwrap();
    let model=store.register_model(&admin,serde_json::from_value(json!({
        "profile":{"label":"Local","endpoint":"http://127.0.0.1:1/model","model":"local","max_call_micros":0,
            "data":{"scope":"all_authorized"}}
    })).unwrap(),None).await.unwrap();
    let mut server: NewConnection = serde_json::from_str(include_str!(
        "../../../../fixtures/mcp/invoice-connection.json"
    ))
    .unwrap();
    server.endpoint = endpoint;
    server.team_id = Some(team);
    let mut alias = server.operations[0].clone();
    alias.capability = "orders.adjust".into();
    server.operations.push(alias.clone());
    alias.capability = "orders.archive".into();
    alias.mcp.as_mut().unwrap().name = "archive_invoice".into();
    server.operations.push(alias);
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json")).unwrap();
    role.capabilities = server
        .operations
        .iter()
        .map(|op| op.capability.clone())
        .collect();
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let connection = store
        .register_connection(&admin, server, None)
        .await
        .unwrap()
        .id;
    let mut scopes = vec![];
    for capability in &role.capabilities {
        let grant = serde_json::from_value(json!({"connection":connection,"capability":capability,
            "resource":"invoice-42","arguments":{"status":["matched"]}}))
        .unwrap();
        scopes.push(store.allow_binding(&admin, team, grant).await.unwrap());
    }
    let mut seats = vec![];
    for name in ["Jamie", "Casey"] {
        let config = serde_json::from_value(json!({"team_id":team,"name":name,"role":role.role,
            "mode":"supervised","bindings":scopes,"primary":model.id,"digest":digest}))
        .unwrap();
        seats.push(store.deploy(&admin, config).await.unwrap());
    }
    Team {
        store,
        admin,
        owner,
        connection,
        seats: seats.try_into().unwrap(),
        scopes: scopes.try_into().unwrap(),
    }
}

fn selection(tool: &Tool, enabled_bindings: Vec<Uuid>) -> Change {
    Change {
        connection_id: tool.connection_id,
        name: tool.name.clone(),
        expected_revision: tool.revision.clone(),
        enabled_bindings,
    }
}

impl Team {
    async fn tool(&self, seat: Uuid) -> Tool {
        self.store
            .mcp_tools(&self.owner, seat, Query::default())
            .await
            .unwrap()
            .items
            .into_iter()
            .find(|t| t.name == "update_invoice")
            .unwrap()
    }
    async fn reviewed(&self, seat: Uuid, key: &str) -> (Lease, Uuid) {
        let task = self
            .store
            .submit(&self.admin, seat, "Match the order", json!({}), key)
            .await
            .unwrap();
        let lease = self.store.claim_live().await.unwrap().unwrap();
        assert_eq!(task.id, lease.task_id());
        let effect=serde_json::from_value(json!({"capability":"billing.reconcile",
            "target":{"connection":self.connection,"resource":"invoice-42"},"arguments":{"status":"matched"}})).unwrap();
        let proposal = self.store.propose(&lease, effect).await.unwrap();
        assert!(matches!(
            self.store.prepare_live(&lease, proposal).await.unwrap(),
            Preparation::WaitingReview
        ));
        let pending = self
            .store
            .detail(&self.admin, task.id)
            .await
            .unwrap()
            .review
            .unwrap();
        self.store
            .approve(&self.admin, proposal, &pending.digest)
            .await
            .unwrap();
        (self.store.claim_live().await.unwrap().unwrap(), proposal)
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn legacy_mcp_definitions_never_reach_the_model_or_an_approved_dispatch(pool: sqlx::PgPool) {
    let f = setup(pool.clone(), "https://private.invalid/restricted".into()).await;
    let [first, second] = f.seats;
    f.store.company_budget(&f.admin, 0).await.unwrap();
    f.store
        .seat_budget(
            &f.admin,
            first,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let (lease, proposal) = f.reviewed(first, "before-upgrade").await;
    let (other, other_proposal) = f.reviewed(second, "before-upgrade-second").await;

    // Simulate earlier registrations without weakening the registration API.
    // Both were once valid for this deployment and have existing grants.
    sqlx::query(
        "UPDATE operations SET definition = CASE capability
           WHEN 'billing.reconcile' THEN jsonb_set(definition,'{path}','[{\"kind\":\"resource\"}]')
           WHEN 'orders.adjust' THEN jsonb_set(definition,'{verification,pointer}','\"/id\"')
           ELSE definition END WHERE connection_id=$1",
    )
    .bind(f.connection)
    .execute(&pool)
    .await
    .unwrap();
    let plan = f.store.plan_live(&lease).await.unwrap();
    let offered: Vec<_> = plan
        .tools
        .iter()
        .map(|t| t.grant.capability.as_str())
        .collect();
    let dynamic = f.store.prepare_live(&lease, proposal).await;
    sqlx::query(
        "UPDATE operations SET definition=(SELECT jsonb_set(definition, '{capability}', '\"billing.reconcile\"')
             FROM operations WHERE connection_id=$1 AND capability='orders.adjust')
         WHERE connection_id=$1 AND capability='billing.reconcile'",
    ).bind(f.connection).execute(&pool).await.unwrap();
    let envelope = f.store.prepare_live(&other, other_proposal).await;
    assert_eq!(
        (
            offered,
            matches!(dynamic, Err(Error::Denied)),
            matches!(envelope, Err(Error::Denied))
        ),
        (vec!["orders.archive"], true, true)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mcp_pages_count_visible_servers_and_preserve_removal_only_scopes(pool: sqlx::PgPool) {
    let f = setup(pool.clone(), "https://private.invalid/mcp".into()).await;
    let seat = f.seats[0];
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM connections WHERE id=$1")
        .bind(f.connection)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut servers = Vec::new();
    for n in 0..5 {
        let mut server: NewConnection = serde_json::from_str(include_str!(
            "../../../../fixtures/mcp/invoice-connection.json"
        ))
        .unwrap();
        server.team_id = Some(team);
        server.label = format!("Ledger {n}");
        let mut alias = server.operations[0].clone();
        alias.capability = "orders.adjust".into();
        server.operations.push(alias);
        servers.push(
            f.store
                .register_connection(&f.admin, server, None)
                .await
                .unwrap()
                .id,
        );
    }
    servers.sort();
    // Before, between and after visible groups: source denial, denied
    // capability, valid group, legacy operation, another denied source.
    for (index, id) in servers.iter().enumerate() {
        let capability = if index == 1 {
            "orders.adjust"
        } else {
            "billing.reconcile"
        };
        let grant = serde_json::from_value(json!({
            "connection":id,"capability":capability,"resource":"invoice-42"
        }))
        .unwrap();
        f.store.allow_binding(&f.admin, team, grant).await.unwrap();
    }
    sqlx::query(
        "UPDATE operations SET definition=jsonb_set(definition,'{verification,pointer}','\"/id\"')
        WHERE connection_id=$1",
    )
    .bind(servers[3])
    .execute(&pool)
    .await
    .unwrap();
    let sources =
        [servers[0], servers[4], f.connection].map(|id| format!("connection.{}", id.simple()));
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_capabilities":["orders.adjust"],"deny_model_sources":sources}))
        .bind(f.admin.id())
        .execute(&pool)
        .await
        .unwrap();
    let page = |after| {
        f.store.mcp_tools(
            &f.owner,
            seat,
            Query {
                after,
                limit: Some(1),
            },
        )
    };
    let mut expected = [servers[2], f.connection];
    expected.sort();
    let first = page(None).await.unwrap();
    assert_eq!(first.next_after, Some(expected[0]));
    let second = page(first.next_after).await.unwrap();
    assert_eq!(second.next_after, None);
    for (id, group) in expected.into_iter().zip([first, second]) {
        assert_eq!(group.items.len(), if id == f.connection { 2 } else { 1 });
        for tool in group.items {
            assert_eq!(tool.connection_id, id);
            assert!(
                tool.bindings
                    .iter()
                    .all(|b| b.enabled == (id == f.connection) && b.can_enable != b.enabled)
            );
        }
    }
    for name in ["update_invoice", "archive_invoice"] {
        let tool = f
            .store
            .mcp_tools(&f.owner, seat, Query::default())
            .await
            .unwrap()
            .items
            .into_iter()
            .find(|t| t.connection_id == f.connection && t.name == name)
            .unwrap();
        f.store
            .set_mcp_tools(&f.owner, seat, selection(&tool, vec![]))
            .await
            .unwrap();
    }
    let last = page(None).await.unwrap();
    assert_eq!(last.items.len(), 1);
    assert_eq!(last.items[0].connection_id, servers[2]);
    assert_eq!(last.next_after, None);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn disabling_during_initialize_fences_the_call_without_affecting_another_employee(
    pool: sqlx::PgPool,
) {
    let calls = Arc::new(AtomicUsize::new(0));
    let notifications = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let app=Router::new().route("/mcp",post({
        let notifications = notifications.clone();
        let (calls,started,resume)=(calls.clone(),started.clone(),resume.clone());
        move |Json(input):Json<Value>|{
            let notifications = notifications.clone();
            let (calls,started,resume)=(calls.clone(),started.clone(),resume.clone());
            async move {
                match input["method"].as_str().unwrap() {
                    "initialize"=>{
                        started.notify_one();
                        resume.notified().await;
                        Json(json!({"jsonrpc":"2.0","id":input["id"],"result":{
                            "protocolVersion":"2025-11-25","capabilities":{"tools":{}}
                        }})).into_response()
                    }
                    "notifications/initialized"=>{
                        notifications.fetch_add(1,Ordering::SeqCst);
                        StatusCode::ACCEPTED.into_response()
                    }
                    "tools/call"=>{
                        assert_eq!(input["params"],json!({"name":"update_invoice","arguments":{"status":"matched","record":"invoice-42"}}));
                        calls.fetch_add(1,Ordering::SeqCst);
                        Json(json!({"jsonrpc":"2.0","id":input["id"],"result":{"structuredContent":{"receipt":"match-42"}}})).into_response()
                    }
                    _=>StatusCode::BAD_REQUEST.into_response()
                }
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let f = setup(pool.clone(), endpoint).await;
    let [first, second] = f.seats;
    let runtime = Runtime::new(Duration::from_secs(10)).unwrap();
    let (lease, proposal) = f.reviewed(first, "check").await;
    let tool = f.tool(first).await;
    assert_eq!(tool.bindings.len(), 2);
    let turn_off = async {
        tokio::time::timeout(Duration::from_secs(8), started.notified())
            .await
            .unwrap();
        f.store
            .set_mcp_tools(&f.owner, first, selection(&tool, vec![]))
            .await
            .unwrap();
        let disabled = f.tool(first).await;
        assert!(disabled.bindings.iter().all(|b| !b.enabled));
        assert!(matches!(
            f.store
                .set_mcp_tools(&f.owner, first, selection(&disabled, vec![f.scopes[0]]))
                .await,
            Err(Error::Conflict(_))
        ));
        resume.notify_one();
    };
    let (step, ()) = tokio::join!(
        Box::pin(runtime.dispatch_proposal(&f.store, &lease, None, proposal)),
        turn_off
    );
    assert!(matches!(step.unwrap(), Step::Held { .. }));
    assert_eq!(notifications.load(Ordering::SeqCst), 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT outcome FROM attempts WHERE proposal_id=$1")
            .bind(proposal)
            .fetch_one(&pool)
            .await
            .unwrap(),
        "rejected"
    );
    assert!(f.tool(second).await.bindings.iter().all(|b| b.enabled));
    let (lease, proposal) = f.reviewed(second, "other").await;
    resume.notify_one();
    assert!(matches!(
        Box::pin(runtime.dispatch_proposal(&f.store, &lease, None, proposal))
            .await
            .unwrap(),
        Step::Verified { .. }
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(notifications.load(Ordering::SeqCst), 1);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mcp_call_that_outlives_team_approval_requires_reconciliation(pool: sqlx::PgPool) {
    let calls = Arc::new(AtomicUsize::new(0));
    let sent = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let app = Router::new().route(
        "/mcp",
        post({
            let (calls, sent, resume) = (calls.clone(), sent.clone(), resume.clone());
            move |Json(input): Json<Value>| {
                let (calls, sent, resume) = (calls.clone(), sent.clone(), resume.clone());
                async move {
                    let result = match input["method"].as_str().unwrap() {
                        "initialize" => {
                            json!({"protocolVersion":"2025-11-25","capabilities":{"tools":{}}})
                        }
                        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
                        "tools/call" => {
                            calls.fetch_add(1, Ordering::SeqCst);
                            sent.notify_one();
                            resume.notified().await;
                            json!({"structuredContent":{"receipt":"match-42"}})
                        }
                        _ => return StatusCode::BAD_REQUEST.into_response(),
                    };
                    Json(json!({"jsonrpc":"2.0","id":input["id"],"result":result})).into_response()
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let f = setup(
        pool.clone(),
        format!("http://{}", listener.local_addr().unwrap()),
    )
    .await;
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let runtime = Runtime::new(Duration::from_secs(10)).unwrap();
    let (lease, proposal) = f.reviewed(f.seats[0], "late").await;
    let withdraw = async {
        tokio::time::timeout(Duration::from_secs(8), sent.notified())
            .await
            .unwrap();
        f.store
            .revoke(&f.admin, Revocable::Binding, f.scopes[0])
            .await
            .unwrap();
        resume.notify_one();
    };
    let (step, ()) = tokio::join!(
        Box::pin(runtime.dispatch_proposal(&f.store, &lease, None, proposal)),
        withdraw
    );
    server.abort();
    assert!(matches!(step.unwrap(), Step::Reconciliation { .. }));
    let restarted = Store::from_pool(pool).await.unwrap();
    assert!(matches!(
        Box::pin(runtime.step(&restarted, None)).await.unwrap(),
        Step::Idle
    ));
    let detail = restarted.detail(&f.admin, lease.task_id()).await.unwrap();
    assert!(detail.receipts.is_empty());
    assert_eq!(detail.task.state, "needs_reconciliation");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn mcp_access_is_reviewed_per_server_tool_and_employee(pool: sqlx::PgPool) {
    let f = setup(pool.clone(), "https://private.invalid/restricted".into()).await;
    let first = f.seats[0];
    let [invoice, alias, sibling] = f.scopes;
    let initial = f.tool(first).await;
    let body = serde_json::to_string(&initial).unwrap();
    assert!(
        !body.contains("private.invalid")
            && !body.contains("matched")
            && !body.contains("structuredContent")
    );
    let save = |change| f.store.set_mcp_tools(&f.owner, first, change);
    assert!(matches!(
        save(selection(&initial, vec![sibling])).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        save(selection(&initial, vec![invoice, invoice])).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        f.store
            .set_mcp_tools(&f.owner, f.seats[1], selection(&initial, vec![]))
            .await,
        Err(Error::Conflict(_))
    ));
    let (left, right) = tokio::join!(
        save(selection(&initial, vec![])),
        save(selection(&initial, vec![alias]))
    );
    assert!(matches!(
        (left, right),
        (Ok(()), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(()))
    ));
    let now = f.tool(first).await;
    save(selection(&now, vec![])).await.unwrap();
    let disabled = f.tool(first).await;
    assert!(disabled.bindings.iter().all(|b| !b.enabled));
    let catalog = f
        .store
        .seat_tools(&f.owner, first, Default::default())
        .await
        .unwrap();
    assert_eq!(
        catalog.items.iter().map(|t| t.id).collect::<Vec<_>>(),
        [sibling]
    );
    save(selection(&disabled, vec![invoice, alias]))
        .await
        .unwrap();
    assert!(matches!(
        save(selection(&initial, vec![])).await,
        Err(Error::Conflict(_))
    ));
    let active = f.tool(first).await;
    f.store
        .revoke(&f.admin, Revocable::Binding, alias)
        .await
        .unwrap();
    assert!(matches!(
        save(selection(&active, vec![])).await,
        Err(Error::Conflict(_))
    ));
    let left = f.tool(first).await;
    assert_eq!(left.bindings.len(), 1);
    assert!(matches!(
        save(selection(&left, vec![alias])).await,
        Err(Error::Denied)
    ));
    save(selection(&left, vec![])).await.unwrap();
    let add = f.tool(first).await;
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"require_release_signoff":true}))
        .bind(f.admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        save(selection(&add, vec![invoice])).await,
        Err(Error::Conflict(_))
    ));
    let pending = f.tool(first).await;
    assert!(pending.require_release_signoff);
    save(selection(&pending, vec![invoice])).await.unwrap();
    let seat = f
        .store
        .directory(&f.admin)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.id == first)
        .unwrap();
    assert!(seat.paused && seat.release_pending);
    assert!(f.store.pause_seat(&f.owner, first, false).await.is_err());
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(2,$1,$2)")
        .bind(json!({"deny_capabilities":["billing.reconcile"]}))
        .bind(f.admin.id())
        .execute(&pool)
        .await
        .unwrap();
    let blocked = f.tool(first).await;
    assert!(blocked.bindings[0].enabled && !blocked.bindings[0].can_enable);
    save(selection(&blocked, vec![])).await.unwrap();
    assert!(
        f.store
            .mcp_tools(&f.owner, first, Query::default())
            .await
            .unwrap()
            .items
            .iter()
            .all(|t| t.name != "update_invoice")
    );
    assert!(matches!(
        save(selection(&blocked, vec![invoice])).await,
        Err(Error::Conflict(_))
    ));
    let changes: Vec<Value> =
        sqlx::query_scalar("SELECT detail FROM history WHERE event='seat.mcp_tool_changed'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        changes
            .iter()
            .all(|d| d["seat_id"] == json!(first) && !d.to_string().contains("invoice-42"))
    );
}
