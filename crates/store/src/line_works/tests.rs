use super::*;
use crate::{Revocable, chat_routing::Route};
use std::{io::Write, os::unix::fs::OpenOptionsExt};

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn never_dispatch_a_collision_expired_message_or_withdrawn_grant(pool: sqlx::PgPool) {
    let f = Fixture::setup(pool).await;
    let at = chrono::Utc::now().timestamp_millis();
    f.stage(at, "A").await;
    let old = f.claim().await;
    assert!(matches!(
        f.store
            .stage_line_works(&f.access().await, ACTOR, at, "B", &f.key)
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(f.count("conflict").await, 1);
    assert!(
        f.store
            .finish_line_works(&old, Verification::Confirmed, &f.key)
            .await
            .is_err()
    );
    f.stage(at + 1, "Check upstream").await;
    let denied = f.claim().await;
    f.store
        .finish_line_works(&denied, Verification::Denied, &f.key)
        .await
        .unwrap();
    f.stage(at + 1, "Check upstream").await;
    assert_eq!(f.count("denied").await, 1);
    f.stage(at + 2, "Expired").await;
    sqlx::query("UPDATE line_works_pending SET expires_at=now() WHERE status='pending'")
        .execute(&f.store.pool)
        .await
        .unwrap();
    assert!(f.store.claim_line_works(&f.key).await.unwrap().is_none());
    assert_eq!(f.count("expired").await, 1);
    f.stage(at + 3, "Lost grant").await;
    let revoked = f.claim().await;
    f.store
        .set_requester(&f.admin, f.seat, f.employee, false)
        .await
        .unwrap();
    f.store
        .finish_line_works(&revoked, Verification::Confirmed, &f.key)
        .await
        .unwrap();
    assert_eq!(f.count("denied").await, 2);
    f.store
        .set_requester(&f.admin, f.seat, f.employee, true)
        .await
        .unwrap();
    f.stage(at + 4, "Account disabled").await;
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(f.employee)
        .execute(&f.store.pool)
        .await
        .unwrap();
    assert_eq!(f.count("denied").await, 3);
    sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
        .bind(f.employee)
        .execute(&f.store.pool)
        .await
        .unwrap();
    assert!(matches!(
        f.store
            .stage_line_works(&f.access().await, ACTOR, at + 5, "Stale actor", &f.key)
            .await,
        Err(Error::Denied)
    ));
    let route = || Route {
        connection: f.id,
        actor: ACTOR.into(),
        conversation: ACTOR.into(),
        employee: f.employee,
        seat: f.seat,
    };
    let review = f.store.chat_route(&f.admin, route(), None).await.unwrap();
    f.store
        .chat_route(&f.admin, route(), review["digest"].as_str())
        .await
        .unwrap();
    f.stage(
        chrono::Utc::now().timestamp_millis().max(at + 6),
        "Receiver revoked",
    )
    .await;
    f.store
        .revoke(&f.admin, Revocable::Connection, f.id)
        .await
        .unwrap();
    assert_eq!(f.count("denied").await, 4);
    assert!(f.store.chat_apps(&f.admin).await.unwrap().is_empty());
    let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM intake WHERE provider='line_works'")
        .fetch_one(&f.store.pool)
        .await
        .unwrap();
    assert_eq!(tasks, 0);
}

const ACTOR: &str = "acct-prv-007";
const SIGNING: &str = "fixture-callback-key";
const READER: &str = "fixture-read-only-access";

struct Fixture {
    store: Store,
    key: Keyring,
    admin: Human,
    employee: Uuid,
    seat: Uuid,
    id: Uuid,
}

impl Fixture {
    async fn setup(pool: sqlx::PgPool) -> Self {
        let store = Store { pool };
        let seed = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&seed.admin_token).await.unwrap();
        let employee = store.add_employee(&admin, "Casey").await.unwrap().id;
        let seat = seed.seats[0];
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        f.write_all(Keyring::generate().as_ref()).unwrap();
        let key = Keyring::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let id = Uuid::new_v4();
        let mut plan = Plan {
            id,
            label: "Receiving".into(),
            origin: "https://desk.example.org".into(),
            team_id: None,
            bot_id: 2000001,
            domain_id: 10000001,
        };
        let review = plan.preview().unwrap();
        let digest = review["digest"].as_str().unwrap();
        assert!(
            store
                .configure_line_works(&admin, &plan, "wrong", (SIGNING, READER), &key)
                .await
                .is_err()
        );
        for _ in 0..2 {
            store
                .configure_line_works(&admin, &plan, digest, (SIGNING, READER), &key)
                .await
                .unwrap();
        }
        assert_eq!(
            store.chat_receiver_receipt(&admin, id).await.unwrap(),
            json!({"connection":id,"provider":"line_works","digest":digest})
        );
        plan.id = Uuid::new_v4();
        plan.bot_id += 1;
        let digest = plan.preview().unwrap();
        assert!(matches!(
            store
                .configure_line_works(
                    &admin,
                    &plan,
                    digest["digest"].as_str().unwrap(),
                    (SIGNING, READER),
                    &key
                )
                .await,
            Err(Error::Conflict(_))
        ));
        let route = || Route {
            connection: id,
            actor: ACTOR.into(),
            conversation: ACTOR.into(),
            employee,
            seat,
        };
        assert!(store.chat_route(&admin, route(), None).await.is_err());
        store
            .set_requester(&admin, seat, employee, true)
            .await
            .unwrap();
        let mut bad = route();
        bad.conversation = "group".into();
        assert!(store.chat_route(&admin, bad, None).await.is_err());
        let reviewed = store.chat_route(&admin, route(), None).await.unwrap();
        store
            .chat_route(&admin, route(), reviewed["digest"].as_str())
            .await
            .unwrap();
        Self {
            store,
            key,
            admin,
            employee,
            seat,
            id,
        }
    }
    async fn access(&self) -> Access {
        self.store
            .line_works_receiver(self.id, &self.key)
            .await
            .unwrap()
    }
    async fn claim(&self) -> Delivery {
        self.store
            .claim_line_works(&self.key)
            .await
            .unwrap()
            .unwrap()
    }
    async fn stage(&self, at: i64, text: &str) {
        self.store
            .stage_line_works(&self.access().await, ACTOR, at, text, &self.key)
            .await
            .unwrap();
    }
    async fn ready(&self) {
        sqlx::query("UPDATE line_works_pending SET due_at=now() WHERE status='pending'")
            .execute(&self.store.pool)
            .await
            .unwrap();
    }
    async fn count(&self, status: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM line_works_pending WHERE status=$1 AND (sealed IS NULL)=(status<>'pending')")
            .bind(status).fetch_one(&self.store.pool).await.unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn receive_once_after_verified_reads_and_fence_old_work(pool: sqlx::PgPool) {
    let f = Fixture::setup(pool).await;
    let at = chrono::Utc::now().timestamp_millis();
    let app = f.access().await;
    assert!(
        f.store
            .stage_line_works(&app, ACTOR, at - 10_000, "Too early", &f.key)
            .await
            .is_err()
    );
    assert!(
        f.store
            .stage_line_works(&app, "other-user", at, "Wrong actor", &f.key)
            .await
            .is_err()
    );
    let text = "Confirm the order\nwith receiving.";
    tokio::join!(f.stage(at, text), f.stage(at, text));
    assert_eq!(f.count("pending").await, 1);
    let status = f.store.line_works_status(&f.admin).await.unwrap();
    assert_eq!(status[0]["pending"], 1);
    assert!(!json!(status).to_string().contains(READER));
    let first = f.claim().await;
    assert_eq!(first.access.reader(), READER);
    assert!(f.store.claim_line_works(&f.key).await.unwrap().is_none());
    f.ready().await;
    let retry = f.claim().await;
    assert!(
        f.store
            .finish_line_works(&first, Verification::Confirmed, &f.key)
            .await
            .is_err()
    );
    f.store
        .finish_line_works(&retry, Verification::Unavailable, &f.key)
        .await
        .unwrap();
    assert!(f.store.claim_line_works(&f.key).await.unwrap().is_none());
    f.ready().await;
    let renewed = f.claim().await;
    let revision = f
        .store
        .renew_line_works_reader(&f.admin, f.id, 1, "fixture-rotated-reader", &f.key)
        .await
        .unwrap();
    assert_eq!(revision, 2);
    assert!(
        f.store
            .renew_line_works_reader(&f.admin, f.id, 1, READER, &f.key)
            .await
            .is_err()
    );
    f.store
        .finish_line_works(&renewed, Verification::Confirmed, &f.key)
        .await
        .unwrap();
    assert_eq!(f.count("pending").await, 1);
    f.ready().await;
    let resumed = Store::from_pool(f.store.pool.clone()).await.unwrap();
    let confirmed = resumed.claim_line_works(&f.key).await.unwrap().unwrap();
    assert_eq!(confirmed.access.reader(), "fixture-rotated-reader");
    resumed
        .finish_line_works(&confirmed, Verification::Confirmed, &f.key)
        .await
        .unwrap();
    f.stage(at, text).await;
    assert_eq!(f.count("received").await, 1);
    let rows: Vec<(Uuid, Uuid, Value, String, String)> = sqlx::query_as(
        "SELECT requester_id,seat_id,input,channel,external_actor FROM tasks t
        JOIN task_reply_routes r ON r.task_id=t.id WHERE r.connection_id=$1",
    )
    .bind(f.id)
    .fetch_all(&f.store.pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![(
            f.employee,
            f.seat,
            json!({"source":"line_works","request":text}),
            ACTOR.into(),
            ACTOR.into()
        )]
    );
}
