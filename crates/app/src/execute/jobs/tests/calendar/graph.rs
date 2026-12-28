use super::*;
use axum::extract::Query;
use std::collections::HashMap;

const EVENT: &str = "AAMkExample-123_abc=";
const PROPERTY: &str = "String {aebbbc54-e4f4-48a5-8b6d-114b8db725c9} Name OpenEmployeeAttempt";

#[derive(Default)]
struct Graph {
    owner: AtomicUsize,
    schedules: AtomicUsize,
    posted: AtomicUsize,
    saved: Mutex<Option<Value>>,
    mismatch: Mutex<Option<(&'static str, Value)>>,
    wrong_owner: bool,
    busy: bool,
    unsupported_zone: bool,
    ambiguous: AtomicUsize,
    patches: AtomicUsize,
    conflict: AtomicBool,
    lost_update: AtomicBool,
    revoke: Mutex<Option<(Store, Human, Uuid)>>,
    read_only: AtomicBool,
    reads: AtomicUsize,
    revoke_read: Mutex<Option<(Store, Human, Uuid)>>,
    read_status: Mutex<Option<StatusCode>>,
}

async fn arrange(
    pool: sqlx::PgPool,
    args: Value,
    status: StatusCode,
    site: Graph,
) -> (Run, Arc<Graph>) {
    let site = Arc::new(site);
    let owner = site.clone();
    let zone = site.clone();
    let free = site.clone();
    let create = site.clone();
    let lookup = site.clone();
    let verify = site.clone();
    let update = site.clone();
    let app=Router::new()
        .route("/v1.0/me/calendar",get(move |headers:HeaderMap|async move{
            authenticated_call(&headers);
            owner.owner.fetch_add(1,Ordering::SeqCst);
            Json(json!({"owner":{"address":if owner.wrong_owner{GUEST}else{OWNER}},"isDefaultCalendar":true,
                "canEdit":!owner.read_only.load(Ordering::SeqCst)}))
        }))
        .route("/v1.0/me/outlook/{request}",get(move |headers:HeaderMap,Path(request):Path<String>|async move{
            authenticated_call(&headers);
            assert_eq!(request,"supportedTimeZones(TimeZoneStandard=microsoft.graph.timeZoneStandard'Iana')");
            Json(json!({"value":[{"alias":if zone.unsupported_zone {"UTC"} else {ZONE}}]}))
        }))
        .route("/v1.0/me/calendar/getSchedule",post(move |headers:HeaderMap,Json(req):Json<Value>|async move{
            authenticated_call(&headers);
            free.schedules.fetch_add(1,Ordering::SeqCst);
            let day = if free.saved.lock().unwrap().is_some() {"18"} else {"17"};
            assert_eq!(req,json!({"schedules":[OWNER,GUEST],"availabilityViewInterval":30,
                "startTime":{"dateTime":format!("2045-01-{day}T14:00:00"),"timeZone":"UTC"},
                "endTime":{"dateTime":format!("2045-01-{day}T14:30:00"),"timeZone":"UTC"}}));
            let revoke=free.revoke.lock().unwrap().take();
            if let Some((store,human,id))=revoke {
                store.revoke(&human,openemployee_store::Revocable::Connection,id).await.unwrap();
            }
            Json(json!({"value":[{"scheduleId":OWNER,"availabilityView":"0","scheduleItems":[]},
                {"scheduleId":GUEST,"availabilityView":if free.busy{"2"}else{"0"},"scheduleItems":[]}]}))
        }))
        .route("/v1.0/me/calendar/events",post(move |headers:HeaderMap,Json(mut body):Json<Value>|async move{
            authenticated_call(&headers);
            assert_eq!(body["subject"],"Onboarding");
            assert_eq!(body["attendees"],json!([{"emailAddress":{"address":GUEST},"type":"required"}]));
            assert_eq!(body["start"],json!({"dateTime":"2045-01-17T09:00:00","timeZone":ZONE}));
            assert_eq!(body["end"],json!({"dateTime":"2045-01-17T09:30:00","timeZone":ZONE}));
            assert_eq!(body["singleValueExtendedProperties"],json!([{"id":PROPERTY,"value":body["transactionId"]}]));
            assert!(Uuid::parse_str(body["transactionId"].as_str().unwrap()).is_ok());
            assert_eq!(body["hideAttendees"],true);
            assert_eq!(body["allowNewTimeProposals"],false);
            assert!(body.get("id").is_none());
            create.posted.fetch_add(1,Ordering::SeqCst);
            body["id"]=json!(EVENT);
            body["@odata.etag"]=json!("W/\"m1\"");
            body["changeKey"]=json!("m1");
            body["type"]=json!("singleInstance");
            body["isCancelled"]=json!(false);
            body["isDraft"]=json!(false);
            body["isOrganizer"]=json!(true);
            body["responseRequested"]=json!(true);
            body["organizer"]=json!({"emailAddress":{"address":OWNER}});
            body["originalStartTimeZone"]=json!(ZONE);
            body["originalEndTimeZone"]=json!(ZONE);
            body["start"]=json!({"dateTime":"2045-01-17T14:00:00.0000000","timeZone":"UTC"});
            body["end"]=json!({"dateTime":"2045-01-17T14:30:00.0000000","timeZone":"UTC"});
            body["bodyPreview"]=json!("unrelated provider content");
            *create.saved.lock().unwrap()=Some(body);
            (status,Json(json!({"id":"do-not-use-the-response"})))
        }))

        .route("/v1.0/me/events",get(move|headers:HeaderMap,Query(query):Query<HashMap<String,String>>|{
            let site=lookup.clone();
            async move {
                authenticated_call(&headers);
                assert_eq!(query["$select"],"id");
                assert_eq!(query["$top"],"2");
                let saved=site.saved.lock().unwrap();
                let attempt=saved.as_ref().unwrap()["transactionId"].as_str().unwrap();
                assert_eq!(query["$filter"],format!("singleValueExtendedProperties/Any(ep: ep/id eq '{PROPERTY}' and ep/value eq '{attempt}')"));
                Json(match site.ambiguous.load(Ordering::SeqCst){
                    1=>json!({"value":[]}),
                    2=>json!({"value":[{"id":EVENT},{"id":"Other"}]}),
                    3=>json!({"value":[{"id":EVENT}],"@odata.nextLink":"https://ignored.invalid"}),
                    _=>json!({"value":[{"id":EVENT}]})
                })
            }
        }))
        .route("/v1.0/me/calendar/events/{id}",get(move|headers:HeaderMap,Path(id):Path<String>,Query(query): Query<HashMap<String,String>>|{
            let site=verify.clone();
            async move{
                authenticated_call(&headers);
                assert_eq!(id,EVENT);
                site.reads.fetch_add(1,Ordering::SeqCst);
                assert!(query["$select"].contains("transactionId"));
                assert!(query["$select"].contains("changeKey"));
                assert!(query["$select"].contains("responseRequested"));
                assert!(query["$select"].split(',').any(|field| field == "isDraft"));
                assert_eq!(headers["cache-control"],"no-cache");
                assert!(query["$expand"].contains(PROPERTY));
                assert!(headers["prefer"].to_str().unwrap().contains("ImmutableId"));
                let mut event=site.saved.lock().unwrap().clone().unwrap();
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
        }).patch(move|headers:HeaderMap,Path(id):Path<String>,Json(body):Json<Value>| {
            let site=update.clone();
            async move {
                authenticated_call(&headers);
                assert_eq!(id,EVENT);
                assert!(headers["prefer"].to_str().unwrap().contains("ImmutableId"));
                assert_eq!(headers["if-match"],"W/\"m1\"");
                let mut saved=site.saved.lock().unwrap();
                let event=saved.as_mut().unwrap();
                let marker=&body["singleValueExtendedProperties"][0]["value"];
                assert!(Uuid::parse_str(marker.as_str().unwrap()).is_ok());
                assert_ne!(marker,&event["transactionId"]);
                assert_eq!(body,json!({"start":{"dateTime":"2045-01-18T09:00:00","timeZone":ZONE},
                    "end":{"dateTime":"2045-01-18T09:30:00","timeZone":ZONE},
                    "singleValueExtendedProperties":[{"id":PROPERTY,"value":marker}]}));
                site.patches.fetch_add(1,Ordering::SeqCst);
                if site.conflict.load(Ordering::SeqCst) {
                    return StatusCode::PRECONDITION_FAILED;
                }
                event["singleValueExtendedProperties"]=body["singleValueExtendedProperties"].clone();
                event["start"]=json!({"dateTime":"2045-01-18T14:00:00.0000000","timeZone":"UTC"});
                event["end"]=json!({"dateTime":"2045-01-18T14:30:00.0000000","timeZone":"UTC"});
                event["@odata.etag"]=json!("W/\"m2\"");
                event["changeKey"]=json!("m2");
                if site.lost_update.load(Ordering::SeqCst) {
                    *site.mismatch.lock().unwrap()=Some(("/changeKey",json!("m1")));
                    return StatusCode::GATEWAY_TIMEOUT;
                }
                StatusCode::OK
            }
        }));
    let run = Run::start(
        pool,
        app,
        Preset::MicrosoftGraph,
        "/v1.0",
        OPERATIONS,
        OWNER,
        json!([{"capability":"calendar.event.create","resource":OWNER,"arguments":args}]),
    )
    .await;
    (run, site)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_reads_only_the_current_invitation_and_normalizes_organizer_replies(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = arrange(pool, args(), StatusCode::CREATED, Graph::default()).await;
    let original = original(&run).await;
    request_move(&mut run, move_args(&original)).await;
    run.approve().await;
    let current = run.verified().await;
    run.finish().await;
    site.read_only.store(true, Ordering::SeqCst);
    check_replies(&mut run, &original).await;
    let before = site.owner.load(Ordering::SeqCst);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.owner.load(Ordering::SeqCst), before);
    for (index, (response, expected)) in [
        ("none", "pending"),
        ("notResponded", "pending"),
        ("tentativelyAccepted", "tentative"),
        ("declined", "declined"),
        ("accepted", "accepted"),
    ]
    .into_iter()
    .enumerate()
    {
        {
            let mut guard = site.saved.lock().unwrap();
            let event = guard.as_mut().unwrap();
            event["attendees"][0]["status"] =
                json!({"response":response,"time":"2045-01-16T12:34:56Z"});
            event["attendees"][0]["emailAddress"]["name"] = json!("Private attendee name");
            event["attendees"][0]["proposedNewTime"] = json!({"details":"Private alternate"});
            event["@odata.etag"] = json!(format!("W/\"rev{index}\""));
            event["changeKey"] = json!(format!("rev{index}"));
        }
        check_replies(&mut run, &current).await;
        let snapshot = run.verified().await;
        assert_eq!(snapshot["event_id"], EVENT);
        assert_eq!(snapshot["invitation_attempt"], current["attempt"]);
        assert_eq!(snapshot["responses"], json!({(GUEST):expected}));
        assert_eq!(snapshot["change_key"], format!("rev{index}"));
        assert!(!snapshot.to_string().contains("Private"));
        assert!(!snapshot.to_string().contains("2045-01-16"));
        assert!(snapshot.get("attendance").is_none());
        no_read_side_effects(&run).await;
        run.finish().await;
    }
    assert_eq!(site.schedules.load(Ordering::SeqCst), 2);
    assert_eq!(site.posted.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
    assert_eq!(previous_state(&run, &current).await, "communicated");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_withholds_unverifiable_hidden_or_revoked_guest_responses(pool: sqlx::PgPool) {
    let (mut run, site) = arrange(pool, args(), StatusCode::CREATED, Graph::default()).await;
    let prior = original(&run).await;
    {
        let mut guard = site.saved.lock().unwrap();
        guard.as_mut().unwrap()["attendees"][0]["status"] = json!({"response":"accepted"});
    }
    for mismatch in [
        ("/attendees/0/status/response", json!("organizer")),
        ("/attendees/0/status", Value::Null),
        ("/attendees", json!([])),
        (
            "/attendees/0/emailAddress/address",
            json!("other@example.org"),
        ),
        ("/isOrganizer", json!(false)),
        ("/hideAttendees", json!(false)),
        ("/responseRequested", json!(false)),
        ("/isDraft", json!(true)),
        ("/changeKey", Value::Null),
        ("/transactionId", json!(Uuid::new_v4())),
        (
            "/singleValueExtendedProperties/0/value",
            json!(Uuid::new_v4()),
        ),
        ("/isCancelled", json!(true)),
        ("/start/dateTime", json!("2045-01-17T14:15:00")),
    ] {
        *site.mismatch.lock().unwrap() = Some(mismatch);
        check_replies(&mut run, &prior).await;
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
    {
        let mut guard = site.saved.lock().unwrap();
        guard.as_mut().unwrap()["attendees@odata.nextLink"] = json!("https://not-followed.invalid");
    }
    check_replies(&mut run, &prior).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    site.saved
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("attendees@odata.nextLink");
    let binding = response_binding(&run).await;
    *site.revoke_read.lock().unwrap() = Some((run.store.clone(), run.admin.clone(), binding));
    check_replies(&mut run, &prior).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    assert_eq!(site.schedules.load(Ordering::SeqCst), 1);
    assert_eq!(site.posted.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_status_checks_only_the_current_invitation_and_never_authorizes_a_move(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = arrange(pool, args(), StatusCode::CREATED, Graph::default()).await;
    let prior = original(&run).await;
    request_move(&mut run, move_args(&prior)).await;
    let current = original(&run).await;
    assert_eq!(previous_state(&run, &prior).await, "withdrawn");
    site.read_only.store(true, Ordering::SeqCst);
    let before = site.owner.load(Ordering::SeqCst);
    check_status(&mut run, &prior).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.owner.load(Ordering::SeqCst), before);
    check_status(&mut run, &current).await;
    let snapshot = assert_status(&run, &current, "scheduled").await;
    assert_eq!(snapshot["event_id"], EVENT);
    assert_eq!(snapshot["change_key"], "m2");
    run.finish().await;
    {
        let mut guard = site.saved.lock().unwrap();
        let event = guard.as_mut().unwrap();
        event["isCancelled"] = json!(true);
        event["@odata.etag"] = json!("W/\"m3\"");
        event["changeKey"] = json!("m3");
    }
    check_status(&mut run, &current).await;
    let cancelled = assert_status(&run, &current, "cancelled").await;
    assert_eq!(cancelled["change_key"], "m3");
    run.finish().await;
    let before = site.owner.load(Ordering::SeqCst);
    request_move(&mut run, move_args(&cancelled)).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.owner.load(Ordering::SeqCst), before);
    assert_eq!(site.schedules.load(Ordering::SeqCst), 2);
    assert_eq!(site.posted.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
    assert_eq!(previous_state(&run, &current).await, "communicated");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_status_requires_visible_complete_evidence_and_two_consistent_versions(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = arrange(pool, args(), StatusCode::CREATED, Graph::default()).await;
    let prior = original(&run).await;
    let invalid = "calendar.cancellation_status_not_verified";
    for code in [StatusCode::NOT_FOUND, StatusCode::GONE] {
        *site.read_status.lock().unwrap() = Some(code);
        expect_status_hold(&mut run, &prior, "calendar.invitation_not_visible").await;
    }
    *site.read_status.lock().unwrap() = Some(StatusCode::FORBIDDEN);
    expect_status_hold(&mut run, &prior, invalid).await;
    *site.read_status.lock().unwrap() = None;
    site.saved.lock().unwrap().as_mut().unwrap()["isCancelled"] = json!(true);
    expect_status_hold(&mut run, &prior, invalid).await;
    {
        let mut guard = site.saved.lock().unwrap();
        let event = guard.as_mut().unwrap();
        event["@odata.etag"] = json!("W/\"m2\"");
        event["changeKey"] = json!("m2");
    }
    for mismatch in [
        ("/@odata.etag", prior["etag"].clone()),
        ("/changeKey", prior["change_key"].clone()),
        ("/changeKey", Value::Null),
        ("/isCancelled", Value::Null),
        ("/isCancelled", json!("true")),
        ("/isDraft", json!(true)),
        ("/id", json!("Another-event")),
        ("/transactionId", json!(Uuid::new_v4())),
        ("/singleValueExtendedProperties", json!([])),
        ("/attendees", json!([])),
        ("/isOrganizer", json!(false)),
        ("/hideAttendees", json!(false)),
    ] {
        *site.mismatch.lock().unwrap() = Some(mismatch);
        expect_status_hold(&mut run, &prior, invalid).await;
    }
    *site.mismatch.lock().unwrap() = None;
    for field in [
        "attendees@odata.nextLink",
        "singleValueExtendedProperties@odata.nextLink",
    ] {
        site.saved.lock().unwrap().as_mut().unwrap()[field] = json!("https://not-followed.invalid");
        expect_status_hold(&mut run, &prior, invalid).await;
        site.saved
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(field);
    }
    let binding = observation_binding(&run, "calendar.event.cancellation_status").await;
    *site.revoke_read.lock().unwrap() = Some((run.store.clone(), run.admin.clone(), binding));
    expect_status_hold(&mut run, &prior, "calendar.authorization_changed").await;
    assert_eq!(site.schedules.load(Ordering::SeqCst), 1);
    assert_eq!(site.posted.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    assert_eq!(previous_state(&run, &prior).await, "communicated");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_reschedules_the_immutable_event_with_a_new_attempt(pool: sqlx::PgPool) {
    let (mut run, site) = arrange(pool, args(), StatusCode::CREATED, Graph::default()).await;
    let prior = original(&run).await;
    request_move(&mut run, move_args(&prior)).await;
    run.approve().await;
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    let receipt = run.verified().await;
    assert_eq!(receipt["event_id"], EVENT);
    assert_eq!(receipt["transaction_id"], prior["transaction_id"]);
    assert_ne!(receipt["attempt"], prior["attempt"]);
    assert_eq!(receipt["start"], NEW_START);
    assert_eq!(receipt["end"], NEW_END);
    assert_eq!(
        receipt["previous"],
        json!({"start":START,"end":END,
        "etag":prior["etag"],"change_key":"m1","attempt":prior["attempt"]})
    );
    assert_eq!(receipt["etag"], "W/\"m2\"");
    assert_eq!(receipt["change_key"], "m2");
    assert_eq!(site.posted.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
    assert_eq!(previous_state(&run, &prior).await, "withdrawn");
    assert_eq!(commitment(&run).await, "communicated");
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_moves_refuse_stale_contact_version_conflict_or_revocation(pool: sqlx::PgPool) {
    let (mut run, site) = arrange(pool, args(), StatusCode::CREATED, Graph::default()).await;
    let prior = original(&run).await;
    let mut unverified = move_args(&prior);
    unverified["conditional_updates_verified"] = json!(false);
    request_move(&mut run, unverified).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    for mismatch in [
        (
            "/attendees/0/emailAddress/address",
            json!("other@example.org"),
        ),
        ("/@odata.etag", json!("W/\"other\"")),
        ("/changeKey", json!("changed")),
        ("/isDraft", json!(true)),
        ("/changeKey", Value::Null),
        ("/transactionId", json!(Uuid::new_v4())),
    ] {
        *site.mismatch.lock().unwrap() = Some(mismatch);
        request_move(&mut run, move_args(&prior)).await;
        run.approve().await;
        assert_eq!(run.step().await, Step::Held { task_id: run.task });
        assert_eq!(commitment(&run).await, "withdrawn");
        assert_calendar_hold(&run, "calendar.original_invitation_not_verified").await;
        assert_eq!(previous_state(&run, &prior).await, "communicated");
    }
    assert_eq!(site.patches.load(Ordering::SeqCst), 0);
    *site.mismatch.lock().unwrap() = None;
    site.conflict.store(true, Ordering::SeqCst);
    request_move(&mut run, move_args(&prior)).await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_calendar_hold(&run, "calendar.concurrent_update").await;
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
    assert_eq!(previous_state(&run, &prior).await, "communicated");
    site.conflict.store(false, Ordering::SeqCst);
    *site.revoke.lock().unwrap() = Some((run.store.clone(), run.admin.clone(), run.connection));
    request_move(&mut run, move_args(&prior)).await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_calendar_hold(&run, "calendar.authorization_changed").await;
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_reconciles_a_lost_move_only_with_two_fresh_versions_and_the_exact_marker(
    pool: sqlx::PgPool,
) {
    let (mut run, site) = arrange(pool, args(), StatusCode::CREATED, Graph::default()).await;
    let prior = original(&run).await;
    site.lost_update.store(true, Ordering::SeqCst);
    request_move(&mut run, move_args(&prior)).await;
    run.approve().await;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("missing update proof")
    };
    assert_eq!(run.step().await, Step::Idle);
    assert_eq!(previous_state(&run, &prior).await, "communicated");
    assert_eq!(commitment(&run).await, "planned");
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    let moved = json!({"attempt":attempt_id});
    for (field, value) in [
        ("/isDraft", json!(true)),
        ("/isDraft", json!("false")),
        ("/isDraft", Value::Null),
        ("/@odata.etag", prior["etag"].clone()),
        ("/changeKey", prior["change_key"].clone()),
        (
            "/singleValueExtendedProperties/0/value",
            prior["attempt"].clone(),
        ),
        ("/transactionId", json!(attempt_id)),
        ("/id", json!("Other")),
    ] {
        *site.mismatch.lock().unwrap() = Some((field, value));
        assert!(!reconcile().await.unwrap(), "{field}");
        assert_eq!(outreach::slots(&run, &prior).await, 2);
        assert_eq!(outreach::slots(&run, &moved).await, 2);
        assert_eq!(previous_state(&run, &prior).await, "communicated");
        assert_eq!(commitment(&run).await, "planned");
    }
    *site.mismatch.lock().unwrap() = None;
    assert!(reconcile().await.unwrap());
    assert_eq!(outreach::slots(&run, &prior).await, 0);
    assert_eq!(outreach::slots(&run, &moved).await, 2);
    assert_eq!(commitment(&run).await, "communicated");
    assert_eq!(run.receipt(attempt_id).await["attempt"], json!(attempt_id));
    assert_eq!(site.posted.load(Ordering::SeqCst), 1);
    assert_eq!(site.patches.load(Ordering::SeqCst), 1);
    assert_eq!(previous_state(&run, &prior).await, "withdrawn");
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_invitation_checks_primary_calendar_and_reads_the_exact_immutable_event(
    pool: sqlx::PgPool,
) {
    let (run, site) = arrange(pool, args(), StatusCode::CREATED, Graph::default()).await;
    run.approve().await;
    assert_eq!(site.owner.load(Ordering::SeqCst), 0);
    let proof = run.verified().await;
    assert_eq!(proof["event_id"], EVENT);
    assert_eq!(proof["attendees"], json!([GUEST]));
    assert_eq!(proof["start"], START);
    assert_eq!(proof["time_zone"], ZONE);
    assert_eq!(proof["transaction_id"], proof["attempt"]);
    assert_eq!(proof["etag"], "W/\"m1\"");
    assert_eq!(proof["change_key"], "m1");
    assert!(!proof.to_string().contains("unrelated provider content"));
    assert_eq!(commitment(&run).await, "communicated");
    assert_eq!(site.posted.load(Ordering::SeqCst), 1);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_lost_response_reconciles_exactly_one_approved_event_without_reposting(
    pool: sqlx::PgPool,
) {
    let (run, site) = arrange(pool, args(), StatusCode::GATEWAY_TIMEOUT, Graph::default()).await;
    run.approve().await;
    site.ambiguous.store(1, Ordering::SeqCst);
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("uncertain invitation")
    };
    assert_eq!(run.step().await, Step::Idle);
    assert_eq!(commitment(&run).await, "planned");
    let reconcile = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    for mode in [2, 3] {
        site.ambiguous.store(mode, Ordering::SeqCst);
        assert!(!reconcile().await.unwrap());
    }
    site.ambiguous.store(0, Ordering::SeqCst);
    for (path, value) in [
        ("/id", json!("Other")),
        ("/transactionId", json!(Uuid::new_v4())),
        (
            "/singleValueExtendedProperties/0/value",
            json!(Uuid::new_v4()),
        ),
        ("/organizer/emailAddress/address", json!(GUEST)),
        ("/subject", json!("Other")),
        ("/start/dateTime", json!("2045-01-17T14:30:00.0000000")),
        ("/originalStartTimeZone", json!("UTC")),
        ("/end/timeZone", json!(ZONE)),
        (
            "/attendees/0/emailAddress/address",
            json!("other@example.org"),
        ),
        ("/isCancelled", json!(true)),
        ("/hideAttendees", json!(false)),
        ("/isDraft", json!(true)),
        ("/type", json!("seriesMaster")),
    ] {
        *site.mismatch.lock().unwrap() = Some((path, value));
        assert!(!reconcile().await.unwrap(), "{path}");
    }
    *site.mismatch.lock().unwrap() = None;
    assert!(reconcile().await.unwrap());
    assert!(reconcile().await.is_err());
    assert_eq!(site.posted.load(Ordering::SeqCst), 1);
    assert_eq!(commitment(&run).await, "communicated");
    assert_eq!(
        run.receipt(attempt_id).await["transaction_id"],
        json!(attempt_id)
    );
    run.finish().await;
}

async fn held(pool: sqlx::PgPool, config: Graph) -> usize {
    let (run, site) = arrange(pool, args(), StatusCode::CREATED, config).await;
    run.approve().await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.posted.load(Ordering::SeqCst), 0);
    assert_eq!(commitment(&run).await, "withdrawn");
    site.schedules.load(Ordering::SeqCst)
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_conflict_stops_the_invitation(pool: sqlx::PgPool) {
    let checks = held(
        pool,
        Graph {
            busy: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(checks, 1);
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_wrong_owner_cannot_create_an_event(pool: sqlx::PgPool) {
    let checks = held(
        pool,
        Graph {
            wrong_owner: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(checks, 0, "wrong owner cannot query guests");
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_unsupported_zone_cannot_create_an_event(pool: sqlx::PgPool) {
    let checks = held(
        pool,
        Graph {
            unsupported_zone: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(checks, 0, "unsupported times do not disclose attendees");
}
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn graph_rejects_ambiguous_wall_clock_before_review(pool: sqlx::PgPool) {
    let mut input = args();
    input["start"] = json!("2045-11-05T01:15:00-04:00");
    input["end"] = json!("2045-11-05T01:45:00-04:00");
    let (run, site) = arrange(pool, input, StatusCode::CREATED, Graph::default()).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.owner.load(Ordering::SeqCst), 0);
}
