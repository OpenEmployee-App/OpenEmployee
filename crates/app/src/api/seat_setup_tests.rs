use super::*;
use crate::artifacts::Artifacts;
use sqlx::PgPool;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn role_templates_are_public_packs_not_published_roles_or_permissions(pool: PgPool) {
    use openemployee_store::local_access::{Permission, RoleUpdate};

    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let person = store.add_employee(&admin, "Teacher").await.unwrap().id;
    let teacher = store.employee_session(&admin, person).await.unwrap();
    let (base, server) = serve(store.clone()).await;
    let url = format!("{base}/role-templates");
    let client = reqwest::Client::new();
    let read = |actor: &str| client.get(&url).bearer_auth(actor).send();
    assert_eq!(
        client.get(&url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let preview = read(&teacher).await.unwrap();
    assert_eq!(preview.headers()[header::CACHE_CONTROL], "no-store");
    let library = preview.json::<Value>().await.unwrap();
    assert_eq!(library["can_publish"], false);
    assert_eq!(library["items"].as_array().unwrap().len(), 18);
    let untouched: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM role_versions), (SELECT count(*) FROM seats), (SELECT count(*) FROM model_calls)"
    ).fetch_one(&pool).await.unwrap();
    assert_eq!(untouched, (0, 0, 0));
    let example = &library["items"][0];
    let mut private: RolePack = serde_json::from_value(example["pack"].clone()).unwrap();
    private.mission = "Our confidential procedure".into();
    let changed = store.publish_role(&admin, private.clone()).await.unwrap();
    assert!(seat_setup::examples(&private.role, &changed).is_null());
    let enabled = read(&token).await.unwrap().json::<Value>().await.unwrap();
    assert_eq!(enabled["can_publish"], true);
    assert_eq!(enabled["items"], library["items"]);

    let id = Uuid::new_v4();
    for (revision, enabled) in [(0, true), (1, false)] {
        store
            .set_local_role(
                &admin,
                id,
                RoleUpdate {
                    expected_revision: revision,
                    label: "Role publishers".into(),
                    enabled,
                    people: [person].into(),
                    groups: Default::default(),
                    permissions: [Permission::PublishRoles].into(),
                    expires_at: None,
                },
            )
            .await
            .unwrap();
        let next = read(&teacher).await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(next["can_publish"], enabled);
        assert_eq!(next["items"], library["items"]);
    }
    let publish = |actor: &str| {
        client
            .post(format!("{base}/roles"))
            .bearer_auth(actor)
            .json(&example["pack"])
            .send()
    };
    assert_eq!(
        publish(&teacher).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        publish(&token)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["digest"],
        example["digest"]
    );
    server.abort();
}

