use super::*;
use openemployee_store::{MIGRATOR, Step};
use serde_json::json;
use sqlx::migrate::Migrator;
use uuid::Uuid;

mod chat;
mod reader;

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn incomplete_objects_or_a_changed_key_keep_the_restore_fenced(
    pool: sqlx::PgPool,
) -> anyhow::Result<()> {
    use openemployee_store::Draft;

    let store = Store::from_pool(pool.clone()).await?;
    let fixture = store.seed_fixture().await?;
    let admin = store.authenticate(&fixture.admin_token).await?;
    let seat = fixture.seats[0];
    let task = store
        .submit(&admin, seat, "Save draft", json!({}), "restore-objects")
        .await?;
    let draft = b"private draft";
    let module = b"\0asm\x01\0\0\0";
    let file_id = hex::encode(Sha256::digest(draft));
    let tool_id = hex::encode(Sha256::digest(module));
    store
        .save_artifact(
            &admin,
            Draft {
                task: task.id,
                label: "Draft".into(),
                prior: None,
                days: 30,
            },
            &file_id,
            draft.len() as i64,
        )
        .await?;
    sqlx::query(
        "INSERT INTO tool_releases(role,role_digest,name,sha256,bytes,staged_by)
         SELECT role,role_digest,'transform',$2,$3,$4 FROM seats WHERE id=$1",
    )
    .bind(seat)
    .bind(&tool_id)
    .bind(module.len() as i64)
    .bind(admin.id())
    .execute(&pool)
    .await?;

    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    new_private_dir(&root)?;
    let key = root.join("key");
    let original = Keyring::generate();
    new_file(&key)?.write_all(original.as_ref())?;
    fs::write(root.join(&file_id), draft)?;
    let mut manifest = Snapshot {
        version: 1,
        database: String::new(),
        objects: BTreeMap::from([(file_id, draft.len() as i64)]),
        credential_key: Some(hash(&key)?),
    };
    let mut db = pool.acquire().await?;
    sqlx::query("CREATE SCHEMA openemployee_restore_incomplete")
        .execute(&mut *db)
        .await?;
    // Both the module and its entry are absent, so manifest checks alone pass.
    verify_objects(&root, &manifest.objects)?;
    let err = finish_restore(&mut db, &manifest, Some(&root), Some(&key))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("restored object inventory"));
    assert!(Store::check_restored(&mut db).await.is_err());

    manifest
        .objects
        .insert(tool_id.clone(), module.len() as i64);
    let path = root.join(tool_id);
    fs::write(&path, [0; 8])?;
    assert!(
        finish_restore(&mut db, &manifest, Some(&root), Some(&key))
            .await
            .is_err()
    );
    assert!(Store::check_restored(&mut db).await.is_err());
    fs::write(&path, module)?;
    fs::write(&key, Keyring::generate().as_ref())?;
    assert!(
        finish_restore(&mut db, &manifest, Some(&root), Some(&key))
            .await
            .is_err()
    );
    assert!(Store::check_restored(&mut db).await.is_err());

    fs::write(&key, original.as_ref())?;
    finish_restore(&mut db, &manifest, Some(&root), Some(&key)).await?;
    Store::check_restored(&mut db).await?;
    fs::remove_dir_all(root)?;
    Ok(())
}

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn recovery_keeps_directory_ids_and_retires_the_previous_review(pool: sqlx::PgPool) {
    // Older directory backups have user or group rows without version tags.
    sqlx::raw_sql(
        "CREATE TABLE oe_scim_client(actor_id uuid PRIMARY KEY, token_hash text NOT NULL);
         CREATE TABLE oe_scim_users(id uuid PRIMARY KEY);
         CREATE TABLE oe_scim_groups(id uuid PRIMARY KEY, version uuid NOT NULL);
         INSERT INTO oe_scim_client VALUES(gen_random_uuid(),repeat('a',64));
         INSERT INTO oe_scim_users VALUES(gen_random_uuid());
         INSERT INTO oe_scim_groups VALUES(gen_random_uuid(),gen_random_uuid());",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rows = "SELECT c.actor_id,u.id,g.id,g.version,c.token_hash FROM oe_scim_client c
                CROSS JOIN oe_scim_users u CROSS JOIN oe_scim_groups g";
    let state = || sqlx::query_as::<_, (Uuid, Uuid, Uuid, Uuid, String)>(rows).fetch_one(&pool);
    let before = state().await.unwrap();
    pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    let after = state().await.unwrap();
    assert_eq!((before.0, before.1, before.2), (after.0, after.1, after.2));
    assert_ne!(before.3, after.3);
    assert!(after.4.is_empty());
    sqlx::raw_sql(
        "ALTER TABLE oe_scim_users ADD COLUMN version uuid NOT NULL DEFAULT gen_random_uuid();
         UPDATE oe_scim_client SET token_hash=repeat('b',64);",
    )
    .execute(&pool)
    .await
    .unwrap();
    let user =
        || sqlx::query_scalar::<_, Uuid>("SELECT version FROM oe_scim_users").fetch_one(&pool);
    let first = user().await.unwrap();
    pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    assert_ne!(first, user().await.unwrap());
    let next = state().await.unwrap();
    assert_ne!(next.3, after.3);
    assert!(next.4.is_empty());
}

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn restored_files_need_fresh_sharing_even_after_mail_is_reconnected(pool: sqlx::PgPool) {
    use openemployee_store::{ConfigureDelivery, CreateLink, Draft, PublishAudience};
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let task = store
        .submit(
            &admin,
            fixture.seats[0],
            "Quarterly report",
            json!({}),
            "restore-file",
        )
        .await
        .unwrap();
    let file = store
        .save_artifact(
            &admin,
            Draft {
                task: task.id,
                label: "Summary".into(),
                prior: None,
                days: 30,
            },
            &"a".repeat(64),
            43,
        )
        .await
        .unwrap();
    store
        .publish_artifact(&admin, file.id, PublishAudience::Team)
        .await
        .unwrap();
    let mail = || ConfigureDelivery {
        endpoint: "https://mail.example.org/send".into(),
        credential: None,
    };
    let link = || CreateLink {
        recipient: "reader@example.org".into(),
        days: 5,
    };
    store
        .configure_external_delivery(&admin, mail(), None)
        .await
        .unwrap();
    let pending = store.external_link(&admin, file.id, link()).await.unwrap();
    let unused = store.external_link(&admin, file.id, link()).await.unwrap();
    let path = pending.path.strip_prefix("/shared/").unwrap();
    let code = store.verification_mail(path).await.unwrap().code;
    pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    assert!(store.verify_external_download(path, &code).await.is_err());
    let session = store.recovery_session(admin.id()).await.unwrap();
    let owner = store.authenticate(&session).await.unwrap();
    let retained = store.artifact_for_download(&owner, file.id).await.unwrap();
    assert_eq!(retained.sha256, file.sha256);
    assert_eq!(retained.audience, "team");
    assert!(store.external_link(&owner, file.id, link()).await.is_err());
    store
        .configure_external_delivery(&owner, mail(), None)
        .await
        .unwrap();
    assert!(store.verify_external_download(path, &code).await.is_err());
    assert!(
        store
            .verification_mail(unused.path.strip_prefix("/shared/").unwrap())
            .await
            .is_err()
    );
    let cleared: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM artifact_links WHERE revision_id=$1 AND revoked_at IS NOT NULL
         AND code_hash IS NULL AND code_expires_at IS NULL",
    )
    .bind(file.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cleared, 2);
    let fresh = store.external_link(&owner, file.id, link()).await.unwrap();
    let new_path = fresh.path.strip_prefix("/shared/").unwrap();
    let fresh_code = store.verification_mail(new_path).await.unwrap().code;
    assert_eq!(
        store
            .verify_external_download(new_path, &fresh_code)
            .await
            .unwrap()
            .id,
        file.id
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn restoring_a_passkey_account_preserves_enforcement_and_requires_fresh_recovery(
    pool: sqlx::PgPool,
) {
    use openemployee_store::passkeys::Site;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Company", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let member = store.add_employee(&admin, "Employee").await.unwrap().id;
    let site = Site::new("https://office.example").unwrap();
    let invitation = store
        .passkey_invitation(&site, admin.id(), member)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO local_passkey_accounts(principal_id,origin,require_oidc) VALUES($1,$2,false)",
    )
    .bind(admin.id())
    .bind(site.origin())
    .execute(&pool)
    .await
    .unwrap();
    let old = store.recovery_session(admin.id()).await.unwrap();
    assert!(old.starts_with("recover-"));
    let _ = store.start_passkey_login(&site).await.unwrap();
    // Simulate optional extension tables without linking an identity provider.
    sqlx::raw_sql(
        "CREATE TABLE oe_saml_challenges AS SELECT gen_random_uuid() AS id;
         CREATE TABLE oe_saml_handoffs AS SELECT gen_random_uuid() AS id;
         CREATE TABLE oe_oidc_challenges AS SELECT gen_random_uuid() AS id;
         CREATE TABLE oe_oidc_handoffs AS SELECT gen_random_uuid() AS id;",
    )
    .execute(&pool)
    .await
    .unwrap();
    pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    let cleared: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 FROM local_passkey_challenges)
        AND NOT EXISTS(SELECT 1 FROM oe_saml_challenges)
        AND NOT EXISTS(SELECT 1 FROM oe_saml_handoffs)
        AND NOT EXISTS(SELECT 1 FROM oe_oidc_challenges)
        AND NOT EXISTS(SELECT 1 FROM oe_oidc_handoffs)
        AND NOT EXISTS(SELECT 1 FROM local_passkey_recovery)
        AND NOT EXISTS(SELECT 1 FROM local_passkey_invitations)
        AND EXISTS(SELECT 1 FROM local_passkey_accounts WHERE suspended)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(cleared);
    for revoked in [&old, &invitation] {
        assert!(
            store
                .start_passkey_registration(&site, None, Some(revoked), "Replacement")
                .await
                .is_err()
        );
    }
    let fresh = store.recovery_session(admin.id()).await.unwrap();
    assert_ne!(old, fresh);
    assert!(store.authenticate(&fresh).await.is_err());
    assert!(
        store
            .start_passkey_registration(&site, None, Some(&fresh), "Replacement")
            .await
            .is_ok()
    );
    assert!(
        store
            .start_passkey_registration(&site, None, Some(&fresh), "Repeat")
            .await
            .is_err()
    );
}

