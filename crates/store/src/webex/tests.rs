use super::*;
use crate::Revocable;
use std::{io::Write, os::unix::fs::OpenOptionsExt};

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

fn plan() -> Plan {
    Plan {
        id: Uuid::new_v4(),
        label: "Reception".into(),
        team_id: None,
        org_id: "company".into(),
        bot_id: "bot-person".into(),
        origin: "https://desk.example.org".into(),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn webex_rechecks_authority_and_accepts_one_task_per_verified_direct_message(
    pool: sqlx::PgPool,
) {
    use crate::chat_routing::Route;
    let store = Store { pool };
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Employee").await.unwrap().id;
    let p = plan();
    let review = p.preview().unwrap();
    let digest = review["digest"].as_str().unwrap();
    let key = keyring();
    store
        .reserve_webex(&admin, &p, digest, "fixture-token", &key)
        .await
        .unwrap();
    let seat = seed.seats[0];
    let route = || Route {
        connection: p.id,
        actor: "person".into(),
        employee,
        conversation: "direct".into(),
        seat,
    };
    assert!(matches!(
        store.chat_route(&admin, route(), None).await,
        Err(Error::NotFound)
    ));
    store
        .finish_webex(&admin, p.id, digest, Outcome::Confirmed("hook"))
        .await
        .unwrap();
    let access = store.webex_receiver(p.id, &key).await.unwrap();
    assert!(matches!(
        store.chat_route(&admin, route(), None).await,
        Err(Error::Conflict(_))
    ));
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let preview = store.chat_route(&admin, route(), None).await.unwrap();
    assert_eq!(preview["review"]["app"]["realm"], p.org_id);
    assert_eq!(preview["review"]["app"]["audience"], p.target());
    store
        .chat_route(&admin, route(), preview["digest"].as_str())
        .await
        .unwrap();
    for invalid in [
        Route {
            actor: "someone".into(),
            ..route()
        },
        Route {
            conversation: "second".into(),
            ..route()
        },
    ] {
        assert!(matches!(
            store.chat_route(&admin, invalid, None).await,
            Err(Error::Conflict(_))
        ));
    }
    let send = || store.intake_webex(&access, "person", "direct", "event", "My request");
    assert!(matches!(
        store
            .intake_webex(&access, "person", "second", "event", "My request")
            .await,
        Err(Error::Denied)
    ));
    let (a, b) = tokio::join!(send(), send());
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a.task_id, b.task_id);
    assert_ne!(a.duplicate, b.duplicate);
    let (actor,owner,input,room):(Uuid,Uuid,Value,String)=sqlx::query_as(
        "SELECT t.requester_id,t.seat_id,t.input,r.channel FROM tasks t JOIN task_reply_routes r ON t.id=r.task_id
         WHERE t.id=$1 AND r.provider='webex' AND r.external_actor='person' AND r.connection_id=$2")
        .bind(a.task_id).bind(p.id).fetch_one(&store.pool).await.unwrap();
    assert_eq!((actor, owner, room.as_str()), (employee, seat, "direct"));
    assert_eq!(input, json!({"source":"webex","request":"My request"}));
    assert!(matches!(
        store
            .intake_webex(&access, "person", "direct", "event", "Edited")
            .await,
        Err(Error::Conflict(_))
    ));
    store
        .set_requester(&admin, seat, employee, false)
        .await
        .unwrap();
    assert!(matches!(send().await, Err(Error::Denied)));
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    store
        .revoke(&admin, Revocable::Connection, p.id)
        .await
        .unwrap();
    assert!(matches!(send().await, Err(Error::Denied)));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_pending_bot_has_no_receiver_and_cannot_be_registered_twice(pool: sqlx::PgPool) {
    let store = Store { pool };
    let init = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&init.admin_token).await.unwrap();
    let uid = store.add_employee(&admin, "Verifier").await.unwrap().id;
    let user = store
        .authenticate(&store.employee_session(&admin, uid).await.unwrap())
        .await
        .unwrap();
    let key = keyring();
    let p = plan();
    let other = plan();
    let review = p.preview().unwrap();
    let digest = review["digest"].as_str().unwrap();
    let token = "fixture-token";
    assert!(matches!(
        store.reserve_webex(&user, &p, digest, token, &key).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .reserve_webex(&admin, &other, digest, token, &key)
            .await,
        Err(Error::Conflict(_))
    ));
    let reserve = || store.reserve_webex(&admin, &p, digest, token, &key);
    let (one, two) = tokio::join!(reserve(), reserve());
    let secret = match (one, two) {
        (Ok(Some(s)), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(Some(s))) => s,
        _ => panic!("expected one reservation"),
    };
    assert!(store.webex_receiver(p.id, &key).await.is_err());
    assert!(store.webex_recovery(&user, p.id, &key).await.is_err());
    let recovery = store.webex_recovery(&admin, p.id, &key).await.unwrap();
    assert_eq!(recovery.token.as_str(), token);
    assert_eq!(recovery.secret.as_str(), secret.as_str());
    assert!(
        store
            .webex_recovery(&admin, p.id, &keyring())
            .await
            .is_err()
    );
    let visible = serde_json::to_string(&store.webex_setups(&admin).await.unwrap()).unwrap();
    assert!(!visible.contains(token) && !visible.contains(secret.as_str()));
    store
        .finish_webex(&admin, p.id, digest, Outcome::Uncertain)
        .await
        .unwrap();
    assert!(reserve().await.is_err());
    assert!(
        store
            .finish_webex(&admin, p.id, digest, Outcome::RejectedBeforePost)
            .await
            .is_err()
    );
    assert!(store.webex_receiver(p.id, &key).await.is_err());
    assert!(
        store
            .finish_webex(&user, p.id, digest, Outcome::Confirmed("hook"))
            .await
            .is_err()
    );
    store
        .finish_webex(&admin, p.id, digest, Outcome::Confirmed("hook"))
        .await
        .unwrap();
    assert!(reserve().await.unwrap().is_none());
    assert!(store.webex_recovery(&admin, p.id, &key).await.is_err());
    assert_eq!(
        store
            .webex_receiver(p.id, &key)
            .await
            .unwrap()
            .webhook_id
            .as_deref(),
        Some("hook")
    );
    assert!(
        store
            .finish_webex(&admin, p.id, digest, Outcome::Confirmed("different"))
            .await
            .is_err()
    );
    store
        .revoke(&admin, Revocable::Connection, p.id)
        .await
        .unwrap();
    assert!(store.webex_receiver(p.id, &key).await.is_err());
    assert_eq!(
        store.webex_setups(&admin).await.unwrap()[0].state,
        "revoked"
    );
    let cleared: bool = sqlx::query_scalar("SELECT secret IS NULL FROM connections WHERE id=$1")
        .bind(p.id)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert!(cleared);
}
