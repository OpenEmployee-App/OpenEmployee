use super::*;

fn reference(f: &Fixture, external_actor: &str) -> Value {
    json!({
        "actor_id":f.run.admin.id(), "connection":f.run.connection,
        "external_actor":external_actor, "scope":scope(f)
    })
}

async fn request(f: &Fixture, token: &str, body: &Value, create: bool) -> (StatusCode, Value) {
    send_mapping(f, token, body, create, "").await
}

async fn transfer(f: &Fixture, token: &str, body: &Value, change: bool) -> (StatusCode, Value) {
    send_mapping(f, token, body, change, "/reassignment").await
}

async fn send_mapping(
    f: &Fixture,
    token: &str,
    body: &Value,
    write: bool,
    suffix: &str,
) -> (StatusCode, Value) {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!(
        "{}/connections/{}/linear-assignees{suffix}",
        f.url.trim_end_matches("/issue-imports"),
        f.run.connection
    );
    let call = if write { http.put(url) } else { http.post(url) };
    let response = call.bearer_auth(token).json(body).send().await.unwrap();
    let status = response.status();
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    let content = response.text().await.unwrap();
    assert!(!content.contains(TOKEN) && !content.contains("Private"));
    let result = if status == StatusCode::OK {
        serde_json::from_str(&content).unwrap()
    } else {
        Value::Null
    };
    (status, result)
}

