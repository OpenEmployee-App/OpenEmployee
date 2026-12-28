use super::*;
use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};

const TARGET: &str = "31/317";

struct Desk {
    replies: Vec<String>,
    reads: usize,
    revoke: Option<(sqlx::PgPool, usize)>,
}

type Shared = Arc<Mutex<Desk>>;

fn ticket(status: &str, stamp: &str) -> String {
    json!({"ticket":{"id":317,"organization_id":31,"status":status,"updated_at":stamp,
        "subject":"Private subject","description":"Private description","priority":"normal",
        "comments":[{"public":false,"body":"Do not share"}]}})
    .to_string()
}

async fn check(State(state): State<Shared>, headers: HeaderMap) -> Response {
    authenticated_call(&headers);
    assert_eq!(headers["cache-control"], "no-cache");
    let (reply, revoke) = {
        let mut desk = state.lock().unwrap();
        let index = desk.reads;
        desk.reads += 1;
        let revoke = desk
            .revoke
            .as_ref()
            .filter(|(_, n)| *n == desk.reads)
            .cloned();
        (desk.replies[index].clone(), revoke)
    };
    if let Some((pool, _)) = revoke {
        sqlx::query(
            "UPDATE eligible_bindings SET enabled=false WHERE capability='support.case.status'",
        )
        .execute(&pool)
        .await
        .unwrap();
    }
    if reply == "partial" {
        return (StatusCode::PARTIAL_CONTENT, ticket("closed", ORIGINAL)).into_response();
    }
    ([("content-type", "application/json")], reply).into_response()
}

async fn arrange(
    pool: sqlx::PgPool,
    replies: Vec<String>,
    steps: usize,
    revoke: Option<usize>,
) -> (Run, Shared) {
    let state = Arc::new(Mutex::new(Desk {
        replies,
        reads: 0,
        revoke: revoke.map(|n| (pool.clone(), n)),
    }));
    let app = Router::new()
        .route("/api/v2/tickets/317", get(check))
        .with_state(state.clone());
    let action = json!({"capability":"support.case.status","resource":TARGET,"arguments":{}});
    let run = Run::start(
        pool,
        app,
        Preset::Zendesk,
        "/api/v2",
        SUPPORT,
        TARGET,
        Value::Array(vec![action; steps]),
    )
    .await;
    (run, state)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_observes_solved_then_closed_without_customer_confirmation(pool: sqlx::PgPool) {
    let solved = ticket("solved", ORIGINAL);
    let closed = ticket("closed", UPDATED);
    let (run, desk) = arrange(
        pool,
        vec![solved.clone(), solved, closed.clone(), closed],
        2,
        None,
    )
    .await;
    for (status, updated_at) in [("solved", ORIGINAL), ("closed", UPDATED)] {
        assert_eq!(
            run.verified().await,
            json!({"ticket":{"id":317,"organization_id":31,"status":status,"updated_at":updated_at}})
        );
    }
    assert_eq!(desk.lock().unwrap().reads, 4);
    // No automatic resolution, ticket mutation or claim of customer satisfaction.
    assert_eq!(run.step().await, Step::OutcomeReview { task_id: run.task });
}

async fn held(run: &Run, desk: &Shared, count: usize) {
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(desk.lock().unwrap().reads, count);
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_rejects_reopening_during_status_read(pool: sqlx::PgPool) {
    let (run, desk) = arrange(
        pool,
        vec![ticket("closed", ORIGINAL), ticket("open", ORIGINAL)],
        1,
        None,
    )
    .await;
    held(&run, &desk, 2).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_rejects_version_drift_even_with_the_same_status(pool: sqlx::PgPool) {
    let (run, desk) = arrange(
        pool,
        vec![ticket("closed", ORIGINAL), ticket("closed", UPDATED)],
        1,
        None,
    )
    .await;
    held(&run, &desk, 2).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_refuses_a_different_organization(pool: sqlx::PgPool) {
    let other =
        ticket("closed", UPDATED).replace("\"organization_id\":31", "\"organization_id\":41");
    let (run, desk) = arrange(pool, vec![other], 1, None).await;
    held(&run, &desk, 1).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_refuses_a_different_ticket(pool: sqlx::PgPool) {
    let other = ticket("closed", UPDATED).replace("\"id\":317", "\"id\":311");
    let (run, desk) = arrange(pool, vec![other], 1, None).await;
    held(&run, &desk, 1).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_refuses_duplicate_status_keys(pool: sqlx::PgPool) {
    let ambiguous =
        ticket("closed", UPDATED).replace("\"status\":", "\"status\":\"open\",\"status\":");
    let (run, desk) = arrange(pool, vec![ambiguous], 1, None).await;
    held(&run, &desk, 1).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_refuses_a_partial_record(pool: sqlx::PgPool) {
    let (run, desk) = arrange(pool, vec!["partial".into()], 1, None).await;
    held(&run, &desk, 1).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_stops_a_second_read_when_access_ends(pool: sqlx::PgPool) {
    let (run, desk) = arrange(pool, vec![ticket("closed", UPDATED)], 1, Some(1)).await;
    held(&run, &desk, 1).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_withholds_an_inflight_read_when_access_ends(pool: sqlx::PgPool) {
    let (run, desk) = arrange(pool, vec![ticket("closed", UPDATED); 2], 1, Some(2)).await;
    held(&run, &desk, 2).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_status_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = arrange(
        pool,
        vec![
            ticket("open", ORIGINAL),
            ticket("open", ORIGINAL),
            ticket("solved", UPDATED),
            ticket("solved", UPDATED),
        ],
        1,
        None,
    )
    .await
    .0;
    let evidence = run
        .interrupted_read(2, "/api/v2/tickets/317", "support.case.status")
        .await;
    assert_eq!(evidence["ticket"]["status"], "solved");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn zendesk_status_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let mut replies = vec![ticket("open", ORIGINAL); 10];
    replies.extend(vec![ticket("solved", UPDATED); 2]);
    let run = arrange(pool, replies, 1, None).await.0;
    let evidence = run
        .retry_worker_read(2, "/api/v2/tickets/317", "/ticket/id", json!(318))
        .await;
    assert_eq!(evidence["ticket"]["status"], "solved");
}
