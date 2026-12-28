use super::*;
use sqlx::PgPool;
use std::time::Duration;

struct Team {
    store: Store,
    admin: Human,
    owner: Human,
    member: Human,
    team: Uuid,
    a: Uuid,
    b: Uuid,
    queue: Uuid,
}

fn request(queue_id: Uuid) -> Request {
    Request {
        queue_id,
        title: "Check delivery".into(),
        instructions: "Find the next delivery date.".into(),
        reference: Some(Reference {
            kind: Relationship::Customer,
            code: "CA-91".into(),
        }),
    }
}

fn customer(queue: Uuid) -> Reference {
    request(queue).reference.unwrap()
}

fn change(queue: Uuid, revision: &str, destination: Uuid) -> Transfer {
    Transfer {
        reference: customer(queue),
        expected_revision: revision.into(),
        destination,
    }
}

async fn setup(pool: PgPool, max_open: i32) -> Team {
    seed_queue(pool, max_open, Schema::Current).await
}

enum Schema {
    BeforeRelationshipRevision,
    Current,
}

async fn seed_queue(pool: PgPool, max_open: i32, schema: Schema) -> Team {
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let [a, b, _] = fixture.seats[..] else {
        unreachable!()
    };
    let team: Uuid =
        sqlx::query_scalar("UPDATE seats SET mode='shadow' WHERE id=$1 RETURNING team_id")
            .bind(a)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "UPDATE seats s SET team_id=t.team_id,role=t.role,role_digest=t.role_digest,mode=t.mode
        FROM seats t WHERE s.id=$1 AND t.id=$2",
    )
    .bind(b)
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    let owner = Human::internal(
        store
            .add_employee(&admin, "Operations lead")
            .await
            .unwrap()
            .id,
    );
    let member = Human::internal(store.add_employee(&admin, "Staff").await.unwrap().id);
    for (actor, role) in [(&owner, "owner"), (&member, "member")] {
        store
            .add_membership(&admin, actor.id, team, role)
            .await
            .unwrap();
    }
    for seat in [a, b] {
        store
            .set_requester(&admin, seat, member.id, true)
            .await
            .unwrap();
        let revision = match schema {
            // Populate the old database without running today's directory query.
            Schema::BeforeRelationshipRevision => {
                sqlx::query_scalar("SELECT control_revision FROM seats WHERE id=$1")
                    .bind(seat)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
            Schema::Current => {
                let profile = store
                    .directory(&owner)
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|s| s.id == seat)
                    .unwrap();
                assert_eq!(profile.route_limit, Some(0));
                assert_eq!(profile.budget_team, Some(team));
                assert_eq!(profile.daily_budget_set, Some(false));
                profile.control_revision.unwrap()
            }
        };
        store
            .configure_routing(
                &owner,
                seat,
                Configure {
                    expected_revision: revision,
                    max_open,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            store
                .configure_routing(
                    &owner,
                    seat,
                    Configure {
                        expected_revision: revision,
                        max_open: 0
                    }
                )
                .await,
            Err(Error::Conflict(_))
        ));
    }
    let queue = match schema {
        Schema::BeforeRelationshipRevision => {
            sqlx::query_scalar("SELECT queue_id FROM queue_members WHERE seat_id=$1")
                .bind(a)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
        Schema::Current => member_queue(&store, &member).await,
    };
    Team {
        store,
        admin,
        owner,
        member,
        team,
        a,
        b,
        queue,
    }
}

