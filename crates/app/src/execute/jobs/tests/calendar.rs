use super::*;
mod graph;
mod outreach;
use axum::{
    extract::{OriginalUri, Path},
    http::StatusCode,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const OWNER: &str = "organizer@example.org";
pub(super) const GUEST: &str = "newhire@example.org";
const TRAINER: &str = "trainer@example.org";

pub(super) fn roster(arguments: &Value) -> &'static [&'static str] {
    if arguments["attendees"] == json!([GUEST, TRAINER]) {
        &[GUEST, TRAINER]
    } else {
        &[GUEST]
    }
}
const OPERATIONS: &str = include_str!("../../../../../../fixtures/roles/operations.json");
const START: &str = "2045-01-17T09:00:00-05:00";
const END: &str = "2045-01-17T09:30:00-05:00";
const ZONE: &str = "America/New_York";
const NEW_START: &str = "2045-01-18T09:00:00-05:00";
const NEW_END: &str = "2045-01-18T09:30:00-05:00";
fn args() -> Value {
    json!({"title":"Onboarding","start":START,"end":END,"time_zone":ZONE,"attendees":[GUEST]})
}

#[derive(Default)]
struct Site {
    pause_availability: AtomicBool,
    checking: tokio::sync::Notify,
    answered: tokio::sync::Notify,
    posts: AtomicUsize,
    calls: AtomicUsize,
    event: Mutex<Option<Value>>,
    mismatch: Mutex<Option<(&'static str, Value)>>,
    revoke: Mutex<Option<(Store, Human, Uuid)>>,
    patches: AtomicUsize,
    stale_at_patch: AtomicBool,
    lost_update: AtomicBool,
    busy_when_moving: AtomicBool,
    reads: AtomicUsize,
    availability_checks: AtomicUsize,
    changed_owner: AtomicBool,
    revoke_read: Mutex<Option<(Store, Human, Uuid)>>,
    read_status: Mutex<Option<StatusCode>>,
}
async fn schedule(
    pool: sqlx::PgPool,
    arguments: Value,
    status: StatusCode,
    busy: bool,
) -> (Run, Arc<Site>) {
    let site = Arc::new(Site::default());
    let s = site.clone();
    let availability = site.clone();
    let read = site.clone();
    let write = site.clone();
    let update = site.clone();
    let table = pool.clone();
    let guests = roster(&arguments);
    let app=Router::new()
        .route("/calendar/v3/calendars/primary",get(move |headers:HeaderMap|async move{
            authenticated_call(&headers);
            s.calls.fetch_add(1,Ordering::SeqCst);
            Json(json!({"kind":"calendar#calendar","id":if s.changed_owner.load(Ordering::SeqCst){GUEST}else{OWNER}}))
        }))
        .route("/calendar/v3/freeBusy",post(move |headers:HeaderMap,Json(q):Json<Value>|async move{
            authenticated_call(&headers);
            let moving = q["timeMin"] == NEW_START;
            let (start,end)=if moving {(NEW_START,NEW_END)} else {(START,END)};
            availability.availability_checks.fetch_add(1,Ordering::SeqCst);
            let people = std::iter::once(OWNER).chain(guests.iter().copied());
            assert_eq!(q,json!({"timeMin":start,"timeMax":end,"timeZone":ZONE,
                "items":people.clone().map(|id|json!({"id":id})).collect::<Vec<_>>() }));
            let revoke=availability.revoke.lock().unwrap().take();
            if let Some((store,human,id))=revoke {
                store.revoke(&human,openemployee_store::Revocable::Connection,id).await.unwrap();
            }
            let unavailable = busy || (moving && availability.busy_when_moving.load(Ordering::SeqCst));
            if availability.pause_availability.swap(false, Ordering::SeqCst) {
                availability.checking.notify_one();
                availability.answered.notified().await;
            }
            let mut calendars=json!({});
            for person in people {
                calendars[person]=json!({"busy":if unavailable && person==GUEST {json!([{"start":start,"end":end}])} else {json!([])}});
            }
            Json(json!({"kind":"calendar#freeBusy","timeMin":start,"timeMax":end,"calendars":calendars}))
        }))

        .route("/calendar/v3/calendars/{calendar}/events",post(move |headers:HeaderMap,OriginalUri(uri):OriginalUri,Path(organizer):Path<String>,Json(mut event):Json<Value>|{
            let site=write.clone();
            let table=table.clone();
            async move {
                authenticated_call(&headers);
                assert_eq!(organizer,OWNER);
                assert_eq!(uri.query(),Some("sendUpdates=all"));
                assert_eq!(event["summary"],"Onboarding");
                assert_eq!(event["attendees"],json!(guests.iter().map(|email|json!({"email": email})).collect::<Vec<_>>()));
                assert_eq!(event["start"],json!({"dateTime":START,"timeZone":ZONE}));
                assert_eq!(event["end"],json!({"dateTime":END,"timeZone":ZONE}));
                assert_eq!(event["guestsCanInviteOthers"],false);
                let attempt=Uuid::parse_str(event["extendedProperties"]["private"]["openemployeeAttempt"].as_str().unwrap()).unwrap();
                let commitment:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM commitments c
                    JOIN commitment_tasks ct ON ct.commitment_id=c.id JOIN attempts a ON a.id=c.id
                    JOIN proposals p ON p.id=a.proposal_id AND p.task_id=ct.task_id WHERE c.state='planned' AND c.id=$1 AND c.seat_id=a.seat_id)")
                    .bind(attempt).fetch_one(&table).await.unwrap();
                assert!(commitment,"the promise must be durable before contacting guests");
                site.posts.fetch_add(1,Ordering::SeqCst);
                event["kind"]=json!("calendar#event");
                event["organizer"]=json!({"email":OWNER,"self":true});
                event["creator"]=event["organizer"].clone();
                event["status"]=json!("confirmed");
                event["endTimeUnspecified"]=json!(false);
                event["etag"]=json!("\"g1\"");
                event["privateCopy"]=json!("private provider field");
                *site.event.lock().unwrap()=Some(event);
                (status,Json(json!({"not_receipt":true})))
            }
        }))
        .route("/calendar/v3/calendars/{calendar}/events/{id}",get(move |headers:HeaderMap,OriginalUri(uri):OriginalUri,Path((who,id)):Path<(String,String)>|{
            let site=read.clone();
            async move{
                authenticated_call(&headers);
                assert_eq!(who,OWNER);
                site.reads.fetch_add(1,Ordering::SeqCst);
                assert_eq!(headers["cache-control"],"no-cache");
                assert_eq!(uri.query(),Some("timeZone=America%2FNew_York"));
                let mut event=site.event.lock().unwrap().clone().unwrap();
                assert_eq!(event["id"],id);
                if let Some((path,value))=site.mismatch.lock().unwrap().clone(){
                    *event.pointer_mut(path).unwrap()=value;
                }
                let revoke=site.revoke_read.lock().unwrap().take();
                if let Some((store,human,id))=revoke {
                    store.revoke(&human,openemployee_store::Revocable::Binding,id).await.unwrap();
                }
                let status=site.read_status.lock().unwrap().unwrap_or(StatusCode::OK);
                (status, Json(event))
            }
        }).patch(move |headers:HeaderMap,OriginalUri(uri):OriginalUri,Path((who,id)):Path<(String,String)>,Json(body):Json<Value>| {
            let site=update.clone();
            async move {
                authenticated_call(&headers);
                assert_eq!(who, OWNER);
                assert_eq!(uri.query(),Some("sendUpdates=all"));
                let mut saved=site.event.lock().unwrap();
                let event=saved.as_mut().unwrap();
                assert_eq!(event["id"],id);
                let marker=&body["extendedProperties"]["private"]["openemployeeAttempt"];
                assert!(Uuid::parse_str(marker.as_str().unwrap()).is_ok());
                assert_ne!(marker,&event["extendedProperties"]["private"]["openemployeeAttempt"]);
                assert_eq!(body,json!({"start":{"dateTime":NEW_START,"timeZone":ZONE},
                    "end":{"dateTime":NEW_END,"timeZone":ZONE},
                    "extendedProperties":{"private":{"openemployeeAttempt":marker}}}));
                assert_eq!(headers["if-match"], "\"g1\"");
                site.patches.fetch_add(1,Ordering::SeqCst);
                if site.stale_at_patch.load(Ordering::SeqCst) {
                    event["etag"]=json!("\"changed\"");
                    return StatusCode::PRECONDITION_FAILED;
                }
                for name in ["start","end","extendedProperties"] {
                    event[name]=body[name].clone();
                }
                event["etag"]=json!("\"g2\"");
                if site.lost_update.load(Ordering::SeqCst) {
                    *site.mismatch.lock().unwrap()=Some(("/etag",json!("\"g1\"")));
                    return StatusCode::GATEWAY_TIMEOUT;
                }
                StatusCode::OK
            }
        }));
    let run = Run::start(
        pool,
        app,
        Preset::GoogleCalendar,
        "/calendar/v3",
        OPERATIONS,
        OWNER,
        json!([{"capability":"calendar.event.create","resource":OWNER,"arguments":arguments}]),
    )
    .await;
    (run, site)
}

