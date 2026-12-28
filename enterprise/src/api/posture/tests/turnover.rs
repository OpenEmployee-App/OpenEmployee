use super::*;
use crate::scim::{Directory, mount};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn device_proof_cannot_replace_review_after_team_or_directory_turnover(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let admin = f.store.authenticate(&f.token).await.unwrap();
    let (_, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let directory = Directory::open(pool.clone(), licenses.clone())
        .await
        .unwrap();
    let provision = directory.rotate().await.unwrap();
    let router = mount(f.store.clone(), licenses).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let users = format!(
        "http://{}/api/v1/scim/v2/Users",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let user: Value = f
        .client
        .post(&users)
        .bearer_auth(&provision)
        .json(&json!({
            "schemas":["urn:ietf:params:scim:schemas:core:2.0:User"],
            "externalId":"case-reviewer","userName":"reviewer@example.test",
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let id: Uuid = serde_json::from_value(user["id"].clone()).unwrap();
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(f.seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let appoint = async |role: &str| {
        f.store
            .add_membership(&admin, id, team, role)
            .await
            .unwrap();
    };
    appoint("reviewer").await;
    let token = f.store.employee_session(&admin, id).await.unwrap();
    crate::api::access_reviews::tests::enroll(&pool, id).await;
    let reviewer = f.store.authenticate(&token).await.unwrap();
    let context = f.context(&token).await;
    f.send(&context, "compliant").await;
    let task = f.store.submit(&admin, f.seat, "Check invoices",json!({
        "resource":"demo/billing/turnover","field":"status","value":"checked","expected_revision":0
    }),"turnover").await.unwrap();
    let waiting = Step::AwaitingApproval { task_id: task.id };
    assert_eq!(f.store.fixture_step().await.unwrap(), waiting);
    let action = f
        .store
        .detail(&reviewer, task.id)
        .await
        .unwrap()
        .review
        .unwrap();
    assert!(action.requires_session_proof);
    let approve = || f.store.approve(&reviewer, action.id, &action.digest);
    approve().await.unwrap();
    appoint("member").await;
    appoint("reviewer").await;
    assert!(f.context(&token).await["valid_until"].is_string());
    assert_eq!(f.store.fixture_step().await.unwrap(), waiting);
    approve().await.unwrap();

    let active = |enabled: bool| {
        f.client
            .patch(format!("{users}/{id}"))
            .bearer_auth(&provision)
            .json(&json!({
                "schemas":["urn:ietf:params:scim:api:messages:2.0:PatchOp"],
                "Operations":[{"op":"replace","path":"active","value":enabled}]
            }))
    };
    let disabled = active(false)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    active(true)
        .header("If-Match", disabled.headers()["etag"].clone())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(f.store.authenticate(&token).await.is_err());
    appoint("reviewer").await;
    assert_eq!(f.store.fixture_step().await.unwrap(), waiting);
    assert!(approve().await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );

    let mut check = f.signal(&f.context(&f.token).await, "compliant");
    check["device"] = json!(Uuid::new_v4());
    assert_eq!(f.deliver(f.envelope(&check)).await, StatusCode::NO_CONTENT);
    f.store
        .approve(&admin, action.id, &action.digest)
        .await
        .unwrap();
    assert!(
        matches!(f.store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id == task.id)
    );
    assert_eq!(
        f.store
            .detail(&admin, task.id)
            .await
            .unwrap()
            .receipts
            .len(),
        1
    );
    server.abort();
}
