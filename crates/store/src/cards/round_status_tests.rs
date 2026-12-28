use super::*;
use crate::{
    CardSettings, Human, NewConnection, Step, TeamsBinding, TeamsConfig, TeamsRoute,
    rounds::{Plan, Report},
};
use chrono::{Duration, Utc};
use serde_json::json;

#[path = "round_overlap_tests.rs"]
mod overlap;

async fn route(
    store: &Store,
    admin: &Human,
    manager: Uuid,
    viewer: Uuid,
    object: Uuid,
) -> ChatActor {
    let tenant = Uuid::new_v4();
    let connection = store
        .register_connection(
            admin,
            NewConnection {
                team_id: None,
                provider: "teams".into(),
                label: tenant.to_string(),
                endpoint: "https://graph.microsoft.com/v1.0".into(),
                credential: None,
                operations: openemployee_domain::presets::Preset::Teams.operations(),
            },
            None,
        )
        .await
        .unwrap()
        .id;
    store
        .configure_teams(
            admin,
            connection,
            TeamsConfig {
                tenant,
                bot_app_id: Uuid::new_v4(),
                service_url: "https://example.org/bot/".into(),
                jwks_endpoint: None,
            },
        )
        .await
        .unwrap();
    store
        .bind_teams_actor(
            admin,
            connection,
            TeamsBinding {
                object_id: object,
                employee_id: viewer,
            },
        )
        .await
        .unwrap();
    store
        .configure_cards(
            admin,
            connection,
            Some(CardSettings {
                approvals: false,
                desk_url: "https://desk.example.org".into(),
            }),
        )
        .await
        .unwrap();
    for room in ["project", "other"] {
        store
            .route_teams(
                admin,
                connection,
                TeamsRoute {
                    conversation: room.into(),
                    seat_id: manager,
                },
            )
            .await
            .unwrap();
    }
    ChatActor {
        connection,
        provider: "teams",
        realm: tenant.to_string(),
        external_actor: object.to_string(),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn shared_card_keeps_the_original_request_after_withdrawal(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let manager = fixture.seats[0];
    let employee = store.add_employee(&admin, "Report owner").await.unwrap().id;
    let actor = route(&store, &admin, manager, employee, Uuid::new_v4()).await;
    let task = store
        .submit(&admin, manager, "Verify the date", json!({}), "verify-date")
        .await
        .unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    store.hold(&lease, "model_requested_review").await.unwrap();
    let card = store
        .issue_card(
            &admin,
            task.id,
            crate::CardIssue {
                connection: actor.connection,
                employee_id: employee,
                external_actor: actor.external_actor,
                revision: task.revision,
                instruction: Some("Confirm the filing deadline".into()),
                proposal_id: None,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        store.cancel(&admin, task.id, task.revision).await,
        Err(Error::Conflict(_))
    ));
    store.withdraw_card(&admin, task.id, card).await.unwrap();
    assert!(matches!(
        store
            .revise(
                &admin,
                task.id,
                task.revision,
                "Different request",
                json!({})
            )
            .await,
        Err(Error::Conflict(_))
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn round_counts_follow_the_escalation_owner_realm_route_and_exact_proof(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let manager = fixture.seats[0];
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(manager)
        .fetch_one(&pool)
        .await
        .unwrap();
    let reviewer = store.add_employee(&admin, "Reviewer").await.unwrap().id;
    store
        .add_membership(&admin, reviewer, team, "reviewer")
        .await
        .unwrap();
    let object = Uuid::new_v4();
    let actor = route(&store, &admin, manager, admin.id(), object).await;
    let other = route(&store, &admin, manager, admin.id(), object).await;
    let observer = route(&store, &admin, manager, reviewer, object).await;
    let parent = store
        .submit(&admin, manager, "Private job", json!({}), "parent")
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    let child = store.fixture_standby(&admin, manager).await.unwrap();
    let plan = Plan {
        revision: 1,
        project: "private-project".into(),
        duty: "match".into(),
        period: "today".into(),
        work_item: "private".into(),
        zone: "UTC".into(),
        outcome: "Private outcome".into(),
        check_at: Utc::now() + Duration::hours(1),
        due_at: Utc::now() + Duration::hours(2),
        reports: vec![Report {
            seat_id: child,
            question: "Where is the receipt?".into(),
            evidence: "Private receipt".into(),
        }],
    };
    let (report, _) = store
        .plan_round(&admin, parent, plan, "first")
        .await
        .unwrap();
    let none = RoundCounts {
        open: 0,
        verified: 0,
        overdue: 0,
        late: 0,
        attention: 0,
    };
    let active = RoundCounts { open: 1, ..none };
    assert_eq!(
        store.chat_round_counts(&actor, "project").await.unwrap(),
        active
    );
    assert_eq!(
        store.chat_round_counts(&observer, "project").await.unwrap(),
        none
    );
    // Race a downgrade that is already being applied by another replica.
    let mut revocation = pool.begin().await.unwrap();
    sqlx::query("UPDATE memberships SET role='member' WHERE principal_id=$1 AND team_id=$2")
        .bind(reviewer)
        .bind(team)
        .execute(&mut *revocation)
        .await
        .unwrap();
    let pending = store.chat_round_counts(&observer, "project");
    tokio::pin!(pending);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(50), &mut pending)
            .await
            .is_err()
    );
    revocation.commit().await.unwrap();
    assert!(matches!(pending.await, Err(Error::Denied)));
    assert!(matches!(
        store.chat_round_counts(&actor, "not-routed").await,
        Err(Error::Denied)
    ));
    sqlx::query("INSERT INTO task_reply_routes VALUES ($1,'teams',$2,'project','thread',$3)")
        .bind(parent)
        .bind(actor.connection)
        .bind(object.to_string())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        store.chat_round_counts(&actor, "other").await.unwrap(),
        none
    );
    assert_eq!(
        store.chat_round_counts(&other, "project").await.unwrap(),
        none
    );
    assert_eq!(
        store.chat_round_counts(&actor, "project").await.unwrap(),
        active
    );
    let commitment: Uuid = serde_json::from_value(report["commitment_id"].clone()).unwrap();
    sqlx::query("UPDATE commitments SET due_at=clock_timestamp()-interval '1 minute' WHERE id=$1")
        .bind(commitment)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE team_rounds SET check_at=clock_timestamp()-interval '2 minutes' WHERE task_id=$1",
    )
    .bind(parent)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        store.chat_round_counts(&actor, "project").await.unwrap(),
        RoundCounts {
            overdue: 1,
            attention: 1,
            ..active
        }
    );
    let Step::AwaitingApproval { task_id } = store.fixture_step().await.unwrap() else {
        panic!()
    };
    let proposal = store.detail(&admin, task_id).await.unwrap().review.unwrap();
    store
        .approve(&admin, proposal.id, &proposal.digest)
        .await
        .unwrap();
    assert!(matches!(
        store.fixture_step().await.unwrap(),
        Step::Verified { .. }
    ));
    let completed = RoundCounts {
        verified: 1,
        late: 1,
        ..none
    };
    assert_eq!(
        store.chat_round_counts(&actor, "project").await.unwrap(),
        completed
    );
    // A retained tombstone must hide this parent even from a company admin.
    sqlx::query(
        "INSERT INTO task_knowledge_dependencies
        (task_id,citation_id,principal_id,collection_id,revision,digest,binding,generation)
        SELECT $1,$2,principal_id,$3,1,'withdrawn',$4,1 FROM seats WHERE id=$5",
    )
    .bind(parent)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(manager)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        store.chat_round_counts(&actor, "project").await.unwrap(),
        none
    );
    store
        .configure_cards(&admin, actor.connection, None)
        .await
        .unwrap();
    assert!(matches!(
        store.chat_round_counts(&actor, "project").await,
        Err(Error::Denied)
    ));
}
