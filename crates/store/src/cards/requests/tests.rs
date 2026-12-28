use super::*;
use sqlx::PgPool;

mod workdesk;

struct Scenario {
    store: Store,
    admin: Human,
    local: Human,
    verified: Human,
    task: Uuid,
    connection: Uuid,
}

impl Scenario {
    async fn setup(pool: PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let seed = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&seed.admin_token).await.unwrap();
        let person = store.add_employee(&admin, "Colleague").await.unwrap().id;
        let local = store
            .authenticate(&store.employee_session(&admin, person).await.unwrap())
            .await
            .unwrap();
        let connection = Uuid::new_v4();
        sqlx::query("INSERT INTO connections(id,label,provider,endpoint) VALUES ($1,'Private chat','slack','https://example.invalid')")
            .bind(connection).execute(store.postgres()).await.unwrap();
        sqlx::query("INSERT INTO slack_ingress(connection_id,workspace,signing_secret) VALUES ($1,'T1','fixture')")
            .bind(connection).execute(store.postgres()).await.unwrap();
        sqlx::query("INSERT INTO slack_actor_links(connection_id,external_id,employee_id) VALUES ($1,'U1',$2)")
            .bind(connection).bind(person).execute(store.postgres()).await.unwrap();
        let chat = ChatActor {
            connection,
            provider: "slack",
            realm: "T1".into(),
            external_actor: "U1".into(),
        };
        let code = store.employee_challenge(&chat, "confirm").await.unwrap();
        let verified = store
            .authenticate(&store.verify_employee(&local, &code).await.unwrap())
            .await
            .unwrap();
        store
            .configure_cards(
                &admin,
                connection,
                Some(CardSettings {
                    desk_url: "https://desk.invalid".to_owned(),
                    approvals: true,
                }),
            )
            .await
            .unwrap();
        let task=store.submit(&admin,seed.seats[0],"Unshared parent",
            json!({"resource":"demo/billing/item","field":"status","value":"private","expected_revision":0}),"case")
            .await.unwrap();
        let lease = store.claim().await.unwrap().unwrap();
        store
            .wait_until(&lease, Utc::now() + chrono::Duration::hours(1))
            .await
            .unwrap();
        Self {
            store,
            admin,
            local,
            verified,
            task: task.id,
            connection,
        }
    }

    fn actor(&self) -> ChatActor {
        ChatActor {
            connection: self.connection,
            provider: "slack",
            realm: "T1".into(),
            external_actor: "U1".into(),
        }
    }

    async fn issue(&self, instruction: &str) -> Uuid {
        self.store
            .issue_card(
                &self.admin,
                self.task,
                CardIssue {
                    connection: self.connection,
                    external_actor: "U1".into(),
                    employee_id: self.verified.id(),
                    revision: 1,
                    instruction: Some(instruction.into()),
                    proposal_id: None,
                },
            )
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn same_recipient_and_revision_do_not_join_requests_across_tasks(pool: PgPool) {
    let mut s = Scenario::setup(pool).await;
    let original = s.task;
    let first = s.issue("First question").await;
    let seat = s
        .store
        .detail(&s.admin, original)
        .await
        .unwrap()
        .task
        .seat_id;
    let other = s.store.submit(&s.admin, seat, "Unshared second task",
        json!({"resource":"demo/billing/second","field":"status","value":"unknown","expected_revision":0}),
        "second").await.unwrap();
    let lease = s.store.claim().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), other.id);
    s.store
        .wait_until(&lease, Utc::now() + chrono::Duration::hours(1))
        .await
        .unwrap();
    s.task = other.id;
    let second = s.issue("Second question").await;
    assert_ne!(first, original);
    assert_ne!(second, other.id);
    let page = s
        .store
        .decisions(&s.verified, Default::default())
        .await
        .unwrap();
    assert_eq!(page.employee_requests.len(), 2);
    let body = json!(page).to_string();
    for private in [original, other.id, seat] {
        assert!(!body.contains(&private.to_string()));
    }
    s.store
        .close_manually(&s.admin, original, 1, "Handled by the reviewer")
        .await
        .unwrap();
    let remaining = s.store.employee_requests(&s.verified, None).await.unwrap();
    assert_eq!(remaining.items.len(), 1);
    assert_eq!(remaining.items[0].id, second);
    assert_eq!(remaining.items[0].instruction, "Second question");
    for (id, expected) in [(first, false), (second, true)] {
        let result = s
            .store
            .respond_to_employee_request(
                &s.verified,
                id,
                Uuid::new_v4(),
                EmployeeResponse::Accept {},
            )
            .await;
        assert_eq!(result.is_ok(), expected);
    }
    assert_eq!(
        s.store.task_cards(&s.admin, other.id).await.unwrap()[0].state,
        "accepted"
    );
    assert_ne!(
        s.store.task_cards(&s.admin, original).await.unwrap()[0].state,
        "accepted"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn simultaneous_requests_recover_the_original_without_reoffering_it(pool: PgPool) {
    let s = Scenario::setup(pool).await;
    let key = Uuid::new_v4();
    let send = |text: &str| {
        s.store.issue_card_once(
            &s.admin,
            s.task,
            CardIssue {
                connection: s.connection,
                external_actor: "U1".into(),
                employee_id: s.verified.id(),
                revision: 1,
                instruction: Some(text.to_owned()),
                proposal_id: None,
            },
            Some(key),
        )
    };
    assert_eq!(
        s.store.issued_card(&s.admin, s.task, key).await.unwrap(),
        None
    );
    let (a, b) = tokio::join!(send("Check the date"), send("Check the date"));
    let id = a.unwrap();
    assert_eq!(b.unwrap(), id);
    assert_eq!(
        s.store.issued_card(&s.admin, s.task, key).await.unwrap(),
        Some(id)
    );
    assert!(matches!(
        send("Check the total").await,
        Err(Error::Conflict(_))
    ));
    assert!(s.store.issued_card(&s.verified, s.task, key).await.is_err());
    let team: Uuid = sqlx::query_scalar(
        "SELECT s.team_id FROM tasks t JOIN seats s ON t.seat_id=s.id WHERE t.id=$1",
    )
    .bind(s.task)
    .fetch_one(s.store.postgres())
    .await
    .unwrap();
    s.store
        .add_membership(&s.admin, s.verified.id(), team, "reviewer")
        .await
        .unwrap();
    assert_eq!(
        s.store.issued_card(&s.verified, s.task, key).await.unwrap(),
        None
    );
    s.store.withdraw_card(&s.admin, s.task, id).await.unwrap();
    assert_eq!(send("Check the date").await.unwrap(), id);
    let cards = s.store.task_cards(&s.admin, s.task).await.unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].state, "withdrawn");
    assert!(s.store.card_inbox(&s.actor()).await.unwrap().is_none());
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM history WHERE task_id=$1 AND event='card.issued'")
            .bind(s.task)
            .fetch_one(s.store.postgres())
            .await
            .unwrap();
    assert_eq!(total, 1);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_the_verified_recipient_gets_the_shared_instruction(pool: PgPool) {
    let s = Scenario::setup(pool).await;
    let card = s.issue("Confirm the date.").await;
    for viewer in [&s.local, &s.admin] {
        let page = s.store.decisions(viewer, Default::default()).await.unwrap();
        assert!(page.employee_requests.is_empty());
        assert!(
            s.store
                .respond_to_employee_request(
                    viewer,
                    card,
                    Uuid::new_v4(),
                    EmployeeResponse::Accept {}
                )
                .await
                .is_err()
        );
    }
    let page = s
        .store
        .decisions(&s.verified, Default::default())
        .await
        .unwrap();
    assert!(page.items.is_empty());
    let value = json!(page);
    let item = &value["employee_requests"][0];
    assert_eq!(item["instruction"], "Confirm the date.");
    assert_eq!(item["requested_by"], "Fixture Company Admin");
    assert_eq!(item.as_object().unwrap().len(), 5);
    assert!(!value.to_string().contains("Unshared parent"));
    assert!(!value.to_string().contains(&s.task.to_string()));
    assert!(s.store.detail(&s.verified, s.task).await.is_err());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn desk_and_chat_share_one_answer_and_never_verify_the_task(pool: PgPool) {
    let s = Scenario::setup(pool).await;
    let id = s.issue("Which date?").await;
    let key = Uuid::new_v4();
    let send = |key, response| {
        s.store
            .respond_to_employee_request(&s.verified, id, key, response)
    };
    let complete = |value: &str| EmployeeResponse::Complete {
        evidence: value.into(),
    };
    assert!(send(key, complete("Too soon")).await.is_err());
    send(key, EmployeeResponse::Accept {}).await.unwrap();
    send(key, EmployeeResponse::Accept {}).await.unwrap();
    assert!(send(key, complete("Changed key contents")).await.is_err());
    for value in [" ", "bad\0input", &"x".repeat(2001)] {
        assert!(send(Uuid::new_v4(), complete(value)).await.is_err());
    }
    let card = s.store.card_inbox(&s.actor()).await.unwrap().unwrap();
    assert_eq!(card.state, "accepted");
    let event = CardEvent {
        actor: s.actor(),
        event_id: "finish".into(),
        action_ref: card.action_ref,
        action: CardAction::Complete,
        evidence: Some("Chat reply".into()),
    };
    let finish = Uuid::new_v4();
    let (desk, chat) = tokio::join!(
        send(finish, complete("Desk reply")),
        s.store.act_on_card(event)
    );
    assert_ne!(desk.is_ok(), chat.is_ok());
    let evidence = if desk.is_ok() {
        send(finish, complete("Desk reply")).await.unwrap();
        assert!(send(finish, complete("Another reply")).await.is_err());
        "Desk reply"
    } else {
        "Chat reply"
    };
    assert!(
        s.store
            .employee_requests(&s.verified, None)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(s.store.card_inbox(&s.actor()).await.unwrap().is_none());
    let entries = s.store.task_cards(&s.admin, s.task).await.unwrap();
    assert_eq!(entries[0].evidence.as_deref(), Some(evidence));
    let detail = s.store.detail(&s.admin, s.task).await.unwrap();
    assert_eq!(detail.task.state, "waiting");
    assert!(detail.receipts.is_empty());
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM history WHERE event='card.responded' AND task_id=$1",
    )
    .bind(s.task)
    .fetch_one(s.store.postgres())
    .await
    .unwrap();
    assert_eq!(total, 2);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn private_request_pages_recheck_the_cursor_and_current_mapping(pool: PgPool) {
    let s = Scenario::setup(pool).await;
    for index in 0..7 {
        s.issue(&format!("Confirm date {index}")).await;
    }
    sqlx::query("UPDATE chat_cards SET created_at=now(), expires_at=now()+interval '1 hour'")
        .execute(s.store.postgres())
        .await
        .unwrap();
    let page = s
        .store
        .decisions(&s.verified, Default::default())
        .await
        .unwrap();
    assert_eq!(page.employee_requests.len(), 5);
    assert_eq!(page.more_employee_requests, Some(true));
    let cursor = page.employee_requests.last().unwrap().id;
    let more = s
        .store
        .employee_requests(&s.verified, Some(cursor))
        .await
        .unwrap();
    assert_eq!(more.items.len(), 2);
    assert!(!more.more);
    assert!(more.items.iter().all(|r| r.id > cursor));
    let filtered = s
        .store
        .decisions(
            &s.verified,
            crate::decisions::Query {
                kind: Some(crate::decisions::Kind::Verify),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(filtered.employee_requests.is_empty());
    s.store
        .withdraw_card(&s.admin, s.task, cursor)
        .await
        .unwrap();
    assert!(matches!(
        s.store.employee_requests(&s.verified, Some(cursor)).await,
        Err(Error::Conflict(_))
    ));
    let late = more.items[0].id;
    sqlx::query("DELETE FROM slack_actor_links WHERE connection_id=$1")
        .bind(s.connection)
        .execute(s.store.postgres())
        .await
        .unwrap();
    assert!(
        s.store
            .decisions(&s.verified, Default::default())
            .await
            .unwrap()
            .employee_requests
            .is_empty()
    );
    assert!(
        s.store
            .respond_to_employee_request(
                &s.verified,
                late,
                Uuid::new_v4(),
                EmployeeResponse::Accept {}
            )
            .await
            .is_err()
    );
}