async fn commitment(run: &Run) -> String {
    sqlx::query_scalar("SELECT state FROM commitments c JOIN commitment_tasks t ON t.commitment_id=c.id WHERE t.task_id=$1")
        .bind(run.task).fetch_one(run.store.postgres()).await.unwrap()
}

async fn original(run: &Run) -> Value {
    run.approve().await;
    let proof = run.verified().await;
    run.finish().await;
    proof
}

fn move_args(proof: &Value) -> Value {
    let mut next = args();
    next["previous"] = proof.clone();
    next["start"] = json!(NEW_START);
    next["end"] = json!(NEW_END);
    if proof.get("transaction_id").is_some() {
        next["conditional_updates_verified"] = json!(true);
    }
    next
}

async fn request_move(run: &mut Run, arguments: Value) {
    let seat = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    request_move_as(run, seat, arguments).await;
}

async fn request_move_as(run: &mut Run, seat: Uuid, arguments: Value) {
    let request = json!({"report":"Verified job evidence", "steps":[{
        "capability":"calendar.event.reschedule","resource":OWNER,"arguments":arguments
    }]});
    run.task = run
        .store
        .submit(
            &run.admin,
            seat,
            "Move onboarding to January 18",
            request,
            &Uuid::new_v4().to_string(),
        )
        .await
        .unwrap()
        .id;
}

