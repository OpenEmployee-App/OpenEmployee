use super::*;
use chrono::Duration;

struct Team {
    store: Store,
    admin: Human,
    seed: Uuid,
    manager: Uuid,
    plan: SchedulePlan,
    team: Uuid,
}

async fn fixture(pool: sqlx::PgPool) -> Team {
    let store = Store::from_pool(pool).await.unwrap();
    let f = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&f.admin_token).await.unwrap();
    let manager = f.seats[0];
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(manager)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    let seed = store
        .submit(
            &admin,
            manager,
            "Private seed",
            json!({"secret":"private-parent"}),
            "seed",
        )
        .await
        .unwrap()
        .id;
    let mut reports = vec![];
    for i in 1..=5 {
        reports.push(Report {
            seat_id: store.fixture_standby(&admin, manager).await.unwrap(),
            question: format!("Confirm lane {i}"),
            evidence: "Carrier confirmation".into(),
        });
    }
    let start = Utc::now() + Duration::days(1);
    let plan = SchedulePlan {
        revision: 1,
        project: "freight".into(),
        work_item: "dispatch".into(),
        duty: "match".into(),
        zone: "UTC".into(),
        outcome: "Check shipping lanes".into(),
        cadence: Cadence::Daily,
        count: 4,
        start_at: start,
        check_at: start + Duration::hours(1),
        due_at: start + Duration::hours(2),
        reports,
    };
    Team {
        store,
        admin,
        seed,
        manager,
        plan,
        team,
    }
}

