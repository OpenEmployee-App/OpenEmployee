use super::*;
use crate::chat_routing::Route;

fn sample() -> Setup {
    Setup {
        id: Uuid::new_v4(),
        label: "Records".into(),
        project_number: "123456789012".into(),
        domain_id: "acme-23".into(),
        origin: "https://desk.example.org".into(),
        team_id: None,
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn add_on_is_bound_to_the_reviewed_project_staff_and_dm(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Gwen").await.unwrap().id;
    let requester = store
        .authenticate(&store.employee_session(&admin, employee).await.unwrap())
        .await
        .unwrap();
    let mut setup = sample();
    let review = setup.preview().unwrap();
    let digest = review["digest"].as_str().unwrap();
    assert!(matches!(
        store
            .configure_google_chat(&requester, &setup, digest)
            .await,
        Err(Error::Denied)
    ));
    setup.origin = "https://other.example.org".into();
    assert!(matches!(
        store.configure_google_chat(&admin, &setup, digest).await,
        Err(Error::Conflict(_))
    ));
    setup.origin = "https://desk.example.org".into();
    for _ in 0..2 {
        assert_eq!(
            store
                .configure_google_chat(&admin, &setup, digest)
                .await
                .unwrap(),
            review
        );
    }
    let duplicate = sample();
    assert!(matches!(
        store
            .configure_google_chat(
                &admin,
                &duplicate,
                duplicate.preview().unwrap()["digest"].as_str().unwrap()
            )
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(store.chat_apps(&admin).await.unwrap().len(), 1);
    assert_eq!(
        store
            .google_chat_receiver_status(&admin, setup.id)
            .await
            .unwrap(),
        json!({"connection":setup.id,"digest":digest})
    );
    assert!(matches!(
        store
            .google_chat_receiver_status(&requester, setup.id)
            .await,
        Err(Error::Denied)
    ));
    sqlx::query("UPDATE connections SET label='Changed receiver' WHERE id=$1")
        .bind(setup.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_ne!(
        store
            .google_chat_receiver_status(&admin, setup.id)
            .await
            .unwrap()["digest"],
        digest
    );
    sqlx::query("UPDATE connections SET label=$2 WHERE id=$1")
        .bind(setup.id)
        .bind(&setup.label)
        .execute(&pool)
        .await
        .unwrap();
    let access = store.google_chat_access(setup.id).await.unwrap();
    assert_eq!(
        access.service_account(),
        "service-123456789012@gcp-sa-gsuiteaddons.iam.gserviceaccount.com"
    );
    let seat = seed.seats[0];
    let actor = "users/123456";
    let chat = "spaces/Acme_DM-9";
    let id = "spaces/Acme_DM-9/messages/one.two";
    let incoming = || store.intake_google_chat(&access, actor, chat, id, "Review this file");
    let route = || Route {
        actor: actor.into(),
        conversation: chat.into(),
        seat,
        employee,
        connection: setup.id,
    };
    assert!(matches!(incoming().await, Err(Error::Denied)));
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let preview = store.chat_route(&admin, route(), None).await.unwrap();
    store
        .chat_route(&admin, route(), preview["digest"].as_str())
        .await
        .unwrap();
    for (user, dm) in [(actor, "spaces/Another"), ("users/777", chat)] {
        assert!(matches!(
            store
                .chat_route(
                    &admin,
                    Route {
                        actor: user.into(),
                        conversation: dm.into(),
                        ..route()
                    },
                    None
                )
                .await,
            Err(Error::Conflict(_))
        ));
    }
    let mut wrong = store.google_chat_access(setup.id).await.unwrap();
    wrong.domain_id = "another".into();
    assert!(matches!(
        store
            .intake_google_chat(&wrong, actor, chat, id, "Review this file")
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .intake_google_chat(&access, "users/777", chat, id, "Review this file")
            .await,
        Err(Error::Denied)
    ));
    let (first, retry) = tokio::join!(incoming(), incoming());
    let (first, retry) = (first.unwrap(), retry.unwrap());
    assert_ne!(first.duplicate, retry.duplicate);
    assert_eq!(first.task_id, retry.task_id);
    let task:(Uuid,Uuid,Value,String,String,String)=sqlx::query_as(
        "SELECT requester_id,seat_id,input,external_actor,channel,thread_id FROM tasks JOIN task_reply_routes ON task_id=id WHERE id=$1")
        .bind(first.task_id).fetch_one(&pool).await.unwrap();
    assert_eq!(
        task,
        (
            employee,
            seat,
            json!({"source":"google_chat","request":"Review this file"}),
            actor.into(),
            chat.into(),
            id.into()
        )
    );
    assert!(matches!(
        store
            .intake_google_chat(&access, actor, chat, id, "Changed text")
            .await,
        Err(Error::Conflict(_))
    ));
    store
        .set_requester(&admin, seat, employee, false)
        .await
        .unwrap();
    assert!(matches!(incoming().await, Err(Error::Denied)));
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    sqlx::query("UPDATE connections SET enabled=false WHERE id=$1")
        .bind(setup.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(incoming().await, Err(Error::Denied)));
    assert!(matches!(
        store.google_chat_access(setup.id).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.google_chat_receiver_status(&admin, setup.id).await,
        Err(Error::NotFound)
    ));
}
