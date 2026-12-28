use super::*;
use axum::extract::Query;
use std::collections::BTreeMap;

const PROJECT: &str = include_str!("../../../../../../fixtures/roles/project-coordination.json");

fn task() -> Value {
    json!({"data":{"gid":"301","resource_type":"task","resource_subtype":"default_task","name":"Handoff",
        "completed":false,"assignee":null,"modified_at":ORIGINAL,"notes":"Private instructions"}})
}

async fn arrange(pool: sqlx::PgPool, assignee: &str) -> (Run, Arc<Mutex<Value>>) {
    fixture(pool, assignee, None).await
}

async fn pending_read(
    pool: sqlx::PgPool,
    assignee: &str,
    pause: Option<Arc<PauseReply>>,
) -> (Run, Arc<Mutex<Value>>) {
    let item = Arc::new(Mutex::new(task()));
    let app=Router::new().route("/api/1.0/tasks/301",get({
        let item=item.clone();
        move |headers:HeaderMap,Query(query):Query<BTreeMap<String,String>>|async move {
            authenticated_call(&headers);
            assert_eq!(query, BTreeMap::from([("opt_fields".into(),
                "gid,resource_type,resource_subtype,name,completed,modified_at,assignee.gid".into())]));
            Json(item.lock().unwrap().clone())
        }
    }).put({
        let item=item.clone();
        move |headers:HeaderMap,Json(change):Json<Value>|async move {
            authenticated_call(&headers);
            assert_eq!(change,json!({"data":{"assignee":"912"}}));
            let output={
                let mut record=item.lock().unwrap();
                let writes=record["writes"].as_u64().unwrap_or(0);
                record["writes"]=json!(writes+1);
                record["data"]["assignee"]=json!({"gid":"912","name":"Private name"});
                record["data"]["modified_at"]=json!(UPDATED);
                Json(record.clone())
            };
            if let Some(gate)=pause{gate.after_change().await;}
            output
        }
    }));
    let run=Run::start(pool,app,Preset::Asana,"/api/1.0",PROJECT,"301",json!([
        {"capability":"project.task.read","resource":"301","arguments":{}},
        {"capability":"project.task.assign","resource":"301","arguments":{"assignee":assignee,"modified_at":ORIGINAL}}
    ])).await;
    (run, item)
}

async fn fixture(
    pool: sqlx::PgPool,
    assignee: &str,
    pause: Option<Arc<PauseReply>>,
) -> (Run, Arc<Mutex<Value>>) {
    let (run, item) = pending_read(pool, assignee, pause).await;
    assert_eq!(
        run.verified().await,
        json!({"data":{"gid":"301","resource_subtype":"default_task","name":"Handoff",
        "completed":false,"assignee":null,"modified_at":ORIGINAL}})
    );
    (run, item)
}

