use super::*;
use crate::{Revocable, chat_routing::Route};
use std::{io::Write, os::unix::fs::OpenOptionsExt};

fn keyring() -> Keyring {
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
    key
}

const SECRET: &str = "synthetic-zoom-verification-only";
const USER: &str = "Test_User";
const JID: &str = "test_user@xmpp.zoom.us";

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reviewed_identity_survives_retry_but_not_reassignment_or_revocation(pool: sqlx::PgPool) {
    let store = Store { pool };
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Pat").await.unwrap().id;
    let requester = store
        .authenticate(&store.employee_session(&admin, employee).await.unwrap())
        .await
        .unwrap();
    let key = keyring();
    let mut plan = Plan {
        id: Uuid::new_v4(),
        label: "Requests".into(),
        origin: "https://desk.example.org".into(),
        team_id: None,
        account_id: "Account".into(),
        bot_jid: "bot@xmpp.zoom.us".into(),
    };
    let preview = plan.preview().unwrap();
    let digest = preview["digest"].as_str().unwrap();
    assert!(matches!(
        store
            .configure_zoom_chat(&requester, &plan, digest, SECRET, &key)
            .await,
        Err(Error::Denied)
    ));
    plan.account_id = "changed".into();
    assert!(matches!(
        store
            .configure_zoom_chat(&admin, &plan, digest, SECRET, &key)
            .await,
        Err(Error::Conflict(_))
    ));
    plan.account_id = "Account".into();
    for _ in 0..2 {
        assert_eq!(
            store
                .configure_zoom_chat(&admin, &plan, digest, SECRET, &key)
                .await
                .unwrap(),
            preview
        );
    }
    assert!(matches!(
        store
            .configure_zoom_chat(&admin, &plan, digest, "different-secret-material", &key)
            .await,
        Err(Error::Conflict(_))
    ));
    let original = plan.id;
    assert!(matches!(
        store.chat_receiver_receipt(&requester, original).await,
        Err(Error::Denied)
    ));
    assert_eq!(
        store.chat_receiver_receipt(&admin, original).await.unwrap(),
        json!({"connection":original,"provider":"zoom_chat","digest":digest})
    );
    sqlx::query("UPDATE zoom_chat_ingress SET account_id='Other' WHERE connection_id=$1")
        .bind(original)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(matches!(
        store.chat_receiver_receipt(&admin, original).await,
        Err(Error::Conflict(_))
    ));
    sqlx::query("UPDATE zoom_chat_ingress SET account_id=$2 WHERE connection_id=$1")
        .bind(original)
        .bind(&plan.account_id)
        .execute(&store.pool)
        .await
        .unwrap();
    plan.id = Uuid::new_v4();
    assert!(matches!(
        store
            .configure_zoom_chat(
                &admin,
                &plan,
                plan.preview().unwrap()["digest"].as_str().unwrap(),
                SECRET,
                &key
            )
            .await,
        Err(Error::Conflict(_))
    ));
    let access = store.zoom_chat_receiver(original, &key).await.unwrap();
    assert_eq!(access.secret(), SECRET);
    assert!(
        !access
            .stored
            .secret
            .windows(SECRET.len())
            .any(|w| w == SECRET.as_bytes())
    );
    assert_eq!(store.chat_apps(&admin).await.unwrap().len(), 1);
    let seat = seed.seats[0];
    let route = || Route {
        connection: original,
        employee,
        seat,
        actor: USER.into(),
        conversation: JID.into(),
    };
    assert!(matches!(
        store.chat_route(&admin, route(), None).await,
        Err(Error::Conflict(_))
    ));
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    for bad in [
        "other@xmpp.zoom.us",
        "test_user@conference.xmpp.zoom.us",
        "test_user@xmpp.zoom.us.evil",
    ] {
        assert!(matches!(
            store
                .chat_route(
                    &admin,
                    Route {
                        conversation: bad.into(),
                        ..route()
                    },
                    None
                )
                .await,
            Err(Error::Invalid(_))
        ));
    }
    let link = store.chat_route(&admin, route(), None).await.unwrap();
    assert_eq!(link["review"]["app"]["bot_jid"], plan.bot_jid);
    store
        .chat_route(&admin, route(), link["digest"].as_str())
        .await
        .unwrap();
    let at = chrono::Utc::now().timestamp_millis();
    assert!(matches!(
        store
            .intake_zoom_chat(&access, USER, JID, at - 2000, "before linking")
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .intake_zoom_chat(&access, "test_user", JID, at, "wrong case")
            .await,
        Err(Error::Denied)
    ));
    let send = || store.intake_zoom_chat(&access, USER, JID, at, "Review this invoice");
    let (first, second) = tokio::join!(send(), send());
    let (a, b) = (first.unwrap(), second.unwrap());
    assert_ne!(a.duplicate, b.duplicate);
    assert_eq!(a.task_id, b.task_id);
    let task:(Uuid,Uuid,Value,String,String,String)=sqlx::query_as(
        "SELECT requester_id,seat_id,input,external_actor,channel,thread_id FROM tasks JOIN task_reply_routes ON task_id=id WHERE id=$1")
        .bind(a.task_id).fetch_one(&store.pool).await.unwrap();
    assert_eq!(
        task,
        (
            employee,
            seat,
            json!({"source":"zoom_chat","request":"Review this invoice"}),
            USER.into(),
            JID.into(),
            format!("{USER}:{at}")
        )
    );
    assert!(matches!(
        store
            .intake_zoom_chat(&access, USER, JID, at, "different")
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
        .revoke(&admin, Revocable::Connection, original)
        .await
        .unwrap();
    assert!(matches!(send().await, Err(Error::Denied)));
    assert!(matches!(
        store.zoom_chat_receiver(original, &key).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.chat_receiver_receipt(&admin, original).await,
        Err(Error::NotFound)
    ));
    assert!(store.chat_apps(&admin).await.unwrap().is_empty());
}
