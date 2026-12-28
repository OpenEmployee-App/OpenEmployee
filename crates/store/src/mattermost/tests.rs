use super::*;
use crate::{Revocable, chat_routing::Route};
use std::{io::Write, os::unix::fs::OpenOptionsExt};

const BOT: &str = "b1234567890123456789012345";
const ACTOR: &str = "u1234567890123456789012345";
const ROOM: &str = "r1234567890123456789012345";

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

struct Site {
    store: Store,
    key: Keyring,
    admin: Human,
    worker: Uuid,
    user: Human,
    plan: Plan,
}

impl Site {
    fn route(&self) -> Route {
        Route {
            connection: self.plan.id,
            actor: ACTOR.into(),
            conversation: ROOM.into(),
            employee: self.user.id(),
            seat: self.worker,
        }
    }

    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store { pool };
        let seed = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&seed.admin_token).await.unwrap();
        let worker = seed.seats[0];
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(worker)
            .fetch_one(&store.pool)
            .await
            .unwrap();
        let employee = store.add_employee(&admin, "Member").await.unwrap().id;
        let user = store
            .authenticate(&store.employee_session(&admin, employee).await.unwrap())
            .await
            .unwrap();
        let plan = Plan {
            id: Uuid::new_v4(),
            label: "Service desk".into(),
            team_id: team,
            approved_server: "https://mm.example.org/chats".into(),
            remote_team: "t1234567890123456789012345".into(),
            bot_id: BOT.into(),
        };
        let key = keyring();
        let preview = plan.preview().unwrap();
        let digest = preview["digest"].as_str().unwrap();
        assert!(
            store
                .register_mattermost(&user, &plan, digest, "fixture-bot", &key)
                .await
                .is_err()
        );
        assert!(
            store
                .register_mattermost(&admin, &plan, "stale", "fixture-bot", &key)
                .await
                .is_err()
        );
        store
            .register_mattermost(&admin, &plan, digest, "fixture-bot", &key)
            .await
            .unwrap();
        assert_eq!(
            store.chat_receiver_receipt(&admin, plan.id).await.unwrap(),
            json!({"connection":plan.id,"provider":"mattermost","digest":digest})
        );
        let s = Self {
            store,
            key,
            admin,
            worker,
            user,
            plan,
        };
        assert!(s.store.chat_route(&s.admin, s.route(), None).await.is_err());
        s.store
            .set_requester(&s.admin, worker, employee, true)
            .await
            .unwrap();
        assert!(
            s.store
                .chat_route(
                    &s.admin,
                    Route {
                        actor: BOT.into(),
                        ..s.route()
                    },
                    None
                )
                .await
                .is_err()
        );
        let preview = s.store.chat_route(&s.admin, s.route(), None).await.unwrap();
        assert_eq!(preview["review"]["app"]["realm"], s.plan.remote_team);
        s.store
            .chat_route(&s.admin, s.route(), preview["digest"].as_str())
            .await
            .unwrap();
        sqlx::query("UPDATE mattermost_direct_routes SET start_ms=start_ms-60000")
            .execute(&s.store.pool)
            .await
            .unwrap();
        s
    }
    async fn lease(&self) -> Lease {
        sqlx::query("UPDATE mattermost_direct_routes SET next_poll=now()")
            .execute(&self.store.pool)
            .await
            .unwrap();
        self.store
            .claim_mattermost(&self.key)
            .await
            .unwrap()
            .unwrap()
    }
    async fn status(&self) -> Value {
        let all = self.store.mattermost_status(&self.admin).await.unwrap();
        assert!(!serde_json::to_string(&all).unwrap().contains("fixture-bot"));
        all[0]["routes"][0].clone()
    }
    async fn count(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM intake WHERE provider='mattermost'")
            .fetch_one(&self.store.pool)
            .await
            .unwrap()
    }
}

