use super::*;
use crate::{
    CardAction, CardEvent, CardIssue, TeamsIntake,
    rounds::{Cadence, Command, SchedulePlan},
};
use chrono::{Datelike, Weekday};
use std::collections::BTreeSet;

#[path = "round_rollover_tests.rs"]
mod rollover;

struct Friday {
    store: Store,
    admin: Human,
    owner: Human,
    actor: ChatActor,
    manager: Uuid,
    seed: Uuid,
    plan: SchedulePlan,
}

async fn friday(pool: &sqlx::PgPool) -> Friday {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let manager = fixture.seats[0];
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(manager)
        .fetch_one(pool)
        .await
        .unwrap();
    let id = store.add_employee(&admin, "Coordinator").await.unwrap().id;
    store
        .add_membership(&admin, id, team, "reviewer")
        .await
        .unwrap();
    let owner = store
        .authenticate(&store.employee_session(&admin, id).await.unwrap())
        .await
        .unwrap();
    store
        .set_requester(&admin, manager, id, true)
        .await
        .unwrap();
    let object = Uuid::new_v4();
    let actor = route(&store, &admin, manager, id, object).await;
    let event = || TeamsIntake {
        connection: actor.connection,
        tenant: actor.realm.parse().unwrap(),
        actor: object,
        event_id: "friday-thread".into(),
        conversation: "project".into(),
        text: "Private shipping request".into(),
    };
    let (one, two) = tokio::join!(store.intake_teams(event()), store.intake_teams(event()));
    let (one, two) = (one.unwrap(), two.unwrap());
    assert_eq!(one.task_id, two.task_id);
    assert_ne!(one.duplicate, two.duplicate);
    let mut reports = Vec::new();
    for n in 1..=5 {
        let seat = store.fixture_standby(&admin, manager).await.unwrap();
        store.set_requester(&admin, seat, id, true).await.unwrap();
        reports.push(Report {
            seat_id: seat,
            question: format!("Confirm lane {n}"),
            evidence: "Dated readback".into(),
        });
    }
    let mut date = Utc::now().date_naive() + Duration::days(1);
    while date.weekday() != Weekday::Fri {
        date += Duration::days(1);
    }
    let start = date.and_hms_opt(9, 0, 0).unwrap().and_utc();
    let plan = SchedulePlan {
        revision: 1,
        project: "freight".into(),
        work_item: "dispatch".into(),
        duty: "match".into(),
        zone: "UTC".into(),
        outcome: "Confirm all five lanes".into(),
        cadence: Cadence::Daily,
        count: 4,
        start_at: start,
        check_at: start + Duration::hours(1),
        due_at: start + Duration::hours(2),
        reports,
    };
    Friday {
        store,
        admin,
        owner,
        actor,
        manager,
        seed: one.task_id,
        plan,
    }
}

// Advance the fixture calendars together without sleeping or fabricating proof.
async fn start_friday(pool: &sqlx::PgPool) {
    sqlx::query(
        "WITH clock AS (SELECT min(start_at)-statement_timestamp()+interval '1 minute' AS shift
        FROM team_round_occurrences)
        UPDATE team_round_occurrences SET start_at=start_at-clock.shift,
        check_at=check_at-clock.shift,due_at=due_at-clock.shift FROM clock",
    )
    .execute(pool)
    .await
    .unwrap();
}

async fn reserve_same_work(f: &Friday) -> Uuid {
    let mut weekly = f.plan.clone();
    weekly.cadence = Cadence::Weekly;
    weekly.reports.reverse();
    let submit = |plan, key| f.store.create_round_schedule(&f.owner, f.seed, plan, key);
    let (daily, retry) = tokio::join!(
        submit(f.plan.clone(), "daily"),
        submit(weekly.clone(), "weekly")
    );
    // Overlapping calendars are atomic. The losing series must not retain
    // even the later dates that weren't also in the winning series.
    let (saved, mut source, key) = match (daily, retry) {
        (Ok((s, true)), Err(Error::Conflict(_))) => (s, f.plan.clone(), "daily"),
        (Err(Error::Conflict(_)), Ok((s, true))) => (s, weekly, "weekly"),
        _ => panic!("expected one complete schedule and one overlap conflict"),
    };
    source.reports.reverse();
    assert_eq!(submit(source, key).await.unwrap(), (saved.clone(), false));
    assert_eq!(
        f.store.round_schedules(&f.owner, None).await.unwrap()["items"],
        json!([saved])
    );
    f.store
        .close_manually(&f.owner, f.seed, 1, "Approved the schedule")
        .await
        .unwrap();
    serde_json::from_value(saved["id"].clone()).unwrap()
}

