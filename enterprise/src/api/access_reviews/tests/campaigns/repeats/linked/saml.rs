use super::*;
use crate::saml::tests::LocalDirectory;

const NAME: &str = "worker-73";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_review_installer_preserves_preexisting_saml_bindings(pool: PgPool) {
    upgrade(pool, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_saml_installer_preserves_links_before_reviews_are_enabled(pool: PgPool) {
    upgrade(pool, true).await;
}

async fn upgrade(pool: PgPool, saml_first: bool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Upgrade fixture", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let earlier = store.add_employee(&admin, "Earlier").await.unwrap().id;
    let current = store.add_employee(&admin, "Current").await.unwrap().id;
    let (_, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    Delivery::install(&pool).await.unwrap();
    // The previous schema had a single active binding and no mapping history.
    sqlx::query("CREATE TABLE oe_saml_bindings(
        id uuid PRIMARY KEY DEFAULT gen_random_uuid(), idp_entity_id text NOT NULL,
        sp_entity_id text NOT NULL,subject text NOT NULL,principal_id uuid NOT NULL REFERENCES principals(id),
        UNIQUE(idp_entity_id,sp_entity_id,subject))").execute(&pool).await.unwrap();
    let mapping = |principal: Uuid| {
        sqlx::query(
            "INSERT INTO oe_saml_bindings(idp_entity_id,sp_entity_id,subject,principal_id)
        VALUES('provider','application',$1,$2)",
        )
        .bind(NAME)
        .bind(principal)
        .execute(&pool)
    };
    mapping(earlier).await.unwrap();
    if saml_first {
        let _ = crate::saml::routes(store.clone(), licenses.clone())
            .await
            .unwrap();
    } else {
        install(&pool).await.unwrap();
    }
    sqlx::query("DELETE FROM oe_saml_bindings")
        .execute(&pool)
        .await
        .unwrap();
    mapping(current).await.unwrap();
    install(&pool).await.unwrap();
    let _ = crate::saml::routes(store, licenses).await.unwrap();
    install(&pool).await.unwrap();
    let linked: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM oe_review_accounts($1)")
        .bind(earlier)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(linked.len(), 2);
    assert!(linked.contains(&current));
    let rows: (i64, i64, Uuid) = sqlx::query_as(
        "SELECT count(*),count(DISTINCT fingerprint),
           (SELECT principal_id FROM oe_saml_bindings) FROM oe_review_saml_accounts",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(rows, (2, 1, current));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL and JDK 17+"]
async fn a_saml_reassignment_through_an_oidc_profile_stops_scheduled_self_review(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let directory = LocalDirectory::new(f.store.clone(), f.licenses.clone(), &f.admin).await;
    let bridge = f
        .store
        .add_employee(&f.admin, "Historical account")
        .await
        .unwrap()
        .id;
    f.bind_person(PROVIDER, "old", SUBJECT, bridge).await;
    f.bind_person(PROVIDER, "current", SUBJECT, f.reviewer)
        .await;
    directory.map(&f.admin, NAME, bridge, true).await;
    directory.map(&f.admin, NAME, bridge, false).await;
    let mut plan = f.recurring().await;
    plan["start_minutes"] = json!(30);
    let holder = serde_json::from_value(plan["grants"][1]["subject_id"].clone()).unwrap();
    let series = f.open_series(plan).await;
    directory.map(&f.admin, NAME, holder, true).await;
    let rows = f.history(&series).await;
    for row in rows.as_array().unwrap() {
        let expected = if row["subject_id"] == json!(holder) {
            "stale"
        } else {
            "scheduled"
        };
        assert_eq!(row["status"], expected);
    }
    f.move_window(&series, 2, false).await;
    assert!(cycles::advance(&f.site()).await.unwrap());
    let windows = f.windows(&series).await;
    for i in [1, 2] {
        assert_eq!(windows[i]["state"], "blocked");
        assert_eq!(windows[i]["reason"], "reviewer_changed");
    }
    assert_eq!(f.mine().await, json!([]));
    assert!(f.allowed().await);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL and JDK 17+"]
async fn nameid_needs_both_qualifiers_and_cannot_match_an_email_or_an_oidc_subject(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let directory = LocalDirectory::new(f.store.clone(), f.licenses.clone(), &f.admin).await;
    let reviewer = f.store.add_employee(&f.admin, "Reviewer").await.unwrap().id;
    let role = f.extra_grant("Holder").await;
    let holder = serde_json::from_value(role["subject_id"].clone()).unwrap();
    let issuer = "https://idp.example.test/issuer";
    let service = "https://desk.example.test/saml";
    f.bind_person(issuer, "client", NAME, holder).await;
    for subject in [NAME, "person@example.test", "Display Name"] {
        directory.map(&f.admin, subject, reviewer, true).await;
        directory.map(&f.admin, subject, reviewer, false).await;
    }
    for subject in ["Worker-73", "person@example.test", "Display Name"] {
        directory.map(&f.admin, subject, holder, true).await;
    }
    directory
        .change_pair(&f.admin, issuer, "https://other.example.test/sp")
        .await;
    directory.map(&f.admin, NAME, holder, true).await;
    directory
        .change_pair(&f.admin, "https://idp.example.test/other", service)
        .await;
    directory.map(&f.admin, NAME, holder, true).await;
    let session = f.store.employee_session(&f.admin, reviewer).await.unwrap();
    enroll(&f.pool, reviewer).await;
    let mut draft = f.draft(1);
    draft["grant"] = role;
    draft["reviewer_id"] = json!(reviewer);
    let opened = f.call(&f.token, "", Some(draft), CREATED).await;
    f.decide(&session, opened["id"].as_str().unwrap(), "keep", SAVED)
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL and JDK 17+"]
async fn reassigning_a_persistent_saml_subject_invalidates_the_prior_holders_review(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let directory = LocalDirectory::new(f.store.clone(), f.licenses.clone(), &f.admin).await;
    let reviewer = f
        .store
        .add_employee(&f.admin, "Earlier profile")
        .await
        .unwrap()
        .id;
    directory.map(&f.admin, NAME, reviewer, true).await;
    directory.map(&f.admin, NAME, reviewer, false).await;
    let session = f.store.employee_session(&f.admin, reviewer).await.unwrap();
    enroll(&f.pool, reviewer).await;
    let grant = f.extra_grant("New profile").await;
    let holder = serde_json::from_value(grant["subject_id"].clone()).unwrap();
    let mut draft = f.draft(1);
    draft["grant"] = grant;
    draft["reviewer_id"] = json!(reviewer);
    let opened = f.call(&f.token, "", Some(draft.clone()), CREATED).await;
    let id = opened["id"].as_str().unwrap();
    assert_eq!(
        f.call(&session, "/mine", None, StatusCode::OK).await["items"][0]["id"],
        id
    );
    directory.map(&f.admin, NAME, holder, true).await;
    f.decide(&session, id, "keep", STALE).await;
    assert_eq!(
        f.call(&session, "/mine", None, StatusCode::OK).await["items"],
        json!([])
    );
    directory.map(&f.admin, NAME, holder, false).await;
    f.call(&f.token, "", Some(draft), STALE).await;
    let page = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(page["items"][0]["status"], "stale");
    assert!(!page.to_string().contains(NAME));
}