fn msg(lease: &Lease, id: char, text: &str) -> Message {
    Message {
        event: id.to_string().repeat(26),
        text: text.into(),
        created_ms: lease.upper_ms() - 2000,
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn mattermost_atomic_cursor_and_duplicate_delivery(pool: sqlx::PgPool) {
    let s = Site::new(pool).await;
    let lease = s.lease().await;
    assert!(s.store.claim_mattermost(&s.key).await.unwrap().is_none());
    assert_eq!(s.status().await["cursor_ms"], 0);
    let same = msg(&lease, 'x', "Bring the report");
    let other = msg(&lease, 'x', "Changed");
    assert!(matches!(
        s.store
            .finish_mattermost(&lease, &[same, other], false)
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(s.count().await, 0);
    assert_eq!(s.status().await["cursor_ms"], 0);
    let page = [
        msg(&lease, 'x', "Bring the report"),
        msg(&lease, 'y', "Book transport"),
    ];
    assert_eq!(
        s.store
            .finish_mattermost(&lease, &page, false)
            .await
            .unwrap(),
        2
    );
    let restarted = Store::from_pool(s.store.pool.clone()).await.unwrap();
    assert_eq!(s.status().await["cursor_ms"], lease.upper_ms());
    let next = s.lease().await;
    assert_eq!(
        restarted
            .finish_mattermost(&next, &page, false)
            .await
            .unwrap(),
        0
    );
    assert_eq!(s.count().await, 2);
    let (person,seat,room,input):(Uuid,Uuid,String,Value)=sqlx::query_as(
        "SELECT t.requester_id,t.seat_id,r.channel,t.input FROM tasks t JOIN task_reply_routes r ON t.id=r.task_id
        WHERE r.provider='mattermost' AND r.external_actor=$1 AND r.thread_id=$2 AND r.connection_id=$3")
        .bind(ACTOR).bind(&page[0].event).bind(s.plan.id).fetch_one(&s.store.pool).await.unwrap();
    assert_eq!((person, seat, room.as_str()), (s.user.id(), s.worker, ROOM));
    assert_eq!(
        input,
        json!({"source":"mattermost","request":"Bring the report"})
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn mattermost_fences_expired_lease_and_authorization_gaps(pool: sqlx::PgPool) {
    let s = Site::new(pool).await;
    let stale = s.lease().await;
    sqlx::query("UPDATE mattermost_direct_routes SET lease_until=now()-interval '1 second'")
        .execute(&s.store.pool)
        .await
        .unwrap();
    let next = s.lease().await;
    assert!(s.store.finish_mattermost(&stale, &[], false).await.is_err());
    s.store
        .fail_mattermost(&stale, Failure::Backlog)
        .await
        .unwrap();
    assert!(s.status().await["failure"].is_null());
    let pending = [msg(&next, 'q', "Do not import this")];
    s.store
        .set_requester(&s.admin, s.worker, s.user.id(), false)
        .await
        .unwrap();
    s.store
        .set_requester(&s.admin, s.worker, s.user.id(), true)
        .await
        .unwrap();
    assert!(
        s.store
            .finish_mattermost(&next, &pending, false)
            .await
            .is_err()
    );
    let status = s.status().await;
    let revision = status["revision"].as_i64().unwrap();
    assert_eq!(status["failure"], "authority");
    assert!(s.store.claim_mattermost(&s.key).await.unwrap().is_none());
    assert!(
        s.store
            .restart_mattermost(&s.user, s.plan.id, ROOM, revision)
            .await
            .is_err()
    );
    assert!(
        s.store
            .restart_mattermost(&s.admin, s.plan.id, ROOM, revision - 1)
            .await
            .is_err()
    );
    s.store
        .restart_mattermost(&s.admin, s.plan.id, ROOM, revision)
        .await
        .unwrap();
    let current = s.lease().await;
    assert!(
        s.store
            .finish_mattermost(&current, &pending, false)
            .await
            .is_err()
    );
    s.store
        .revoke(&s.admin, Revocable::Connection, s.plan.id)
        .await
        .unwrap();
    assert!(
        s.store
            .finish_mattermost(&current, &[], false)
            .await
            .is_err()
    );
    assert_eq!(s.count().await, 0);
}
