use super::*;
use crate::oidc::Identity;

mod saml;

const PROVIDER: &str = "https://login.example.test/workforce";
const SUBJECT: &str = "PRIVATE-immutable-person";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_in_flight_external_binding_must_finish_before_a_decision(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.bind_person(PROVIDER, "old", SUBJECT, f.employee.id())
        .await;
    let id = f.open(1).await;
    // Hold the CLI's insert open to force the HTTP worker to read after
    // the binding transaction, not rely on the previously opened card.
    let mut writer = f.pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO oe_oidc_bindings(issuer,client_id,subject,principal_id)
         VALUES($1,'replacement',$2,$3)",
    )
    .bind(PROVIDER)
    .bind(SUBJECT)
    .bind(f.reviewer)
    .execute(&mut *writer)
    .await
    .unwrap();
    tokio::join!(f.decide(&f.reader, &id, "suspend", STALE), async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted AND mode='ShareLock'
                   AND relation='oe_oidc_bindings'::regclass
                   AND database=(SELECT oid FROM pg_database WHERE datname=current_database()))",
            )
            .fetch_one(&mut *writer)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the decision must wait for the binding");
        writer.commit().await.unwrap();
    });
    assert!(f.allowed().await);
    assert_eq!(f.mine().await, json!([]));
    let decisions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM history WHERE event='access_review.suspended'")
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(decisions, 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_linked_invitee_cannot_review_any_of_their_own_scheduled_roles(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let alias = f
        .store
        .add_employee(&f.admin, "Invited reviewer")
        .await
        .unwrap()
        .id;
    let session = f.store.employee_session(&f.admin, alias).await.unwrap();
    let site = openemployee_store::passkeys::Site::new("https://fixture.test").unwrap();
    f.store
        .passkey_invitation(&site, f.admin.id(), alias)
        .await
        .unwrap();
    enroll(&f.pool, alias).await;
    let mut plan = f.campaign().await;
    plan["reviewer_id"] = json!(alias);
    plan["start_minutes"] = json!(30);
    plan["remind_minutes"] = json!(10);
    let other = plan["grants"][1].clone();
    let group = f
        .call(&f.token, "/campaigns", Some(plan.clone()), CREATED)
        .await;
    let own = review(&group, &f.scope(1));
    let independent = review(&group, &other);
    f.bind_person(PROVIDER, "client-one", SUBJECT, f.employee.id())
        .await;
    f.bind_person(PROVIDER, "client-two", SUBJECT, alias).await;
    let rows = f.history(group["id"].as_str().unwrap()).await;
    let status = |id: &str| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(status(own), "stale");
    assert_eq!(status(independent), "scheduled");
    sqlx::query("UPDATE oe_access_reviews SET starts_at=opened_at")
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE oe_access_review_cycles SET scheduled_for=clock_timestamp()-interval '1 second',
                 remind_at=clock_timestamp()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    for path in ["/mine", "/mine?due_only=true"] {
        let visible = f.call(&session, path, None, StatusCode::OK).await;
        assert_eq!(visible["items"].as_array().unwrap().len(), 1);
        assert_eq!(visible["items"][0]["id"], independent);
        assert!(!visible.to_string().contains(SUBJECT));
    }
    f.decide(&session, own, "keep", STALE).await;
    f.decide(&session, independent, "keep", SAVED).await;
    f.call(&f.token, "/campaigns", Some(plan), STALE).await;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM oe_access_reviews")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_indirect_link_blocks_repeats_even_if_the_earlier_decisions_were_valid(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let bridge = f
        .store
        .add_employee(&f.admin, "Old local profile")
        .await
        .unwrap()
        .id;
    f.bind_person(PROVIDER, "a", SUBJECT, f.employee.id()).await;
    f.bind_person(PROVIDER, "b", SUBJECT, bridge).await;
    let second = "https://id.example.test/transition";
    f.bind_person(second, "a", "foreign-reference", bridge)
        .await;
    let series = f.open_series(f.recurring().await).await;
    f.keep_all().await;
    f.bind_person(second, "b", "foreign-reference", f.reviewer)
        .await;
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(bridge)
        .execute(&f.pool)
        .await
        .unwrap();
    install(&f.pool).await.unwrap();
    f.move_window(&series, 2, false).await;
    assert!(cycles::advance(&f.site()).await.unwrap());
    let windows = f.windows(&series).await;
    for i in [1, 2] {
        assert_eq!(windows[i]["state"], "blocked");
        assert_eq!(windows[i]["reason"], "reviewer_changed");
    }
    assert_eq!(f.mine().await, json!([]));
    let rows = f.history(&series).await;
    assert!(
        rows.as_array()
            .unwrap()
            .iter()
            .all(|item| item["status"] == "kept")
    );
    assert!(f.allowed().await);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn matching_names_and_different_issuers_or_subject_case_are_not_links(pool: PgPool) {
    let f = Fixture::new(pool).await;
    sqlx::query("UPDATE principals SET name='Same label' WHERE id=ANY($1)")
        .bind([f.employee.id(), f.reviewer].as_slice())
        .execute(&f.pool)
        .await
        .unwrap();
    f.bind_person(PROVIDER, "current", SUBJECT, f.employee.id())
        .await;
    f.bind_person(
        "https://login.example.test/other",
        "current",
        SUBJECT,
        f.reviewer,
    )
    .await;
    f.bind_person(PROVIDER, "current", &SUBJECT.to_lowercase(), f.reviewer)
        .await;
    let id = f.open(1).await;
    f.decide(&f.reader, &id, "suspend", SAVED).await;
    assert!(!f.allowed().await);
}

impl Fixture {
    async fn bind_person(&self, issuer: &str, client: &str, subject: &str, employee: Uuid) {
        let oidc = Identity::open(self.store.clone(), self.licenses.clone(), None)
            .await
            .unwrap();
        let settings = serde_json::from_value(json!({
            "issuer":issuer, "client_id":client,
            "authorization_endpoint":"https://login.example.test/authorize",
            "token_endpoint":"https://login.example.test/token",
            "jwks_url":"https://login.example.test/jwks",
            "redirect_uri":"https://desk.example.test/api/v1/enterprise/oidc/callback"
        }))
        .unwrap();
        oidc.configure(&self.admin, settings, None).await.unwrap();
        oidc.bind(&self.admin, subject, employee).await.unwrap();
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_new_binding_invalidates_an_open_review_and_cannot_follow_reappointment(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.bind_person(PROVIDER, "old-client", SUBJECT, f.employee.id())
        .await;
    let id = f.open(1).await;
    assert_eq!(f.mine().await[0]["id"], id);
    f.bind_person(PROVIDER, "replacement-client", SUBJECT, f.reviewer)
        .await;
    f.decide(&f.reader, &id, "keep", STALE).await;
    f.decide(&f.reader, &id, "limit", STALE).await;
    f.decide(&f.reader, &id, "suspend", STALE).await;
    assert_eq!(f.mine().await, json!([]));
    assert!(f.allowed().await);
    let page = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(page["items"][0]["status"], "stale");
    assert_eq!(page["grants"][0]["excluded_reviewers"], json!([f.reviewer]));
    assert!(!page.to_string().contains(SUBJECT));
    assert!(!page.to_string().contains(PROVIDER));
    f.grant(1, true).await;
    f.grant(2, false).await;
    f.call(&f.token, "", Some(f.draft(3)), STALE).await;
    assert_eq!(f.mine().await, json!([]));
    assert!(f.allowed().await);
}