async fn sample_model(pool: &PgPool, label: &str, teams: &[Uuid], seats: &[Uuid]) -> Uuid {
    let id = Uuid::new_v4();
    let profile = json!({"label":label,"model":"example","endpoint":"https://private.invalid/never",
        "data":{"scope":"all_authorized"},"max_call_micros":100,"teams":teams,"seats":seats});
    sqlx::query("INSERT INTO model_profiles(id,profile) VALUES($1,$2)")
        .bind(id)
        .bind(profile)
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn sample_grant(pool: &PgPool, team: Uuid) -> Uuid {
    let app = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO connections(id,team_id,label,provider,endpoint)
                VALUES($1,$2,'Billing app','fixture','https://private.invalid/unlisted')",
    )
    .bind(app)
    .bind(team)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO operations(connection_id,capability,definition)
                VALUES($1,'accounting.invoice.read','{}')",
    )
    .bind(app)
    .execute(pool)
    .await
    .unwrap();
    let grant = json!({"connection":app,"capability":"accounting.invoice.read","resource":"billing/42",
         "require_review":true,"arguments":{"account":["private-value"]}});
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO eligible_bindings(id,team_id,connection_id,capability,grant_spec)
        VALUES($1,$2,$3,'accounting.invoice.read',$4)",
    )
    .bind(id)
    .bind(team)
    .bind(app)
    .bind(grant)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn serve(store: Store) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let app = router(store, None, Artifacts(None));
    (
        base,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn options_expose_only_manageable_teams_and_eligible_choices(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let (base, server) = serve(store.clone()).await;
    let url = format!("{base}/seat-setup/options");
    let client = reqwest::Client::new();
    let read = |path: &str, actor: &str| client.get(path).bearer_auth(actor).send();
    let none = read(&url, &token).await.unwrap();
    assert_eq!(none.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(none.json::<Value>().await.unwrap()["teams"], json!([]));
    let team = store.add_team(&admin, "Billing").await.unwrap().id;
    let other = store.add_team(&admin, "Payroll").await.unwrap().id;
    let owner = store.add_employee(&admin, "Morgan").await.unwrap().id;
    let local = store.employee_session(&admin, owner).await.unwrap();
    store
        .add_membership(&admin, owner, other, "reviewer")
        .await
        .unwrap();
    assert_eq!(
        read(&url, &local).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    store
        .add_membership(&admin, owner, team, "owner")
        .await
        .unwrap();
    assert_eq!(
        read(&format!("{url}?team_id={other}"), &local)
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let mut hidden = role.clone();
    hidden.role = "private-role".into();
    let hidden_digest = store.publish_role(&admin, hidden).await.unwrap();
    let primary = sample_model(&pool, "Primary", &[team], &[]).await;
    let seat = store
        .deploy(
            &admin,
            serde_json::from_value(json!({"name":"Coordinator","team_id":team,
        "role":role.role,"digest":digest,"primary":primary,"mode":"supervised"}))
            .unwrap(),
        )
        .await
        .unwrap();
    let restricted = sample_model(&pool, "private-model", &[], &[seat]).await;
    sample_model(&pool, "private-model", &[other], &[]).await;
    for id in [primary, restricted] {
        sqlx::query("INSERT INTO model_replay_checks(profile_id,role,role_digest,evidence) VALUES($1,$2,$3,'{}')")
            .bind(id).bind(&role.role).bind(&digest).execute(&pool).await.unwrap();
    }
    let grant = sample_grant(&pool, team).await;
    let wrong = sample_grant(&pool, other).await;
    let selected = format!("{url}?team_id={team}");
    let result = read(&selected, &local)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(result["teams"], json!([{"id":team,"label":"Billing"}]));
    assert_eq!(result["roles"].as_array().unwrap().len(), 1);
    assert_eq!(result["roles"][0]["verified_models"], json!([primary]));
    assert_eq!(result["models"].as_array().unwrap().len(), 1);
    assert_eq!(result["models"][0]["task_instructions"], true);
    assert_eq!(result["models"][0]["knowledge_search"], true);
    assert_eq!(result["models"][0]["can_practice"], false);
    assert_eq!(result["bindings"][0]["id"], json!(grant));
    assert_eq!(result["bindings"][0]["result_models"], json!([primary]));
    assert_eq!(
        result["bindings"][0]["restricted_arguments"],
        json!(["account"])
    );
    for excluded in ["private", &wrong.to_string(), &restricted.to_string()] {
        assert!(!result.to_string().contains(excluded));
    }
    let practice = format!("{selected}&practice={digest}");
    let examples = read(&practice, &local)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(examples["practice"]["role_digest"], digest);
    assert_eq!(examples["practice"]["cases"][0]["id"], "clear-match");
    assert_eq!(
        read(&format!("{selected}&practice={hidden_digest}"), &local)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    // Only the effective source categories are shown; never serialize an
    // endpoint or a model's source names into the team setup response.
    sqlx::query(
        "UPDATE model_profiles SET profile = jsonb_set(profile, '{data}', $2) WHERE id = $1",
    )
    .bind(primary)
    .bind(json!({"scope":"sources","names":["role.replay","private.other"]}))
    .execute(&pool)
    .await
    .unwrap();
    let limited = read(&selected, &local)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(limited["models"][0]["task_instructions"], false);
    assert_eq!(limited["models"][0]["knowledge_search"], false);
    assert_eq!(limited["bindings"][0]["result_models"], json!([]));
    assert!(!limited.to_string().contains("private"));
    sqlx::query("UPDATE eligible_bindings SET grant_spec=grant_spec||jsonb_build_object('expires_at',now()-interval '1 second') WHERE id=$1")
        .bind(grant).execute(&pool).await.unwrap();
    let after = read(&selected, &local)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(after["bindings"], json!([]));
    let body = json!({"name":"Extra","team_id":team,"role":role.role,"digest":digest,
        "mode":"supervised","primary":primary,"bindings":[grant],"start_paused":true});
    let post = |input: &Value| {
        client
            .post(format!("{base}/seats"))
            .bearer_auth(&local)
            .header("Idempotency-Key", "review")
            .json(input)
            .send()
    };
    assert_eq!(post(&body).await.unwrap().status(), StatusCode::FORBIDDEN);
    let mut hidden = body.clone();
    hidden["role"] = json!("private-role");
    hidden["digest"] = json!(hidden_digest);
    hidden["bindings"] = json!([]);
    assert_eq!(post(&hidden).await.unwrap().status(), StatusCode::FORBIDDEN);
    hidden.as_object_mut().unwrap().remove("start_paused");
    let unkeyed = client
        .post(format!("{base}/seats"))
        .bearer_auth(&local)
        .json(&hidden)
        .send()
        .await
        .unwrap();
    assert_eq!(unkeyed.status(), StatusCode::FORBIDDEN);
    let newly_blocked = sample_grant(&pool, team).await;
    // Company rules also apply when the model accepts every authorized source.
    sqlx::query(
        "UPDATE model_profiles SET profile = jsonb_set(profile, '{data}', $2) WHERE id = $1",
    )
    .bind(primary)
    .bind(json!({"scope":"all_authorized"}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(
            json!({"deny_capabilities":["accounting.invoice.read","knowledge.search"],
                     "deny_model_sources":["human.request"]}),
        )
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    let restricted = read(&selected, &local)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(restricted["bindings"], json!([]));
    assert_eq!(restricted["models"][0]["knowledge_search"], false);
    assert_eq!(restricted["models"][0]["task_instructions"], false);
    let mut stale = body.clone();
    stale["bindings"] = json!([newly_blocked]);
    assert_eq!(post(&stale).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM seats")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn deployment_retries_preserve_one_reviewed_seat_and_recheck_authority(pool: PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seed.seats[0])
        .fetch_one(&pool)
        .await
        .unwrap();
    let owner = store.add_employee(&admin, "Owner").await.unwrap().id;
    let token = store.employee_session(&admin, owner).await.unwrap();
    store
        .add_membership(&admin, owner, team, "owner")
        .await
        .unwrap();
    let primary = sample_model(&pool, "Primary", &[], &[]).await;
    let fallback = sample_model(&pool, "Backup", &[], &[]).await;
    let grant = sample_grant(&pool, team).await;
    let role = store
        .directory(&admin)
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.role == "billing")
        .unwrap();
    let (base, server) = serve(store.clone()).await;
    let client = reqwest::Client::new();
    let request = |who: &str, body: &Value| {
        client
            .post(format!("{base}/seats"))
            .bearer_auth(who)
            .json(body)
    };
    let post = |body: &Value| {
        request(&token, body)
            .header("Idempotency-Key", "test-setup")
            .send()
    };
    let mut body = json!({"team_id":team,"name":"Coordinator","role":role.role,"digest":role.role_digest,
        "mode":"supervised","primary":primary,"bindings":[grant]});
    let old = request(&seed.admin_token, &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(old.as_object().unwrap().len(), 1);
    // Older clients omit the reviewed-setup key. That cannot make an
    // untested backup (or the primary itself) an eligible alternative.
    for (backup, status) in [
        (primary, StatusCode::UNPROCESSABLE_ENTITY),
        (fallback, StatusCode::CONFLICT),
    ] {
        let mut legacy = body.clone();
        legacy["fallback"] = json!(backup);
        assert_eq!(
            request(&token, &legacy).send().await.unwrap().status(),
            status
        );
    }
    body["start_paused"] = json!(true);
    assert_eq!(
        request(&token, &body).send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let mut bad = body.clone();
    bad["unexpected"] = json!(true);
    assert_eq!(
        post(&bad).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    body["fallback"] = json!(primary);
    assert_eq!(
        post(&body).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    body["fallback"] = json!(fallback);
    assert_eq!(post(&body).await.unwrap().status(), StatusCode::CONFLICT);
    sqlx::query("INSERT INTO model_replay_checks(profile_id,role,role_digest,evidence) VALUES($1,$2,$3,'{}')")
        .bind(fallback).bind(&role.role).bind(&role.role_digest).execute(&pool).await.unwrap();
    body["mode"] = json!("autonomous");
    assert_eq!(post(&body).await.unwrap().status(), StatusCode::CONFLICT);
    body["mode"] = json!("supervised");
    let (one, two) = tokio::join!(post(&body), post(&body));
    let first = one
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        first,
        two.unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    );
    let seat: Uuid = serde_json::from_value(first["id"].clone()).unwrap();
    assert_eq!(
        first,
        json!({"id":seat,"paused":true,"release_pending":false})
    );
    store.pause_seat(&admin, seat, false).await.unwrap();
    let retry = post(&body)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        retry,
        json!({"id":seat,"paused":false,"release_pending":false})
    );
    body["start_paused"] = json!(false);
    assert_eq!(post(&body).await.unwrap().status(), StatusCode::CONFLICT);
    body["start_paused"] = json!(true);
    store
        .add_membership(&admin, owner, team, "reviewer")
        .await
        .unwrap();
    assert_eq!(post(&body).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM seats")
            .fetch_one(&pool)
            .await
            .unwrap(),
        seed.seats.len() as i64 + 2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM grants WHERE seat_id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"require_release_signoff":true}))
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    body["start_paused"] = json!(false);
    let held = request(&seed.admin_token, &body)
        .header("Idempotency-Key", "test-setup")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_ne!(held["id"], first["id"]);
    assert_eq!(held["release_pending"], true);
    assert_eq!(held["paused"], true);
    server.abort();
}