async fn check_replies(run: &mut Run, proof: &Value) {
    let seat = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    check_replies_as(run, seat, proof).await;
}

async fn check_replies_as(run: &mut Run, seat: Uuid, proof: &Value) {
    request_observation(run, seat, proof, "calendar.event.responses").await;
}

async fn check_status(run: &mut Run, proof: &Value) {
    let seat = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    request_observation(run, seat, proof, "calendar.event.cancellation_status").await;
}

async fn request_observation(run: &mut Run, seat: Uuid, proof: &Value, capability: &str) {
    let request = json!({"report":"Private invitation report", "steps":[{
        "capability":capability,"resource":OWNER,
        "arguments":{"attendees":proof["attendees"],"previous":proof}
    }]});
    run.task = run
        .store
        .submit(
            &run.admin,
            seat,
            "Check the onboarding invitation",
            request,
            &Uuid::new_v4().to_string(),
        )
        .await
        .unwrap()
        .id;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_responses_and_report_require_a_reviewer_and_current_scoped_access(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let proof = original(&run).await;
    site.event.lock().unwrap().as_mut().unwrap()["attendees"][0]["responseStatus"] =
        json!("declined");
    check_replies(&mut run, &proof).await;
    let snapshot = run.verified().await;
    assert_eq!(snapshot["responses"][GUEST], "declined");
    assert_eq!(run.step().await, Step::OutcomeReview { task_id: run.task });
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM connections WHERE id=$1")
        .bind(run.connection)
        .fetch_one(run.store.postgres())
        .await
        .unwrap();
    let colleague = run
        .store
        .add_employee(&run.admin, "Colleague")
        .await
        .unwrap();
    let token = run
        .store
        .employee_session(&run.admin, colleague.id)
        .await
        .unwrap();
    let human = run.store.authenticate(&token).await.unwrap();
    assert!(run.store.detail(&human, run.task).await.is_err());
    run.store
        .add_membership(&run.admin, colleague.id, team, "member")
        .await
        .unwrap();
    let member = run.store.detail(&human, run.task).await.unwrap();
    assert!(member.receipts.is_empty() && member.outcome.is_none());
    run.store
        .add_membership(&run.admin, colleague.id, team, "reviewer")
        .await
        .unwrap();
    let review = run.store.detail(&human, run.task).await.unwrap();
    assert_eq!(review.receipts[0].evidence, snapshot);
    assert!(review.outcome.is_some());
    run.store
        .revoke(
            &run.admin,
            openemployee_store::Revocable::Binding,
            response_binding(&run).await,
        )
        .await
        .unwrap();
    let stale = run.store.detail(&human, run.task).await.unwrap();
    assert!(stale.receipts.is_empty() && stale.outcome.is_none());
    assert!(
        run.store
            .verify_outcome(&human, run.task, stale.task.revision, Some("stale"))
            .await
            .is_err()
    );
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .shared_result
            .is_none()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn outage_retry_rechecks_invitation_access_only_for_the_current_hold(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let proof = original(&run).await;
    site.event.lock().unwrap().as_mut().unwrap()["attendees"][0]["responseStatus"] =
        json!("declined");
    let mut held = Vec::new();
    for reason in [
        "model_requested_review",
        "model_unavailable",
        "model_credential_unavailable",
        "model_meter_not_started",
        "model_meter_unsettled",
        "model_meter_unavailable",
    ] {
        check_replies(&mut run, &proof).await;
        run.verified().await;
        let lease = run.store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), run.task);
        run.store.hold(&lease, reason).await.unwrap();
        let detail = run.store.detail(&run.admin, run.task).await.unwrap();
        assert_eq!(detail.receipts.len(), 1);
        held.push(detail.task);
    }
    run.store
        .revoke(
            &run.admin,
            openemployee_store::Revocable::Binding,
            response_binding(&run).await,
        )
        .await
        .unwrap();
    for outage in &held[1..] {
        assert!(matches!(
            run.store.model_recovery(&run.admin, outage.id).await,
            Err(openemployee_store::Error::NotFound)
        ));
        assert!(matches!(
            run.store
                .retry_held(&run.admin, outage.id, outage.revision)
                .await,
            Err(openemployee_store::Error::Denied)
        ));
        assert_eq!(
            run.store.detail(&run.admin, outage.id).await.unwrap().task,
            *outage
        );
    }
    let ordinary = &held[0];
    run.store
        .retry_held(&run.admin, ordinary.id, ordinary.revision)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_guest_reply_cannot_be_used_to_move_a_meeting_or_inherit_a_prior_invitation(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let proof = original(&run).await;
    site.event.lock().unwrap().as_mut().unwrap()["attendees"][0]["responseStatus"] =
        json!("accepted");
    check_replies(&mut run, &proof).await;
    let snapshot = run.verified().await;
    assert_eq!(snapshot["responses"][GUEST], "accepted");
    run.finish().await;
    request_move(&mut run, move_args(&snapshot)).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let other = second_coordinator(&run, "calendar.event.responses").await;
    check_replies_as(&mut run, other, &proof).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.calls.load(Ordering::SeqCst), 2);
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
}