fn fixture_key() -> Keyring {
    let key_file = std::env::temp_dir().join(Uuid::new_v4().to_string());
    new_file(&key_file)
        .unwrap()
        .write_all(Keyring::generate().as_ref())
        .unwrap();
    let key = Keyring::load(&key_file).unwrap();
    fs::remove_file(&key_file).unwrap();
    key
}

#[sqlx::test(migrations = false)]
#[ignore = "requires a disposable Postgres cluster"]
async fn upgrade_and_restore_keeps_the_promise_but_not_the_old_authority(pool: sqlx::PgPool) {
    let prior = Migrator {
        migrations: MIGRATOR
            .iter()
            .filter(|m| m.version < 96)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    prior.run(&pool).await.unwrap();
    let authority = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO managed_request_authorities VALUES($1,clock_timestamp()+interval '1 day')",
    )
    .bind(authority)
    .execute(&pool)
    .await
    .unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let task = store
        .submit(
            &admin,
            seat,
            "Complete review",
            json!({"resource":"demo/billing/restore",
        "field":"status","value":"verified","expected_revision":0}),
            "restore",
        )
        .await
        .unwrap();
    let promise = store
        .create_commitment(
            &admin,
            task.id,
            "Send a confirmation",
            chrono::Utc::now() + chrono::Duration::days(1),
        )
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let action = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    store
        .approve(&admin, action.id, &action.digest)
        .await
        .unwrap();
    sqlx::query("INSERT INTO slack_deliveries(task_id,revision,state,token) VALUES($1,1,'sending',gen_random_uuid())")
        .bind(task.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO teams_deliveries(task_id,revision,state,token) VALUES($1,1,'reserved',gen_random_uuid())")
        .bind(task.id).execute(&pool).await.unwrap();

    let pending = openemployee_store::slack_setup::Plan {
        id: Uuid::new_v4(),
        workspace: "TRESTORE".into(),
        name: "Operations".into(),
        origin: "https://desk.example.org".into(),
        team_id: None,
        organization_token: false,
        deliver_results: false,
    };
    let mut created = pending.clone();
    created.id = Uuid::new_v4();
    created.name = "Intake".into();
    for plan in [&pending, &created] {
        let preview = plan.preview().unwrap();
        store
            .reserve_slack_setup(&admin, plan, preview["digest"].as_str().unwrap())
            .await
            .unwrap();
    }
    let key = fixture_key();
    store
        .record_slack_creation(
            &admin,
            &created,
            openemployee_store::slack_setup::Created {
                app_id: "AEXAMPLE",
                client_id: "123.456",
                client_secret: "fixture-client",
                signing_secret: "fixture-signing",
            },
            &key,
        )
        .await
        .unwrap();
    store
        .begin_slack_install(&admin, created.id, "state", "browser")
        .await
        .unwrap();

    // Restoring an old snapshot must not restore withdrawn opt-in consent.
    sqlx::query(
        "UPDATE installation_activity SET usage_since=now()-interval '3 days',
         report_day=(now() AT TIME ZONE 'UTC')::date,report_id=gen_random_uuid(),
         humans=1,agents=3,tasks_created=2,tasks_completed=1,attempts=1",
    )
    .execute(&pool)
    .await
    .unwrap();

    let mut connection = pool.acquire().await.unwrap();
    pause_restored(&mut connection).await.unwrap();
    drop(connection);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT 1 FROM slack_install_challenges)
         AND EXISTS(SELECT 1 FROM slack_app_setups WHERE id=$1 AND state='uncertain')
         AND EXISTS(SELECT 1 FROM slack_app_setups WHERE id=$2 AND state='created')",
        )
        .bind(pending.id)
        .bind(created.id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert!(
        store
            .take_slack_install(created.id, "state", "browser", &key)
            .await
            .is_err()
    );
    assert!(store.authenticate(&fixture.admin_token).await.is_err());
    assert_eq!(store.fixture_step().await.unwrap(), Step::Idle);
    let fenced:bool=sqlx::query_scalar("SELECT EXISTS(
        SELECT 1 FROM slack_deliveries s JOIN teams_deliveries t USING(task_id)
        WHERE s.task_id=$1 AND s.state='uncertain' AND t.state='blocked' AND s.token IS NULL AND t.token IS NULL)
        AND EXISTS(SELECT 1 FROM managed_request_authorities WHERE id=$2 AND expires_at<=clock_timestamp())")
        .bind(task.id).bind(authority).fetch_one(&pool).await.unwrap();
    assert!(fenced);
    let token = store.recovery_session(admin.id()).await.unwrap();
    let restored = store.authenticate(&token).await.unwrap();
    let reporting = store.activity_settings(&restored).await.unwrap();
    assert_eq!(reporting["include_usage"], false);
    assert!(reporting["tasks_created"].is_null());
    assert!(reporting["tasks_completed"].is_null());
    assert_eq!(reporting["attempts"], 1);
    assert_eq!(reporting["include_counts"], false);
    assert!(reporting["humans"].is_null() && reporting["agents"].is_null());
    assert!(reporting["day"].is_string() && reporting["next_attempt_at"].is_null());
    assert!(store.claim_activity().await.unwrap().is_none());
    assert_eq!(
        store.commitments(&restored).await.unwrap()[0].id,
        promise.id
    );
    store.pause_seat(&restored, seat, false).await.unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    store
        .approve(&restored, action.id, &action.digest)
        .await
        .unwrap();
    assert!(
        matches!(store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==task.id)
    );
}