async fn advance_clock(pool: &sqlx::PgPool, days: i32) {
    sqlx::query(
        "UPDATE team_round_occurrences SET start_at=start_at-make_interval(days=>$1),
        check_at=check_at-make_interval(days=>$1),due_at=due_at-make_interval(days=>$1)",
    )
    .bind(days)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn disabling_a_group_holds_schedules_only_after_the_last_route_ends(pool: sqlx::PgPool) {
    let Team {
        store,
        admin,
        seed,
        manager,
        plan,
        team,
    } = fixture(pool).await;
    let employee = store.add_employee(&admin, "Group lead").await.unwrap().id;
    let owner = store
        .authenticate(&store.employee_session(&admin, employee).await.unwrap())
        .await
        .unwrap();
    store
        .add_membership(&admin, employee, team, "owner")
        .await
        .unwrap();
    let routes: std::collections::BTreeSet<_> = std::iter::once(manager)
        .chain(plan.reports.iter().map(|r| r.seat_id))
        .collect();
    let update = |expected_revision, enabled| crate::local_access::GroupUpdate {
        expected_revision,
        enabled,
        label: "Coordinators".into(),
        members: [employee].into(),
        requester_seats: routes.clone(),
    };
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for id in [first, second] {
        store
            .set_local_group(&admin, id, update(0, true))
            .await
            .unwrap();
    }
    let (schedule, _) = store
        .create_round_schedule(&owner, seed, plan, "group")
        .await
        .unwrap();
    let id = serde_json::from_value(schedule["id"].clone()).unwrap();
    store
        .set_local_group(&admin, first, update(1, false))
        .await
        .unwrap();
    assert_eq!(
        store.round_schedule(&owner, id).await.unwrap()["schedule"]["state"],
        "active"
    );
    store
        .set_local_group(&admin, second, update(1, false))
        .await
        .unwrap();
    store
        .set_local_group(&admin, second, update(2, true))
        .await
        .unwrap();
    let snapshot = store.round_schedule(&owner, id).await.unwrap();
    assert_eq!(snapshot["schedule"]["reason"], "request_access_changed");
    assert_eq!(snapshot["schedule"]["revision"], 2);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn schedule_remembers_last_grant_withdrawal_but_not_a_group_refresh(pool: sqlx::PgPool) {
    let Team {
        store,
        admin,
        seed,
        manager,
        plan,
        team,
    } = fixture(pool.clone()).await;
    let person = store.add_employee(&admin, "Coordinator").await.unwrap().id;
    let owner = store
        .authenticate(&store.employee_session(&admin, person).await.unwrap())
        .await
        .unwrap();
    store
        .add_membership(&admin, person, team, "owner")
        .await
        .unwrap();
    for seat in std::iter::once(manager).chain(plan.reports.iter().map(|r| r.seat_id)) {
        store
            .set_requester(&admin, seat, person, true)
            .await
            .unwrap();
    }
    let group = Uuid::new_v4();
    sqlx::query("INSERT INTO local_groups(id,label,revision,enabled,updated_by) VALUES($1,'Dispatch',1,true,$2)")
        .bind(group).bind(admin.id()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO local_group_members VALUES($1,$2)")
        .bind(group)
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO local_group_requesters VALUES($1,$2)")
        .bind(group)
        .bind(manager)
        .execute(&pool)
        .await
        .unwrap();
    let (schedule, _) = store
        .create_round_schedule(&owner, seed, plan, "approve")
        .await
        .unwrap();
    let id = serde_json::from_value(schedule["id"].clone()).unwrap();
    store
        .set_requester(&admin, manager, person, false)
        .await
        .unwrap();
    let mut replace = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM local_group_members WHERE group_id=$1")
        .bind(group)
        .execute(&mut *replace)
        .await
        .unwrap();
    sqlx::query("INSERT INTO local_group_members VALUES($1,$2)")
        .bind(group)
        .bind(person)
        .execute(&mut *replace)
        .await
        .unwrap();
    replace.commit().await.unwrap();
    assert_eq!(
        store.round_schedule(&owner, id).await.unwrap()["schedule"]["state"],
        "active"
    );
    sqlx::query("DELETE FROM local_group_members WHERE group_id=$1")
        .bind(group)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO local_group_members VALUES($1,$2)")
        .bind(group)
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    let held = store.round_schedule(&owner, id).await.unwrap();
    assert_eq!(held["schedule"]["reason"], "request_access_changed");
    assert_eq!(held["schedule"]["revision"], 2);
    advance_clock(&pool, 1).await;
    assert!(store.advance_round_schedule(true).await.unwrap().is_none());
    assert!(store.commitments(&admin).await.unwrap().is_empty());
    store
        .change_round_schedule(&owner, id, 2, Command::Resume)
        .await
        .unwrap();
    assert!(store.advance_round_schedule(true).await.unwrap().is_some());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn calendar_keeps_local_business_time_and_rejects_clock_gaps_and_folds(pool: sqlx::PgPool) {
    let Team { mut plan, .. } = fixture(pool.clone()).await;
    let mut tx = pool.begin().await.unwrap();
    let valid: bool = sqlx::query_scalar(
        "SELECT
        round_wall_time('America/New_York',timestamp '2027-03-14 02:30') IS NULL AND
        round_wall_time('America/New_York',timestamp '2027-11-07 01:30') IS NULL",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert!(valid);
    plan.zone = "America/New_York".into();
    plan.start_at=sqlx::query_scalar("SELECT min((t-interval '1 day') AT TIME ZONE 'America/New_York')
        FROM generate_series(current_date::timestamp+interval '3 days 9 hours',
            current_date::timestamp+interval '360 days 9 hours',interval '1 day') t
        WHERE (t AT TIME ZONE 'America/New_York')-((t-interval '1 day') AT TIME ZONE 'America/New_York')
            <>interval '24 hours'").fetch_one(&mut *tx).await.unwrap();
    plan.check_at = plan.start_at + Duration::minutes(20);
    plan.due_at = plan.start_at + Duration::hours(2);
    let dates = calendar(&mut tx, &plan).await.unwrap();
    assert!(matches!(
        (dates[1].start_at - dates[0].start_at).num_hours(),
        23 | 25
    ));
    assert_eq!(dates[1].check_at - dates[1].start_at, Duration::minutes(20));
    plan.due_at = plan.start_at + Duration::days(2);
    assert!(matches!(
        calendar(&mut tx, &plan).await,
        Err(Error::Invalid(_))
    ));
    plan.cadence = Cadence::Weekly;
    assert_eq!(calendar(&mut tx, &plan).await.unwrap().len(), 4);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn repeat_restarts_coalesce_misses_and_preserve_the_exact_team(pool: sqlx::PgPool) {
    let Team {
        store,
        admin,
        seed,
        plan,
        ..
    } = fixture(pool.clone()).await;
    let mut reordered = plan.clone();
    reordered.reports.reverse();
    let (first, duplicate) = tokio::join!(
        store.create_round_schedule(&admin, seed, plan.clone(), "key-1"),
        store.create_round_schedule(&admin, seed, reordered, "key-1")
    );
    let (saved, created) = first.unwrap();
    let (repeat, second) = duplicate.unwrap();
    assert_eq!(saved, repeat);
    assert_ne!(created, second);
    assert_eq!(saved["expected"], 5);
    let schedule = serde_json::from_value(saved["id"].clone()).unwrap();
    let view = store.round_schedule(&admin, schedule).await.unwrap();
    assert_eq!(view["occurrences"].as_array().unwrap().len(), 4);
    let period = view["occurrences"][0]["period"].as_str().unwrap();
    assert!(matches!(
        store
            .plan_round(&admin, seed, plan.plan(period), "one-off")
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store
            .create_round_schedule(&admin, seed, plan.clone(), "other-key")
            .await,
        Err(Error::Conflict(_))
    ));
    let mut changed = plan.clone();
    changed.reports[1].question.push('?');
    assert!(matches!(
        store
            .create_round_schedule(&admin, seed, changed, "key-1")
            .await,
        Err(Error::Conflict(_))
    ));
    sqlx::query("UPDATE tasks SET state='closed' WHERE id=$1")
        .bind(seed)
        .execute(&pool)
        .await
        .unwrap();
    advance_clock(&pool, 3).await;
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let read = restarted.round_schedule(&admin, schedule).await.unwrap();
    assert_eq!(read["schedule"]["missed"], 2);
    assert_eq!(read["schedule"]["issued"], 0);
    assert!(
        restarted
            .advance_round_schedule(false)
            .await
            .unwrap()
            .is_none()
    );
    let (a, b) = tokio::join!(
        store.advance_round_schedule(true),
        restarted.advance_round_schedule(true)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.is_some(), b.is_some());
    let id = a.or(b).unwrap();
    assert_eq!(
        restarted.team_round(&admin, id).await.unwrap()["expected"],
        5
    );
    let detail = restarted.round_schedule(&admin, schedule).await.unwrap();
    assert_eq!(detail["occurrences"][2]["round_id"], json!(id));
    assert_eq!(detail["schedule"]["issued"], 1);
    assert_eq!(detail["schedule"]["missed"], 2);
    assert_eq!(detail["occurrences"][3]["state"], "planned");
    let counts:(i64,i64,i64,i64,i64)=sqlx::query_as("SELECT
        (SELECT count(*) FROM tasks WHERE id<>$1),
        (SELECT count(*) FROM tasks WHERE id<>$1 AND input::text LIKE '%private-parent%'),
        (SELECT count(*) FROM commitments),(SELECT count(*) FROM task_reply_routes),
        (SELECT count(*) FROM history WHERE event='round_schedule.checked' AND detail->>'missed'='2')")
        .bind(seed).fetch_one(&pool).await.unwrap();
    assert_eq!(counts, (6, 0, 1, 0, 1));
    advance_clock(&pool, 1).await;
    assert!(store.advance_round_schedule(true).await.unwrap().is_none());
    let held = store.round_schedule(&admin, schedule).await.unwrap();
    assert_eq!(held["schedule"]["reason"], "prior_incomplete");
    assert_eq!(held["schedule"]["state"], "held");
    assert_eq!(store.commitments(&admin).await.unwrap().len(), 1);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn schedule_rechecks_owner_and_roster_without_borrowing_a_session(pool: sqlx::PgPool) {
    let Team {
        store,
        admin,
        seed,
        manager,
        plan,
        team,
    } = fixture(pool.clone()).await;
    let person = store.add_employee(&admin, "Reviewer").await.unwrap().id;
    let owner = store
        .authenticate(&store.employee_session(&admin, person).await.unwrap())
        .await
        .unwrap();
    store
        .add_membership(&admin, person, team, "reviewer")
        .await
        .unwrap();
    for r in &plan.reports {
        store
            .set_requester(&admin, r.seat_id, person, true)
            .await
            .unwrap();
    }
    assert!(matches!(
        store
            .create_round_schedule(&owner, seed, plan.clone(), "start")
            .await,
        Err(Error::Denied)
    ));
    store
        .set_requester(&admin, manager, person, true)
        .await
        .unwrap();
    let (approved, _) = store
        .create_round_schedule(&owner, seed, plan.clone(), "start")
        .await
        .unwrap();
    let id = serde_json::from_value(approved["id"].clone()).unwrap();
    store
        .pause_seat(&admin, plan.reports[0].seat_id, true)
        .await
        .unwrap();
    let held = store.round_schedule(&owner, id).await.unwrap();
    assert_eq!(held["schedule"]["expected"], 5);
    assert_eq!(held["schedule"]["state"], "held");
    assert!(
        store
            .change_round_schedule(&owner, id, 2, Command::Resume)
            .await
            .is_err()
    );
    store
        .pause_seat(&admin, plan.reports[0].seat_id, false)
        .await
        .unwrap();
    assert!(matches!(
        store
            .change_round_schedule(&admin, id, 2, Command::Resume)
            .await,
        Err(Error::Denied)
    ));
    store
        .change_round_schedule(&owner, id, 2, Command::Resume)
        .await
        .unwrap();
    store
        .add_membership(&admin, person, team, "member")
        .await
        .unwrap();
    assert!(matches!(
        store.round_schedule(&owner, id).await,
        Err(Error::NotFound)
    ));
    store
        .add_membership(&admin, person, team, "reviewer")
        .await
        .unwrap();
    assert_eq!(
        store.round_schedule(&owner, id).await.unwrap()["schedule"]["state"],
        "held"
    );
    store
        .change_round_schedule(&owner, id, 4, Command::Resume)
        .await
        .unwrap();
    store
        .set_requester(&admin, plan.reports[2].seat_id, person, false)
        .await
        .unwrap();
    advance_clock(&pool, 1).await;
    assert!(store.advance_round_schedule(true).await.unwrap().is_none());
    let held = store.round_schedule(&owner, id).await.unwrap();
    assert_eq!(held["schedule"]["reason"], "request_access_changed");
    assert!(store.commitments(&admin).await.unwrap().is_empty());
    store
        .set_requester(&admin, plan.reports[2].seat_id, person, true)
        .await
        .unwrap();
    store
        .change_round_schedule(&owner, id, 6, Command::Resume)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
        .bind(person)
        .execute(&pool)
        .await
        .unwrap();
    assert!(store.advance_round_schedule(true).await.unwrap().is_some());
    let saved = store
        .change_round_schedule(&admin, id, 8, Command::Revoke)
        .await
        .unwrap();
    assert_eq!(saved["issued"], 1);
    assert_eq!(saved["state"], "revoked");
    assert_eq!(store.commitments(&admin).await.unwrap().len(), 1);
    assert!(
        store
            .change_round_schedule(&admin, id, 9, Command::Resume)
            .await
            .is_err()
    );
}
