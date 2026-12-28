use super::*;
use openemployee_store::{
    Error, Human, TeamsResultRoute,
    chat_routing::Route,
    line_works::{Plan, Verification},
};

async fn link(store: &Store, admin: &Human, route: Route) -> String {
    let review = store.chat_route(admin, route, None).await.unwrap();
    assert_eq!(review["linked"], false);
    assert_eq!(review["routed"], false);
    let route = serde_json::from_value(review["review"]["route"].clone()).unwrap();
    let saved = store
        .chat_route(admin, route, review["digest"].as_str())
        .await
        .unwrap();
    assert_eq!(saved["linked"], true);
    assert_eq!(saved["routed"], true);
    review["digest"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn line_works_restore_fences_the_verifier_and_keeps_accepted_work(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Casey").await.unwrap().id;
    let seat = fixture.seats[0];
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let key = fixture_key();
    let plan = Plan {
        id: Uuid::new_v4(),
        label: "LINE WORKS".into(),
        origin: "https://desk.example.org".into(),
        team_id: None,
        bot_id: 2000001,
        domain_id: 10000001,
    };
    store
        .configure_line_works(
            &admin,
            &plan,
            plan.preview().unwrap()["digest"].as_str().unwrap(),
            ("fixture-signing-secret", "fixture-read-token"),
            &key,
        )
        .await
        .unwrap();
    let actor = "casey-fixture";
    let route = || Route {
        connection: plan.id,
        actor: actor.into(),
        conversation: actor.into(),
        employee,
        seat,
    };
    link(&store, &admin, route()).await;
    let app = store.line_works_receiver(plan.id, &key).await.unwrap();
    let at = chrono::Utc::now().timestamp_millis();
    let stage = |ms| store.stage_line_works(&app, actor, ms, "Check the order", &key);
    stage(at).await.unwrap();
    let first = store.claim_line_works(&key).await.unwrap().unwrap();
    store
        .finish_line_works(&first, Verification::Confirmed, &key)
        .await
        .unwrap();
    let task: Uuid = sqlx::query_scalar("SELECT task_id FROM intake WHERE connection=$1")
        .bind(plan.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    stage(at + 1).await.unwrap();
    let verifying = store.claim_line_works(&key).await.unwrap().unwrap();
    stage(at + 2).await.unwrap();

    let mut db = pool.acquire().await.unwrap();
    pause_restored(&mut db).await.unwrap();
    drop(db);
    assert!(matches!(
        store
            .finish_line_works(&verifying, Verification::Confirmed, &key)
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(store.claim_line_works(&key).await.unwrap().is_none());
    let records: Vec<(i64, String)> = sqlx::query_as(
        "SELECT issued_ms,status FROM line_works_pending
         WHERE connection_id=$1 AND sealed IS NULL AND lease IS NULL ORDER BY issued_ms",
    )
    .bind(plan.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        records,
        vec![
            (at, "received".into()),
            (at + 1, "restored".into()),
            (at + 2, "restored".into())
        ]
    );
    let preserved: Vec<Uuid> = sqlx::query_scalar(
        "SELECT i.task_id FROM intake i JOIN task_reply_routes r USING (task_id)
         JOIN tasks t ON t.id=i.task_id WHERE i.connection=$1 AND r.withdrawn_at IS NOT NULL
         AND t.requester_id=$2 AND t.seat_id=$3",
    )
    .bind(plan.id)
    .bind(employee)
    .bind(seat)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(preserved, [task]);
    let token = store.recovery_session(admin.id()).await.unwrap();
    let recovered = store.authenticate(&token).await.unwrap();
    store.pause_seat(&recovered, seat, false).await.unwrap();
    assert!(matches!(stage(at + 3).await, Err(Error::Denied)));
    link(&store, &recovered, route()).await;
    stage(chrono::Utc::now().timestamp_millis().max(at + 4))
        .await
        .unwrap();
    let fresh = store.claim_line_works(&key).await.unwrap().unwrap();
    store
        .finish_line_works(&fresh, Verification::Confirmed, &key)
        .await
        .unwrap();
    let status = store.line_works_status(&recovered).await.unwrap();
    assert_eq!(status[0]["received"], 2);
    assert_eq!(status[0]["unconfirmed"], 2);
    assert_eq!(status[0]["pending"], 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn restored_chat_apps_need_new_employee_and_conversation_links(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Casey").await.unwrap().id;
    let seat = fixture.seats[0];
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let object_id = Uuid::new_v4();
    let actor = object_id.to_string();
    let mut links = Vec::new();
    let apps = [
        (
            "slack", "U123", "C123",
            "INSERT INTO slack_ingress(connection_id,workspace,signing_secret)
             VALUES($1,'T123','fixture')",
        ),
        (
            "teams", actor.as_str(), "personal",
            "INSERT INTO teams_ingress VALUES($1,gen_random_uuid(),gen_random_uuid(),
             'https://example.org','https://example.org/keys')",
        ),
        (
            "google_chat", "users/123", "spaces/XYZ",
            "INSERT INTO google_chat_ingress VALUES($1,'123','https://example.org/chat','company')",
        ),
        (
            "webex", "person", "room",
            "INSERT INTO webex_ingress(connection_id,org_id,bot_id,origin,audience,digest,state,webhook_id)
             VALUES($1,'org','bot','https://example.org','https://example.org/hook','digest','ready','hook')",
        ),
        (
            "zoom_chat", "Casey", "casey@xmpp.zoom.us",
            "INSERT INTO zoom_chat_ingress VALUES($1,'company','bot@xmpp.zoom.us',
             'https://example.org/zoom','digest')",
        ),
        (
            "discord", "100000000000000004", "100000000000000005",
            "INSERT INTO discord_ingress VALUES($1,'100000000000000001','100000000000000002',
             '100000000000000003',repeat('x',32)::bytea,'https://example.org/discord','digest')",
        ),
        (
            "matrix", "@casey:example.org", "!ops:example.org",
            "INSERT INTO matrix_ingress(connection_id,service_id,server_name,sender,room_id,audience,receiver_sha256,digest)
             VALUES($1,'support','example.org','@_bot:example.org','!ops:example.org','https://example.org',repeat('a',64),'digest')",
        ),
        (
            "rocket_chat","CaseyEmployee","OperationsChannel",
            "INSERT INTO rocket_chat_ingress(connection_id,server_origin,channel_id,post_as_id,audience,token_sha256,digest)
             VALUES($1,'https://example.org','OperationsChannel','PostAsUser','https://desk.example.org/callback',repeat('a',64),'digest')",
        ),
        (
            "zoho_cliq","12345","CT_603725823_78291",
            "INSERT INTO cliq_ingress(connection_id,organization_id,extension_id,chat_id,public_key,audience,digest)
             VALUES($1,'7438','7443','CT_603725823_78291','fixture','https://example.org/receiver','digest')",
        ),
    ];
    for (provider, user, conversation, setup) in apps {
        let connection = Uuid::new_v4();
        let endpoint = if provider == "zoho_cliq" {
            openemployee_store::cliq::SITE
        } else {
            "https://example.org"
        };
        sqlx::query(
            "INSERT INTO connections(id,provider,label,endpoint,secret)
                     VALUES ($1,$2,'Support',$3,'fixture')",
        )
        .bind(connection)
        .bind(provider)
        .bind(endpoint)
        .execute(&pool)
        .await
        .unwrap();
        if matches!(provider, "discord" | "matrix" | "rocket_chat" | "zoho_cliq") {
            sqlx::query("UPDATE connections SET team_id=(SELECT team_id FROM seats WHERE id=$1) WHERE id=$2")
                .bind(seat).bind(connection).execute(&pool).await.unwrap();
        }
        sqlx::query(setup)
            .bind(connection)
            .execute(&pool)
            .await
            .unwrap();
        let route = move || Route {
            connection,
            actor: user.into(),
            conversation: conversation.into(),
            employee,
            seat,
        };
        let digest = link(&store, &admin, route()).await;
        links.push((route, digest));
        if provider == "teams" {
            store
                .bind_teams_result(
                    &admin,
                    connection,
                    TeamsResultRoute {
                        object_id,
                        sender_id: Uuid::new_v4(),
                        chat_id: "old-chat".into(),
                    },
                )
                .await
                .unwrap();
        }
    }
    let catalog = serde_json::to_value(store.chat_apps(&admin).await.unwrap()).unwrap();
    assert!(
        catalog.as_array().unwrap().iter().any(|app| {
            app["provider"] == "zoho_cliq" && app["cliq_chat"] == "CT_603725823_78291"
        })
    );
    let count_routes = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM cliq_command_routes").fetch_one(&pool)
    };
    assert_eq!(count_routes().await.unwrap(), 1);
    let mut db = pool.acquire().await.unwrap();
    pause_restored(&mut db).await.unwrap();
    drop(db);
    let token = store.recovery_session(admin.id()).await.unwrap();
    let recovered = store.authenticate(&token).await.unwrap();
    assert_eq!(count_routes().await.unwrap(), 0);
    assert_eq!(
        serde_json::to_value(store.chat_apps(&recovered).await.unwrap()).unwrap(),
        catalog
    );
    assert!(
        store
            .directory(&recovered)
            .await
            .unwrap()
            .iter()
            .all(|s| s.paused)
    );
    store.pause_seat(&recovered, seat, false).await.unwrap();
    for (route, old) in links {
        // The setup screen now shows the same person, seat and unpaused
        // status as before restore. Confirmation still needs a new review.
        assert!(matches!(
            store.chat_route(&recovered, route(), Some(&old)).await,
            Err(Error::Conflict(_))
        ));
        link(&store, &recovered, route()).await;
    }
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS(SELECT 1 FROM teams_result_routes)")
            .fetch_one(&pool)
            .await
            .unwrap()
    );
}
