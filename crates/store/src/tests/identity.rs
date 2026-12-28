use super::*;
use crate::Human;
use crate::{CardAction, CardEvent, CardIssue, ChatActor};

async fn cycle(pool: &PgPool, employee: Uuid) {
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
            .bind(employee)
            .bind(enabled)
            .execute(pool)
            .await
            .unwrap();
    }
}

async fn setup(pool: PgPool) -> (Store, Human, Human, Uuid) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let employee = store.add_employee(&admin, "Reviewer").await.unwrap();
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    store
        .add_membership(&admin, employee.id, team, "reviewer")
        .await
        .unwrap();
    let reviewer = store
        .authenticate(&store.employee_session(&admin, employee.id).await.unwrap())
        .await
        .unwrap();
    (store, admin, reviewer, seat)
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn directory_paging_resolves_ties_and_rechecks_visibility(pool: PgPool) {
    let (store, admin, reviewer, seat) = setup(pool.clone()).await;
    sqlx::query("UPDATE seats SET name='Shared name'")
        .execute(&pool)
        .await
        .unwrap();
    let all = store.directory(&reviewer).await.unwrap();
    assert_eq!(all.len(), 3);
    let (first, cursor) = store.directory_page(&reviewer, None, 1).await.unwrap();
    assert_eq!(first, all[..1]);
    assert_eq!(cursor, Some(first[0].id));
    let (last, end) = store.directory_page(&reviewer, cursor, 2).await.unwrap();
    assert_eq!(last, all[1..]);
    assert_eq!(end, None);

    store
        .set_directory_visibility(&admin, seat, false)
        .await
        .unwrap();
    let before = store.directory(&reviewer).await.unwrap();
    assert!(before.iter().any(|row| row.id == seat));
    sqlx::query("DELETE FROM memberships WHERE principal_id=$1")
        .bind(reviewer.id)
        .execute(&pool)
        .await
        .unwrap();
    let (current, _) = store.directory_page(&reviewer, None, 100).await.unwrap();
    assert_eq!(current.len(), 2);
    assert!(current.iter().all(|row| row.id != seat));
    for hidden in [seat, Uuid::new_v4()] {
        assert_eq!(
            store
                .directory_page(&reviewer, Some(hidden), 1)
                .await
                .unwrap(),
            (vec![], None)
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn directory_visibility_is_owner_only_revisioned_and_independent_of_requests(pool: PgPool) {
    let (store, admin, reviewer, seat) = setup(pool.clone()).await;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let member = store.add_employee(&admin, "Requester").await.unwrap();
    let requester = Human::internal(member.id);
    store
        .set_requester(&admin, seat, requester.id, true)
        .await
        .unwrap();
    let find = |rows: Vec<crate::SeatView>| rows.into_iter().find(|s| s.id == seat);
    let visible = find(store.directory(&requester).await.unwrap()).unwrap();
    assert!(visible.can_assign);
    assert_eq!(visible.directory_visible, None);
    assert_eq!(visible.company_requests, None);
    let restricted = find(store.directory(&reviewer).await.unwrap()).unwrap();
    assert_eq!(restricted.directory_visible, None);
    assert!(matches!(
        store
            .review_directory_visibility(&reviewer, seat, false, restricted.control_revision)
            .await,
        Err(Error::NotFound)
    ));
    store
        .add_membership(&admin, reviewer.id, team, "owner")
        .await
        .unwrap();
    let before = find(store.directory(&reviewer).await.unwrap()).unwrap();
    assert_eq!(before.directory_visible, Some(true));
    assert_eq!(before.company_requests, Some(false));
    store
        .review_directory_visibility(&reviewer, seat, false, before.control_revision)
        .await
        .unwrap();
    assert!(find(store.directory(&requester).await.unwrap()).is_none());
    let hidden = find(store.directory(&reviewer).await.unwrap()).unwrap();
    assert_eq!(hidden.directory_visible, Some(false));
    assert_ne!(hidden.control_revision, before.control_revision);
    store
        .set_directory_visibility(&admin, seat, true)
        .await
        .unwrap();
    assert!(matches!(
        store
            .review_directory_visibility(&reviewer, seat, false, before.control_revision)
            .await,
        Err(Error::Conflict(_))
    ));
    let visible = find(store.directory(&requester).await.unwrap()).unwrap();
    assert!(visible.can_assign);
    let latest = find(store.directory(&reviewer).await.unwrap()).unwrap();
    store
        .add_membership(&admin, reviewer.id, team, "member")
        .await
        .unwrap();
    assert!(matches!(
        store
            .review_directory_visibility(&reviewer, seat, false, latest.control_revision)
            .await,
        Err(Error::NotFound)
    ));
    assert!(find(store.directory(&requester).await.unwrap()).is_some());
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn directory_controls_honor_each_authority_and_fence_old_confirmations(pool: PgPool) {
    let (store, admin, reviewer, seat) = setup(pool.clone()).await;
    let person = store.add_employee(&admin, "Requester").await.unwrap();
    let employee = store
        .authenticate(&store.employee_session(&admin, person.id).await.unwrap())
        .await
        .unwrap();
    let entry = |rows: Vec<crate::SeatView>| rows.into_iter().find(|s| s.id == seat).unwrap();
    let first = entry(store.directory(&reviewer).await.unwrap());
    let outsider = entry(store.directory(&employee).await.unwrap());
    assert!(!first.can_assign && !outsider.can_assign);
    assert!(first.control_revision.is_some() && outsider.control_revision.is_none());
    store
        .set_requester(&admin, seat, person.id, true)
        .await
        .unwrap();
    assert!(entry(store.directory(&employee).await.unwrap()).can_assign);
    assert!(matches!(
        store
            .set_seat_pause(&employee, seat, true, first.control_revision)
            .await,
        Err(Error::Denied)
    ));
    store
        .set_seat_pause(&reviewer, seat, true, first.control_revision)
        .await
        .unwrap();
    let paused = entry(store.directory(&reviewer).await.unwrap());
    store.pause_seat(&admin, seat, false).await.unwrap();
    store.pause_seat(&admin, seat, true).await.unwrap();
    assert!(matches!(
        store
            .set_seat_pause(&reviewer, seat, false, paused.control_revision)
            .await,
        Err(Error::Conflict(_))
    ));
    let current = entry(store.directory(&reviewer).await.unwrap());
    assert!(current.paused && current.control_revision != paused.control_revision);
    sqlx::query("UPDATE seats SET release_pending=true WHERE id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    let pending = entry(store.directory(&reviewer).await.unwrap());
    assert!(matches!(
        store
            .set_seat_pause(&reviewer, seat, false, pending.control_revision)
            .await,
        Err(Error::Conflict(_))
    ));
    sqlx::query(
        "UPDATE principals SET enabled=false WHERE id=(SELECT principal_id FROM seats WHERE id=$1)",
    )
    .bind(seat)
    .execute(&pool)
    .await
    .unwrap();
    let retired = entry(store.directory(&admin).await.unwrap());
    assert!(retired.disabled && !retired.can_assign && retired.control_revision.is_none());
    assert!(matches!(
        store.pause_seat(&admin, seat, false).await,
        Err(Error::Conflict(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn reactivation_does_not_restore_an_authenticated_caller(pool: PgPool) {
    let (store, admin, reviewer, _) = setup(pool.clone()).await;
    assert!(store.directory(&reviewer).await.is_ok());
    cycle(&pool, reviewer.id()).await;
    assert!(matches!(
        store.directory(&reviewer).await,
        Err(Error::Denied)
    ));
    let fresh = store
        .authenticate(&store.employee_session(&admin, reviewer.id()).await.unwrap())
        .await
        .unwrap();
    assert!(store.directory(&fresh).await.is_ok());
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn restoring_a_reviewer_does_not_reinstate_their_previous_decision(pool: PgPool) {
    let (store, admin, reviewer, seat) = setup(pool.clone()).await;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let (other_seat, other_team): (Uuid, Uuid) =
        sqlx::query_as("SELECT id,team_id FROM seats WHERE role='operations'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(team, other_team);
    store
        .add_membership(&admin, reviewer.id(), other_team, "reviewer")
        .await
        .unwrap();
    let item = store
        .submit(&admin, seat, "Current invoice", payload(), "invoice")
        .await
        .unwrap();
    let other = store.submit(&admin,other_seat,"Welcome packet",json!({
        "resource":"demo/operations/packet","field":"status","value":"joined","expected_revision":0
    }),"welcome").await.unwrap();
    for _ in 0..2 {
        assert!(matches!(
            store.fixture_step().await.unwrap(),
            Step::AwaitingApproval { .. }
        ));
    }
    let approve = async |id| {
        let review = store.detail(&reviewer, id).await.unwrap().review.unwrap();
        store
            .approve(&reviewer, review.id, &review.digest)
            .await
            .unwrap();
    };
    approve(item.id).await;
    approve(other.id).await;
    for role in ["reviewer", "owner", "reviewer"] {
        store
            .add_membership(&admin, reviewer.id(), other_team, role)
            .await
            .unwrap();
    }
    for role in ["member", "reviewer"] {
        store
            .add_membership(&admin, reviewer.id(), team, role)
            .await
            .unwrap();
    }
    for _ in 0..2 {
        store.fixture_step().await.unwrap();
    }
    let withheld = store.detail(&reviewer, item.id).await.unwrap();
    assert_eq!(withheld.task.state, "waiting_approval");
    assert!(withheld.receipts.is_empty());
    let unaffected = store.detail(&reviewer, other.id).await.unwrap();
    assert_eq!(unaffected.task.state, "done");
    assert_eq!(unaffected.receipts.len(), 1);
    approve(item.id).await;
    assert!(
        matches!(store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==item.id)
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn a_demotion_waiting_for_approval_expires_the_new_decision(pool: PgPool) {
    let (store, admin, reviewer, seat) = setup(pool.clone()).await;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let item = store
        .submit(&admin, seat, "Check invoice", payload(), "demotion")
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: item.id }
    );
    let decision = store
        .detail(&reviewer, item.id)
        .await
        .unwrap()
        .review
        .unwrap();
    let mut approval = pool.begin().await.unwrap();
    let staged = Store::approve_in(&mut approval, &reviewer, decision.id, &decision.digest)
        .await
        .unwrap();
    // The second transaction must see the decision only after the first commits.
    let (demoted, ()) = tokio::join!(
        store.add_membership(&admin, reviewer.id(), team, "member"),
        async {
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                while !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                     AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
                )
                .fetch_one(&mut *approval)
                .await
                .unwrap()
                {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("role change must wait for the decision");
            staged.commit(approval).await.unwrap();
        }
    );
    demoted.unwrap();
    store
        .add_membership(&admin, reviewer.id(), team, "reviewer")
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: item.id }
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn reactivation_cannot_revalidate_a_pending_approval(pool: PgPool) {
    let (store, admin, reviewer, seat) = setup(pool.clone()).await;
    let task = store
        .submit(&admin, seat, "Reconcile", payload(), "request")
        .await
        .unwrap();
    let commitment = store
        .create_commitment(
            &admin,
            task.id,
            "Deliver proof",
            chrono::Utc::now() + chrono::Duration::days(1),
        )
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let review = store
        .detail(&reviewer, task.id)
        .await
        .unwrap()
        .review
        .unwrap();
    store
        .approve(&reviewer, review.id, &review.digest)
        .await
        .unwrap();
    cycle(&pool, reviewer.id()).await;
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    assert!(
        store
            .detail(&admin, task.id)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    assert_eq!(
        store.commitments(&admin).await.unwrap()[0].id,
        commitment.id
    );
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    assert!(
        matches!(store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==task.id)
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_departing_reviewer_withdraws_only_their_own_external_invitations(pool: PgPool) {
    use crate::{ConfigureDelivery, CreateLink, Draft, PublishAudience};
    let (store, admin, reviewer, seat) = setup(pool.clone()).await;
    let task = store
        .submit(&admin, seat, "Issue an invoice", json!({}), "invoice")
        .await
        .unwrap();
    let draft = Draft {
        task: task.id,
        label: "Invoice".into(),
        prior: None,
        days: 30,
    };
    let file = store
        .save_artifact(&admin, draft, &"b".repeat(64), 42)
        .await
        .unwrap();
    store
        .publish_artifact(&admin, file.id, PublishAudience::Team)
        .await
        .unwrap();
    store
        .configure_external_delivery(
            &admin,
            ConfigureDelivery {
                endpoint: "https://mail.example.org/send".into(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let share = || CreateLink {
        recipient: "accounts@example.org".into(),
        days: 2,
    };
    let pending = store
        .external_link(&reviewer, file.id, share())
        .await
        .unwrap();
    let unused = store
        .external_link(&reviewer, file.id, share())
        .await
        .unwrap();
    let other = store.external_link(&admin, file.id, share()).await.unwrap();
    let path = pending.path.strip_prefix("/shared/").unwrap();
    let code = store.verification_mail(path).await.unwrap().code;
    cycle(&pool, reviewer.id()).await;
    assert!(matches!(
        store.verify_external_download(path, &code).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store
            .verification_mail(unused.path.strip_prefix("/shared/").unwrap())
            .await,
        Err(Error::NotFound)
    ));
    let separate = other.path.strip_prefix("/shared/").unwrap();
    let verified = store.verification_mail(separate).await.unwrap().code;
    assert_eq!(
        store
            .verify_external_download(separate, &verified)
            .await
            .unwrap()
            .id,
        file.id
    );
    assert_eq!(
        store
            .artifact_for_download(&admin, file.id)
            .await
            .unwrap()
            .sha256,
        file.sha256
    );
}

// Inject the delivery provider and its approved routing metadata. The actual
// review, reservations, dispatch journal and settlement go through Store.
async fn pending_result(store: &Store, worker: Uuid, requester: Uuid, teams: bool) -> (Uuid, Uuid) {
    let pool = store.postgres();
    let connection = Uuid::new_v4();
    let task = Uuid::new_v4();
    let provider = if teams { "teams" } else { "slack" };
    sqlx::query(
        "INSERT INTO connections(id,label,provider,endpoint,secret)
        VALUES($1,'Chat fixture',$2,'http://localhost','fixture'::bytea)",
    )
    .bind(connection)
    .bind(provider)
    .execute(pool)
    .await
    .unwrap();
    let actor = if teams {
        sqlx::query("INSERT INTO teams_ingress VALUES($1,gen_random_uuid(),gen_random_uuid(),'http://localhost','http://localhost/keys')")
            .bind(connection).execute(pool).await.unwrap();
        let object = Uuid::new_v4();
        sqlx::query("INSERT INTO teams_actor_links VALUES($1,$2,$3)")
            .bind(connection)
            .bind(object)
            .bind(requester)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO teams_result_routes VALUES($1,$2,gen_random_uuid(),'direct')")
            .bind(connection)
            .bind(object)
            .execute(pool)
            .await
            .unwrap();
        object.to_string()
    } else {
        sqlx::query(
            "INSERT INTO slack_ingress(connection_id,workspace,signing_secret,deliver_results)
            VALUES($1,'T1','fixture'::bytea,true)",
        )
        .bind(connection)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO slack_actor_links VALUES($1,'U1',$2)")
            .bind(connection)
            .bind(requester)
            .execute(pool)
            .await
            .unwrap();
        "U1".to_owned()
    };
    sqlx::query(
        "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
        VALUES($1,$2,$3,'Pending handoff','{}','waiting')",
    )
    .bind(task)
    .bind(worker)
    .bind(requester)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO task_reply_routes(task_id,provider,connection_id,channel,thread_id,external_actor)
        VALUES($1,$2,$3,'C1','T1',$4)")
        .bind(task).bind(provider).bind(connection).bind(actor).execute(pool).await.unwrap();
    sqlx::query(include_str!("verified-report.sql"))
        .bind(task)
        .bind("Private report")
        .execute(pool)
        .await
        .unwrap();
    (task, connection)
}

mod result_files;

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn departure_blocks_old_routes_and_cards_but_settles_provider_replies(pool: PgPool) {
    let (store, admin, person, seat) = setup(pool.clone()).await;
    let result = Some("Share this result");
    let (slack, _) = pending_result(&store, seat, person.id(), false).await;
    let (teams, _) = pending_result(&store, seat, person.id(), true).await;
    for task in [slack, teams] {
        store.verify_outcome(&admin, task, 1, result).await.unwrap();
    }
    let slack_sent = store.claim_slack_delivery().await.unwrap().unwrap();
    let teams_sent = store.claim_teams_delivery().await.unwrap().unwrap();
    assert!(store.journal_slack_post(&slack_sent, "D1").await.unwrap());
    assert!(store.journal_teams_post(&teams_sent).await.unwrap());

    let (reserved_slack, _) = pending_result(&store, seat, person.id(), false).await;
    let (reserved_teams, _) = pending_result(&store, seat, person.id(), true).await;
    for task in [reserved_slack, reserved_teams] {
        store.verify_outcome(&admin, task, 1, result).await.unwrap();
    }
    let a = store.claim_slack_delivery().await.unwrap().unwrap();
    let b = store.claim_teams_delivery().await.unwrap().unwrap();
    assert!(store.authorize_slack_chat(&a).await.unwrap());
    let (queued, _) = pending_result(&store, seat, admin.id(), true).await;
    store
        .verify_outcome(&person, queued, 1, result)
        .await
        .unwrap();
    let (pending, connection) = pending_result(&store, seat, person.id(), false).await;
    sqlx::query(
        "INSERT INTO chat_card_settings VALUES($1,gen_random_uuid(),'https://desk.invalid',false)",
    )
    .bind(connection)
    .execute(&pool)
    .await
    .unwrap();
    let actor = || ChatActor {
        connection,
        provider: "slack",
        realm: "T1".into(),
        external_actor: "U1".into(),
    };
    store
        .issue_card(
            &admin,
            pending,
            CardIssue {
                connection,
                external_actor: "U1".into(),
                employee_id: person.id(),
                revision: 1,
                instruction: Some("Check handoff".into()),
                proposal_id: None,
            },
        )
        .await
        .unwrap();
    let card = store.card_inbox(&actor()).await.unwrap().unwrap();
    store
        .act_on_card(CardEvent {
            actor: actor(),
            event_id: "accepted".into(),
            action_ref: card.action_ref,
            action: CardAction::Accept,
            evidence: None,
        })
        .await
        .unwrap();

    cycle(&pool, person.id()).await;
    assert!(!store.authorize_slack_chat(&a).await.unwrap());
    assert!(!store.journal_slack_post(&a, "D1").await.unwrap());
    assert!(!store.journal_teams_post(&b).await.unwrap());
    store
        .defer_slack_delivery(&a, crate::ChatDeferral::RetryAfter(30))
        .await
        .unwrap();
    store
        .defer_teams_delivery(&b, crate::ChatDeferral::RetryAfter(30))
        .await
        .unwrap();
    assert!(matches!(
        store.card_inbox(&actor()).await,
        Err(Error::Denied)
    ));
    assert!(
        store
            .act_on_card(CardEvent {
                actor: actor(),
                event_id: "late".into(),
                action_ref: card.action_ref,
                action: CardAction::Complete,
                evidence: Some("Late response".into())
            })
            .await
            .is_err()
    );
    store
        .verify_outcome(&admin, pending, 1, result)
        .await
        .unwrap();
    store
        .settle_slack_delivery(slack_sent, Some("17312.002".into()))
        .await
        .unwrap();
    store.settle_teams_delivery(teams_sent, None).await.unwrap();
    cycle(&pool, person.id()).await;
    assert!(store.claim_slack_delivery().await.unwrap().is_none());
    assert!(store.claim_teams_delivery().await.unwrap().is_none());
    let states:Vec<(Uuid,String)>=sqlx::query_as(
        "SELECT task_id,state FROM slack_deliveries UNION ALL SELECT task_id,state FROM teams_deliveries")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(states.len(), 6);
    for task in [reserved_slack, reserved_teams, queued, pending] {
        assert!(states.contains(&(task, "blocked".into())));
    }
    assert!(states.contains(&(slack, "verified".into())));
    assert!(states.contains(&(teams, "uncertain".into())));
}
