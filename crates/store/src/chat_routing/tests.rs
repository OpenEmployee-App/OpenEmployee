use super::*;
use crate::{SlackIntake, TeamsIntake};

async fn setup(pool: sqlx::PgPool, provider: &str) -> (Store, Human, Route) {
    let store = Store { pool };
    let seed = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seed.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Requester").await.unwrap().id;
    let connection = Uuid::new_v4();
    sqlx::query("INSERT INTO connections(id,provider,label,endpoint) VALUES($1,$2,'Support','https://example.org')")
        .bind(connection).bind(provider).execute(&store.pool).await.unwrap();
    let (actor, conversation) = if provider == "slack" {
        sqlx::query("INSERT INTO slack_ingress(connection_id,workspace,signing_secret) VALUES($1,'T123','fixture')")
            .bind(connection).execute(&store.pool).await.unwrap();
        ("U123".into(), "C123".into())
    } else {
        sqlx::query("INSERT INTO teams_ingress VALUES($1,gen_random_uuid(),gen_random_uuid(),'https://example.org','https://example.org/keys')")
            .bind(connection).execute(&store.pool).await.unwrap();
        (Uuid::new_v4().to_string(), "a:personal-conversation".into())
    };
    (
        store,
        admin,
        Route {
            connection,
            employee,
            seat: seed.seats[0],
            actor,
            conversation,
        },
    )
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn slack_review_binds_both_sides_without_granting_access(pool: sqlx::PgPool) {
    let (store, admin, r) = setup(pool, "slack").await;
    let route = || Route {
        actor: r.actor.clone(),
        conversation: r.conversation.clone(),
        ..r
    };
    let user = store
        .authenticate(&store.employee_session(&admin, r.employee).await.unwrap())
        .await
        .unwrap();
    assert!(matches!(store.chat_apps(&user).await, Err(Error::Denied)));
    assert_eq!(store.chat_apps(&admin).await.unwrap()[0].realm, "T123");
    assert!(matches!(
        store.chat_route(&admin, route(), None).await,
        Err(Error::Conflict(_))
    ));
    store
        .set_requester(&admin, r.seat, r.employee, true)
        .await
        .unwrap();
    let review = store.chat_route(&admin, route(), None).await.unwrap();
    let digest = review["digest"].as_str();
    assert_eq!(review["linked"], false);
    assert_eq!(review["routed"], false);
    assert!(matches!(
        store.chat_route(&user, route(), digest).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .chat_route(
                &admin,
                Route {
                    conversation: "C999".into(),
                    ..route()
                },
                digest
            )
            .await,
        Err(Error::Conflict(_))
    ));
    store
        .set_requester(&admin, r.seat, r.employee, false)
        .await
        .unwrap();
    assert!(matches!(
        store.chat_route(&admin, route(), digest).await,
        Err(Error::Conflict(_))
    ));
    let intake = || SlackIntake {
        connection: r.connection,
        workspace: "T123".into(),
        event_id: "evt1".into(),
        actor: r.actor.clone(),
        channel: r.conversation.clone(),
        thread: "123.456".into(),
        text: "Help".into(),
    };
    store
        .set_requester(&admin, r.seat, r.employee, true)
        .await
        .unwrap();
    assert!(matches!(
        store.intake_slack(intake()).await,
        Err(Error::Denied)
    ));
    let (a, b) = tokio::join!(
        store.chat_route(&admin, route(), digest),
        store.chat_route(&admin, route(), digest)
    );
    assert_eq!(a.unwrap()["linked"], true);
    assert_eq!(b.unwrap()["routed"], true);
    let receipt = store.intake_slack(intake()).await.unwrap();
    let pair: (Uuid, Uuid) = sqlx::query_as("SELECT requester_id,seat_id FROM tasks WHERE id=$1")
        .bind(receipt.task_id)
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(pair, (r.employee, r.seat));
    let writes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM history WHERE event='chat.intake_linked'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(writes, 1);
    sqlx::query("UPDATE connections SET enabled=false WHERE id=$1")
        .bind(r.connection)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(store.chat_apps(&admin).await.unwrap().is_empty());
    assert!(matches!(
        store.chat_route(&admin, route(), digest).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_departure_invalidates_the_actor_and_outstanding_setup_review(pool: sqlx::PgPool) {
    let (store, admin, r) = setup(pool, "slack").await;
    store
        .set_requester(&admin, r.seat, r.employee, true)
        .await
        .unwrap();
    let route = || Route {
        actor: r.actor.clone(),
        conversation: r.conversation.clone(),
        ..r
    };
    let event = |id: &str| SlackIntake {
        connection: r.connection,
        workspace: "T123".into(),
        event_id: id.into(),
        actor: r.actor.clone(),
        channel: r.conversation.clone(),
        thread: "456.42".into(),
        text: "Request an update".into(),
    };
    let old = store.chat_route(&admin, route(), None).await.unwrap();
    let confirm = old["digest"].as_str();
    store.chat_route(&admin, route(), confirm).await.unwrap();
    let first = store.intake_slack(event("original")).await.unwrap();
    // Losing the thread must not turn a verified chat assignment into a
    // direct assignment, even if the actor still has access to the seat.
    let mut damaged = store.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM task_reply_routes WHERE task_id=$1")
        .bind(first.task_id)
        .execute(&mut *damaged)
        .await
        .unwrap();
    assert!(matches!(
        Store::request_connection_in(&mut damaged, first.task_id, r.seat).await,
        Err(Error::Denied)
    ));
    damaged.rollback().await.unwrap();
    let mut inconsistent = store.pool.begin().await.unwrap();
    sqlx::query("UPDATE intake SET connection=gen_random_uuid() WHERE task_id=$1")
        .bind(first.task_id)
        .execute(&mut *inconsistent)
        .await
        .unwrap();
    assert!(matches!(
        Store::request_connection_in(&mut inconsistent, first.task_id, r.seat).await,
        Err(Error::Denied)
    ));
    inconsistent.rollback().await.unwrap();
    let unrelated = store
        .submit(
            &admin,
            r.seat,
            "Independent task",
            json!({"request":"Review another account"}),
            "independent",
        )
        .await
        .unwrap();
    let mut tx = store.pool.begin().await.unwrap();
    assert_eq!(
        Store::request_connection_in(&mut tx, first.task_id, r.seat)
            .await
            .unwrap(),
        Some(r.connection)
    );
    tx.commit().await.unwrap();
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
            .bind(r.employee)
            .bind(enabled)
            .execute(&store.pool)
            .await
            .unwrap();
    }
    assert!(matches!(
        store.intake_slack(event("late")).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.chat_route(&admin, route(), confirm).await,
        Err(Error::Conflict(_))
    ));
    let new = store.chat_route(&admin, route(), None).await.unwrap();
    assert_eq!(new["routed"], true);
    assert_eq!(new["linked"], false);
    assert_ne!(new["digest"], old["digest"]);
    store
        .chat_route(&admin, route(), new["digest"].as_str())
        .await
        .unwrap();
    let next = store.intake_slack(event("new")).await.unwrap();
    assert_ne!(first.task_id, next.task_id);
    let routes: Vec<(Uuid, bool)> = sqlx::query_as("SELECT task_id,withdrawn_at IS NOT NULL FROM task_reply_routes ORDER BY withdrawn_at NULLS LAST")
        .fetch_all(&store.pool).await.unwrap();
    assert!(routes.contains(&(first.task_id, true)));
    assert!(routes.contains(&(next.task_id, false)));
    let mut tx = store.pool.begin().await.unwrap();
    assert!(matches!(
        Store::request_connection_in(&mut tx, first.task_id, r.seat).await,
        Err(Error::Denied)
    ));
    tx.rollback().await.unwrap();
    let mut tx = store.pool.begin().await.unwrap();
    // A different task on the same seat has no dependency on this chat.
    assert_eq!(
        Store::request_connection_in(&mut tx, unrelated.id, r.seat)
            .await
            .unwrap(),
        None
    );
    tx.rollback().await.unwrap();
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn teams_conflicts_never_reassign_or_leave_partial_bindings(pool: sqlx::PgPool) {
    let (store, admin, r) = setup(pool, "teams").await;
    store
        .set_requester(&admin, r.seat, r.employee, true)
        .await
        .unwrap();
    let route = || Route {
        actor: r.actor.clone(),
        conversation: r.conversation.clone(),
        ..r
    };
    let review = store.chat_route(&admin, route(), None).await.unwrap();
    let digest = review["digest"].as_str();
    let second = store
        .add_employee(&admin, "Another employee")
        .await
        .unwrap()
        .id;
    store
        .set_requester(&admin, r.seat, second, true)
        .await
        .unwrap();
    let alternate = || Route {
        employee: second,
        conversation: "other".into(),
        ..route()
    };
    let other = store.chat_route(&admin, alternate(), None).await.unwrap();
    store.chat_route(&admin, route(), digest).await.unwrap();
    assert!(matches!(
        store
            .chat_route(&admin, alternate(), other["digest"].as_str())
            .await,
        Err(Error::Conflict(_))
    ));
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM teams_intake_routes WHERE connection_id=$1")
            .bind(r.connection)
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(count, 1);
    let tenant = store.teams_access(r.connection).await.unwrap().tenant;
    let accepted = store
        .intake_teams(TeamsIntake {
            connection: r.connection,
            tenant,
            actor: r.actor.parse().unwrap(),
            event_id: "m1".into(),
            conversation: r.conversation.clone(),
            text: "Please help".into(),
        })
        .await
        .unwrap();
    assert!(!accepted.duplicate);
    let unrelated = store
        .submit(
            &admin,
            r.seat,
            "Independent task",
            json!({"request":"Review another account"}),
            "independent",
        )
        .await
        .unwrap();
    let mut tx = store.pool.begin().await.unwrap();
    assert_eq!(
        Store::request_connection_in(&mut tx, accepted.task_id, r.seat)
            .await
            .unwrap(),
        Some(r.connection)
    );
    tx.commit().await.unwrap();
    sqlx::query(
        "WITH other AS (INSERT INTO teams VALUES(gen_random_uuid(),'Other') RETURNING id)
        UPDATE connections SET team_id=(SELECT id FROM other) WHERE id=$1",
    )
    .bind(r.connection)
    .execute(&store.pool)
    .await
    .unwrap();
    assert!(matches!(
        store.chat_route(&admin, route(), None).await,
        Err(Error::Denied)
    ));
    let mut tx = store.pool.begin().await.unwrap();
    assert!(matches!(
        Store::request_connection_in(&mut tx, accepted.task_id, r.seat).await,
        Err(Error::Denied)
    ));
    tx.rollback().await.unwrap();
    let mut tx = store.pool.begin().await.unwrap();
    // A different task on the same seat has no dependency on this chat.
    assert_eq!(
        Store::request_connection_in(&mut tx, unrelated.id, r.seat)
            .await
            .unwrap(),
        None
    );
    tx.rollback().await.unwrap();
}
