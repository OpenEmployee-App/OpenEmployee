use super::*;

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn passkey_sessions_respect_proof_rotation_withdrawal_and_idle_expiry(pool: sqlx::PgPool) {
    let store = Store { pool: pool.clone() };
    let peer = Store { pool };
    let admin = store
        .authenticate(&store.bootstrap("Company", "Owner").await.unwrap())
        .await
        .unwrap();
    let person = store.add_employee(&admin, "Ada").await.unwrap().id;
    let raw = store.employee_session(&admin, person).await.unwrap();
    let old = store.authenticate(&raw).await.unwrap();
    let connection = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO connections(id,label,provider,endpoint)
       VALUES($1,'Internal','slack','https://example.invalid')",
    )
    .bind(connection)
    .execute(&store.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO slack_ingress(connection_id,workspace,signing_secret) VALUES($1,'org','fixture')")
        .bind(connection).execute(&store.pool).await.unwrap();
    sqlx::query(
        "INSERT INTO slack_actor_links(connection_id,external_id,employee_id)
        VALUES($1,'member',$2)",
    )
    .bind(connection)
    .bind(person)
    .execute(&store.pool)
    .await
    .unwrap();
    let actor = crate::ChatActor {
        connection,
        provider: "slack",
        realm: "org".into(),
        external_actor: "member".into(),
    };
    // Synthetic established key and SSO parent. Actual WebAuthn verification
    // is covered separately by the virtual authenticator browser exercise.
    sqlx::query(
        "INSERT INTO local_passkey_accounts(principal_id,origin,require_oidc)
        VALUES($1,'https://desk.example',true)",
    )
    .bind(person)
    .execute(&store.pool)
    .await
    .unwrap();
    assert!(peer.authenticate(&raw).await.is_err());
    assert!(store.session_profile(&old).await.is_err());
    assert!(store.employee_session(&admin, person).await.is_err());
    let site = Site::new("https://desk.example").unwrap();
    assert!(
        store
            .passkey_invitation(&site, admin.id, person)
            .await
            .is_err()
    );
    let key: Uuid = sqlx::query_scalar(
        "INSERT INTO local_passkeys(principal_id,credential_id,credential,label)
        VALUES($1,'test','{}','Test') RETURNING id",
    )
    .bind(person)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    let primary = code();
    let parent: Uuid = sqlx::query_scalar(
        "INSERT INTO sessions(digest,principal_id,expires_at,proof_kind)
        VALUES($1,$2,clock_timestamp()+interval '1 hour','oidc') RETURNING session_id",
    )
    .bind(digest(&primary))
    .bind(person)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert!(store.needs_passkey_for_oidc(&primary).await.unwrap());
    let signed = format!("oe_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    sqlx::query("INSERT INTO sessions(digest,principal_id,expires_at,passkey_id,passkey_parent,last_used_at)
        VALUES($1,$2,clock_timestamp()+interval '1 hour',$3,$4,clock_timestamp())")
        .bind(digest(&signed)).bind(person).bind(key).bind(parent)
        .execute(&store.pool).await.unwrap();
    let browser = store.authenticate(&signed).await.unwrap();
    assert!(!store.independently_verified(&browser).await.unwrap());
    // Authentication activity commits independently of a rejected search.
    sqlx::query("UPDATE sessions SET last_used_at=clock_timestamp()-interval '1 minute' WHERE session_id=$1")
        .bind(browser.session).execute(&store.pool).await.unwrap();
    let search = || crate::KnowledgeQuery {
        query: "".into(),
        collection_id: None,
        limit: None,
    };
    assert!(matches!(
        peer.search_for_session(&signed, search(), false).await,
        Err(Error::Invalid(_))
    ));
    assert!(sqlx::query_scalar::<_,bool>("SELECT last_used_at>clock_timestamp()-interval '30 seconds' FROM sessions WHERE session_id=$1")
        .bind(browser.session).fetch_one(&store.pool).await.unwrap());
    sqlx::query("UPDATE sessions SET last_used_at=clock_timestamp()-interval '31 minutes' WHERE session_id=$1")
        .bind(browser.session).execute(&store.pool).await.unwrap();
    assert!(peer.authenticate(&signed).await.is_err());
    assert!(
        peer.search_for_session(&signed, search(), false)
            .await
            .unwrap()
            .is_none()
    );
    assert!(peer.session_profile(&browser).await.is_err());
    // Continue the independent proof exercise with an active fixture timestamp.
    sqlx::query("UPDATE sessions SET last_used_at=clock_timestamp() WHERE session_id=$1")
        .bind(browser.session)
        .execute(&store.pool)
        .await
        .unwrap();
    let proof = store.employee_challenge(&actor, "verify").await.unwrap();
    let elevated = store.verify_employee(&browser, &proof).await.unwrap();
    assert!(peer.authenticate(&signed).await.is_err());
    let verified = peer.authenticate(&elevated).await.unwrap();
    assert!(peer.independently_verified(&verified).await.unwrap());
    sqlx::query("DELETE FROM slack_actor_links WHERE connection_id=$1")
        .bind(connection)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(!peer.independently_verified(&verified).await.unwrap());
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(parent)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(peer.authenticate(&elevated).await.is_err());
    assert!(peer.session_profile(&verified).await.is_err());
}

#[test]
fn origin_is_the_exact_https_rp() {
    for invalid in [
        "http://work.example",
        "https://work.example/path",
        "https://work.example/",
        "https://employee@work.example",
        "https://127.0.0.1",
        "https://localhost",
        "https://work.example?query",
    ] {
        assert!(Site::new(invalid).is_err(), "{invalid}");
    }
    assert!(Site::new("https://desk.example:9443").is_ok());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn enrollment_binds_origin_verified_actor_and_first_use(pool: sqlx::PgPool) {
    let a = Store { pool: pool.clone() };
    let b = Store { pool };
    let site = Site::new("https://desk.example").unwrap();
    let who = a
        .authenticate(&a.bootstrap("Company", "Owner").await.unwrap())
        .await
        .unwrap();
    let id = a.add_employee(&who, "Employee").await.unwrap().id;
    let operator = a.employee_session(&who, id).await.unwrap();
    let employee = b.authenticate(&operator).await.unwrap();
    assert!(
        a.start_passkey_registration(&site, Some(&employee), None, "My key")
            .await
            .is_err()
    );
    let start = a
        .start_passkey_registration(&site, Some(&who), None, "Office")
        .await
        .unwrap();
    assert_eq!(
        start["publicKey"]["authenticatorSelection"]["userVerification"],
        "required"
    );
    assert_eq!(
        start["publicKey"]["authenticatorSelection"]["residentKey"],
        "required"
    );
    let id = serde_json::from_value(start["id"].clone()).unwrap();
    assert!(
        b.take(&Site::new("https://other.example").unwrap(), id, "register")
            .await
            .is_err()
    );
    assert!(b.take(&site, id, "login").await.is_err());
    assert!(
        b.register_passkey(&site, Some(&employee), id, json!({}))
            .await
            .is_err()
    );
    assert!(a.take(&site, id, "register").await.is_err());
    let login = a.start_passkey_login(&site).await.unwrap();
    let id = serde_json::from_value(login["id"].clone()).unwrap();
    let (first, second) = tokio::join!(a.take(&site, id, "login"), b.take(&site, id, "login"));
    assert_ne!(first.is_ok(), second.is_ok());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn operator_invitations_are_bounded_and_do_not_authorize_employee_access(pool: sqlx::PgPool) {
    let store = Store { pool };
    let site = Site::new("https://office.example").unwrap();
    let admin = store
        .authenticate(&store.bootstrap("Company", "Owner").await.unwrap())
        .await
        .unwrap();
    let employee = store.add_employee(&admin, "Ada").await.unwrap().id;
    let issue = || store.passkey_invitation(&site, admin.id, employee);
    assert!(
        store
            .passkey_invitation(&site, employee, admin.id)
            .await
            .is_err()
    );
    assert!(
        store
            .passkey_invitation(&site, admin.id, admin.id)
            .await
            .is_err()
    );
    let first = issue().await.unwrap();
    let second = issue().await.unwrap();
    assert!(store.authenticate(&second).await.is_err());
    assert!(
        store
            .start_passkey_registration(&site, None, Some(&first), "A")
            .await
            .is_err()
    );
    let other = Site::new("https://wrong.example").unwrap();
    assert!(
        store
            .start_passkey_registration(&other, None, Some(&second), "A")
            .await
            .is_err()
    );
    let (x, y) = tokio::join!(
        store.start_passkey_registration(&site, None, Some(&second), "A"),
        store.start_passkey_registration(&site, None, Some(&second), "B")
    );
    assert_ne!(x.is_ok(), y.is_ok());
    let id = serde_json::from_value(x.or(y).unwrap()["id"].clone()).unwrap();
    let expired = issue().await.unwrap();
    assert!(store.take(&site, id, "recover").await.is_err());
    sqlx::query("UPDATE local_passkey_invitations SET expires_at=now()")
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(
        store
            .start_passkey_registration(&site, None, Some(&expired), "Key")
            .await
            .is_err()
    );
    let removed = issue().await.unwrap();
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(employee)
        .execute(&store.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
        .bind(employee)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(
        store
            .start_passkey_registration(&site, None, Some(&removed), "Key")
            .await
            .is_err()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM history WHERE detail::text LIKE '%invite-%')"
        )
        .fetch_one(&store.pool)
        .await
        .unwrap()
    );
}
