use super::*;
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};

const PENDING: &str = "2026-03-15T10:02:00Z";
const TARGET: &str = "4/52";
const FIRST_RESPONSE: &str = "2026-03-15T12:00:00Z";

#[derive(Default)]
struct Desk {
    ticket: Value,
    agent: Value,
    reads: usize,
    agents: usize,
    writes: Vec<Value>,
    timeout: bool,
    revoke_during_agent: Option<(Store, Human, Uuid)>,
    revoke: Option<(sqlx::PgPool, Uuid)>,
}

type Shared = Arc<Mutex<Desk>>;

fn auth(headers: &HeaderMap) {
    assert_eq!(
        headers["authorization"],
        format!("Basic {}", STANDARD.encode(format!("{TOKEN}:X")))
    );
    assert_eq!(headers["accept"], "application/json");
}

async fn get_agent(State(desk): State<Shared>, headers: HeaderMap) -> Json<Value> {
    auth(&headers);
    assert_eq!(headers["cache-control"], "no-cache");
    let (agent, revoke) = {
        let mut data = desk.lock().unwrap();
        data.agents += 1;
        (data.agent.clone(), data.revoke_during_agent.take())
    };
    if let Some((db, admin, connection)) = revoke {
        db.revoke(
            &admin,
            openemployee_store::Revocable::Connection,
            connection,
        )
        .await
        .unwrap();
    }
    Json(agent)
}

async fn get_ticket(State(desk): State<Shared>, headers: HeaderMap) -> Json<Value> {
    auth(&headers);
    let (result, hook) = {
        let mut data = desk.lock().unwrap();
        data.reads += 1;
        (data.ticket.clone(), data.revoke.take())
    };
    if let Some((pool, connection)) = hook {
        sqlx::query("UPDATE eligible_bindings SET enabled=false WHERE connection_id=$1 AND capability='support.case.assign'")
            .bind(connection).execute(&pool).await.unwrap();
    }
    Json(result)
}

async fn update(
    State(desk): State<Shared>,
    headers: HeaderMap,
    Json(change): Json<Value>,
) -> Response {
    auth(&headers);
    let mut data = desk.lock().unwrap();
    data.writes.push(change.clone());
    match data.writes.len() {
        1 => {
            assert_eq!(change, json!({"responder_id":38}));
            data.ticket["responder_id"] = json!(38);
            data.ticket["updated_at"] = json!(UPDATED);
        }
        2 => {
            assert_eq!(change, json!({"status":3}));
            data.ticket["status"] = json!(3);
            data.ticket["updated_at"] = json!(PENDING);
        }
        _ => panic!("unexpected retry"),
    }
    if data.timeout {
        // The provider committed, but the first read-back is from another
        // group's ticket. Only an exact later read can settle the attempt.
        data.ticket["group_id"] = json!(5);
        return StatusCode::GATEWAY_TIMEOUT.into_response();
    }
    Json(data.ticket.clone()).into_response()
}

async fn arrange(pool: sqlx::PgPool, responder: u64) -> (Run, Shared) {
    let state = Arc::new(Mutex::new(Desk {
        ticket: json!({"id":52,"group_id":4,"subject":"Export stalled","responder_id":null,
            "status":2,"priority":3,"spam":false,"requester_id":22,
            "description_text":"Private content","cc_emails":["internal@example.invalid"],
            "attachments":[{"attachment_url":"https://private.invalid/"}],
            "updated_at":ORIGINAL,"fr_due_by":FIRST_RESPONSE}),
        agent: json!({"id":38,"group_ids":[4,8],"type":"support_agent","available":false,
            "contact":{"active":true,"email":"person@example.invalid"}}),
        ..Default::default()
    }));
    let app = Router::new()
        .route("/api/v2/agents/38", get(get_agent))
        .route("/api/v2/tickets/52", get(get_ticket).put(update))
        .with_state(state.clone());
    let run=Run::start(pool,app,Preset::Freshdesk,"/api/v2",SUPPORT,TARGET,json!([
        {"capability":"support.case.read","resource":TARGET,"arguments":{}},
        {"capability":"support.case.assign","resource":TARGET,"arguments":{"responder_id":responder,"updated_at":ORIGINAL}},
        {"capability":"support.case.pending","resource":TARGET,"arguments":{"responder_id":38,"status":3,"updated_at":UPDATED}}
    ])).await;
    (run, state)
}

