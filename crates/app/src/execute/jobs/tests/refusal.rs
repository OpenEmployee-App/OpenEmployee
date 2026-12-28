use super::*;
use axum::http::StatusCode;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn denied_write_cannot_be_claimed_from_another_actors_matching_state(pool: sqlx::PgPool) {
    let current = Arc::new(Mutex::new(
        json!({"ticket":{"id":52,"priority":"normal","status":"open",
        "updated_at":ORIGINAL}}),
    ));
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = Router::new().route(
        "/api/v2/tickets/52",
        get({
            let reads = reads.clone();
            let current = current.clone();
            move || async move {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Json(current.lock().unwrap().clone())
            }
        })
        .put(move || async move {
            // A human raised the priority independently. The connector's access
            // was rejected, so a subsequent GET cannot prove our own dispatch.
            let mut item = current.lock().unwrap();
            item["ticket"]["updated_at"] = json!(UPDATED);
            item["ticket"]["priority"] = json!("high");
            StatusCode::FORBIDDEN
        }),
    );
    let run=Run::start(pool,app,Preset::Zendesk,"/api/v2",SUPPORT,"52",json!([
        {"capability":"support.case.classify","resource":"52","arguments":{"priority":"high","updated_stamp":ORIGINAL}}
    ])).await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert!(detail.receipts.is_empty());
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
}