async fn verify(store: &Store, owner: &Human, task: Uuid) {
    let review = store.detail(owner, task).await.unwrap().review.unwrap();
    store
        .approve(owner, review.id, &review.digest)
        .await
        .unwrap();
    assert!(
        matches!(store.fixture_step().await.unwrap(), Step::Verified {task_id,..} if task_id==task)
    );
}

async fn helpers(f: &Friday) -> BTreeSet<Uuid> {
    let mut tasks = BTreeSet::new();
    for (n, report) in f.plan.reports.iter().enumerate() {
        // Same role, display name and question as the intended seat. Even a
        // real receipt from an unassigned helper must not count toward proof.
        let helper = f.store.fixture_standby(&f.admin, f.manager).await.unwrap();
        let item = f
            .store
            .submit(
                &f.admin,
                helper,
                &report.question,
                json!({
                    "resource":format!("demo/billing/helper-{n}"),"field":"status",
                    "value":"verified","expected_revision":0
                }),
                &format!("helper-{n}"),
            )
            .await
            .unwrap();
        tasks.insert(item.id);
    }
    tasks
}

async fn outage(pool: &sqlx::PgPool) {
    // Set the cutoff at the last verified result. Leave every actual
    // receipt, completion time and queued approval untouched.
    sqlx::query(
        "UPDATE commitments SET due_at=(SELECT max(completed_at) FROM team_round_assignments)",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE team_rounds SET check_at=(SELECT due_at-interval '1 minute' FROM commitments)",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE team_round_occurrences SET start_at=start_at-interval '30 days',
        check_at=check_at-interval '30 days',due_at=due_at-interval '30 days'
        WHERE period IN (SELECT period FROM team_round_occurrences WHERE state='planned' ORDER BY period LIMIT 2)")
        .execute(pool).await.unwrap();
}

async fn approve_late_once(f: &Friday, store: &Store, task: Uuid) {
    store
        .configure_cards(
            &f.admin,
            f.actor.connection,
            Some(CardSettings {
                desk_url: "https://desk.example.org".into(),
                approvals: true,
            }),
        )
        .await
        .unwrap();
    let detail = store.detail(&f.owner, task).await.unwrap();
    store
        .issue_card(
            &f.owner,
            task,
            CardIssue {
                connection: f.actor.connection,
                external_actor: f.actor.external_actor.clone(),
                employee_id: f.owner.id(),
                revision: detail.task.revision,
                instruction: None,
                proposal_id: Some(detail.review.unwrap().id),
            },
        )
        .await
        .unwrap();
    let card = store.card_inbox(&f.actor).await.unwrap().unwrap();
    assert_eq!(card.task_id, task);
    let event = || CardEvent {
        actor: ChatActor {
            connection: f.actor.connection,
            provider: "teams",
            realm: f.actor.realm.clone(),
            external_actor: f.actor.external_actor.clone(),
        },
        event_id: "friday-approval".into(),
        action_ref: card.action_ref,
        action: CardAction::Approve,
        evidence: None,
    };
    let (one, two) = tokio::join!(store.act_on_card(event()), f.store.act_on_card(event()));
    assert_ne!(one.unwrap(), two.unwrap());
    assert!(store.card_inbox(&f.actor).await.unwrap().is_none());
    assert_eq!(
        store
            .chat_round_counts(&f.actor, "project")
            .await
            .unwrap()
            .verified,
        4
    );
    assert!(
        matches!(store.fixture_step().await.unwrap(), Step::Verified {task_id,..} if task_id==task)
    );
    assert!(!store.act_on_card(event()).await.unwrap());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn one_friday_job_survives_overlapping_calendars_helpers_and_late_card_retries(
    pool: sqlx::PgPool,
) {
    let f = friday(&pool).await;
    let schedule = reserve_same_work(&f).await;
    start_friday(&pool).await;
    let round_id = f.store.advance_round_schedule(true).await.unwrap().unwrap();
    let round = f.store.team_round(&f.owner, round_id).await.unwrap();
    assert_eq!(round["expected"], 5);
    assert_eq!(round["owner_id"], json!(f.owner.id()));
    assert_eq!(round["seat_id"], json!(f.manager));
    let seats: BTreeSet<_> = round["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| serde_json::from_value::<Uuid>(row["seat_id"].clone()).unwrap())
        .collect();
    assert_eq!(
        seats,
        f.plan.reports.iter().map(|report| report.seat_id).collect()
    );
    let named = |index: usize| -> Uuid {
        let item = round["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["seat_id"] == json!(f.plan.reports[index].seat_id))
            .unwrap();
        serde_json::from_value(item["task_id"].clone()).unwrap()
    };
    let no_change = named(3);
    let last = named(4);
    // Set up one previously observed value. Proving no change still requires
    // the worker's own fresh read-back at the next provider revision.
    sqlx::query("INSERT INTO fixture_records(connection,resource,field,value,revision)
        SELECT (g.grant_spec->>'connection')::uuid,t.input->>'resource',t.input->>'field',t.input->>'value',1
        FROM tasks t JOIN grants g ON g.seat_id=t.seat_id WHERE t.id=$1")
        .bind(no_change).execute(&pool).await.unwrap();
    sqlx::query("UPDATE tasks SET input=jsonb_set(input,'{expected_revision}','1') WHERE id=$1")
        .bind(no_change)
        .execute(&pool)
        .await
        .unwrap();
    let helpers = helpers(&f).await;
    let mut pending = BTreeSet::new();
    for _ in 0..11 {
        let Step::AwaitingApproval { task_id } = f.store.fixture_step().await.unwrap() else {
            panic!("expected review")
        };
        assert!(pending.insert(task_id));
    }
    assert_eq!(f.store.fixture_step().await.unwrap(), Step::Idle);
    for id in helpers {
        assert!(pending.remove(&id));
        verify(&f.store, &f.admin, id).await;
    }
    assert_eq!(
        f.store.team_round(&f.owner, round_id).await.unwrap()["verified"],
        0
    );
    assert!(pending.remove(&last));
    for id in pending {
        verify(&f.store, &f.owner, id).await;
    }
    let prior = f.store.team_round(&f.owner, round_id).await.unwrap();
    assert_eq!(prior["verified"], 4);
    assert_eq!(prior["missed"], false);
    let stamp: i64 = sqlx::query_scalar(
        "SELECT (r.evidence->>'revision')::bigint FROM receipts r
        JOIN attempts a ON a.id=r.attempt_id JOIN proposals p ON p.id=a.proposal_id
        WHERE p.task_id=$1 AND r.verified",
    )
    .bind(no_change)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stamp, 2);
    outage(&pool).await;
    let resumed = Store::from_pool(pool.clone()).await.unwrap();
    let before = resumed.team_round(&f.owner, round_id).await.unwrap();
    let attention: Vec<_> = before["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["attention"] == true)
        .collect();
    assert_eq!(attention.len(), 1);
    assert_eq!(attention[0]["task_id"], json!(last));
    assert_eq!(attention[0]["execution"], "review");
    assert_eq!(attention[0]["missed"], true);
    let check =
        serde_json::from_value::<chrono::DateTime<Utc>>(before["check_at"].clone()).unwrap();
    let cutoff = serde_json::from_value::<chrono::DateTime<Utc>>(before["due_at"].clone()).unwrap();
    assert!(check < cutoff && cutoff <= Utc::now());
    let blocked = RoundCounts {
        attention: 1,
        open: 1,
        overdue: 1,
        verified: 4,
        late: 0,
    };
    for _ in 0..2 {
        assert_eq!(
            resumed
                .chat_round_counts(&f.actor, "project")
                .await
                .unwrap(),
            blocked
        );
        assert_eq!(resumed.fixture_step().await.unwrap(), Step::Idle);
    }
    let held = resumed.round_schedule(&f.owner, schedule).await.unwrap();
    assert_eq!(held["schedule"]["state"], "held");
    assert_eq!(held["schedule"]["reason"], "prior_incomplete");
    assert_eq!(held["schedule"]["issued"], 1);
    assert_eq!(held["schedule"]["missed"], 2);
    approve_late_once(&f, &resumed, last).await;
    let finished = resumed.team_round(&f.owner, round_id).await.unwrap();
    assert_eq!(finished["expected"], 5);
    assert_eq!(finished["verified"], 5);
    assert_eq!(finished["missed"], true);
    assert_eq!(finished["attention"], false);
    let late: Vec<_> = finished["assignments"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["missed"] == true)
        .map(|r| &r["task_id"])
        .collect();
    assert_eq!(late, [&json!(last)]);
    assert_eq!(
        resumed
            .chat_round_counts(&f.actor, "project")
            .await
            .unwrap(),
        RoundCounts {
            attention: 0,
            open: 0,
            overdue: 0,
            verified: 5,
            late: 1
        }
    );
    assert_eq!(resumed.fixture_step().await.unwrap(), Step::Idle);
    // A late receipt resolves the check but cannot authorize another series.
    let active = resumed
        .change_round_schedule(
            &f.owner,
            schedule,
            held["schedule"]["revision"].as_i64().unwrap(),
            Command::Resume,
        )
        .await
        .unwrap();
    assert_eq!(active["state"], "active");
    assert_eq!(active["missed"], 2);
    assert_eq!(resumed.fixture_step().await.unwrap(), Step::Idle);
    let counts: (i64, i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM team_rounds),(SELECT count(*) FROM commitments),
        (SELECT count(*) FROM team_round_assignments),(SELECT count(*) FROM chat_cards),
        (SELECT count(*) FROM chat_card_callbacks),(SELECT count(*) FROM teams_deliveries),
        (SELECT count(*) FROM slack_deliveries),(SELECT count(*) FROM receipts WHERE verified)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (1, 1, 5, 1, 1, 0, 0, 11));
    verify_late_promise(&f, &resumed, schedule, round_id, last, cutoff).await;
}

async fn verify_late_promise(
    f: &Friday,
    store: &Store,
    schedule: Uuid,
    round: Uuid,
    last: Uuid,
    cutoff: chrono::DateTime<Utc>,
) {
    let db = store.postgres();
    let worker =
        sqlx::query_scalar("SELECT principal_id FROM team_round_assignments WHERE task_id=$1")
            .bind(last)
            .fetch_one(db)
            .await
            .unwrap();
    let source = pin_round_source(store, &f.admin, &f.owner, last, worker).await;
    let promise = store.commitments(&f.owner).await.unwrap().remove(0);
    assert_eq!(promise.due_at, cutoff);
    assert_eq!(
        store.team_round(&f.owner, round).await.unwrap()["verified"],
        5
    );
    expire_during_resume(store, &f.owner, schedule, source).await;
    assert!(matches!(
        store.team_round(&f.owner, round).await,
        Err(Error::NotFound)
    ));
    assert_eq!(
        store.team_round(&f.admin, round).await.unwrap()["verified"],
        5
    );
    assert!(
        store
            .fulfill_commitment(&f.owner, promise.id, promise.revision)
            .await
            .is_err(),
        "a saved commitment ID must not close an unreadable round"
    );
    let open = store.commitments(&f.owner).await.unwrap().remove(0);
    assert_eq!(open.id, promise.id);
    assert_eq!(open.state, "planned");
    assert_eq!(open.revision, promise.revision);
    // The collection's owner retains independent access to the full roster.
    let finish = || store.fulfill_commitment(&f.admin, promise.id, promise.revision);
    let (one, two) = tokio::join!(finish(), finish());
    assert_ne!(one.is_ok(), two.is_ok());
    let settled = store.commitments(&f.owner).await.unwrap().remove(0);
    assert_eq!(settled.state, "fulfilled");
    assert_eq!(settled.revision, promise.revision + 1);
    assert_eq!(settled.due_at, cutoff);
    let observed = store.team_round(&f.admin, round).await.unwrap();
    assert_eq!(observed["missed"], true);
    assert_eq!(observed["attention"], false);
    let hidden = store.chat_round_counts(&f.actor, "project").await.unwrap();
    assert_eq!((hidden.open, hidden.verified, hidden.late), (0, 0, 0));
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM history WHERE event='commitment.fulfilled' AND detail->>'id'=$1",
    )
    .bind(promise.id.to_string())
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(events, 1);
}

async fn expire_during_resume(store: &Store, owner: &Human, schedule: Uuid, source: Uuid) {
    let db = store.postgres();
    let current = store.round_schedule(owner, schedule).await.unwrap();
    let paused = store
        .change_round_schedule(
            owner,
            schedule,
            current["schedule"]["revision"].as_i64().unwrap(),
            Command::Pause,
        )
        .await
        .unwrap();
    let revision = paused["revision"].as_i64().unwrap();
    let mut gate = db.begin().await.unwrap();
    let pid: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM team_round_schedules WHERE id=$1 FOR UPDATE",
    )
    .bind(schedule)
    .fetch_one(&mut *gate)
    .await
    .unwrap();
    let expire = async {
        // Observe the actual waiter; do not race the scheduler using a sleep.
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                 AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(db)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // Expire only this reader. Changing the source generation would also
        // stale the worker's proof and mask this case.
        sqlx::query(
            "UPDATE knowledge_members SET expires_at=clock_timestamp()-interval '1 second'
             WHERE principal_id=$1 AND collection_id=$2",
        )
        .bind(owner.id())
        .bind(source)
        .execute(&mut *gate)
        .await
        .unwrap();
        gate.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(
        store.change_round_schedule(owner, schedule, revision, Command::Resume),
        expire
    );
    assert!(
        matches!(result, Err(Error::Conflict(_))),
        "cannot resume from an unreadable prior result"
    );
    let observed = store.round_schedule(owner, schedule).await.unwrap();
    assert_eq!(observed["schedule"]["state"], "paused");
    assert_eq!(observed["schedule"]["revision"], revision);
    assert_eq!(observed["schedule"]["issued"], 1);
    assert_eq!(observed["schedule"]["missed"], 2);
}

fn grant(principal_id: Uuid) -> Option<crate::CollectionGrant> {
    Some(crate::CollectionGrant {
        principal_id,
        can_publish: false,
        can_delegate: false,
        expires_at: None,
    })
}

async fn pin_round_source(
    store: &Store,
    admin: &Human,
    owner: &Human,
    child: Uuid,
    worker: Uuid,
) -> Uuid {
    let db = store.postgres();
    let source = store
        .create_collection(admin, Uuid::new_v4(), "Private dispatch reports")
        .await
        .unwrap();
    store
        .publish_knowledge(
            admin,
            source,
            0,
            serde_json::from_value(json!({
                "external_id":"dispatch-1","title":"Confirmed shipment","source_revision":"v1",
                "authority":"record","records":[{"locator":"Scope","text":"A held consignment."}]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    store
        .set_collection_grant(admin, source, 1, worker, grant(worker))
        .await
        .unwrap();
    store
        .set_collection_grant(admin, source, 2, owner.id(), grant(owner.id()))
        .await
        .unwrap();
    // Replay doesn't run a model. Attach exactly the worker's current source
    // revision, then exercise actual reader withdrawal and restoration.
    let pinned = sqlx::query(
        "INSERT INTO task_knowledge_dependencies
        (task_id,citation_id,principal_id,collection_id,revision,digest,binding,generation)
        SELECT $1,citation_id,principal_id,collection_id,revision,digest,binding,generation
        FROM readable_passages WHERE collection_id=$2 AND principal_id=$3",
    )
    .bind(child)
    .bind(source)
    .bind(worker)
    .execute(db)
    .await
    .unwrap();
    assert_eq!(pinned.rows_affected(), 1);
    source
}

// The two calendars share a manager and a chat route, but each has its
// own supporting records. A private assignment cannot become visible
// through an aggregate or be dropped from a five-person denominator.
async fn verify_source_boundary(
    store: &Store,
    admin: &Human,
    owner: &Human,
    actor: &ChatActor,
    restricted: Uuid,
    independent: Uuid,
) {
    let db = store.postgres();
    let (child,worker): (Uuid,Uuid) = sqlx::query_as(
        "SELECT task_id,principal_id FROM team_round_assignments WHERE round_id=$1 ORDER BY seat_id LIMIT 1",
    ).bind(restricted).fetch_one(db).await.unwrap();
    let source = pin_round_source(store, admin, owner, child, worker).await;
    sqlx::query("UPDATE team_rounds SET check_at=clock_timestamp()-interval '2 minutes'")
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE commitments SET due_at=clock_timestamp()-interval '1 minute'")
        .execute(db)
        .await
        .unwrap();
    let inspect = async |expected: usize| {
        let (rounds, detail, inbox, chat) = tokio::join!(
            store.team_rounds(owner, None),
            store.team_round(owner, restricted),
            store.decisions(owner, Default::default()),
            store.chat_round_counts(actor, "project"),
        );
        let rounds = rounds.unwrap();
        let visible = rounds["items"].as_array().unwrap();
        let checks = inbox.unwrap().round_checks;
        let counts = chat.unwrap();
        assert_eq!(
            (visible.len(), detail.is_ok(), checks.len(), counts.open),
            (expected, expected == 2, expected, (expected * 5) as i64)
        );
        assert_eq!(counts.attention, counts.open);
        assert_eq!(counts.overdue, counts.open);
        assert!(checks.iter().any(|item| item.round_id == independent));
        assert!(
            visible
                .iter()
                .all(|r| r["expected"] == 5 && r["missed"] == true)
        );
        if expected == 1 {
            assert!(matches!(detail, Err(Error::NotFound)));
            assert_eq!(visible[0]["id"], json!(independent));
        }
    };
    inspect(2).await;
    store
        .set_collection_grant(admin, source, 3, owner.id(), None)
        .await
        .unwrap();
    inspect(1).await;
    assert_eq!(
        store.team_round(admin, restricted).await.unwrap()["expected"],
        5
    );
    store
        .set_collection_grant(admin, source, 4, owner.id(), grant(owner.id()))
        .await
        .unwrap();
    inspect(2).await;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM team_round_assignments")
            .fetch_one(db)
            .await
            .unwrap(),
        10
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn coincident_schedules_keep_the_chat_source_without_copying_a_reply_route(
    pool: sqlx::PgPool,
) {
    let Friday {
        store,
        admin,
        owner,
        actor,
        manager,
        seed,
        plan,
    } = friday(&pool).await;
    let mut weekly = plan.clone();
    weekly.cadence = Cadence::Weekly;
    weekly.work_item = "inventory".into();
    weekly.outcome = "Independently attest the inventory".into();
    let (daily, weekly) = tokio::join!(
        store.create_round_schedule(&owner, seed, plan, "daily"),
        store.create_round_schedule(&owner, seed, weekly, "weekly")
    );
    assert!(daily.unwrap().1 && weekly.unwrap().1);
    start_friday(&pool).await;
    let reopened = Store::from_pool(pool.clone()).await.unwrap();
    let (a, b) = tokio::join!(
        store.advance_round_schedule(true),
        reopened.advance_round_schedule(true)
    );
    let mut ids: BTreeSet<Uuid> = [a.unwrap(), b.unwrap()].into_iter().flatten().collect();
    if let Some(next) = reopened.advance_round_schedule(true).await.unwrap() {
        ids.insert(next);
    }
    assert_eq!(ids.len(), 2);
    for &id in &ids {
        let round = store.team_round(&owner, id).await.unwrap();
        assert_eq!(round["expected"], 5);
        assert_eq!(round["seat_id"], json!(manager));
    }
    let other = route(
        &store,
        &admin,
        manager,
        owner.id(),
        actor.external_actor.parse().unwrap(),
    )
    .await;
    assert_eq!(
        store
            .chat_round_counts(&actor, "project")
            .await
            .unwrap()
            .open,
        10
    );
    assert_eq!(
        store.chat_round_counts(&actor, "other").await.unwrap().open,
        0
    );
    assert_eq!(
        store
            .chat_round_counts(&other, "project")
            .await
            .unwrap()
            .open,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM task_reply_routes")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    verify_source_boundary(
        &store,
        &admin,
        &owner,
        &actor,
        *ids.first().unwrap(),
        *ids.last().unwrap(),
    )
    .await;
    sqlx::query("UPDATE task_reply_routes SET withdrawn_at=clock_timestamp() WHERE task_id=$1")
        .bind(seed)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        store
            .chat_round_counts(&actor, "project")
            .await
            .unwrap()
            .open,
        0
    );
}