fn reviewed(page: &Value) -> Value {
    json!({"reference":page["reference"],"owner":page["owner"],
        "generation":page["generation"],"review_context":page["review_context"],
        "choice":page["items"][0]})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_reassignment_requires_the_reviewing_session_and_account(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    let admin = activate(&f).await;
    let other = f
        .run
        .store
        .recovery_session(f.run.admin.id())
        .await
        .unwrap();
    let next = f.successor(&f.run.admin, NEXT).await;
    f.run
        .store
        .bind_tracker_assignee(
            &f.run.admin,
            f.run.connection,
            TrackerBinding {
                external_actor: UNMAPPED.into(),
                seat_id: f.seat,
            },
        )
        .await
        .unwrap();
    let lookup = json!({"reference":reference(&f, USER)});
    let page = transfer(&f, &admin, &lookup, false).await.1;
    let change = reviewed(&page);
    let context = page["review_context"].as_str().unwrap();
    assert_eq!(context.len(), 64);
    assert!(!page.to_string().contains(&admin));
    let second = transfer(&f, &other, &lookup, false).await.1;
    assert!(second["review_context"] != context);
    assert_eq!(second["owner"], page["owner"]);
    assert_eq!(second["generation"], page["generation"]);
    assert_eq!(
        transfer(&f, &other, &change, true).await.0,
        StatusCode::CONFLICT
    );
    let mut retarget = change.clone();
    retarget["reference"] = reference(&f, UNMAPPED);
    assert_eq!(
        transfer(&f, &admin, &retarget, true).await.0,
        StatusCode::CONFLICT
    );
    let mut incomplete = change.clone();
    incomplete.as_object_mut().unwrap().remove("review_context");
    assert_eq!(
        transfer(&f, &admin, &incomplete, true).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert!(transfer(&f, &admin, &lookup, false).await.1 == page);
    assert_eq!(
        transfer(&f, &admin, &change, true).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        transfer(&f, &admin, &change, true).await.0,
        StatusCode::CONFLICT
    );
    let after = transfer(&f, &admin, &lookup, false).await.1;
    assert!(after["review_context"] == context);
    assert_eq!(after["owner"]["seat_id"], next.to_string());
    assert_eq!(after["generation"], 2);
    let events: Vec<Value> = sqlx::query_scalar("SELECT detail FROM history")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(!events.iter().any(|e| e.to_string().contains(context)));
    assert_eq!(f.site.lock().unwrap().reads, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_reassignment_rejects_stale_owner_even_after_a_round_trip(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    let admin = activate(&f).await;
    let next = f.successor(&f.run.admin, NEXT).await;
    let lookup = json!({"reference":reference(&f,USER)});
    let get = || transfer(&f, &admin, &lookup, false);
    let (status, page) = get().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["owner"]["seat_id"], f.seat.to_string());
    assert_eq!(page["generation"], 1);
    assert_eq!(
        page["items"],
        json!([{"seat_id":next,"name":"Next owner","number":"OPS-7"}])
    );
    let stale = reviewed(&page);
    let set = |seat_id| {
        f.run.store.bind_tracker_assignee(
            &f.run.admin,
            f.run.connection,
            TrackerBinding {
                external_actor: USER.into(),
                seat_id,
            },
        )
    };
    set(f.seat).await.unwrap();
    assert!(get().await.1 == page);
    set(next).await.unwrap();
    let moved = get().await.1;
    assert_eq!(moved["generation"], 2);
    assert_eq!(moved["owner"]["seat_id"], next.to_string());
    assert_eq!(
        transfer(&f, &admin, &stale, true).await.0,
        StatusCode::CONFLICT
    );
    set(f.seat).await.unwrap();
    let restored = get().await.1;
    assert_eq!(restored["generation"], 3);
    assert_eq!(restored["owner"], page["owner"]);
    assert_eq!(
        transfer(&f, &admin, &stale, true).await.0,
        StatusCode::CONFLICT
    );

    let fresh = reviewed(&restored);
    let mut wrong_owner = fresh.clone();
    wrong_owner["owner"] = moved["owner"].clone();
    assert_eq!(
        transfer(&f, &admin, &wrong_owner, true).await.0,
        StatusCode::CONFLICT
    );
    let mut same = fresh.clone();
    same["choice"] = moved["items"][0].clone();
    assert_eq!(
        transfer(&f, &admin, &same, true).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut missing = fresh.clone();
    missing.as_object_mut().unwrap().remove("generation");
    assert_eq!(
        transfer(&f, &admin, &missing, true).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (a, b) = tokio::join!(
        transfer(&f, &admin, &fresh, true),
        transfer(&f, &admin, &fresh, true)
    );
    assert!(matches!(
        (a.0, b.0),
        (StatusCode::NO_CONTENT, StatusCode::CONFLICT)
            | (StatusCode::CONFLICT, StatusCode::NO_CONTENT)
    ));
    let saved = get().await.1;
    assert_eq!(saved["generation"], 4);
    assert_eq!(saved["owner"], moved["owner"]);
    let (_, original) = request(&f, &admin, &lookup, false).await;
    assert_eq!(
        original,
        json!({"reference":lookup["reference"],"owner":saved["owner"],"items":[],"next_after":null})
    );
    assert_eq!(f.site.lock().unwrap().reads, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_reassignment_preserves_grants_tasks_commitments_and_backoff(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    let admin = activate(&f).await;
    let next = f.successor(&f.run.admin, NEXT).await;
    let lookup = json!({"reference":reference(&f,USER)});
    let missing = json!({"reference":reference(&f,UNMAPPED)});
    assert_eq!(
        transfer(&f, &admin, &missing, false).await.0,
        StatusCode::CONFLICT
    );
    let page = transfer(&f, &admin, &lookup, false).await.1;
    let change = reviewed(&page);
    let mut foreign = change.clone();
    foreign["reference"]["actor_id"] = json!(f.person);
    assert_eq!(
        transfer(&f, &f.token, &foreign, true).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        transfer(&f, &admin, &foreign, true).await.0,
        StatusCode::FORBIDDEN
    );
    let mut wrong_team = change.clone();
    wrong_team["reference"]["scope"]["team_id"] = json!(Uuid::new_v4());
    assert_eq!(
        transfer(&f, &admin, &wrong_team, true).await.0,
        StatusCode::FORBIDDEN
    );
    let mut retarget = change.clone();
    retarget["choice"]["number"] = json!("OPS-9");
    assert_eq!(
        transfer(&f, &admin, &retarget, true).await.0,
        StatusCode::FORBIDDEN
    );
    f.run
        .store
        .pause_seat(&f.run.admin, next, true)
        .await
        .unwrap();
    assert_eq!(
        transfer(&f, &admin, &change, true).await.0,
        StatusCode::FORBIDDEN
    );
    f.run
        .store
        .pause_seat(&f.run.admin, next, false)
        .await
        .unwrap();
    let (task, _) = ordinary(&f).await;
    sqlx::query(
        "INSERT INTO tracker_links(task_id,connection_id,external_item,upstream_id,
        upstream_assignee,revision,synced_at,failures,next_sync_at)
        VALUES($1,$2,'OPS-7',$3,$4,8,now(),1,now()+interval '1 hour')",
    )
    .bind(task)
    .bind(f.run.connection)
    .bind(ITEM)
    .bind(USER)
    .execute(&pool)
    .await
    .unwrap();

    sqlx::query(
        "WITH promise AS (
        INSERT INTO commitments(id,seat_id,created_by,outcome,due_at,state)
        VALUES(gen_random_uuid(),$1,$2,'Confirm dispatch',now()+interval '1 day','communicated')
        RETURNING id) INSERT INTO commitment_tasks SELECT id,$3 FROM promise",
    )
    .bind(f.seat)
    .bind(f.run.admin.id())
    .bind(task)
    .execute(&pool)
    .await
    .unwrap();
    let work = || {
        sqlx::query_scalar::<_,Value>(
        "SELECT jsonb_build_array(to_jsonb(t),to_jsonb(c),l.next_sync_at,
           (SELECT jsonb_agg(to_jsonb(g) ORDER BY g.id) FROM grants g))
         FROM tasks t JOIN commitment_tasks ct ON ct.task_id=t.id JOIN commitments c ON c.id=ct.commitment_id
         JOIN tracker_links l ON l.task_id=t.id WHERE t.id=$1")
        .bind(task).fetch_one(&pool)
    };
    let before = work().await.unwrap();
    assert_eq!(
        transfer(&f, &admin, &change, true).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(work().await.unwrap(), before);
    let link: (i64, bool) =
        sqlx::query_as("SELECT revision,synced_at IS NULL FROM tracker_links WHERE task_id=$1")
            .bind(task)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(link, (9, true));
    let page = transfer(&f, &admin, &lookup, false).await.1;
    let reverse = reviewed(&page);
    sqlx::query("UPDATE grants SET revoked_at=clock_timestamp() WHERE seat_id=$1")
        .bind(f.seat)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        transfer(&f, &admin, &reverse, true).await.0,
        StatusCode::FORBIDDEN
    );
    let after = transfer(&f, &admin, &lookup, false).await.1;
    assert_eq!(after["owner"], page["owner"]);
    assert_eq!(after["generation"], page["generation"]);
    assert_eq!(after["items"], json!([]));
    assert_eq!(f.site.lock().unwrap().reads, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_mapping_rechecks_admin_scope_and_exact_grant(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    let lookup = json!({"reference":reference(&f, UNMAPPED)});
    let admin = f
        .run
        .store
        .recovery_session(f.run.admin.id())
        .await
        .unwrap();
    assert_eq!(
        request(&f, &admin, &lookup, false).await.0,
        StatusCode::FORBIDDEN
    );
    let admin = activate(&f).await;
    let (status, page) = request(&f, &admin, &lookup, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["reference"], lookup["reference"]);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let selected = &page["items"][0];
    assert_eq!(selected["seat_id"], f.seat.to_string());
    assert_eq!(selected["number"], "OPS-7");
    let create = json!({"reference":lookup["reference"],"choice":selected});
    let forbidden = StatusCode::FORBIDDEN;
    let blocked = format!("connection.{}", f.run.connection.simple());
    for (revision, rules) in [
        (1, json!({"deny_model_sources":[blocked]})),
        (2, json!({"require_review":["tracker.issue.read"]})),
        (3, json!({"deny_capabilities":["tracker.issue.read"]})),
        (4, json!({})),
    ] {
        sqlx::query(
            "INSERT INTO company_control_versions(revision,rules,created_by) VALUES($1,$2,$3)",
        )
        .bind(i64::from(revision))
        .bind(rules)
        .bind(f.run.admin.id())
        .execute(&pool)
        .await
        .unwrap();
        if revision < 4 {
            assert_eq!(request(&f, &admin, &lookup, false).await.0, forbidden);
            assert_eq!(request(&f, &admin, &create, true).await.0, forbidden);
        }
    }
    assert_eq!(request(&f, &admin, &lookup, false).await.1, page);
    let change_binding = |number: &'static str| {
        sqlx::query("UPDATE eligible_bindings SET grant_spec=jsonb_set(grant_spec,'{resource}',to_jsonb($1::text)) WHERE connection_id=$2")
            .bind(number)
            .bind(f.run.connection)
            .execute(&pool)
    };
    change_binding("OPS-8").await.unwrap();
    assert_eq!(
        request(&f, &admin, &lookup, false).await.1["items"],
        json!([])
    );
    assert_eq!(request(&f, &admin, &create, true).await.0, forbidden);
    change_binding("OPS-7").await.unwrap();
    assert_eq!(request(&f, &admin, &lookup, false).await.1, page);
    let mut nonadmin = lookup.clone();
    nonadmin["reference"]["actor_id"] = json!(f.person);
    assert_eq!(request(&f, &f.token, &nonadmin, false).await.0, forbidden);
    nonadmin["choice"] = selected.clone();
    assert_eq!(request(&f, &f.token, &nonadmin, true).await.0, forbidden);
    for (pointer, value) in [
        ("/reference/actor_id", json!(Uuid::new_v4())),
        ("/reference/connection", json!(Uuid::new_v4())),
        ("/reference/scope/team_id", json!(Uuid::new_v4())),
        ("/reference/scope/reader_id", json!(Uuid::new_v4())),
        ("/reference/scope/local_team", json!(Uuid::new_v4())),
        ("/reference/scope/workspace_id", json!(Uuid::new_v4())),
        ("/reference/scope/team_key", json!("DEV")),
        ("/choice/name", json!("Another employee")),
        ("/choice/seat_id", json!(Uuid::new_v4())),
        ("/choice/number", json!("OPS-8")),
        ("/choice/number", json!("DEV-7")),
    ] {
        let mut changed = create.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        assert_eq!(
            request(&f, &admin, &changed, true).await.0,
            forbidden,
            "{pointer}"
        );
    }
    for invalid in [
        "person@example.org",
        &UNMAPPED.to_uppercase(),
        TEAM,
        WORKSPACE,
    ] {
        let mut changed = create.clone();
        changed["reference"]["external_actor"] = json!(invalid);
        assert_eq!(
            request(&f, &admin, &changed, true).await.0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    for change in [
        "UPDATE seats SET paused=true",
        "UPDATE seats SET paused=false, mode='replay'",
        "UPDATE seats SET mode='supervised', release_pending=true, paused=true",
    ] {
        sqlx::query(change).execute(&pool).await.unwrap();
        assert_eq!(request(&f, &admin, &create, true).await.0, forbidden);
        assert_eq!(
            request(&f, &admin, &lookup, false).await.1["items"],
            json!([])
        );
    }
    sqlx::query("UPDATE seats SET release_pending=false, paused=false")
        .execute(&pool)
        .await
        .unwrap();
    // A lingering pause would make every following grant denial pass.
    assert_eq!(request(&f, &admin, &lookup, false).await.1, page);
    for change in [
        "UPDATE grants SET grant_spec=grant_spec || '{\"include_children\":true}'::jsonb",
        "UPDATE grants SET grant_spec=grant_spec || '{\"include_children\":false,\"require_review\":true}'::jsonb",
        "UPDATE grants SET grant_spec=grant_spec || '{\"require_review\":false,\"expires_at\":\"2001-01-01T00:00:00Z\"}'::jsonb",
        "UPDATE grants SET grant_spec=grant_spec-'expires_at', revoked_at=clock_timestamp()",
    ] {
        sqlx::query(change).execute(&pool).await.unwrap();
        // Keep the two copies aligned so binding drift cannot mask these denials.
        sqlx::query("UPDATE eligible_bindings b SET grant_spec=g.grant_spec FROM grants g WHERE g.binding_id=b.id")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(request(&f, &admin, &create, true).await.0, forbidden);
        let (status, page) = request(&f, &admin, &lookup, false).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["items"], json!([]));
        assert!(page["owner"].is_null());
    }
    assert_eq!(f.site.lock().unwrap().reads, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn linear_mapping_serializes_first_save_and_preserves_existing_owner(pool: sqlx::PgPool) {
    let f = setup(pool.clone()).await;
    let admin = activate(&f).await;
    f.successor(&f.run.admin, NEXT).await;
    let lookup = json!({"reference":reference(&f, UNMAPPED)});
    let (_, page) = request(&f, &admin, &lookup, false).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    let save = |i: usize| json!({"reference":lookup["reference"],"choice":page["items"][i]});
    let (a, b) = (save(0), save(1));
    let (left, right) = tokio::join!(request(&f, &admin, &a, true), request(&f, &admin, &b, true));
    let winner = match (left.0, right.0) {
        (StatusCode::NO_CONTENT, StatusCode::CONFLICT) => a,
        (StatusCode::CONFLICT, StatusCode::NO_CONTENT) => b,
        other => panic!("expected a single owner, got {other:?}"),
    };

    assert_eq!(
        request(&f, &admin, &winner, true).await.0,
        StatusCode::CONFLICT
    );
    sqlx::query("UPDATE seats SET paused=true")
        .execute(&pool)
        .await
        .unwrap();
    let (status, readback) = request(&f, &admin, &lookup, false).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        readback,
        json!({
            "reference":lookup["reference"],
            "owner":{"seat_id":winner["choice"]["seat_id"],"name":winner["choice"]["name"]},
            "next_after":null,"items":[]
        })
    );
    assert_eq!(f.site.lock().unwrap().reads, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM grants")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tracker_links")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}
