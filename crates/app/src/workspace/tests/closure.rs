use super::*;
use openemployee_store::WorkspaceCodeGrant;
use reqwest::StatusCode;
use serde_json::{Value, json};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn only_a_fresh_owner_review_can_close_a_stopped_job_without_outcome(pool: PgPool) {
    let (store, admin, seat) = computation_fixture(pool.clone()).await;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner = store.add_employee(&admin, "Team owner").await.unwrap().id;
    let membership = async |role: &str| {
        store
            .add_membership(&admin, owner, team, role)
            .await
            .unwrap();
    };
    membership("owner").await;
    let token = store.employee_session(&admin, owner).await.unwrap();
    store
        .grant_workspace_code(
            &admin,
            seat,
            WorkspaceCodeGrant {
                host: HOST.into(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Libvirt)
        .await
        .unwrap();
    let task = store
        .submit(
            &admin,
            seat,
            "Check a shipment",
            json!({}),
            "uncertain-package",
        )
        .await
        .unwrap();
    let promise = store
        .create_commitment(
            &admin,
            task.id,
            "Confirm the shipment",
            chrono::Utc::now() + chrono::Duration::days(1),
        )
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    store.submit_code_job(&lease, "print(42)").await.unwrap();
    let start = controller.next().await.unwrap().unwrap();
    controller.finish(&start, true).await.unwrap();
    let job = controller.claim_code().await.unwrap().unwrap();
    let id = job.request.job;
    assert!(controller.authorize_code(&job).await.unwrap());
    controller.finish_code(job, None).await.unwrap();
    assert!(
        store
            .close_manually(&admin, task.id, task.revision, "Not enough proof")
            .await
            .is_err()
    );
    assert!(
        store
            .retry_held(&admin, task.id, task.revision)
            .await
            .is_err()
    );

    let app = crate::api::router(store.clone(), None, crate::artifacts::Artifacts(None));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let url = format!("{api}/tasks/{}/workspace-proof", task.id);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let read = || async {
        http.get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Vec<Value>>()
            .await
            .unwrap()
            .remove(0)
    };
    let close = async |job: Uuid, data: &Value| {
        http.post(format!("{url}/{job}/close-unverified"))
            .bearer_auth(&token)
            .json(data)
            .send()
            .await
            .unwrap()
            .status()
    };
    let inbox = || async {
        let response = http
            .get(format!("{api}/decisions?kind=computer"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        response["items"].as_array().unwrap().clone()
    };
    assert!(read().await.get("closure_review").is_none());
    assert!(inbox().await.is_empty());
    sqlx::query("UPDATE workspaces SET idle_since=clock_timestamp()-interval '301 seconds' WHERE seat_id=$1")
        .bind(seat).execute(&pool).await.unwrap();
    let stop = controller.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    assert!(read().await.get("closure_review").is_none());
    assert!(inbox().await.is_empty());
    controller.finish(&stop, true).await.unwrap();
    let entries = inbox().await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["task_id"], json!(task.id));
    assert_eq!(entries[0]["kind"], "computer");
    assert!(!entries[0].to_string().contains(&id.to_string()));
    let mut review = read().await["closure_review"].clone();
    assert_eq!(review["task_revision"], task.revision);
    assert_eq!(review["computer_generation"], stop.generation);
    review["note"] = json!("Reviewed after shutdown; original result unknown.");
    review["confirm_unverified"] = json!(false);
    assert_eq!(close(id, &review).await, StatusCode::UNPROCESSABLE_ENTITY);
    review["confirm_unverified"] = json!(true);
    let mut empty = review.clone();
    empty["note"] = json!("   ");
    assert_eq!(close(id, &empty).await, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        store
            .detail(&admin, task.id)
            .await
            .unwrap()
            .request_actions
            .is_none_or(|actions| !actions.close)
    );
    assert_eq!(close(Uuid::new_v4(), &review).await, StatusCode::CONFLICT);
    let mut stale = review.clone();
    stale["task_revision"] = json!(task.revision + 1);
    assert_eq!(close(id, &stale).await, StatusCode::CONFLICT);
    membership("reviewer").await;
    assert!(inbox().await.is_empty());
    assert!(read().await.get("closure_review").is_none());
    assert_eq!(close(id, &review).await, StatusCode::NOT_FOUND);
    membership("owner").await;
    let new_lease = store
        .request_workspace(&admin, seat, request())
        .await
        .unwrap();
    assert!(inbox().await.is_empty());
    assert_eq!(close(id, &review).await, StatusCode::CONFLICT);
    let start = controller.next().await.unwrap().unwrap();
    controller.finish(&start, true).await.unwrap();
    store
        .release_workspace(&admin, seat, new_lease.id)
        .await
        .unwrap();
    sqlx::query("UPDATE workspaces SET idle_since=clock_timestamp()-interval '301 seconds' WHERE seat_id=$1")
        .bind(seat).execute(&pool).await.unwrap();
    let stop = controller.next().await.unwrap().unwrap();
    controller.finish(&stop, true).await.unwrap();
    assert_eq!(close(id, &review).await, StatusCode::CONFLICT);
    review["computer_generation"] = read().await["closure_review"]["computer_generation"].clone();
    let (a, b) = tokio::join!(close(id, &review), close(id, &review));
    assert!(matches!(
        (a, b),
        (StatusCode::NO_CONTENT, StatusCode::CONFLICT)
            | (StatusCode::CONFLICT, StatusCode::NO_CONTENT)
    ));
    let proof = read().await;
    assert!(inbox().await.is_empty());
    assert_eq!(proof["state"], "unconfirmed");
    assert!(proof["result"].is_null() && proof.get("closure_review").is_none());
    let detail = store.detail(&admin, task.id).await.unwrap();
    assert_eq!(detail.task.state, "closed");
    assert!(detail.outcome.is_none() && detail.receipts.is_empty());
    let commitments = store.commitments(&admin).await.unwrap();
    assert!(
        commitments
            .iter()
            .any(|c| c.id == promise.id && c.state == "planned")
    );
    let facts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM history WHERE task_id=$1 AND actor_id=$2
        AND event IN ('task.manually_closed','workspace.code_unconfirmed')",
    )
    .bind(task.id)
    .bind(owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(facts, 2);
    assert!(store.claim_live().await.unwrap().is_none());
    assert!(controller.claim_code().await.unwrap().is_none());
    server.abort();
}