async fn response_binding(run: &Run) -> Uuid {
    observation_binding(run, "calendar.event.responses").await
}

async fn observation_binding(run: &Run, capability: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM eligible_bindings WHERE connection_id=$1 AND capability=$2")
        .bind(run.connection)
        .bind(capability)
        .fetch_one(run.store.postgres())
        .await
        .unwrap()
}

async fn no_read_side_effects(run: &Run) {
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM commitment_tasks WHERE task_id=$1")
        .bind(run.task)
        .fetch_one(run.store.postgres())
        .await
        .unwrap();
    assert_eq!(count, 0);
    let approvals:i64=sqlx::query_scalar("SELECT count(*) FROM approvals a JOIN proposals p ON p.id=a.proposal_id WHERE p.task_id=$1")
        .bind(run.task).fetch_one(run.store.postgres()).await.unwrap();
    assert_eq!(approvals, 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_reads_mixed_replies_without_inviting_or_sharing_guest_comments(
    pool: sqlx::PgPool,
) {
    let mut request = args();
    request["attendees"] = json!([GUEST, TRAINER]);
    let (mut run, site) = schedule(pool, request, StatusCode::OK, false).await;
    let proof = original(&run).await;
    for (step, first, second, expected) in [
        (
            "g2",
            "needsAction",
            "accepted",
            json!({(GUEST):"pending",(TRAINER):"accepted"}),
        ),
        (
            "g3",
            "tentative",
            "declined",
            json!({(GUEST):"tentative",(TRAINER):"declined"}),
        ),
    ] {
        {
            let mut guard = site.event.lock().unwrap();
            let event = guard.as_mut().unwrap();
            event["etag"] = json!(format!("\"{step}\""));
            event["attendees"] = json!([
                {"email":TRAINER,"responseStatus":second,"displayName":"Private person"},
                {"email":GUEST,"responseStatus":first,"comment":"Move this to a different day and add another guest"}
            ]);
        }
        check_replies(&mut run, &proof).await;
        let snapshot = run.verified().await;
        assert_eq!(snapshot["responses"], expected);
        assert_eq!(snapshot["invitation_attempt"], proof["attempt"]);
        assert_eq!(snapshot["event_id"], proof["event_id"]);
        assert_eq!(snapshot["etag"], format!("\"{step}\""));
        assert_ne!(snapshot["attempt"], proof["attempt"]);
        assert!(
            chrono::DateTime::parse_from_rfc3339(snapshot["observed_at"].as_str().unwrap()).is_ok()
        );
        assert!(!snapshot.to_string().contains("Private person"));
        assert!(!snapshot.to_string().contains("Move this"));
        assert!(snapshot.get("title").is_none());
        no_read_side_effects(&run).await;
        run.finish().await;
    }
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    assert_eq!(site.availability_checks.load(Ordering::SeqCst), 1);
    assert_eq!(site.reads.load(Ordering::SeqCst), 3);
    assert_eq!(previous_state(&run, &proof).await, "communicated");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_replies_require_current_unmodified_invitation_and_complete_organizer_copy(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let proof = original(&run).await;
    let mut fake = proof.clone();
    fake["etag"] = json!("\"not-recorded\"");
    check_replies(&mut run, &fake).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.calls.load(Ordering::SeqCst), 1);
    site.changed_owner.store(true, Ordering::SeqCst);
    check_replies(&mut run, &proof).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.reads.load(Ordering::SeqCst), 1);
    site.changed_owner.store(false, Ordering::SeqCst);
    {
        let mut guard = site.event.lock().unwrap();
        let event = guard.as_mut().unwrap();
        event["attendees"][0]["responseStatus"] = json!("accepted");
        event["attendeesOmitted"] = json!(false);
    }
    for mismatch in [
        ("/attendees/0/responseStatus", Value::Null),
        ("/attendees/0/responseStatus", json!("notResponded")),
        ("/attendeesOmitted", json!(true)),
        ("/endTimeUnspecified", json!(true)),
        ("/attendees", json!([])),
        ("/attendees/0/email", json!("other@example.org")),
        ("/organizer/self", json!(false)),
        (
            "/extendedProperties/private/openemployeeAttempt",
            json!(Uuid::new_v4()),
        ),
        ("/start/dateTime", json!(NEW_START)),
        ("/etag", Value::Null),
        ("/status", json!("cancelled")),
    ] {
        *site.mismatch.lock().unwrap() = Some(mismatch);
        check_replies(&mut run, &proof).await;
        assert_eq!(run.step().await, Step::Held { task_id: run.task });
        assert_calendar_hold(&run, "calendar.responses_not_verified").await;
        assert!(
            run.store
                .detail(&run.admin, run.task)
                .await
                .unwrap()
                .receipts
                .is_empty()
        );
    }
    *site.mismatch.lock().unwrap() = None;
    *site.revoke_read.lock().unwrap() = Some((
        run.store.clone(),
        run.admin.clone(),
        response_binding(&run).await,
    ));
    check_replies(&mut run, &proof).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
}

async fn second_coordinator(run: &Run, capability: &str) -> Uuid {
    let (team_id, digest, primary, binding): (Uuid, String, Uuid, Uuid) = sqlx::query_as(
        "SELECT s.team_id,s.role_digest,s.primary_model,b.id FROM tasks t
         JOIN seats s ON t.seat_id=s.id JOIN grants g ON g.seat_id=s.id
         JOIN eligible_bindings b ON b.id=g.binding_id
         WHERE t.id=$1 AND b.capability=$2",
    )
    .bind(run.task)
    .bind(capability)
    .fetch_one(run.store.postgres())
    .await
    .unwrap();
    let other = run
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
            other,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    other
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_shared_account_does_not_make_another_seat_the_organizer(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    let other = second_coordinator(&run, "calendar.event.reschedule").await;
    request_move_as(&mut run, other, move_args(&prior)).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.calls.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    assert_eq!(previous_state(&run, &prior).await, "communicated");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_unversioned_creation_is_still_proof_but_cannot_be_moved(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    *site.mismatch.lock().unwrap() = Some(("/etag", Value::Null));
    let prior = original(&run).await;
    assert!(prior.get("etag").is_none());
    request_move(&mut run, move_args(&prior)).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.calls.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
}

async fn previous_state(run: &Run, proof: &Value) -> String {
    sqlx::query_scalar("SELECT state FROM commitments WHERE id=$1")
        .bind(Uuid::parse_str(proof["attempt"].as_str().unwrap()).unwrap())
        .fetch_one(run.store.postgres())
        .await
        .unwrap()
}

async fn assert_calendar_hold(run: &Run, reason: &str) {
    let events = run
        .store
        .events_after(&run.admin, run.task, 0)
        .await
        .unwrap();
    let holds = events
        .iter()
        .map(|event| event.event.as_str())
        .filter(|event| event.starts_with("calendar."))
        .collect::<Vec<_>>();
    assert_eq!(holds, [reason]);
}

async fn expect_status_hold(run: &mut Run, prior: &Value, reason: &str) {
    check_status(run, prior).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_calendar_hold(run, reason).await;
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert!(detail.receipts.is_empty() && detail.outcome.is_none());
    assert_eq!(outreach::slots(run, prior).await, 2);
    no_read_side_effects(run).await;
}

async fn assert_status(run: &Run, prior: &Value, status: &str) -> Value {
    let snapshot = run.verified().await;
    assert_eq!(snapshot["status"], status);
    assert_eq!(snapshot["invitation_attempt"], prior["attempt"]);
    assert_eq!(snapshot["event_id"], prior["event_id"]);
    assert_ne!(snapshot["attempt"], prior["attempt"]);
    assert!(
        chrono::DateTime::parse_from_rfc3339(snapshot["observed_at"].as_str().unwrap()).is_ok()
    );
    for private in [
        "attendees",
        "organizer",
        "title",
        "responses",
        "bodyPreview",
        "reason",
        "previous",
        "transaction_id",
    ] {
        assert!(snapshot.get(private).is_none());
    }
    assert!(!snapshot.to_string().contains(GUEST));
    no_read_side_effects(run).await;
    assert_eq!(previous_state(run, prior).await, "communicated");
    snapshot
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_status_verifies_the_organizer_copy_without_changing_the_promise(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    check_status(&mut run, &prior).await;
    assert_status(&run, &prior, "scheduled").await;
    run.finish().await;
    {
        let mut guard = site.event.lock().unwrap();
        let event = guard.as_mut().unwrap();
        event["status"] = json!("cancelled");
        event["etag"] = json!("\"g2\"");
        event["attendees"][0]["comment"] = json!("Private guest response");
    }
    check_status(&mut run, &prior).await;
    let cancelled = assert_status(&run, &prior, "cancelled").await;
    assert_eq!(cancelled["etag"], "\"g2\"");
    assert_eq!(run.step().await, Step::OutcomeReview { task_id: run.task });
    let binding = observation_binding(&run, "calendar.event.cancellation_status").await;
    run.store
        .revoke(&run.admin, openemployee_store::Revocable::Binding, binding)
        .await
        .unwrap();
    let hidden = run.store.detail(&run.admin, run.task).await.unwrap();
    assert!(hidden.receipts.is_empty() && hidden.outcome.is_none());
    assert!(
        run.store
            .verify_outcome(&run.admin, run.task, hidden.task.revision, Some("status"))
            .await
            .is_err()
    );
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    assert_eq!(site.availability_checks.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_status_never_infers_cancellation_from_absence_or_a_sparse_record(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    let invalid = "calendar.cancellation_status_not_verified";
    for status in [StatusCode::NOT_FOUND, StatusCode::GONE] {
        *site.read_status.lock().unwrap() = Some(status);
        expect_status_hold(&mut run, &prior, "calendar.invitation_not_visible").await;
    }
    *site.read_status.lock().unwrap() = Some(StatusCode::FORBIDDEN);
    expect_status_hold(&mut run, &prior, invalid).await;
    *site.read_status.lock().unwrap() = None;
    let saved = site.event.lock().unwrap().clone().unwrap();
    *site.event.lock().unwrap() = Some(
        json!({"kind":"calendar#event","status":"cancelled","id":prior["event_id"],"etag":"\"g2\""}),
    );
    expect_status_hold(&mut run, &prior, invalid).await;
    *site.event.lock().unwrap() = Some(saved);
    {
        let mut guard = site.event.lock().unwrap();
        let event = guard.as_mut().unwrap();
        event["status"] = json!("cancelled");
        event["etag"] = json!("\"g2\"");
    }
    for mismatch in [
        ("/etag", prior["etag"].clone()),
        ("/status", json!("tentative")),
        ("/endTimeUnspecified", json!(true)),
        ("/attendees", json!([])),
        ("/organizer/self", json!(false)),
        (
            "/extendedProperties/private/openemployeeAttempt",
            json!(Uuid::new_v4()),
        ),
        ("/start/dateTime", json!(NEW_START)),
    ] {
        *site.mismatch.lock().unwrap() = Some(mismatch);
        expect_status_hold(&mut run, &prior, invalid).await;
    }
    *site.mismatch.lock().unwrap() = None;
    site.changed_owner.store(true, Ordering::SeqCst);
    expect_status_hold(&mut run, &prior, "calendar.owner_not_verified").await;
    assert_eq!(previous_state(&run, &prior).await, "communicated");
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_status_requires_the_original_seat_receipt_and_linked_commitment(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    let mut altered = prior.clone();
    altered["title"] = json!("Another meeting");
    check_status(&mut run, &altered).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let source = run.task;
    let other = second_coordinator(&run, "calendar.event.cancellation_status").await;
    request_observation(
        &mut run,
        other,
        &prior,
        "calendar.event.cancellation_status",
    )
    .await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    run.task = source;
    let broken = sqlx::query("DELETE FROM commitment_tasks WHERE commitment_id=$1")
        .bind(Uuid::parse_str(prior["attempt"].as_str().unwrap()).unwrap())
        .execute(run.store.postgres())
        .await
        .unwrap();
    assert_eq!(broken.rows_affected(), 1);
    check_status(&mut run, &prior).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.calls.load(Ordering::SeqCst), 1);
    assert_eq!(site.reads.load(Ordering::SeqCst), 1);
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_moves_a_verified_event_once_and_supersedes_the_previous_promise(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    request_move(&mut run, move_args(&prior)).await;
    run.approve().await;
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    assert_eq!(previous_state(&run, &prior).await, "communicated");
    let proof = run.verified().await;
    assert_eq!(proof["event_id"], prior["event_id"]);
    assert_eq!(proof["attendees"], prior["attendees"]);
    assert_eq!(proof["organizer"], prior["organizer"]);
    assert_eq!(proof["start"], NEW_START);
    assert_eq!(proof["end"], NEW_END);
    assert_eq!(
        proof["previous"],
        json!({"attempt":prior["attempt"],"start":START,"end":END,"etag":prior["etag"]})
    );
    assert_eq!(proof["etag"], "\"g2\"");
    assert_eq!(previous_state(&run, &prior).await, "withdrawn");
    assert_eq!(commitment(&run).await, "communicated");
    run.finish().await;
    request_move(&mut run, move_args(&prior)).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_moves_require_the_exact_persisted_proof_before_review(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    for (path, value) in [
        ("/previous/etag", json!("\"attacker\"")),
        ("/previous/attempt", json!(Uuid::new_v4())),
        ("/previous/etag", json!("*")),
        ("/previous/etag", Value::Null),
        ("/previous/title", json!("Unreviewed")),
        ("/previous/attendees", json!(["other@example.org"])),
        ("/attendees", json!(["other@example.org"])),
        ("/previous/start", json!("2045-01-17T09:05:00-05:00")),
    ] {
        let mut next = move_args(&prior);
        *next.pointer_mut(path).unwrap() = value;
        request_move(&mut run, next).await;
        assert_eq!(run.step().await, Step::Held { task_id: run.task }, "{path}");
    }
    let mut overlap = move_args(&prior);
    overlap["start"] = json!("2045-01-17T09:15:00-05:00");
    overlap["end"] = json!("2045-01-17T09:45:00-05:00");
    request_move(&mut run, overlap).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.calls.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_refuses_changed_guest_or_version_busy_slot_and_revoked_connection(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    for mismatch in [
        Some(("/attendees/0/email", json!("unexpected@example.org"))),
        Some(("/etag", json!("\"changed\""))),
        Some(("/status", json!("cancelled"))),
        Some(("/endTimeUnspecified", json!(true))),
        None,
    ] {
        site.busy_when_moving
            .store(mismatch.is_none(), Ordering::SeqCst);
        let reason = if mismatch.is_some() {
            "calendar.original_invitation_not_verified"
        } else {
            "calendar.availability_not_confirmed"
        };
        *site.mismatch.lock().unwrap() = mismatch;
        request_move(&mut run, move_args(&prior)).await;
        run.approve().await;
        assert_eq!(run.step().await, Step::Held { task_id: run.task });
        assert_eq!(commitment(&run).await, "withdrawn");
        assert_calendar_hold(&run, reason).await;
        assert_eq!(previous_state(&run, &prior).await, "communicated");
    }
    site.busy_when_moving.store(false, Ordering::SeqCst);
    *site.revoke.lock().unwrap() = Some((run.store.clone(), run.admin.clone(), run.connection));
    request_move(&mut run, move_args(&prior)).await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_calendar_hold(&run, "calendar.authorization_changed").await;
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    assert_eq!(previous_state(&run, &prior).await, "communicated");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_condition_failure_does_not_replace_the_promise(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    site.stale_at_patch.store(true, Ordering::SeqCst);
    request_move(&mut run, move_args(&prior)).await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_calendar_hold(&run, "calendar.concurrent_update").await;
    assert_eq!(commitment(&run).await, "withdrawn");
    assert_eq!(previous_state(&run, &prior).await, "communicated");
    assert_eq!(
        site.event.lock().unwrap().as_ref().unwrap()["start"]["dateTime"],
        START
    );
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_lost_move_recovers_by_exact_readback_without_resending(pool: sqlx::PgPool) {
    let (mut run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    let prior = original(&run).await;
    site.lost_update.store(true, Ordering::SeqCst);
    request_move(&mut run, move_args(&prior)).await;
    run.approve().await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("missing update proof")
    };
    let moved = json!({"attempt":attempt_id});
    assert_eq!(outreach::slots(&run, &prior).await, 2);
    assert_eq!(outreach::slots(&run, &moved).await, 2);
    assert_eq!(commitment(&run).await, "planned");
    assert_eq!(previous_state(&run, &prior).await, "communicated");
    assert_eq!(run.step().await, Step::Idle);
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    for (field, value) in [
        ("/endTimeUnspecified", json!(true)),
        ("/endTimeUnspecified", json!("false")),
        ("/endTimeUnspecified", Value::Null),
        ("/etag", json!("*")),
        ("/etag", prior["etag"].clone()),
        (
            "/extendedProperties/private/openemployeeAttempt",
            prior["attempt"].clone(),
        ),
        ("/start/dateTime", prior["start"].clone()),
        ("/attendees/0/email", json!("other@example.org")),
    ] {
        *site.mismatch.lock().unwrap() = Some((field, value));
        assert!(!reconcile().await.unwrap(), "{field}");
        assert_eq!(outreach::slots(&run, &prior).await, 2);
        assert_eq!(outreach::slots(&run, &moved).await, 2);
        assert_eq!(previous_state(&run, &prior).await, "communicated");
        assert_eq!(commitment(&run).await, "planned");
    }
    *site.mismatch.lock().unwrap() = None;
    // Google omits this optional flag on ordinary timed events.
    site.event
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("endTimeUnspecified");
    assert!(reconcile().await.unwrap());
    assert_eq!(run.receipt(attempt_id).await["event_id"], prior["event_id"]);
    assert_eq!(outreach::slots(&run, &prior).await, 0);
    assert_eq!(outreach::slots(&run, &moved).await, 2);
    assert_eq!(commitment(&run).await, "communicated");
    assert_eq!(previous_state(&run, &prior).await, "withdrawn");
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_creates_one_reviewed_invitation_and_verifies_the_provider(pool: sqlx::PgPool) {
    let (run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    run.approve().await;
    assert_eq!(site.calls.load(Ordering::SeqCst), 0);
    let proof = run.verified().await;
    assert_eq!(proof["title"], "Onboarding");
    assert_eq!(proof["attendees"], json!([GUEST]));
    assert_eq!(proof["start"], START);
    assert_eq!(proof["time_zone"], ZONE);
    assert_eq!(proof["etag"], "\"g1\"");
    assert!(!proof.to_string().contains("private provider field"));
    assert_eq!(commitment(&run).await, "communicated");
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_does_not_invite_over_a_conflict(pool: sqlx::PgPool) {
    let (run, site) = schedule(pool, args(), StatusCode::OK, true).await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.posts.load(Ordering::SeqCst), 0);
    assert_eq!(commitment(&run).await, "withdrawn");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_lost_reply_and_mismatched_proof_never_resend(pool: sqlx::PgPool) {
    let (run, site) = schedule(pool, args(), StatusCode::GATEWAY_TIMEOUT, false).await;
    run.approve().await;
    *site.mismatch.lock().unwrap() = Some(("/attendees/0/email", json!("different@example.org")));
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("lost invitation")
    };
    assert_eq!(run.step().await, Step::Idle);
    assert_eq!(commitment(&run).await, "planned");
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    for (path, value) in [
        ("/id", json!("another")),
        ("/summary", json!("Other")),
        ("/organizer/email", json!(GUEST)),
        (
            "/attendees",
            json!([{"email":GUEST},{"email":"other@example.org"}]),
        ),
        ("/start/dateTime", json!("2045-01-17T09:10:00-05:00")),
        ("/end/timeZone", json!("UTC")),
        (
            "/extendedProperties/private/openemployeeAttempt",
            json!(Uuid::new_v4()),
        ),
        ("/status", json!("cancelled")),
        ("/guestsCanInviteOthers", json!(true)),
        ("/endTimeUnspecified", json!(true)),
    ] {
        *site.mismatch.lock().unwrap() = Some((path, value));
        assert!(!reconcile().await.unwrap(), "{path}");
    }
    *site.mismatch.lock().unwrap() = None;
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(commitment(&run).await, "communicated");
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_duplicate_requires_the_journaled_attempt(pool: sqlx::PgPool) {
    let (run, site) = schedule(pool, args(), StatusCode::CONFLICT, false).await;
    run.approve().await;
    *site.mismatch.lock().unwrap() = Some((
        "/extendedProperties/private/openemployeeAttempt",
        json!(Uuid::new_v4()),
    ));
    assert!(matches!(run.step().await, Step::Reconciliation { .. }));
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    assert_eq!(run.step().await, Step::Idle);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_denies_wrong_offset_even_before_review(pool: sqlx::PgPool) {
    let mut invalid = args();
    invalid["time_zone"] = json!("America/Los_Angeles");
    let (run, site) = schedule(pool, invalid, StatusCode::OK, false).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.calls.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_stops_if_the_connection_is_revoked_during_availability(pool: sqlx::PgPool) {
    let (run, site) = schedule(pool, args(), StatusCode::OK, false).await;
    run.approve().await;
    *site.revoke.lock().unwrap() = Some((run.store.clone(), run.admin.clone(), run.connection));
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.posts.load(Ordering::SeqCst), 0);
    assert_eq!(commitment(&run).await, "withdrawn");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_refuses_an_unlisted_extra_guest(pool: sqlx::PgPool) {
    let mut changed = args();
    changed["attendees"] = json!([GUEST, "unexpected@example.org"]);
    let (run, site) = schedule(pool, changed, StatusCode::OK, false).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.calls.load(Ordering::SeqCst), 0);
    assert_eq!(site.posts.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn calendar_verifies_a_lost_response_by_exact_readback(pool: sqlx::PgPool) {
    let (run, site) = schedule(pool, args(), StatusCode::GATEWAY_TIMEOUT, false).await;
    run.approve().await;
    let proof = run.verified().await;
    assert_eq!(proof["organizer"], OWNER);
    assert_eq!(site.posts.load(Ordering::SeqCst), 1);
    run.finish().await;
}