async fn read(run: &Run) {
    assert_eq!(
        run.verified().await,
        json!({"id":52,"group_id":4,"subject":"Export stalled",
        "responder_id":null,"priority":3,"status":2,"updated_at":ORIGINAL,"fr_due_by":FIRST_RESPONSE})
    );
}

write_faults!(write_assign, "support.case.assign", |pool| {
    let (run, _) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    (run, 3, "/api/v2/tickets/52".into())
});

write_faults!(write_pending, "support.case.pending", |pool| {
    let (run, _) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    assert_eq!(run.verified().await["responder_id"], 38);
    run.approve().await;
    (run, 3, "/api/v2/tickets/52".into())
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_assigns_and_marks_pending_only_after_independent_reviews(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    assert!(state.lock().unwrap().writes.is_empty());
    assert_eq!(
        run.verified().await,
        json!({"id":52,"group_id":4,"status":2,"responder_id":38,"updated_at":UPDATED})
    );
    run.approve().await;
    assert_eq!(state.lock().unwrap().writes.len(), 1);
    assert_eq!(
        run.verified().await,
        json!({"id":52,"group_id":4,"status":3,"responder_id":38,"updated_at":PENDING})
    );
    run.finish().await;
    let data = state.lock().unwrap();
    assert_eq!((data.reads, data.agents), (5, 2));
    assert_eq!(
        data.writes,
        [json!({"responder_id":38}), json!({"status":3})]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_interrupted_pending_requires_the_reviewed_responder(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    assert_eq!(run.verified().await["responder_id"], 38);
    run.approve().await;
    let route = "/api/v2/tickets/52";
    let (runtime, db, id) = run.interrupted(3, route).await;
    site.lock().unwrap().ticket["responder_id"] = json!(39);
    assert!(
        !runtime
            .reconcile(&db, &run.admin, id, Some(&run.key))
            .await
            .unwrap()
    );
    site.lock().unwrap().ticket["responder_id"] = json!(38);
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        json!({"id":52,"group_id":4,"status":3,"responder_id":38,"updated_at":PENDING})
    );
    assert_eq!(
        site.lock().unwrap().writes,
        [json!({"responder_id":38}), json!({"status":3})]
    );
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_refuses_to_contact_an_unapproved_responder(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, 39).await;
    read(&run).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let data = state.lock().unwrap();
    assert_eq!((data.reads, data.agents, data.writes.len()), (1, 0, 0));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_membership_changes_stop_the_write_even_after_review(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    state.lock().unwrap().agent["group_ids"] = json!([8]);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let data = state.lock().unwrap();
    assert_eq!((data.agents, data.writes.len()), (1, 0));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_binding_revocation_during_preflight_cancels_dispatch(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool.clone(), 38).await;
    read(&run).await;
    run.approve().await;
    state.lock().unwrap().revoke = Some((pool, run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(state.lock().unwrap().writes.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_revocation_during_agent_lookup_stops_the_next_ticket_read(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    state.lock().unwrap().revoke_during_agent =
        Some((run.store.clone(), run.admin.clone(), run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let data = state.lock().unwrap();
    assert_eq!((data.reads, data.agents, data.writes.len()), (1, 1, 0));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_lost_response_reconciles_exact_ticket_once_without_a_repeat(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    state.lock().unwrap().timeout = true;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("cross-group result was accepted")
    };
    assert_eq!(run.step().await, Step::Idle);
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    assert!(!reconcile().await.unwrap());
    state.lock().unwrap().ticket["group_id"] = json!(4);
    for (field, wrong) in [
        ("id", json!(53)),
        ("responder_id", json!(39)),
        ("status", json!(3)),
        ("updated_at", json!(ORIGINAL)),
        ("spam", json!(true)),
    ] {
        let original = std::mem::replace(&mut state.lock().unwrap().ticket[field], wrong);
        assert!(!reconcile().await.unwrap(), "{field}");
        state.lock().unwrap().ticket[field] = original;
    }
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(
        run.receipt(attempt_id).await,
        json!({"id":52,"group_id":4,"status":2,"responder_id":38,"updated_at":UPDATED})
    );
    let data = state.lock().unwrap();
    assert_eq!(data.writes, [json!({"responder_id":38})]);
    assert_eq!(data.agents, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_no_pending_update_after_an_intervening_reassignment(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    run.verified().await;
    run.approve().await;
    // Even if the source's second-resolution timestamp did not advance, a
    // different responder must stop the reviewed Pending transition.
    state.lock().unwrap().ticket["responder_id"] = json!(42);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(state.lock().unwrap().writes, [json!({"responder_id":38})]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_does_not_publish_a_reflected_basic_header(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, 38).await;
    state.lock().unwrap().ticket["subject"] =
        json!(format!("Basic {}", STANDARD.encode(format!("{TOKEN}:X"))));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
}

#[test]
fn freshdesk_does_not_take_over_edited_assigned_closed_or_deleted_tickets() {
    let effect = Effect {
        capability: "support.case.assign".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: TARGET.into(),
        },
        arguments: [
            ("responder_id".into(), json!(38)),
            ("updated_at".into(), json!(ORIGINAL)),
        ]
        .into(),
    };
    let ticket = json!({"id":52,"group_id":4,"responder_id":null,"status":2,"updated_at":ORIGINAL,"spam":false});
    for (field, value) in [
        ("id", json!(53)),
        ("responder_id", json!(38)),
        ("responder_id", json!(44)),
        ("updated_at", json!(UPDATED)),
        ("status", json!(3)),
        ("status", json!(4)),
        ("status", json!(5)),
        ("status", json!(6)),
        ("spam", json!(true)),
        ("deleted", json!(true)),
        ("group_id", json!(9)),
    ] {
        let mut copy = ticket.clone();
        copy[field] = value;
        assert!(
            !super::super::freshdesk::can_change(&copy, &effect),
            "{field}"
        );
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    let route = "/api/v2/tickets/52";
    let (runtime, db, id) = run.interrupted(3, route).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        json!({"id":52,"group_id":4,"status":2,"responder_id":38,"updated_at":UPDATED})
    );
    assert_eq!(site.lock().unwrap().writes, [json!({"responder_id":38})]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = arrange(pool, 38).await.0;
    let evidence = run
        .interrupted_read(1, "/api/v2/tickets/52", "support.case.read")
        .await;
    assert_eq!(evidence["group_id"], 4);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, state) = arrange(pool, 38).await;
    read(&run).await;
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], UPDATED);
    let assigned = state.lock().unwrap().ticket.clone();
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], PENDING);
    run.old_replica_after_write(1, "/api/v2/tickets/52", assigned)
        .await;
    assert_eq!(state.lock().unwrap().writes.len(), 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_stale_worker_read(pool: sqlx::PgPool) {
    let run = arrange(pool, 38).await.0;
    run.stale_read(
        1,
        "/api/v2/tickets/52",
        "/updated_at",
        json!("2026-03-15T09:59:00Z"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = arrange(pool, 38).await.0;
    let evidence = run
        .retry_worker_read(1, "/api/v2/tickets/52", "/id", json!(53))
        .await;
    assert_eq!(evidence["group_id"], 4);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn freshdesk_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = arrange(pool, 38).await.0;
    run.revoke_read(1, "/api/v2/tickets/52").await;
}
