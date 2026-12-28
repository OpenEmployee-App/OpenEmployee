use super::*;
use std::{io::Write, os::unix::fs::OpenOptionsExt};

fn plan() -> Plan {
    Plan {
        id: Uuid::new_v4(),
        workspace: "TTEAM".into(),
        name: "Operations".into(),
        origin: "https://desk.example.org".into(),
        team_id: None,
        organization_token: false,
        deliver_results: false,
    }
}

fn keyring() -> Keyring {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    key
}

async fn registered(pool: &sqlx::PgPool) -> (Store, Human, Keyring, Plan) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let owner = store
        .authenticate(&store.bootstrap("Setup", "Admin").await.unwrap())
        .await
        .unwrap();
    let key = keyring();
    let mut p = plan();
    p.deliver_results = true;
    let preview = p.preview().unwrap();
    store
        .reserve_slack_setup(&owner, &p, preview["digest"].as_str().unwrap())
        .await
        .unwrap();
    store
        .record_slack_creation(
            &owner,
            &p,
            Created {
                app_id: "ATEST",
                client_id: "123.456",
                client_secret: "fixture-client",
                signing_secret: "fixture-sign",
            },
            &key,
        )
        .await
        .unwrap();
    (store, owner, key, p)
}

async fn shorten_link(pool: &sqlx::PgPool, id: Uuid) -> chrono::DateTime<chrono::Utc> {
    sqlx::query_scalar(
        "UPDATE slack_install_challenges SET expires_at=clock_timestamp()+interval '2 seconds'
         WHERE setup_id=$1 RETURNING expires_at",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn hold_until_expired(
    pool: &sqlx::PgPool,
    mut gate: Tx<'_>,
    pid: i32,
    until: chrono::DateTime<chrono::Utc>,
) {
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
             AND $1=ANY(pg_blocking_pids(pid)))",
        )
        .bind(pid)
        .fetch_one(pool)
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
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn link_expiring_during_admin_check_cannot_start_an_exchange(pool: sqlx::PgPool) {
    let (store, owner, key, p) = registered(&pool).await;
    store
        .begin_slack_install(&owner, p.id, "first", "browser")
        .await
        .unwrap();
    // The callback has claimed the link but is waiting for the admin record.
    let mut gate = pool.begin().await.unwrap();
    let pid: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM principals WHERE id=$1 FOR UPDATE")
            .bind(owner.id())
            .fetch_one(&mut *gate)
            .await
            .unwrap();
    let until = shorten_link(&pool, p.id).await;
    let (late, ()) = tokio::join!(
        store.take_slack_install(p.id, "first", "browser", &key),
        hold_until_expired(&pool, gate, pid, until)
    );
    assert!(
        matches!(late, Err(Error::Denied)),
        "expired link allowed an exchange"
    );
    store
        .begin_slack_install(&owner, p.id, "new", "browser")
        .await
        .unwrap();
    assert!(
        store
            .take_slack_install(p.id, "new", "browser", &key)
            .await
            .is_ok()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn installation_expiring_during_activation_preserves_the_created_app(pool: sqlx::PgPool) {
    let (store, owner, key, p) = registered(&pool).await;
    let begin = async |state: &str| {
        store
            .begin_slack_install(&owner, p.id, state, "browser")
            .await
            .unwrap();
        store
            .take_slack_install(p.id, state, "browser", &key)
            .await
            .unwrap()
    };
    let claim = begin("first").await;
    // Hold the last receiver update after the callback has been accepted.
    let mut gate = pool.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM slack_ingress WHERE connection_id=$1 FOR UPDATE",
    )
    .bind(p.id)
    .fetch_one(&mut *gate)
    .await
    .unwrap();
    let until = shorten_link(&pool, p.id).await;
    let (late, ()) = tokio::join!(
        store.install_slack_bot(&claim, "fixture-late", &key),
        hold_until_expired(&pool, gate, pid, until)
    );
    assert!(
        matches!(late, Err(Error::Denied)),
        "expired setup was activated"
    );
    let unchanged: bool = sqlx::query_scalar(
        "SELECT s.state='created' AND s.client_secret IS NOT NULL AND c.secret IS NULL
            AND NOT i.deliver_results AND NOT EXISTS(SELECT FROM history WHERE event='slack.bot_installed')
          FROM slack_app_setups s JOIN connections c USING(id) JOIN slack_ingress i ON i.connection_id=s.id
          WHERE s.id=$1")
        .bind(p.id).fetch_one(&pool).await.unwrap();
    assert!(unchanged);
    assert!(store.chat_apps(&owner).await.unwrap().is_empty());
    let fresh = begin("fresh").await;
    store
        .install_slack_bot(&fresh, "fixture-current", &key)
        .await
        .unwrap();
    assert_eq!(store.chat_apps(&owner).await.unwrap().len(), 1);
    assert!(
        store
            .install_slack_bot(&claim, "fixture-late", &key)
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM history WHERE event='slack.bot_installed'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn recovery_only_fills_one_missing_receipt_and_still_needs_installation(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let admin = store
        .authenticate(&store.bootstrap("Setup", "Admin").await.unwrap())
        .await
        .unwrap();
    let employee = store.add_employee(&admin, "User").await.unwrap().id;
    let user = store
        .authenticate(&store.employee_session(&admin, employee).await.unwrap())
        .await
        .unwrap();
    let key = keyring();
    let p = plan();
    let approval = p.preview().unwrap();
    let digest = approval["digest"].as_str().unwrap();
    store.reserve_slack_setup(&admin, &p, digest).await.unwrap();
    let receipt = || Created {
        app_id: "A123",
        client_id: "33.44",
        client_secret: "secret-client",
        signing_secret: "secret-sign",
    };
    let recover = || store.reconcile_slack_creation(&admin, &p, receipt(), &key);
    assert!(matches!(recover().await, Err(Error::Conflict(_))));
    store
        .slack_setup_incomplete(p.id, digest, false)
        .await
        .unwrap();
    assert!(matches!(
        store
            .reconcile_slack_creation(&user, &p, receipt(), &key)
            .await,
        Err(Error::Denied)
    ));
    let (a, b) = tokio::join!(recover(), recover());
    assert_ne!(a.is_ok(), b.is_ok());
    assert!(
        store
            .record_slack_creation(&admin, &p, receipt(), &key)
            .await
            .is_err()
    );
    assert!(store.chat_apps(&admin).await.unwrap().is_empty());
    let record = store
        .slack_setups(&admin, Some(p.id))
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(record.state, "created");
    assert_eq!(record.app_id.as_deref(), Some("A123"));
    assert_eq!(
        store
            .slack_access(p.id)
            .await
            .unwrap()
            .secret(&key, p.id)
            .unwrap()
            .as_str(),
        "secret-sign"
    );
    let (_, client) = store
        .begin_slack_install(&admin, p.id, "test", "browser")
        .await
        .unwrap();
    assert_eq!(client, "33.44");
    let claim = store
        .take_slack_install(p.id, "test", "browser", &key)
        .await
        .unwrap();
    assert_eq!(claim.secret.as_str(), "secret-client");
    let events: Vec<Value> =
        sqlx::query_scalar("SELECT detail FROM history WHERE event='slack.creation_reconciled'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(events.len(), 1);
    assert!(!json!(events).to_string().contains("secret-"));
}

#[test]
fn manifest_limits_delivery_and_callback_authority() {
    let mut spec = plan();
    let first = spec.preview().unwrap();
    assert_eq!(
        first["manifest"]["oauth_config"]["scopes"]["bot"],
        json!(["app_mentions:read", "commands"])
    );
    spec.deliver_results = true;
    let second = spec.preview().unwrap();
    assert_ne!(first["digest"], second["digest"]);
    assert_eq!(
        spec.scopes(),
        [
            "app_mentions:read",
            "commands",
            "chat:write",
            "im:read",
            "im:write"
        ]
    );
    let events = format!("{}/api/v1/ingress/slack/{}", spec.origin, spec.id);
    let m = &second["manifest"];
    assert_eq!(m["settings"]["event_subscriptions"]["request_url"], events);
    assert_eq!(
        m["features"]["slash_commands"][0]["url"],
        format!("{events}/cards")
    );
    assert_eq!(
        m["settings"]["interactivity"]["request_url"],
        format!("{events}/cards")
    );
    for origin in [
        "http://example.org",
        "https://example.org/path",
        "https://example.org?x=v",
        "https://a@example.org",
        "https://127.0.0.1",
    ] {
        spec.origin = origin.into();
        assert!(spec.manifest().is_err());
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn setup_reserves_once_and_fences_wrong_browser_late_callbacks_and_departure(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Setup", "Owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let id = store.add_employee(&owner, "Requester").await.unwrap().id;
    let other = store
        .authenticate(&store.employee_session(&owner, id).await.unwrap())
        .await
        .unwrap();
    let key = keyring();
    let mut p = plan();
    let digest = p.preview().unwrap()["digest"].as_str().unwrap().to_owned();
    assert!(
        store
            .reserve_slack_setup(&other, &p, &digest)
            .await
            .is_err()
    );
    p.deliver_results = true;
    assert!(
        store
            .reserve_slack_setup(&owner, &p, &digest)
            .await
            .is_err()
    );
    let digest = p.preview().unwrap()["digest"].as_str().unwrap().to_owned();
    let (a, b) = tokio::join!(
        store.reserve_slack_setup(&owner, &p, &digest),
        store.reserve_slack_setup(&owner, &p, &digest)
    );
    assert_ne!(a.is_ok(), b.is_ok());
    let created = Created {
        app_id: "ATEST",
        client_id: "1234.5678",
        client_secret: "temp-client",
        signing_secret: "temp-signing",
    };
    store
        .record_slack_creation(&owner, &p, created, &key)
        .await
        .unwrap();
    let listed = serde_json::to_string(&store.slack_setups(&owner, None).await.unwrap()).unwrap();
    assert!(!listed.contains("temp-"));
    assert!(store.slack_setups(&other, None).await.is_err());
    let begin = |state| store.begin_slack_install(&owner, p.id, state, "browser");
    begin("old").await.unwrap();
    assert!(
        store
            .take_slack_install(p.id, "old", "other", &key)
            .await
            .is_err()
    );
    let late = store
        .take_slack_install(p.id, "old", "browser", &key)
        .await
        .unwrap();
    assert!(
        store
            .take_slack_install(p.id, "old", "browser", &key)
            .await
            .is_err()
    );
    begin("new").await.unwrap();
    assert!(store.install_slack_bot(&late, "token", &key).await.is_err());
    let claim = store
        .take_slack_install(p.id, "new", "browser", &key)
        .await
        .unwrap();
    assert_eq!(claim.secret.as_str(), "temp-client");
    sqlx::query("UPDATE sessions SET revoked_at=now() WHERE principal_id=$1")
        .bind(owner.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .install_slack_bot(&claim, "token", &key)
            .await
            .is_err()
    );
    let unbound:bool=sqlx::query_scalar("SELECT secret IS NULL AND NOT deliver_results FROM connections c JOIN slack_ingress i ON c.id=i.connection_id WHERE c.id=$1")
        .bind(p.id).fetch_one(&pool).await.unwrap();
    assert!(unbound);
}