async fn member_queue(store: &Store, member: &Human) -> Uuid {
    let directory = store.directory(member).await.unwrap();
    let visible: Vec<_> = directory
        .iter()
        .filter_map(|row| row.assignment_queue)
        .collect();
    assert_eq!(visible.len(), 2);
    assert_eq!(visible[0], visible[1]);
    assert!(directory.iter().all(|row| row.route_limit.is_none()));
    assert!(
        directory
            .iter()
            .all(|row| row.budget_team.is_none() && row.daily_budget_set.is_none())
    );
    visible[0]
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn continuity_survives_overflow_without_copying_private_context(pool: PgPool) {
    let Team {
        store,
        admin,
        member,
        a,
        b,
        queue,
        ..
    } = setup(pool.clone(), 2).await;
    let first = store
        .route_request(&member, request(queue), "first")
        .await
        .unwrap();
    assert_eq!(first.seat_id, a);
    let mut project = request(queue);
    project.reference.as_mut().unwrap().kind = Relationship::Project;
    assert_eq!(
        store
            .route_request(&member, project, "project")
            .await
            .unwrap()
            .seat_id,
        b
    );
    store
        .route_request(&member, request(queue), "next")
        .await
        .unwrap();
    let fallback = store
        .route_request(&member, request(queue), "other")
        .await
        .unwrap();
    assert_eq!(fallback.seat_id, b);
    assert!(matches!(
        store.route_request(&member, request(queue), "full").await,
        Err(Error::Conflict(_))
    ));
    let retried = store
        .route_request(&member, request(queue), "other")
        .await
        .unwrap();
    assert_eq!(retried.id, fallback.id);
    let mut changed = request(queue);
    changed.reference.as_mut().unwrap().code = "CA-99".into();
    assert!(matches!(
        store.route_request(&member, changed, "first").await,
        Err(Error::Conflict(_))
    ));
    let input: serde_json::Value = sqlx::query_scalar("SELECT input FROM tasks WHERE id=$1")
        .bind(first.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(input, json!({"request":request(queue).instructions}));
    assert!(matches!(
        store.submit(&member, a, &first.title, input, "first").await,
        Err(Error::Conflict(_))
    ));
    sqlx::query("UPDATE tasks SET state='closed' WHERE seat_id IN ($1,$2)")
        .bind(a)
        .bind(b)
        .execute(&pool)
        .await
        .unwrap();
    store.pause_seat(&admin, a, true).await.unwrap();
    assert_eq!(
        store
            .route_request(&member, request(queue), "paused")
            .await
            .unwrap()
            .seat_id,
        b
    );
    store.pause_seat(&admin, a, false).await.unwrap();
    store
        .submit(&member, a, "A direct task", json!({}), "named")
        .await
        .unwrap();
    assert!(matches!(
        store.route_request(&member, request(queue), "named").await,
        Err(Error::Conflict(_))
    ));
    let reopened = Store::from_pool(pool).await.unwrap();
    assert_eq!(
        reopened
            .route_request(&member, request(queue), "return")
            .await
            .unwrap()
            .seat_id,
        a
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "requires a disposable Postgres test cluster"]
async fn existing_queue_relationship_can_be_reviewed_after_upgrade(pool: PgPool) {
    use sqlx::migrate::Migrator;
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version <= 126)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let f = seed_queue(pool.clone(), 5, Schema::BeforeRelationshipRevision).await;
    let original = f
        .store
        .route_request(&f.member, request(f.queue), "initial")
        .await
        .unwrap();
    let upgraded = Store::from_pool(pool).await.unwrap();
    assert_eq!(member_queue(&upgraded, &f.member).await, f.queue);
    let roster = upgraded.directory(&f.owner).await.unwrap();
    for seat in [f.a, f.b] {
        let row = roster.iter().find(|row| row.id == seat).unwrap();
        assert_eq!(row.route_limit, Some(5));
        assert_eq!(row.budget_team, Some(f.team));
        assert_eq!(row.daily_budget_set, Some(false));
        assert!(row.retired_until.is_none());
    }
    let owner = upgraded
        .queue_relationship(&f.owner, f.queue, customer(f.queue))
        .await
        .unwrap();
    assert_eq!(owner.owner.unwrap().id, original.seat_id);
    let repeat = upgraded
        .route_request(&f.member, request(f.queue), "repeat")
        .await
        .unwrap();
    assert_eq!(repeat.seat_id, original.seat_id);
    upgraded
        .transfer_relationship(&f.owner, f.queue, change(f.queue, &owner.revision, f.b))
        .await
        .unwrap();
    assert_eq!(
        upgraded
            .route_request(&f.member, request(f.queue), "initial")
            .await
            .unwrap(),
        original
    );
    assert_eq!(
        upgraded
            .route_request(&f.member, request(f.queue), "after")
            .await
            .unwrap()
            .seat_id,
        f.b
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn concurrent_requests_do_not_double_claim_or_overfill(pool: PgPool) {
    let Team {
        store,
        member,
        queue,
        ..
    } = setup(pool.clone(), 1).await;
    let (a, b) = tokio::join!(
        store.route_request(&member, request(queue), "shared"),
        store.route_request(&member, request(queue), "shared")
    );
    assert_eq!(a.unwrap(), b.unwrap());
    let (a, b) = tokio::join!(
        store.route_request(&member, request(queue), "two"),
        store.route_request(&member, request(queue), "three")
    );
    assert!(matches!(
        (a, b),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(DISTINCT assigned_to),
        (SELECT count(*) FROM queue_relationships) FROM routed_tasks",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (2, 2, 1));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn sustained_intake_uses_the_last_slot_without_moving_the_relationship(pool: PgPool) {
    let f = setup(pool.clone(), 2).await;
    let second = Human::internal(f.store.add_employee(&f.admin, "Projects").await.unwrap().id);
    f.store
        .add_membership(&f.admin, second.id, f.team, "member")
        .await
        .unwrap();
    // A long-lived assignment on each employee keeps the queue under pressure.
    for seat in [f.a, f.b] {
        f.store
            .submit(&f.admin, seat, "Pending", json!({}), &seat.to_string())
            .await
            .unwrap();
    }
    let first = f
        .store
        .route_request(&f.member, request(f.queue), "original")
        .await
        .unwrap();
    assert_eq!(first.seat_id, f.a);
    f.store
        .cancel(&f.member, first.id, first.revision)
        .await
        .unwrap();
    let lookup = || {
        f.store
            .queue_relationship(&f.owner, f.queue, customer(f.queue))
    };
    for wave in 0..12 {
        if wave == 6 {
            let snapshot = lookup().await.unwrap();
            f.store
                .transfer_relationship(&f.owner, f.queue, change(f.queue, &snapshot.revision, f.b))
                .await
                .unwrap();
        }
        let preferred = if wave < 6 { f.a } else { f.b };
        let (ready, paused) = if wave % 2 == 0 {
            (f.a, f.b)
        } else {
            (f.b, f.a)
        };
        f.store.pause_seat(&f.owner, paused, true).await.unwrap();
        let eligible = wave % 3 != 0;
        f.store
            .set_requester(&f.admin, ready, second.id, eligible)
            .await
            .unwrap();
        f.store
            .set_requester(&f.admin, paused, second.id, false)
            .await
            .unwrap();

        let key = format!("intake-{wave}");
        let mut project = request(f.queue);
        project.reference = Some(Reference {
            kind: Relationship::Project,
            code: format!("P-{wave}"),
        });
        let recurring = || f.store.route_request(&f.member, request(f.queue), &key);
        let new_project = || f.store.route_request(&second, project.clone(), &key);
        let (a, retry_a, b, retry_b) =
            tokio::join!(recurring(), recurring(), new_project(), new_project());
        assert_eq!(a.as_ref().ok(), retry_a.as_ref().ok());
        assert_eq!(b.as_ref().ok(), retry_b.as_ref().ok());
        if !eligible {
            assert_eq!(b.as_ref().unwrap_err().to_string(), NO_ELIGIBLE.to_string());
        }
        let (winner, actor, lost) = match (a, b) {
            (Ok(t), Err(e)) => (t, &f.member, e),
            (Err(e), Ok(t)) => (t, &second, e),
            _ => panic!("one logical request should consume the last slot"),
        };
        if eligible {
            assert_eq!(lost.to_string(), NO_CAPACITY.to_string());
        }
        assert_eq!(winner.seat_id, ready);
        f.store
            .cancel(actor, winner.id, winner.revision)
            .await
            .unwrap();

        // Once space and permission are restored, only the declined key is new work.
        f.store
            .set_requester(&f.admin, ready, second.id, true)
            .await
            .unwrap();
        let (customer_result, project_result) = tokio::join!(recurring(), new_project());
        let customer_task = customer_result.unwrap();
        let project_task = project_result.unwrap();
        assert_eq!(
            (customer_task.seat_id, project_task.seat_id),
            (ready, ready)
        );
        assert_ne!(customer_task.id, project_task.id);
        let (prior, next, requester) = if actor.id == f.member.id {
            (customer_task, project_task, &second)
        } else {
            (project_task, customer_task, &f.member)
        };
        assert_eq!((prior.id, prior.state.as_str()), (winner.id, "canceled"));
        f.store
            .cancel(requester, next.id, next.revision)
            .await
            .unwrap();
        f.store.pause_seat(&f.owner, paused, false).await.unwrap();
        assert_eq!(lookup().await.unwrap().owner.unwrap().id, preferred);
    }
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(DISTINCT (i.connection,i.event_id)),
                (SELECT count(*) FROM queue_relationships)
         FROM routed_tasks r JOIN intake i ON i.task_id=r.task_id WHERE r.queue_id=$1",
    )
    .bind(f.queue)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (25, 25, 13));
    assert_eq!(
        f.store
            .route_request(&f.member, request(f.queue), "original")
            .await
            .unwrap()
            .id,
        first.id
    );
    assert_eq!(
        f.store
            .route_request(&f.member, request(f.queue), "next")
            .await
            .unwrap()
            .seat_id,
        f.b
    );
}

async fn wait_for_routing(pool: &PgPool, count: i64) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database()
                 AND wait_event_type='Lock' AND state='active'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if waiting == count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the requests must reach their blocked routing decision");
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn losing_membership_during_a_wait_hides_assignments_and_capacity(pool: PgPool) {
    let f = setup(pool.clone(), 1).await;
    for key in ["first", "repeat", "full"] {
        let mut gate = pool.begin().await.unwrap();
        if key != "full" {
            sqlx::query("SELECT id FROM seats WHERE team_id=$1 FOR UPDATE")
                .bind(f.team)
                .fetch_all(&mut *gate)
                .await
                .unwrap();
        } else {
            sqlx::query("SELECT id FROM assignment_queues WHERE id=$1 FOR UPDATE")
                .bind(f.queue)
                .fetch_one(&mut *gate)
                .await
                .unwrap();
        }
        let remove = async {
            wait_for_routing(&pool, 1).await;
            sqlx::query("SET LOCAL lock_timeout='3s'")
                .execute(&mut *gate)
                .await
                .unwrap();
            sqlx::query("DELETE FROM memberships WHERE team_id=$1 AND principal_id=$2")
                .bind(f.team)
                .bind(f.member.id)
                .execute(&mut *gate)
                .await
                .unwrap();
            gate.commit().await.unwrap();
        };
        let (result, ()) = tokio::join!(
            f.store.route_request(&f.member, request(f.queue), key),
            remove
        );
        assert!(matches!(result, Err(Error::NotFound)));
        f.store
            .add_membership(&f.admin, f.member.id, f.team, "member")
            .await
            .unwrap();
        if key == "first" {
            // Fill both slots. A retry and a new request must now take
            // different paths, neither of which may disclose private state.
            for next in ["repeat", "other"] {
                f.store
                    .route_request(&f.member, request(f.queue), next)
                    .await
                    .unwrap();
            }
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn private_intake_while_routing_waits_uses_the_next_available_seat(pool: PgPool) {
    let f = setup(pool.clone(), 1).await;
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR SHARE")
        .bind(f.a)
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    let fill = async {
        wait_for_routing(&pool, 1).await;
        f.store
            .submit(&f.admin, f.a, "Private briefing", json!({}), "direct")
            .await
            .unwrap();
        gate.commit().await.unwrap();
    };
    let (routed, ()) = tokio::join!(
        f.store
            .route_request(&f.member, request(f.queue), "waiting"),
        fill
    );
    assert_eq!(routed.unwrap().seat_id, f.b);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn two_people_racing_for_the_last_slot_keep_separate_request_keys(pool: PgPool) {
    let f = setup(pool.clone(), 1).await;
    f.store
        .route_request(&f.member, request(f.queue), "first")
        .await
        .unwrap();
    let other = Human::internal(
        f.store
            .add_employee(&f.admin, "Another requester")
            .await
            .unwrap()
            .id,
    );
    f.store
        .add_membership(&f.admin, other.id, f.team, "member")
        .await
        .unwrap();
    f.store
        .set_requester(&f.admin, f.b, other.id, true)
        .await
        .unwrap();
    let clients = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(
                    "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL REPEATABLE READ",
                )
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let store = Store::from_pool(clients.clone()).await.unwrap();
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM assignment_queues WHERE id=$1 FOR NO KEY UPDATE")
        .bind(f.queue)
        .fetch_one(&mut *gate)
        .await
        .unwrap();
    let release = async {
        wait_for_routing(&pool, 2).await;
        gate.commit().await.unwrap();
    };
    let mut project = request(f.queue);
    project.reference.as_mut().unwrap().kind = Relationship::Project;
    let mut another = project.clone();
    another.reference.as_mut().unwrap().code = "NEW-42".into();
    let (first, second, ()) = tokio::join!(
        store.route_request(&f.member, project.clone(), "same-key"),
        store.route_request(&other, another.clone(), "same-key"),
        release
    );
    let (task, winner, won, waiting, next_request) = match (first, second) {
        (Ok(task), Err(Error::Conflict(_))) => (task, &f.member, project, &other, another),
        (Err(Error::Conflict(_)), Ok(task)) => (task, &other, another, &f.member, project),
        other => panic!("only one assignment may use the last slot: {other:?}"),
    };
    assert_eq!(task.seat_id, f.b);
    assert_eq!(
        store
            .route_request(winner, won, "same-key")
            .await
            .unwrap()
            .id,
        task.id
    );
    store.cancel(winner, task.id, task.revision).await.unwrap();
    let next = store
        .route_request(waiting, next_request, "same-key")
        .await
        .unwrap();
    assert_ne!(next.id, task.id);
    assert_eq!(next.seat_id, f.b);
    clients.close().await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn availability_only_describes_workers_the_requester_may_use(pool: PgPool) {
    let f = setup(pool, 1).await;
    let try_queue = || {
        f.store
            .route_request(&f.member, request(f.queue), "waiting")
    };
    for id in [f.a, f.b] {
        f.store
            .set_requester(&f.admin, id, f.member.id, false)
            .await
            .unwrap();
    }
    let inaccessible = try_queue().await.unwrap_err().to_string();
    f.store
        .submit(&f.admin, f.b, "Private", json!({}), "private")
        .await
        .unwrap();
    assert_eq!(try_queue().await.unwrap_err().to_string(), inaccessible);
    f.store
        .set_requester(&f.admin, f.b, f.member.id, true)
        .await
        .unwrap();
    let busy = try_queue().await.unwrap_err().to_string();
    assert_ne!(inaccessible, busy);
    f.store.pause_seat(&f.admin, f.b, true).await.unwrap();
    assert_eq!(try_queue().await.unwrap_err().to_string(), busy);
    f.store
        .set_requester(&f.admin, f.a, f.member.id, true)
        .await
        .unwrap();
    assert_eq!(try_queue().await.unwrap().seat_id, f.a);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn relationship_transfer_changes_future_preference_only(pool: PgPool) {
    let f = setup(pool.clone(), 4).await;
    let order = |key| f.store.route_request(&f.member, request(f.queue), key);
    let task = order("initial").await.unwrap();
    let promise = f
        .store
        .create_commitment(
            &f.owner,
            task.id,
            "Confirm delivery",
            chrono::Utc::now() + chrono::Duration::days(1),
        )
        .await
        .unwrap();
    let lookup = || {
        f.store
            .queue_relationship(&f.owner, f.queue, customer(f.queue))
    };
    let first = lookup().await.unwrap();
    assert_eq!(first.owner.unwrap().id, f.a);
    assert_eq!(first.destinations.len(), 1);
    assert_eq!(first.destinations[0].id, f.b);
    let transfer = |review: &str, destination| {
        f.store
            .transfer_relationship(&f.owner, f.queue, change(f.queue, review, destination))
    };
    let (a, b) = tokio::join!(
        transfer(&first.revision, f.b),
        transfer(&first.revision, f.b)
    );
    let moved = match (a, b) {
        (Ok(state), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(state)) => state,
        result => panic!("the same reviewed change must be applied once: {result:?}"),
    };
    assert_eq!(moved.owner.unwrap().id, f.b);
    assert_eq!(order("initial").await.unwrap(), task);
    assert!(
        f.store
            .commitments(&f.owner)
            .await
            .unwrap()
            .iter()
            .any(|c| c.id == promise.id && c.seat_id == f.a)
    );
    f.store.pause_seat(&f.owner, f.b, true).await.unwrap();
    assert_eq!(order("overflow").await.unwrap().seat_id, f.a);
    f.store.pause_seat(&f.owner, f.b, false).await.unwrap();
    assert_eq!(order("regular").await.unwrap().seat_id, f.b);
    let replacement = lookup().await.unwrap();
    let returned = transfer(&replacement.revision, f.a).await.unwrap();
    let old = transfer(&replacement.revision, f.a).await;
    assert!(matches!(old, Err(Error::Conflict(_))));
    // Returning to the same owner must not revive their earlier snapshot.
    let back = transfer(&returned.revision, f.b).await.unwrap();
    assert_ne!(replacement.revision, back.revision);
    assert!(matches!(
        transfer(&replacement.revision, f.a).await,
        Err(Error::Conflict(_))
    ));
    let events: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT detail FROM history WHERE event='queue.relationship_transferred'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(events.len(), 3);
    assert!(!json!(events).to_string().contains("CA-91"));
    assert_eq!(
        f.store.list_tasks(&f.owner, None, 10).await.unwrap().len(),
        3
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn relationship_scope_follows_enrollment_not_an_old_role_or_team(pool: PgPool) {
    let f = setup(pool, 4).await;
    f.store
        .route_request(&f.member, request(f.queue), "first")
        .await
        .unwrap();
    let lookup = || {
        f.store
            .queue_relationship(&f.owner, f.queue, customer(f.queue))
    };
    let review = lookup().await.unwrap();
    let move_to_b = |version: &str| {
        f.store
            .transfer_relationship(&f.owner, f.queue, change(f.queue, version, f.b))
    };
    f.store.pause_seat(&f.owner, f.b, true).await.unwrap();
    let paused = lookup().await.unwrap();
    assert!(paused.destinations.is_empty());
    assert!(matches!(
        move_to_b(&paused.revision).await,
        Err(Error::Conflict(_))
    ));
    f.store.pause_seat(&f.owner, f.b, false).await.unwrap();
    assert!(matches!(
        move_to_b(&review.revision).await,
        Err(Error::Conflict(_))
    ));
    let current = lookup().await.unwrap();
    let seats = f.store.directory(&f.owner).await.unwrap();
    let previous = seats.iter().find(|s| s.id == f.b).unwrap();
    let mut pack = f
        .store
        .export_role(&f.owner, &previous.role, &previous.role_digest)
        .await
        .unwrap();
    pack.mission.push_str(" Verify the final cutoff.");
    let digest = f.store.publish_role(&f.admin, pack).await.unwrap();
    f.store
        .pin_role(
            &f.owner,
            f.b,
            crate::RolePin {
                expected_digest: previous.role_digest.clone(),
                digest,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        move_to_b(&current.revision).await,
        Err(Error::Conflict(_))
    ));
    let updated = f.store.directory(&f.owner).await.unwrap();
    let changed = updated.iter().find(|s| s.id == f.b).unwrap();
    assert_eq!(changed.assignment_queue, None);
    f.store
        .configure_routing(
            &f.owner,
            f.b,
            Configure {
                expected_revision: changed.control_revision.unwrap(),
                max_open: 4,
            },
        )
        .await
        .unwrap();
    let roster = f.store.directory(&f.owner).await.unwrap();
    let new_queue = roster
        .iter()
        .find(|s| s.id == f.b)
        .unwrap()
        .assignment_queue
        .unwrap();
    assert_ne!(new_queue, f.queue);
    let new_task = f
        .store
        .route_request(&f.member, request(new_queue), "new-version")
        .await
        .unwrap();
    assert_eq!(new_task.seat_id, f.b);
    let revised = lookup().await.unwrap();
    assert!(revised.destinations.is_empty());
    assert!(matches!(
        move_to_b(&revised.revision).await,
        Err(Error::Conflict(_))
    ));
    f.store
        .configure_routing(
            &f.owner,
            f.a,
            Configure {
                expected_revision: roster
                    .iter()
                    .find(|s| s.id == f.a)
                    .unwrap()
                    .control_revision
                    .unwrap(),
                max_open: 0,
            },
        )
        .await
        .unwrap();
    assert!(matches!(lookup().await, Err(Error::NotFound)));
    assert!(matches!(
        move_to_b(&revised.revision).await,
        Err(Error::NotFound)
    ));
    assert_eq!(
        f.store
            .queue_relationship(&f.owner, new_queue, customer(new_queue))
            .await
            .unwrap()
            .owner
            .unwrap()
            .id,
        f.b
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn requester_and_owner_authority_rechecked_even_after_reinstatement(pool: PgPool) {
    let Team {
        store,
        admin,
        owner,
        member,
        team,
        a,
        b,
        queue,
    } = setup(pool.clone(), 4).await;
    let outside = Human::internal(store.add_employee(&admin, "Other team").await.unwrap().id);
    store
        .set_requester(&admin, a, outside.id, true)
        .await
        .unwrap();
    assert!(
        store
            .directory(&outside)
            .await
            .unwrap()
            .iter()
            .all(|s| s.assignment_queue.is_none())
    );
    assert!(matches!(
        store
            .route_request(&outside, request(queue), "outside")
            .await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store
            .configure_routing(
                &member,
                a,
                Configure {
                    expected_revision: 1,
                    max_open: 4
                }
            )
            .await,
        Err(Error::NotFound)
    ));
    store
        .set_requester(&admin, a, member.id, false)
        .await
        .unwrap();
    let only = store
        .route_request(&member, request(queue), "only")
        .await
        .unwrap();
    assert_eq!(only.seat_id, b);
    store
        .set_requester(&admin, b, member.id, false)
        .await
        .unwrap();
    assert!(matches!(
        store.route_request(&member, request(queue), "only").await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.route_request(&member, request(queue), "new").await,
        Err(Error::Conflict(_))
    ));
    store
        .add_membership(&admin, owner.id, team, "member")
        .await
        .unwrap();
    store
        .add_membership(&admin, owner.id, team, "owner")
        .await
        .unwrap();
    assert!(matches!(
        store
            .route_request(&admin, request(queue), "restored")
            .await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn changing_mode_and_retiring_require_fresh_enrollment(pool: PgPool) {
    let Team {
        store,
        member,
        a,
        b,
        queue,
        ..
    } = setup(pool.clone(), 3).await;
    for mode in ["supervised", "shadow"] {
        sqlx::query("UPDATE seats SET mode=$2 WHERE id=$1")
            .bind(a)
            .bind(mode)
            .execute(&pool)
            .await
            .unwrap();
    }
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$2 WHERE id=(SELECT principal_id FROM seats WHERE id=$1)")
            .bind(b).bind(enabled).execute(&pool).await.unwrap();
    }
    assert!(matches!(
        store
            .route_request(&member, request(queue), "retired")
            .await,
        Err(Error::Conflict(_))
    ));
}
