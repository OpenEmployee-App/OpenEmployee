use super::*;

fn plan(tenant_id: Uuid, bot_id: Uuid) -> TeamsSetup {
    TeamsSetup {
        id: Uuid::new_v4(),
        tenant_id,
        bot_id,
        label: "Operations".into(),
        team_id: None,
        service_url: "https://smba.trafficmanager.net/amer/".into(),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn receiver_save_rechecks_the_admin_after_waiting_for_the_bot(pool: sqlx::PgPool) {
    let store = Store { pool };
    let admin = store
        .authenticate(&store.bootstrap("Support", "Admin").await.unwrap())
        .await
        .unwrap();
    let setup = plan(Uuid::new_v4(), Uuid::new_v4());
    let preview = setup.preview().unwrap();
    let digest = preview["digest"].as_str().unwrap();

    // A competing save holds the tenant/bot slot past this sign-in's cutoff.
    let mut gate = store.pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid(), pg_advisory_xact_lock(hashtextextended($1,0))",
    )
    .bind(format!(
        "teams-receiver:{}:{}",
        setup.tenant_id, setup.bot_id
    ))
    .fetch_one(&mut *gate)
    .await
    .unwrap();
    let until: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds'
         WHERE session_id=$1 RETURNING expires_at",
    )
    .bind(admin.session)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    let release = async {
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                 AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(&store.pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        sqlx::query("SELECT pg_sleep_until($1)")
            .bind(until)
            .execute(&mut *gate)
            .await
            .unwrap();
        gate.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(
        store.register_teams_receiver(&admin, &setup, digest),
        release
    );
    assert!(
        matches!(result, Err(Error::Denied)),
        "expired administrator registered the bot"
    );
    let untouched: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM connections) AND NOT EXISTS(SELECT FROM teams_ingress)
         AND NOT EXISTS(SELECT FROM history WHERE event='teams.receiver_registered')",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert!(untouched);
}

#[test]
fn review_preserves_exact_activity_url_and_pins_signing_keys() {
    let mut setup = plan(Uuid::new_v4(), Uuid::new_v4());
    let preview = setup.preview().unwrap();
    assert_eq!(preview["review"]["signing_keys"], DEFAULT_KEYS);
    setup.service_url.pop();
    assert_ne!(preview["digest"], setup.preview().unwrap()["digest"]);
    for url in [
        "https://smba.trafficmanager.net/",
        "https://smba.trafficmanager.net/amer/../other/",
        "https://smba.trafficmanager.net/amer/?key=value",
        "https://smba.trafficmanager.net/amer//#secret",
        "https://smba.trafficmanager.net.example.org/amer/",
        "https://work.example.org/api/v1/ingress/teams/connection",
        "http://smba.trafficmanager.net/amer/",
    ] {
        setup.service_url = url.to_owned();
        assert!(setup.preview().is_err());
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn concurrent_admins_register_one_receiver_without_granting_access(pool: sqlx::PgPool) {
    let store = Store { pool };
    let admin = store.bootstrap("Support", "Admin").await.unwrap();
    let admin = store.authenticate(&admin).await.unwrap();
    let employee = store.add_employee(&admin, "Requester").await.unwrap();
    let session = store.employee_session(&admin, employee.id).await.unwrap();
    let human = store.authenticate(&session).await.unwrap();
    let team = store.add_team(&admin, "West").await.unwrap();
    let mut a = plan(Uuid::new_v4(), Uuid::new_v4());
    a.team_id = Some(team.id);
    let b = plan(a.tenant_id, a.bot_id);
    let first = a.preview().unwrap();
    let digest = first["digest"].as_str().unwrap();
    let second = b.preview().unwrap();
    let other = second["digest"].as_str().unwrap();
    assert!(matches!(
        store.register_teams_receiver(&human, &a, digest).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.register_teams_receiver(&admin, &a, other).await,
        Err(Error::Conflict(_))
    ));
    let (one, two) = tokio::join!(
        store.register_teams_receiver(&admin, &a, digest),
        store.register_teams_receiver(&admin, &b, other),
    );
    let (winner, proof) = match (one, two) {
        (Ok(id), Err(Error::Conflict(_))) if id == a.id => (&a, digest),
        (Err(Error::Conflict(_)), Ok(id)) if id == b.id => (&b, other),
        _ => panic!("expected one registered bot"),
    };
    assert_eq!(
        store
            .register_teams_receiver(&admin, winner, proof)
            .await
            .unwrap(),
        winner.id
    );
    let access = store.teams_access(winner.id).await.unwrap();
    assert_eq!(access.tenant, winner.tenant_id);
    assert_eq!(access.bot_app_id, winner.bot_id);
    assert_eq!(access.service_url, winner.service_url);
    assert_eq!(access.jwks_endpoint, DEFAULT_KEYS);
    let bare: bool = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM connections)=1 AND
         (SELECT count(*) FROM history WHERE event='teams.receiver_registered')=1
         AND NOT EXISTS(SELECT 1 FROM connections WHERE secret IS NOT NULL)
         AND NOT EXISTS(SELECT 1 FROM operations)
         AND NOT EXISTS(SELECT 1 FROM teams_actor_links)
         AND NOT EXISTS(SELECT 1 FROM teams_intake_routes)
         AND NOT EXISTS(SELECT 1 FROM teams_result_routes)",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert!(bare);
    sqlx::query("UPDATE connections SET enabled=false WHERE id=$1")
        .bind(winner.id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(matches!(
        store.register_teams_receiver(&admin, winner, proof).await,
        Err(Error::Conflict(_))
    ));
    assert!(store.teams_access(winner.id).await.is_err());
}