write_faults!(write_assign, "project.task.assign", |pool| {
    let (run, _) = arrange(pool, "912").await;
    run.approve().await;
    (run, 2, "/api/1.0/tasks/301".into())
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_assigns_only_an_approved_owner(pool: sqlx::PgPool) {
    let (run, _) = arrange(pool, "912").await;
    run.approve().await;
    assert_eq!(
        run.verified().await,
        json!({"data":{"gid":"301","assignee":{"gid":"912"},"modified_at":UPDATED}})
    );
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn approval_interrupts_study_before_assignment_even_if_closed_without_dispatch(
    pool: sqlx::PgPool,
) {
    let (run, item) = arrange(pool, "912").await;
    let s = &run.store;
    assert_eq!(
        run.step().await,
        Step::AwaitingApproval { task_id: run.task }
    );
    let detail = s.detail(&run.admin, run.task).await.unwrap();
    let review = detail.review.unwrap();
    let seat = detail.task.seat_id;
    let (study, meter) = crate::execute::tests::start_tracker_study(s, &run.admin, seat).await;
    assert!(s.approve(&run.admin, review.id, "old").await.is_err());
    assert_eq!(
        s.study_status(&run.admin, seat).await.unwrap()["history"][0]["state"],
        "reading"
    );
    s.approve(&run.admin, review.id, &review.digest)
        .await
        .unwrap();
    s.close_manually(
        &run.admin,
        run.task,
        detail.task.revision,
        "No longer needed",
    )
    .await
    .unwrap();
    s.finish_model_call(meter, openemployee_store::CallStatus::Success, None, None)
        .await
        .unwrap();
    s.finish_study(
        study,
        Some(openemployee_store::handbook::Entry {
            section: openemployee_store::handbook::Section::Procedure,
            title: "Assignment".into(),
            guidance: "Check ownership in the tracker.".into(),
        }),
    )
    .await
    .unwrap();
    let status = s.study_status(&run.admin, seat).await.unwrap();
    assert_eq!(status["history"][0]["state"], "interrupted");
    assert!(status["history"][0].get("proposal").is_none());
    assert_eq!(*item.lock().unwrap(), task());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn unapproved_asana_recipient_is_denied_before_dispatch(pool: sqlx::PgPool) {
    let (run, item) = arrange(pool, "404").await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(*item.lock().unwrap(), task());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_does_not_take_over_a_new_assignment_after_review(pool: sqlx::PgPool) {
    let (run, item) = arrange(pool, "912").await;
    run.approve().await;
    item.lock().unwrap()["data"]["assignee"] = json!({"gid":"404"});
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let current = item.lock().unwrap();
    assert!(current.get("writes").is_none());
    assert_eq!(current["data"]["assignee"]["gid"], "404");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_reconciles_an_interrupted_assignment_without_replacing_an_owner(pool: sqlx::PgPool) {
    let pause = Arc::new(PauseReply::default());
    let (run, item) = fixture(pool, "912", Some(pause.clone())).await;
    run.approve().await;
    let (runtime, db, id) = run.interrupt_after_change(&pause).await;
    let reconcile = || runtime.reconcile(&db, &run.admin, id, Some(&run.key));
    for (key, wrong) in [
        ("gid", json!("302")),
        ("resource_subtype", json!("approval")),
        ("assignee", json!({"gid":"404"})),
        ("modified_at", json!(ORIGINAL)),
        ("completed", json!(true)),
    ] {
        let before = std::mem::replace(&mut item.lock().unwrap()["data"][key], wrong);
        assert!(!reconcile().await.unwrap(), "{key}");
        item.lock().unwrap()["data"][key] = before;
    }
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(item.lock().unwrap()["writes"], 1);
    assert_eq!(
        run.receipt(id).await,
        json!({"data":{"gid":"301","assignee":{"gid":"912"},"modified_at":UPDATED}})
    );
    run.finish().await;
}

#[test]
fn assignment_cannot_take_over_existing_work_or_update_an_approval() {
    let effect = Effect {
        capability: "project.task.assign".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: "301".into(),
        },
        arguments: [
            ("assignee".into(), json!("912")),
            ("modified_at".into(), json!(ORIGINAL)),
        ]
        .into(),
    };
    for (key, value) in [
        ("assignee", json!({"gid":"99"})),
        ("resource_subtype", json!("approval")),
        ("completed", json!(true)),
        ("modified_at", json!(UPDATED)),
    ] {
        let mut current = task();
        current["data"][key] = value;
        assert!(!super::super::asana::can_assign(&current, &effect));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_revocation_during_preflight_fences_dispatch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, "912").await;
    run.approve().await;
    run.revoke_preflight("/api/1.0/tasks/301").await;
    assert_eq!(*site.lock().unwrap(), task());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_lost_reply_waits_for_complete_evidence_once(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, "912").await;
    run.approve().await;
    let route = "/api/1.0/tasks/301";
    let id = run.lost_reply(route).await;
    assert_eq!(
        run.recover_once(&run.runtime, &run.store, id, 1, route)
            .await,
        json!({"data":{"gid":"301","assignee":{"gid":"912"},"modified_at":UPDATED}})
    );
    assert_eq!(site.lock().unwrap()["writes"], 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, "912", None).await.0;
    let evidence = run
        .interrupted_read(1, "/api/1.0/tasks/301", "project.task.read")
        .await;
    assert_eq!(evidence["data"]["gid"], "301");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, item) = arrange(pool, "912").await;
    run.approve().await;
    assert_eq!(run.verified().await["data"]["modified_at"], UPDATED);
    run.old_replica_after_write(1, "/api/1.0/tasks/301", task())
        .await;
    assert_eq!(item.lock().unwrap()["writes"], 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, "912", None).await.0;
    run.stale_read(
        1,
        "/api/1.0/tasks/301",
        "/data/modified_at",
        json!("2026-03-15T09:59:00Z"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, "912", None).await.0;
    let evidence = run
        .retry_worker_read(1, "/api/1.0/tasks/301", "/data/gid", json!("302"))
        .await;
    assert_eq!(evidence["data"]["gid"], "301");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn asana_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, "912", None).await.0;
    run.revoke_read(1, "/api/1.0/tasks/301").await;
}
