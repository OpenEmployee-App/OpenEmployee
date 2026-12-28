//! Applied rollback decisions must still name the exact post-release state.
use super::*;
use crate::{
    delivery::{Delivery, tests::check_access_receipts},
    entitlement::tests::{claims, issue, signer},
};
use reqwest::{Client, RequestBuilder};
use serde_json::{Value, json};
use sqlx::PgPool;

mod application;
mod inspection;

struct Fixture {
    pool: PgPool,
    core: Store,
    admin: String,
    actor: Uuid,
    other: String,
    second: Uuid,
    url: String,
    http: Client,
    server: tokio::task::JoinHandle<()>,
    changes: Vec<Value>,
    before: i64,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let admin = core.seed_fixture().await.unwrap().admin_token;
        let user = core.authenticate(&admin).await.unwrap();
        let actor = user.id();
        let second=sqlx::query_scalar("INSERT INTO principals(id,kind,name) VALUES(gen_random_uuid(),'admin','PRIVATE operator') RETURNING id")
            .fetch_one(&pool).await.unwrap();
        let other = core.recovery_session(second).await.unwrap();
        let mut directory = core.directory(&user).await.unwrap();
        directory.sort_unstable_by_key(|seat| seat.id);
        let mut changes = Vec::new();
        for seat in &directory[..2] {
            let mut pack = core
                .export_role(&user, &seat.role, &seat.role_digest)
                .await
                .unwrap();
            pack.mission.push_str(" PRIVATE change.");
            let digest = core.publish_role(&user, pack).await.unwrap();
            changes.push(json!({"seat":seat.id,"digest":digest,"expected_digest":seat.role_digest,"expected_policy_revision":1}));
        }
        let (sign, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&sign, &claims(org, Utc::now())))
            .await
            .unwrap();
        Delivery::install(&pool).await.unwrap();
        let app = mount(core.clone(), licenses).await.unwrap();
        let before = sqlx::query_scalar("SELECT max(seq) FROM history")
            .fetch_one(&pool)
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/v1/enterprise/rollouts",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = Client::builder().no_proxy().build().unwrap();
        Self {
            pool,
            core,
            admin,
            actor,
            other,
            second,
            url,
            http,
            server,
            changes,
            before,
        }
    }

    fn stage(&self, changes: &[Value]) -> RequestBuilder {
        self.http
            .post(&self.url)
            .bearer_auth(&self.admin)
            .json(&json!({"minutes":10,"changes":changes}))
    }

    fn rollback(&self, id: Uuid) -> RequestBuilder {
        self.http
            .post(format!("{}/{id}/rollback", self.url))
            .bearer_auth(&self.other)
            .json(&json!({"minutes":10}))
    }

    async fn apply(&self, id: Uuid) {
        let response = self
            .http
            .post(format!("{}/{id}/apply", self.url))
            .bearer_auth(&self.admin)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    async fn counts(&self, total: i64) {
        let rows:(i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM oe_role_rollouts),
             (SELECT count(*) FROM oe_role_release_grants),(SELECT count(*) FROM oe_role_rollout_seats)")
            .fetch_one(&self.pool).await.unwrap();
        assert_eq!(rows, (total, total, 2 * total));
    }

    async fn events(&self) -> Vec<(Uuid, String, Value)> {
        sqlx::query_as("SELECT actor_id,event,detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(self.before)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }
}

async fn created(request: RequestBuilder) -> Uuid {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["seats"].as_array().unwrap().len(), 2);
    assert_eq!(body["stale_or_drifted"], json!([]));
    serde_json::from_value(body["signoff"]["id"].clone()).unwrap()
}

async fn refused(request: RequestBuilder, status: StatusCode) {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), status);
    assert!(response.bytes().await.unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_policy_change_on_one_seat_blocks_the_old_inverse_but_not_fresh_review(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let id = created(f.stage(&f.changes)).await;
    f.apply(id).await;
    let actor = f.core.authenticate(&f.admin).await.unwrap();
    let changed: Uuid = serde_json::from_value(f.changes[1]["seat"].clone()).unwrap();
    f.core
        .set_source_rules(
            &actor,
            changed,
            serde_json::from_value(json!({"expected_revision":0,"rules":[{
                "id":"new-rule","source":"mail","mode":"flag","literal":"PRIVATE exception"
            }]}))
            .unwrap(),
        )
        .await
        .unwrap();

    refused(f.rollback(id), StatusCode::CONFLICT).await;
    let current: Value = f
        .http
        .get(format!("{}/{id}", f.url))
        .bearer_auth(&f.admin)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(current["stale_or_drifted"], json!([changed]));
    let mut restore = Vec::new();
    for (change, seat) in f.changes.iter().zip(current["seats"].as_array().unwrap()) {
        assert_eq!(seat["current_digest"], change["digest"]);
        restore.push(
            json!({"seat":seat["seat_id"],"expected_digest":seat["current_digest"],
            "expected_policy_revision":seat["current_revision"],"digest":seat["from_digest"]}),
        );
    }
    let mut stale = restore.clone();
    stale[1]["expected_policy_revision"] = json!(2);
    refused(f.stage(&stale), StatusCode::CONFLICT).await;
    f.counts(1).await;
    let reviewed = created(f.stage(&restore)).await;
    f.apply(reviewed).await;
    let inverse = created(f.rollback(reviewed)).await;
    f.apply(inverse).await;
    f.counts(3).await;

    let (a, b) = (f.actor, f.second);
    let expected = [
        (a, "release.signed_off"),
        (a, "seat.role_pinned"),
        (a, "seat.role_pinned"),
        (a, "release.applied"),
        (a, "content.rules_changed"),
        (b, "release.rollback_denied"),
        (a, "admin.rollout_viewed"),
        (a, "release.signoff_denied"),
        (a, "release.signed_off"),
        (a, "seat.role_pinned"),
        (a, "seat.role_pinned"),
        (a, "release.applied"),
        (b, "release.rollback_signed_off"),
        (a, "seat.role_pinned"),
        (a, "seat.role_pinned"),
        (a, "release.applied"),
    ];
    let rows = f.events().await;
    assert_eq!(
        rows.iter()
            .map(|(actor, name, _)| (*actor, name.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    for (_, event, detail) in rows {
        if event.ends_with("_denied") {
            assert_eq!(detail, json!({}));
        }
        if event == "release.rollback_signed_off" {
            assert_eq!(detail, json!({"rollout_id":inverse}));
        }
    }
    check_access_receipts(&f.pool, f.before, &expected, "release.rollback_denied").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn delayed_inverse_signoff_never_leaves_an_expired_or_unattributed_grant(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let id = created(f.stage(&f.changes)).await;
    f.apply(id).await;
    let before = f.events().await;
    // Shorten the fixture's review window at insertion, then let the real
    // database clock cross it while projecting the provisional success.
    sqlx::raw_sql("CREATE SEQUENCE window_probe;
        CREATE FUNCTION short_signoff() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN NEW.expires_at:=NEW.approved_at + interval '3 seconds'; RETURN NEW; END $$;
        CREATE TRIGGER shorten_inverse BEFORE INSERT ON oe_role_rollouts FOR EACH ROW
            WHEN(NEW.rollback_of IS NOT NULL) EXECUTE FUNCTION short_signoff();
        CREATE FUNCTION await_signoff() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            PERFORM nextval('window_probe');
            PERFORM pg_sleep_until((SELECT expires_at FROM oe_role_rollouts WHERE rollback_of IS NOT NULL));
            RETURN NEW;
        END $$;
        CREATE TRIGGER wait_inverse BEFORE INSERT ON oe_audit_evidence FOR EACH ROW
            WHEN(NEW.event='release.rollback_signed_off') EXECUTE FUNCTION await_signoff()")
        .execute(&f.pool).await.unwrap();
    refused(f.rollback(id), StatusCode::CONFLICT).await;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT is_called FROM window_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap()
    );
    f.counts(1).await;
    let events = f.events().await;
    assert_eq!(&events[..before.len()], before);
    assert_eq!(
        &events[before.len()..],
        [(f.second, "release.rollback_withheld".into(), json!({}))]
    );
    sqlx::raw_sql("DROP TRIGGER shorten_inverse ON oe_role_rollouts;
        CREATE OR REPLACE FUNCTION await_signoff() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            PERFORM nextval('window_probe');
            PERFORM pg_sleep_until((SELECT max(expires_at) FROM sessions WHERE principal_id=NEW.actor_id));
            RETURN NEW;
        END $$;").execute(&f.pool).await.unwrap();
    sqlx::query("UPDATE sessions SET expires_at=clock_timestamp()+interval '3 seconds' WHERE principal_id=$1")
        .bind(f.second).execute(&f.pool).await.unwrap();
    refused(f.rollback(id), StatusCode::UNAUTHORIZED).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT last_value FROM window_probe")
            .fetch_one(&f.pool)
            .await
            .unwrap(),
        2
    );
    f.counts(1).await;
    assert_eq!(f.events().await, events);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn unavailable_projection_does_not_leave_rollback_grants_or_false_refusals(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let id = created(f.stage(&f.changes)).await;
    let before = f.events().await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT fixture_no_inverse
        CHECK(event NOT LIKE 'release.rollback%') NOT VALID",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    refused(f.rollback(id), StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(f.events().await, before);
    f.apply(id).await;
    let applied = f.events().await;
    refused(f.rollback(id), StatusCode::SERVICE_UNAVAILABLE).await;
    f.counts(1).await;
    assert_eq!(f.events().await, applied);
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT fixture_no_inverse")
        .execute(&f.pool)
        .await
        .unwrap();
    created(f.rollback(id)).await;
    f.counts(2).await;
}
