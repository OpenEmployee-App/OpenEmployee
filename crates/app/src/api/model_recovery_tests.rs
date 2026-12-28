use super::*;
use openemployee_domain::integrations::{DataRule, ModelProfile};
use openemployee_store::RegisterModel;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn model_recovery_is_read_only_and_restart_rechecks_the_exact_choice(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let person = store.add_employee(&admin, "Requester").await.unwrap().id;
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
            json!({"request":"PRIVATE input"}),
            "outage",
        )
        .await
        .unwrap();
    let register = async |name: &str| {
        store
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: name.into(),
                        endpoint: "http://127.0.0.1:4191/PRIVATE".into(),
                        model: "PRIVATE".into(),
                        quote_review_tokens: Default::default(),
                        direct_task_replies: false,
                        omit_knowledge_answer_response_format: false,
                        omit_worker_response_format: false,
                        max_call_micros: Some(0),
                        data: DataRule::AllAuthorized,
                        teams: Default::default(),
                        seats: Default::default(),
                    },
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id
    };
    let primary = register("Office").await;
    let backup = register("Reserve").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/tasks/{}",
        listener.local_addr().unwrap(),
        task.id
    );
    let app = router(store.clone(), None, crate::artifacts::Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let endpoint = format!("{url}/model-recovery");
    let read = |token: &str| client.get(&endpoint).bearer_auth(token).send();
    let get = async || {
        read(&key)
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let restart = |from: Uuid, to: Uuid, revision: i64| {
        client
            .post(format!("{url}/restart-model"))
            .bearer_auth(&key)
            .json(&json!({"revision":revision,"expected_model":from,"model":to}))
            .send()
    };
    assert_eq!(
        client.get(&endpoint).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(format!("{endpoint}?model={backup}"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        read(&fixture.admin_token).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE tasks SET pinned_model=$2,state='waiting' WHERE id=$1")
        .bind(task.id)
        .bind(primary)
        .execute(&pool)
        .await
        .unwrap();
    // No live restart is available to the fixture's replay worker.
    assert_eq!(
        read(&fixture.admin_token).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE seats SET mode='supervised',primary_model=$2 WHERE id=$1")
        .bind(seat)
        .bind(primary)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read(&key).await.unwrap().status(), StatusCode::NOT_FOUND);
    store
        .add_membership(&admin, person, team, "member")
        .await
        .unwrap();
    assert_eq!(read(&key).await.unwrap().status(), StatusCode::NOT_FOUND);
    store
        .add_membership(&admin, person, team, "reviewer")
        .await
        .unwrap();
    assert_eq!(get().await["blocked"], "not_configured");
    sqlx::query("UPDATE seats SET fallback_model=$2 WHERE id=$1")
        .bind(seat)
        .bind(backup)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get().await["blocked"], "replay_required");
    let verify = async |id| {
        sqlx::query(
            "INSERT INTO model_replay_checks(profile_id,role,role_digest,evidence)
            SELECT $2,role,role_digest,'{}' FROM seats WHERE id=$1",
        )
        .bind(seat)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    };
    verify(backup).await;
    let snapshot = async || {
        sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_build_array(to_jsonb(t),s.generation,
            (SELECT count(*) FROM leases), (SELECT count(*) FROM proposals),
            (SELECT count(*) FROM model_reservations), (SELECT count(*) FROM model_calls),
            (SELECT count(*) FROM history))
        FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1",
        )
        .bind(task.id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = snapshot().await;
    let response = read(&key).await.unwrap().error_for_status().unwrap();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let expected = json!({
        "task_id":task.id, "revision":task.revision,
        "current":{"id":primary,"label":"Office","kind":"primary"},
        "alternative":{"id":backup,"label":"Reserve","kind":"backup"},
        "blocked":null
    });
    assert_eq!(response.json::<Value>().await.unwrap(), expected);
    assert_eq!(
        read(&fixture.admin_token)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        expected
    );
    assert_eq!(snapshot().await, before);

    // The task remains held even if a known alternative becomes unavailable
    // or the reviewer loses their role after seeing the choice.
    store.model_unavailable(backup).await.unwrap();
    let blocked = get().await;
    assert_eq!(blocked["blocked"], "unavailable");
    assert!(blocked["alternative"].is_null());
    assert_eq!(
        restart(primary, backup, task.revision)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE model_profiles SET unavailable_until=NULL WHERE id=$1")
        .bind(backup)
        .execute(&pool)
        .await
        .unwrap();
    store
        .add_membership(&admin, person, team, "member")
        .await
        .unwrap();
    assert_eq!(
        restart(primary, backup, task.revision)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    store
        .add_membership(&admin, person, team, "reviewer")
        .await
        .unwrap();
    // An unresolved external effect fences the whole seat, even when the
    // model outage itself is a waiting task with no active lease.
    let proposal = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
        VALUES ($1,$2,$3,1,'receipt','{}','uncertain')",
    )
    .bind(proposal)
    .bind(task.id)
    .bind(task.revision)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO attempts(id,proposal_id,seat_id,generation,outcome,connection,resource)
        VALUES ($1,$2,$3,1,'uncertain',$4,'receipt')",
    )
    .bind(Uuid::new_v4())
    .bind(proposal)
    .bind(seat)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await
    .unwrap();
    let stopped = snapshot().await;
    let blocked = get().await;
    assert_eq!(blocked["blocked"], "checkpoint");
    assert!(blocked["alternative"].is_null());
    assert_eq!(
        restart(primary, backup, task.revision)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(snapshot().await, stopped);
    sqlx::query("UPDATE attempts SET outcome='rejected' WHERE proposal_id=$1")
        .bind(proposal)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE proposals SET state='rejected' WHERE id=$1")
        .bind(proposal)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get().await, expected);
    assert_eq!(
        restart(primary, backup, task.revision)
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        restart(primary, backup, task.revision)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(get().await["blocked"], "replay_required");
    verify(primary).await;
    let restored = get().await;
    assert_eq!(restored["current"], expected["alternative"]);
    assert_eq!(restored["alternative"], expected["current"]);
    assert_eq!(restored["revision"], task.revision + 1);
    assert_eq!(
        restart(backup, primary, task.revision + 1)
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    sqlx::query("UPDATE tasks SET state='closed' WHERE id=$1")
        .bind(task.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read(&key).await.unwrap().status(), StatusCode::NOT_FOUND);
    server.abort();
}
