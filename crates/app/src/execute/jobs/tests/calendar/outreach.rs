use super::*;
mod preflight;
use openemployee_domain::presets::calendar::CREATE;

const SECOND: &str = "second-organizer@example.org";

pub(super) async fn slots(run: &Run, proof: &Value) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM calendar_participant_slots WHERE attempt_id=$1")
        .bind(Uuid::parse_str(proof["attempt"].as_str().unwrap()).unwrap())
        .fetch_one(run.store.postgres())
        .await
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_confirmed_cancellation_releases_the_invitation_slot(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    assert_eq!(slots(&run, &prior).await, 2);
    let mut partial = move_args(&prior);
    partial["start"] = json!("2045-01-17T09:15:00-05:00");
    partial["end"] = json!("2045-01-17T09:45:00-05:00");
    request_move(&mut run, partial).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    assert_eq!(site.calls.load(Ordering::SeqCst), 1);

    site.event.lock().unwrap().as_mut().unwrap()["attendees"][0]["responseStatus"] =
        json!("declined");
    check_replies(&mut run, &prior).await;
    let response = run.verified().await;
    assert_eq!(response["responses"][GUEST], "declined");
    run.finish().await;
    assert_eq!(slots(&run, &prior).await, 2);
    *site.read_status.lock().unwrap() = Some(StatusCode::GONE);
    expect_status_hold(&mut run, &prior, "calendar.invitation_not_visible").await;
    *site.read_status.lock().unwrap() = None;
    site.event.lock().unwrap().as_mut().unwrap()["status"] = json!("cancelled");
    expect_status_hold(
        &mut run,
        &prior,
        "calendar.cancellation_status_not_verified",
    )
    .await;
    assert_eq!(slots(&run, &prior).await, 2);
    for (provider_state, etag, recorded, held) in [
        ("cancelled", "\"g2\"", "cancelled", 0),
        ("confirmed", "\"g3\"", "scheduled", 2),
    ] {
        {
            let mut guard = site.event.lock().unwrap();
            let event = guard.as_mut().unwrap();
            event["status"] = json!(provider_state);
            event["etag"] = json!(etag);
        }
        check_status(&mut run, &prior).await;
        assert_status(&run, &prior, recorded).await;
        run.finish().await;
        assert_eq!(slots(&run, &prior).await, held);
    }
    assert_eq!(previous_state(&run, &prior).await, "communicated");
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn approved_invitation_yields_before_journaling_and_resumes_on_its_original_model(
    pool: sqlx::PgPool,
) {
    Box::pin(urgent_cycle(pool)).await;
}

async fn urgent_cycle(pool: sqlx::PgPool) {
    let (run, site) = schedule(pool.clone(), args(), StatusCode::GATEWAY_TIMEOUT, false).await;
    let store = &run.store;
    let admin = &run.admin;
    let seat = store.detail(admin, run.task).await.unwrap().task.seat_id;
    store
        .set_interrupt_priority(admin, seat, None, Some(80))
        .await
        .unwrap();
    store
        .seat_budget(
            admin,
            seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 12,
                reserve_priority: 90,
            },
        )
        .await
        .unwrap();
    run.approve().await;
    let original = store
        .detail(admin, run.task)
        .await
        .unwrap()
        .pinned_model
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let approved = store.pending_proposal(&lease).await.unwrap().unwrap();
    let urgent = assign(&run, seat, OWNER, args()).await;
    store.set_priority(admin, urgent, 1, 80).await.unwrap();
    assert_eq!(
        run.runtime
            .run(store, &lease, Some(&run.key))
            .await
            .unwrap(),
        Step::Yielded { task_id: run.task }
    );
    assert!(store.prepare_live(&lease, approved).await.is_err());
    assert_eq!(site.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM calendar_participant_slots")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert!(store.commitments(admin).await.unwrap().is_empty());

    // Simulate a new default for subsequent assignments during the interruption.
    // Both synthetic endpoints run on loopback; no replay or provider is implied.
    let mut current: Value = sqlx::query_scalar("SELECT profile FROM model_profiles WHERE id=$1")
        .bind(original)
        .fetch_one(&pool)
        .await
        .unwrap();
    current["label"] = json!("New profile");
    current["max_call_micros"] = json!(12);
    let changed = store
        .register_model(
            admin,
            RegisterModel {
                profile: serde_json::from_value(current).unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE seats SET primary_model=$1 WHERE id=$2")
        .bind(changed)
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    let priority = store.claim_live().await.unwrap().unwrap();
    assert_eq!(priority.task_id(), urgent);
    store.company_budget(admin, 12).await.unwrap();
    assert!(matches!(
        store.plan_live(&priority).await,
        Err(openemployee_store::Error::Conflict(
            "reserved model spend would exceed a daily ceiling"
        ))
    ));
    store.set_priority(admin, urgent, 1, 90).await.unwrap();
    store.company_budget(admin, 11).await.unwrap();
    assert!(matches!(
        store.plan_live(&priority).await,
        Err(openemployee_store::Error::Conflict(
            "reserved model spend would exceed a daily ceiling"
        ))
    ));
    assert_eq!(
        store.company_spend(admin).await.unwrap().task_reservations,
        0
    );
    store.company_budget(admin, 12).await.unwrap();
    assert_eq!(
        run.runtime
            .run(store, &priority, Some(&run.key))
            .await
            .unwrap(),
        Step::AwaitingApproval { task_id: urgent }
    );
    assert_eq!(
        store.detail(admin, urgent).await.unwrap().pinned_model,
        Some(changed)
    );
    assert_eq!(
        store.company_spend(admin).await.unwrap().task_reservations,
        12
    );

    *site.mismatch.lock().unwrap() = Some(("/attendees/0/email", json!("other@example.org")));
    // The urgent task now receives its own approval while the original
    // invitation is checking availability. Its deadline cannot steal a lease
    // or the slot covered by a potentially completed write.
    site.pause_availability.store(true, Ordering::SeqCst);
    let interrupt = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), site.checking.notified())
            .await
            .unwrap();
        let review = store.detail(admin, urgent).await.unwrap().review.unwrap();
        store
            .approve(admin, review.id, &review.digest)
            .await
            .unwrap();
        assert!(store.claim_live().await.unwrap().is_none());
        let durable: bool = sqlx::query_scalar(
            "SELECT a.outcome='dispatching' AND c.state='planned'
                    AND (SELECT count(*) FROM calendar_participant_slots WHERE attempt_id=a.id)=2
             FROM attempts a JOIN commitments c ON c.id=a.id WHERE a.proposal_id=$1",
        )
        .bind(approved)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(durable);
        assert_eq!(site.posts.load(Ordering::SeqCst), 0);
        site.answered.notify_one();
    };
    let (result, ()) = tokio::join!(run.step(), interrupt);
    let Step::Reconciliation {
        task_id,
        attempt_id,
    } = result
    else {
        panic!("the lost reply needs readback")
    };
    assert_eq!(task_id, run.task);
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let before = site.calls.load(Ordering::SeqCst);
    assert_eq!(
        run.runtime.step(&restarted, Some(&run.key)).await.unwrap(),
        Step::Held { task_id: urgent }
    );
    assert_eq!(site.calls.load(Ordering::SeqCst), before);
    assert_eq!(
        restarted
            .company_spend(admin)
            .await
            .unwrap()
            .task_reservations,
        12
    );
    assert_eq!(
        restarted.detail(admin, run.task).await.unwrap().task.state,
        "needs_reconciliation"
    );
    assert_eq!(run.step().await, Step::Idle);
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    let state: (Uuid, Uuid, Uuid, Uuid, bool) = sqlx::query_as(
        "SELECT a.model_id,a.proposal_id,c.seat_id,c.created_by,
            c.due_at=$2::timestamptz AND c.created_at<c.due_at AND c.state='planned'
         FROM commitments c JOIN attempts a ON a.id=c.id WHERE c.id=$1",
    )
    .bind(attempt_id)
    .bind(
        chrono::DateTime::parse_from_rfc3339(START)
            .unwrap()
            .to_utc(),
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let worker: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, (original, approved, seat, worker, true));
    assert!(
        !run.runtime
            .reconcile(&restarted, admin, attempt_id, Some(&run.key))
            .await
            .unwrap()
    );
    assert_eq!(commitment(&run).await, "planned");
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    *site.mismatch.lock().unwrap() = None;
    assert!(
        run.runtime
            .reconcile(store, admin, attempt_id, Some(&run.key))
            .await
            .unwrap()
    );
    assert_eq!(run.receipt(attempt_id).await["organizer"], OWNER);
    assert_eq!(commitment(&run).await, "communicated");
    // The urgent reservation is still charged. Restore ordinary headroom
    // for the outcome review without raising the company hard cap.
    store
        .seat_budget(
            admin,
            seat,
            SeatBudget {
                daily_ceiling: 12,
                priority_reserve: 0,
                reserve_priority: 90,
            },
        )
        .await
        .unwrap();
    run.finish().await;
    assert_eq!(
        store.detail(admin, run.task).await.unwrap().pinned_model,
        Some(original)
    );
    assert_eq!(
        store.detail(admin, urgent).await.unwrap().task.state,
        "waiting"
    );
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    let attempts: Vec<(Uuid, i64)> =
        sqlx::query_as("SELECT profile_id,ceiling_micros FROM model_reservations WHERE task_id=$1")
            .bind(run.task)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(attempts, vec![(original, 0), (original, 0)]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn racing_calendar_permits_reserve_one_whole_audience(pool: sqlx::PgPool) {
    use openemployee_store::{Preparation, ProviderResult};
    let (mut run, site) = schedule(pool.clone(), args(), StatusCode::OK, false).await;
    let other = competing_seat(&run, SECOND, GUEST).await;
    run.approve().await;
    let first = run.store.claim_live().await.unwrap().unwrap();
    let first_id = run.store.pending_proposal(&first).await.unwrap().unwrap();
    let mut overlap = args();
    overlap["start"] = json!("2045-01-17T14:29:00Z");
    overlap["end"] = json!("2045-01-17T14:45:00Z");
    overlap["time_zone"] = json!("UTC");
    run.task = assign(&run, other, SECOND, overlap).await;
    run.approve().await;
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let second = restarted.claim_live().await.unwrap().unwrap();
    let second_id = restarted.pending_proposal(&second).await.unwrap().unwrap();
    let (a, b) = tokio::join!(
        run.store.prepare_live(&first, first_id),
        restarted.prepare_live(&second, second_id)
    );
    let (lease, permit) = match (a.unwrap(), b.unwrap()) {
        (Preparation::Dispatch(permit), Preparation::CalendarConflict) => (first, permit),
        (Preparation::CalendarConflict, Preparation::Dispatch(permit)) => (second, permit),
        _ => panic!("one overlapping reservation must win"),
    };
    let state: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER(WHERE attempt_id=$1),
         (SELECT count(*) FROM attempts),(SELECT count(*) FROM commitments WHERE state='planned')
         FROM calendar_participant_slots",
    )
    .bind(permit.id())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, (2, 2, 1, 1));
    assert_eq!(site.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        run.store
            .finish_live(
                &lease,
                *permit,
                ProviderResult::CalendarHeld(
                    openemployee_domain::presets::calendar::Hold::Availability
                )
            )
            .await
            .unwrap(),
        Step::Held {
            task_id: lease.task_id()
        }
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM calendar_participant_slots")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

async fn competing_seat(run: &Run, owner: &str, guest: &str) -> Uuid {
    let (team_id, digest, primary, endpoint): (Uuid, String, Uuid, String) = sqlx::query_as(
        "SELECT s.team_id,s.role_digest,s.primary_model,c.endpoint FROM tasks t
         JOIN seats s ON s.id=t.seat_id JOIN connections c ON c.id=$2 WHERE t.id=$1",
    )
    .bind(run.task)
    .bind(run.connection)
    .fetch_one(run.store.postgres())
    .await
    .unwrap();
    let connection = run
        .store
        .register_connection(
            &run.admin,
            NewConnection {
                team_id: Some(team_id),
                label: "Second calendar".into(),
                provider: Preset::GoogleCalendar.provider().into(),
                endpoint,
                credential: Some(TOKEN.into()),
                operations: Preset::GoogleCalendar.operations(),
            },
            Some(&run.key),
        )
        .await
        .unwrap()
        .id;
    let binding = run
        .store
        .allow_binding(
            &run.admin,
            team_id,
            Grant {
                connection,
                capability: CREATE.into(),
                resource: owner.into(),
                include_children: false,
                require_review: true,
                expires_at: None,
                arguments: [("attendees".into(), vec![json!([guest])])].into(),
            },
        )
        .await
        .unwrap();
    let seat = run
        .store
        .deploy(
            &run.admin,
            Deploy {
                team_id,
                digest,
                primary,
                role: "operations".into(),
                name: "Second coordinator".into(),
                mode: Mode::Supervised,
                fallback: None,
                bindings: [binding].into(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    run.store
        .seat_budget(
            &run.admin,
            seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    seat
}

async fn assign(run: &Run, seat: Uuid, owner: &str, arguments: Value) -> Uuid {
    let request = json!({"report":"Verified job evidence","steps":[{"capability":CREATE,"resource":owner,"arguments":arguments}]});
    run.store
        .submit(
            &run.admin,
            seat,
            "Check a competing meeting",
            request,
            &Uuid::new_v4().to_string(),
        )
        .await
        .unwrap()
        .id
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn uncertain_dispatch_retains_the_guest_slot_across_connections(pool: sqlx::PgPool) {
    Box::pin(uncertain_cycle(pool)).await;
}

async fn uncertain_cycle(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool.clone(), args(), StatusCode::GATEWAY_TIMEOUT, false).await;
    let first = run.task;
    let second = competing_seat(&run, SECOND, GUEST).await;
    run.approve().await;
    *site.mismatch.lock().unwrap() = Some(("/attendees/0/email", json!("other@example.org")));
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("expected uncertain send")
    };
    assert_eq!(commitment(&run).await, "planned");
    let before = site.calls.load(Ordering::SeqCst);
    run.store = Store::from_pool(pool.clone()).await.unwrap();
    run.task = assign(&run, second, SECOND, args()).await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(
        site.calls.load(Ordering::SeqCst),
        before,
        "local conflict must stop before any remote calendar call"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM attempts")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM commitments")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    run.task = first;
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    assert!(!reconcile().await.unwrap());
    *site.mismatch.lock().unwrap() = None;
    assert!(reconcile().await.unwrap());
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    let proof = run.receipt(attempt_id).await;
    assert_eq!(proof["attempt"], json!(attempt_id));
    assert_eq!(proof["attendees"], json!([GUEST]));
    assert_eq!(commitment(&run).await, "communicated");
}
