use super::*;
use openemployee_store::{
    CollectionGrant, KnowledgeDocument, KnowledgeRecord, KnowledgeUse,
    local_access::{Permission, RoleUpdate},
};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn task_usage_checks_individual_access_membership_and_source_on_each_read(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let (team, worker): (Uuid, Uuid) =
        sqlx::query_as("SELECT team_id,principal_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    let person = store.add_employee(&admin, "Accounting").await.unwrap().id;
    store
        .set_requester(&admin, seat, person, true)
        .await
        .unwrap();
    let key = store.employee_session(&admin, person).await.unwrap();
    let human = store.authenticate(&key).await.unwrap();
    let task = store
        .submit(
            &human,
            seat,
            "PRIVATE title",
            json!({"request":"PRIVATE draft"}),
            "test",
        )
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/tasks/{}/usage",
        listener.local_addr().unwrap(),
        task.id
    );
    let app = router(store.clone(), None, crate::artifacts::Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let read = |token: &str| client.get(&url).bearer_auth(token).send();
    assert_eq!(
        client.get(&url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(format!("{url}?team={team}"))
            .bearer_auth(&fixture.admin_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(read(&key).await.unwrap().status(), StatusCode::NOT_FOUND);
    let role = Uuid::new_v4();
    let grant = |expected_revision, enabled| RoleUpdate {
        label: "Task cost reader".into(),
        expected_revision,
        enabled,
        permissions: [Permission::ViewUsage].into(),
        people: [person].into(),
        groups: Default::default(),
        expires_at: None,
    };
    store
        .set_local_role(&admin, role, grant(0, true))
        .await
        .unwrap();
    assert_eq!(read(&key).await.unwrap().status(), StatusCode::NOT_FOUND);
    store
        .add_membership(&admin, person, team, "reviewer")
        .await
        .unwrap();
    let response = read(&key).await.unwrap().error_for_status().unwrap();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let empty: Value = response.json().await.unwrap();
    assert_eq!(empty["task_id"], json!(task.id));
    assert_eq!(empty["attempts"], json!([]));
    assert_eq!(empty["totals"]["calls"], 0);
    assert_eq!(empty["totals"]["input_tokens"], Value::Null);
    assert!(!empty.to_string().contains("PRIVATE"));
    store
        .set_local_role(&admin, role, grant(1, false))
        .await
        .unwrap();
    assert_eq!(read(&key).await.unwrap().status(), StatusCode::NOT_FOUND);
    store
        .add_membership(&admin, person, team, "owner")
        .await
        .unwrap();
    assert!(read(&key).await.unwrap().status().is_success());
    assert!(
        read(&fixture.admin_token)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let inspections:i64 = sqlx::query_scalar("SELECT count(*) FROM history WHERE task_id=$1 AND actor_id=$2 AND event='admin.task_usage_inspected'")
        .bind(task.id).bind(admin.id()).fetch_one(&pool).await.unwrap();
    assert_eq!(inspections, 1);

    let collection = store
        .create_collection(&human, Uuid::new_v4(), "Restricted")
        .await
        .unwrap();
    let generation = store
        .set_collection_grant(
            &human,
            collection,
            1,
            worker,
            Some(CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .publish_knowledge(
            &human,
            collection,
            0,
            KnowledgeDocument {
                external_id: "R1".into(),
                source_revision: "one".into(),
                title: "Restricted".into(),
                url: None,
                authority: KnowledgeUse::Procedure,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Main".into(),
                    text: "Private content".into(),
                }],
            },
        )
        .await
        .unwrap();
    let dependencies=sqlx::query(
        "INSERT INTO task_knowledge_dependencies(task_id,citation_id,principal_id,collection_id,revision,digest,binding,generation)
         SELECT $1,citation_id,principal_id,collection_id,revision,digest,binding,generation
         FROM readable_passages WHERE principal_id=$2 AND collection_id=$3")
        .bind(task.id).bind(worker).bind(collection).execute(&pool).await.unwrap();
    assert_eq!(dependencies.rows_affected(), 1);
    assert!(read(&key).await.unwrap().status().is_success());
    assert_eq!(
        read(&fixture.admin_token).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    store
        .set_collection_grant(&human, collection, generation, worker, None)
        .await
        .unwrap();
    assert_eq!(read(&key).await.unwrap().status(), StatusCode::NOT_FOUND);
    server.abort();
}
