use super::*;
use openemployee_store::routing::{Configure, Request};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn queue_relationship_lookup_and_transfer_require_current_ownership(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let f = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&f.admin_token).await.unwrap();
    let [a, b, unrelated] = f.seats[..] else {
        unreachable!()
    };
    let team: Uuid =
        sqlx::query_scalar("UPDATE seats SET mode='shadow' WHERE id=$1 RETURNING team_id")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "UPDATE seats s SET team_id=t.team_id,role=t.role,role_digest=t.role_digest,mode=t.mode
        FROM seats t WHERE s.id=$1 AND t.id=$2",
    )
    .bind(b)
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    let owner = store.add_employee(&admin, "Owner").await.unwrap().id;
    let staff = store.add_employee(&admin, "Staff").await.unwrap().id;
    let outside = store
        .add_employee(&admin, "Another owner")
        .await
        .unwrap()
        .id;
    let other_team = store.add_team(&admin, "Other team").await.unwrap().id;
    for (person, group, role) in [
        (owner, team, "owner"),
        (staff, team, "member"),
        (outside, other_team, "owner"),
    ] {
        store
            .add_membership(&admin, person, group, role)
            .await
            .unwrap();
    }
    let session = |person| store.employee_session(&admin, person);
    let manager = session(owner).await.unwrap();
    let member = session(staff).await.unwrap();
    let outsider = session(outside).await.unwrap();
    let current = store.directory(&admin).await.unwrap();
    for seat in [a, b] {
        let expected_revision = current
            .iter()
            .find(|e| e.id == seat)
            .unwrap()
            .control_revision
            .unwrap();
        store
            .configure_routing(
                &admin,
                seat,
                Configure {
                    expected_revision,
                    max_open: 3,
                },
            )
            .await
            .unwrap();
    }
    let queue = store
        .directory(&admin)
        .await
        .unwrap()
        .into_iter()
        .find_map(|row| row.assignment_queue)
        .unwrap();
    let reference = json!({"kind":"project","code":"PJ-22"});
    let entry: Request = serde_json::from_value(json!({"queue_id":queue, "title":"Private task",
        "instructions":"Private instructions", "reference":reference}))
    .unwrap();
    let task = store
        .route_request(&admin, entry.clone(), "first")
        .await
        .unwrap();
    assert_eq!(task.seat_id, a);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/assignment-queues/{queue}/relationship",
        listener.local_addr().unwrap()
    );
    let app = router(store.clone(), None, crate::artifacts::Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let read = |token: &str| client.post(&url).bearer_auth(token).json(&reference).send();
    let update = |token: &str, body: &Value| client.put(&url).bearer_auth(token).json(body).send();
    let view = read(&manager).await.unwrap();
    assert_eq!(view.status(), StatusCode::OK);
    assert_eq!(view.headers()[header::CACHE_CONTROL], "private, no-store");
    let view: Value = view.json().await.unwrap();
    assert_eq!(view["queue_id"], json!(queue));
    assert_eq!(view["owner"]["id"], json!(a));
    assert_eq!(view["destinations"].as_array().unwrap().len(), 1);
    assert_eq!(view["destinations"][0]["id"], json!(b));
    assert_eq!(view.as_object().unwrap().len(), 4);
    for row in [&view["owner"], &view["destinations"][0]] {
        assert!(row["name"].is_string());
        assert_eq!(row.as_object().unwrap().len(), 2);
    }
    assert!(!view.to_string().contains("Private"));
    let change =
        json!({"reference":reference,"expected_revision":view["revision"],"destination":b});
    assert_eq!(
        client
            .post(&url)
            .json(&reference)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    for token in [&member, &outsider] {
        for response in [
            read(token).await.unwrap(),
            update(token, &change).await.unwrap(),
        ] {
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
            assert_eq!(
                response.json::<Value>().await.unwrap()["error"]["code"],
                "not_found"
            );
        }
    }
    let mut wrong = change.clone();
    wrong["destination"] = json!(unrelated);
    assert_eq!(
        update(&manager, &wrong).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    wrong["destination"] = json!(Uuid::new_v4());
    assert_eq!(
        update(&manager, &wrong).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    wrong["destination"] = json!(b);
    wrong["transfer_tasks"] = json!(true);
    assert_eq!(
        update(&manager, &wrong).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    store
        .add_membership(&admin, owner, team, "reviewer")
        .await
        .unwrap();
    assert_eq!(
        read(&manager).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        update(&manager, &change).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let administrator = read(&f.admin_token).await.unwrap();
    assert_eq!(administrator.json::<Value>().await.unwrap(), view);
    let moved = update(&f.admin_token, &change).await.unwrap();
    assert_eq!(moved.status(), StatusCode::OK);
    assert_eq!(moved.headers()[header::CACHE_CONTROL], "private, no-store");
    let moved: Value = moved.json().await.unwrap();
    assert_eq!(moved["owner"]["id"], json!(b));
    assert_ne!(moved["revision"], view["revision"]);
    assert_eq!(
        update(&f.admin_token, &change).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        store
            .route_request(&admin, entry, "after")
            .await
            .unwrap()
            .seat_id,
        b
    );
    assert_eq!(sqlx::query_scalar::<_,i64>(
        "SELECT count(*) FROM history WHERE actor_id=$1 AND event='admin.queue_relationship_inspected'"
    ).bind(admin.id()).fetch_one(&pool).await.unwrap(),1);
    server.abort();
}
