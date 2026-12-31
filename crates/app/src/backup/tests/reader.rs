use super::*;
use chrono::{Duration, Utc};
use openemployee_store::{
    Human, NewSource,
    reader_oauth::{Challenge, Issued, Refresh, Registration},
};
use zeroize::Zeroizing;

const DESK: &str = "https://desk.example.org";
const DRIVE: &str = "https://www.googleapis.com/drive/v3";

fn nonce() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn issued() -> Issued<'static> {
    Issued {
        label: Some("employee@company.test"),
        subject: "employee-id",
        access: "personal-read-fixture",
        refresh: "single-use-rotation-fixture",
        expires_at: Utc::now() + Duration::seconds(110),
    }
}

async fn register(store: &Store, owner: &Human, key: &Keyring, label: &str) -> (Uuid, Uuid) {
    let connection = store
        .register_knowledge_source(
            owner,
            NewSource {
                label: label.into(),
                provider: "google.drive".into(),
                endpoint: DRIVE.into(),
                index_credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let registration = store
        .register_reader_app(
            owner,
            connection,
            Registration {
                provider: "google.drive".into(),
                endpoint: DRIVE.into(),
                tenant: "company.test".into(),
                client_id: "desk".into(),
                client_secret: Zeroizing::new(nonce()),
                redirect_uri: format!("{DESK}/api/v1/knowledge/oauth/google.drive/callback"),
                scopes: vec![
                    "openid".into(),
                    "email".into(),
                    "https://www.googleapis.com/auth/drive.readonly".into(),
                ],
            },
            key,
        )
        .await
        .unwrap();
    (connection, registration)
}

async fn begin(
    store: &Store,
    owner: &Human,
    key: &Keyring,
    app: (Uuid, Uuid),
) -> (Uuid, String, String) {
    let (state, browser) = (nonce(), nonce());
    let (flow, _) = store
        .begin_reader_consent(
            owner,
            app.0,
            Challenge {
                registration: app.1,
                origin: DESK,
                state: &state,
                browser: &browser,
                verifier: &nonce(),
            },
            key,
        )
        .await
        .unwrap();
    (flow, state, browser)
}

async fn stage(store: &Store, owner: &Human, key: &Keyring, app: (Uuid, Uuid)) -> Uuid {
    let (flow, state, browser) = begin(store, owner, key, app).await;
    let request = store
        .take_reader_consent("google.drive", &state, &browser, key)
        .await
        .unwrap();
    store
        .stage_reader_consent(request, issued(), key)
        .await
        .unwrap();
    flow
}

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn restore_retires_both_ready_and_in_flight_private_reviews(pool: sqlx::PgPool) {
    use openemployee_store::{
        CollectionGrant, Delegate, ResearchPolicy, ResearchSettings, SelectSource,
    };
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let key = fixture_key();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let person = store
        .add_employee(&admin, "Visiting registrar")
        .await
        .unwrap()
        .id;
    let token = store.employee_session(&admin, person).await.unwrap();
    let verify = || {
        sqlx::query(
            "UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1 AND revoked_at IS NULL",
        )
        .bind(person)
        .execute(&pool)
    };
    verify().await.unwrap();
    let employee = store.authenticate(&token).await.unwrap();
    let seat = fixture.seats[0];
    let worker: Uuid =
        sqlx::query_scalar("UPDATE seats SET mode='supervised' WHERE id=$1 RETURNING principal_id")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    store
        .set_requester(&admin, seat, person, true)
        .await
        .unwrap();
    let app = register(&store, &admin, &key, "Privately shared file").await;
    let collection = store
        .select_source(
            &admin,
            app.0,
            SelectSource {
                label: "Invoices".into(),
                external_id: "items".into(),
                synchronized: false,
            },
        )
        .await
        .unwrap();
    for (index, principal_id) in [person, worker].into_iter().enumerate() {
        store
            .set_collection_grant(
                &admin,
                collection,
                index as i64 + 1,
                principal_id,
                Some(CollectionGrant {
                    principal_id,
                    can_publish: false,
                    can_delegate: principal_id == person,
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
    }
    let approved = stage(&store, &employee, &key, app).await;
    let identity = store
        .confirm_reader_consent(&employee, app.0, approved, &key)
        .await
        .unwrap();
    let config = store.research_settings(&admin, seat).await.unwrap();
    let duty = config["duties"][0]["id"].as_str().unwrap().to_owned();
    store
        .configure_research(
            &admin,
            seat,
            ResearchSettings {
                revision: 0,
                role_digest: config["role_digest"].as_str().unwrap().into(),
                policy: Some(ResearchPolicy {
                    duty: duty.clone(),
                    collections: [collection].into(),
                    deep: false,
                    longer_brief_replies: false,
                    brief_reply_tokens: None,
                    direct_brief_replies: false,
                    guided_brief_replies: false,
                    review_packet_findings: false,
                }),
            },
        )
        .await
        .unwrap();
    let grant = store
        .delegate_source(
            &employee,
            Delegate {
                id: Uuid::new_v4(),
                seat,
                collection,
                item: "17".into(),
                duty,
                standing: true,
                purpose: "Check invoice dates".into(),
                expires_at: Utc::now() + Duration::seconds(90),
            },
        )
        .await
        .unwrap();
    let submit = |label| {
        store.submit(
            &employee,
            seat,
            "Private",
            json!({"personal_research":grant}),
            label,
        )
    };
    let ready = submit("ready").await.unwrap().id;
    let pending = submit("pending").await.unwrap().id;
    let report = key
        .seal_extension("knowledge.report", ready, r#"{"report":"Thursday"}"#)
        .unwrap();
    sqlx::query("UPDATE task_delegations SET report=$2,source_revision='v1',recorded_at=now() WHERE task_id=$1")
        .bind(ready).bind(report).execute(&pool).await.unwrap();
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(ready)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        store
            .open_personal_report(&employee, ready, "v1", &key)
            .await
            .unwrap()["report"],
        "Thursday"
    );
    let lease = store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), pending);
    let access = store.delegated_read(&lease).await.unwrap().unwrap();
    assert_eq!(access.id, grant);
    let promise = store
        .create_commitment(
            &admin,
            pending,
            "Check dates",
            Utc::now() + Duration::hours(3),
        )
        .await
        .unwrap();

    pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    assert!(store.authenticate(&token).await.is_err());
    assert!(store.claim_live().await.unwrap().is_none());
    assert!(store.delegated_read(&lease).await.is_err());
    assert!(
        store
            .finish_delegated_read(&lease, grant, "v1", "Late answer", &key)
            .await
            .is_err()
    );
    let owner = store
        .authenticate(&store.recovery_session(admin.id()).await.unwrap())
        .await
        .unwrap();
    let new_session = store.employee_session(&owner, person).await.unwrap();
    verify().await.unwrap();
    let fresh = store.authenticate(&new_session).await.unwrap();
    assert!(
        store
            .open_personal_report(&fresh, ready, "v1", &key)
            .await
            .is_err()
    );
    assert!(store.delegated_sources(&fresh).await.unwrap().is_empty());
    assert_eq!(store.commitments(&owner).await.unwrap()[0].id, promise.id);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT count(*)=2 AND bool_and(t.requester_id=$1 AND t.seat_id=$2
           AND d.report IS NULL AND d.source_revision IS NULL AND d.expires_at<=clock_timestamp()
           AND g.revoked_at IS NOT NULL AND i.revoked_at IS NOT NULL AND octet_length(i.secret)=0
           AND s.paused AND (t.id<>$4 OR t.state='queued'))
         FROM task_delegations d JOIN knowledge_delegations g ON g.id=d.grant_id
         JOIN knowledge_identities i ON i.id=g.identity_id
         JOIN tasks t ON t.id=d.task_id JOIN seats s ON s.id=t.seat_id WHERE i.id=$3"
        )
        .bind(person)
        .bind(seat)
        .bind(identity)
        .bind(pending)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
}

#[sqlx::test(migrator = "MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn restored_accounts_require_new_consent_even_after_fresh_signin(pool: sqlx::PgPool) {
    exercise_reader_restore(pool, fixture_key(), async |pool, key| {
        pause_restored(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        (pool, key)
    })
    .await;
}

#[cfg(feature = "reader-archive-acceptance")]
mod archive;

async fn exercise_reader_restore(
    pool: sqlx::PgPool,
    key: Keyring,
    restore: impl AsyncFnOnce(sqlx::PgPool, Keyring) -> (sqlx::PgPool, Keyring),
) {
    async fn emulate_verified_signin(pool: &sqlx::PgPool, owner: &Human) {
        let verified = sqlx::query(
            "UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1 AND revoked_at IS NULL",
        )
        .bind(owner.id())
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(verified.rows_affected(), 1);
    }

    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Company", "Owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    emulate_verified_signin(&pool, &owner).await;
    let pending = register(&store, &owner, &key, "Pending callback").await;
    let review = register(&store, &owner, &key, "Awaiting confirmation").await;
    let renewing = register(&store, &owner, &key, "Active account").await;
    let (_, state, browser) = begin(&store, &owner, &key, pending).await;
    let review_flow = stage(&store, &owner, &key, review).await;
    let approved = stage(&store, &owner, &key, renewing).await;
    let prior_id = store
        .confirm_reader_consent(&owner, renewing.0, approved, &key)
        .await
        .unwrap();
    let before = store.source_access(&owner, renewing.0, None).await.unwrap();
    sqlx::query(
        "INSERT INTO knowledge_pending_personal_reads(scope_digest,nonce,expires_at)
        VALUES($1,gen_random_uuid(),clock_timestamp()+interval '5 minutes')",
    )
    .bind(nonce())
    .execute(&pool)
    .await
    .unwrap();
    let Refresh::Pending(lease) = store
        .reserve_reader_refresh(&owner, renewing.0, &key)
        .await
        .unwrap()
    else {
        panic!("expected one in-flight renewal");
    };

    let (pool, key) = restore(pool, key).await;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    assert!(store.authenticate(&token).await.is_err());
    let recovery = store.recovery_session(owner.id()).await.unwrap();
    let fresh = store.authenticate(&recovery).await.unwrap();
    assert!(!store.independently_verified(&fresh).await.unwrap());
    emulate_verified_signin(&pool, &owner).await;
    assert!(
        store
            .take_reader_consent("google.drive", &state, &browser, &key)
            .await
            .is_err()
    );
    assert!(
        store
            .confirm_reader_consent(&fresh, review.0, review_flow, &key)
            .await
            .is_err()
    );
    assert!(
        store
            .finish_reader_refresh(&fresh, *lease, Some(issued()), &key)
            .await
            .is_err()
    );
    for app in [pending, review, renewing] {
        let status = store.reader_connection_status(&fresh, app.0).await.unwrap();
        assert_eq!(status["state"], "available");
        assert_eq!(status["verified"], true);
        assert_eq!(status["registration"], json!(app.1));
        assert!(store.source_access(&fresh, app.0, None).await.is_err());
    }
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT NOT EXISTS(SELECT 1 FROM knowledge_oauth_flows)
        AND NOT EXISTS(SELECT 1 FROM knowledge_pending_personal_reads)
        AND EXISTS(SELECT 1 FROM knowledge_oauth_grants g JOIN knowledge_identities i ON i.id=g.identity_id
          WHERE i.id=$1 AND i.revoked_at IS NOT NULL AND octet_length(i.secret)=0
            AND g.refresh_secret IS NULL AND g.lease IS NULL AND g.account_label IS NULL)"
    ).bind(prior_id).fetch_one(&pool).await.unwrap());
    // A new consent works, but a pre-restore read cannot be delivered under it.
    let new_flow = stage(&store, &fresh, &key, renewing).await;
    let id = store
        .confirm_reader_consent(&fresh, renewing.0, new_flow, &key)
        .await
        .unwrap();
    assert_ne!(prior_id, id);
    assert_eq!(
        store
            .source_access(&fresh, renewing.0, None)
            .await
            .unwrap()
            .identity,
        Some(id)
    );
    assert!(store.check_source_access(&fresh, &before).await.is_err());
    pool.close().await;
}
