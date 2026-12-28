use super::*;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use std::collections::BTreeMap;

const SALES: &str = include_str!("../../../../../../fixtures/roles/sales-operations.json");
const SF_ID: &str = "006Ab000001XYzaIAG";
pub(super) const SF_OWNER: &str = "005Ab000001PqaSIAS";
pub(super) const HS_OWNER: &str = "901";
const SF_PREVIOUS: &str = "005Ab000001PqaRIAS";
const HS_ID: &str = "701";
const FIRST: &str = "2026-03-15T10:00:00.000+0000";
const FORECAST: &str = "2026-03-15T10:02:00Z";
const WON: &str = "2026-03-15T10:03:00Z";
const HANDED_OFF: &str = "2026-03-15T10:04:00Z";

#[derive(Default)]
struct Record {
    body: Value,
    writes: Vec<Value>,
    reads: usize,
    timeout: bool,
    revoke_during_read: Option<Uuid>,
    expire_during_read: bool,
}

#[derive(Clone)]
struct Provider {
    sf: bool,
    data: Arc<Mutex<Record>>,
    pool: sqlx::PgPool,
}

fn record(sf: bool) -> Value {
    if sf {
        json!({"attributes":{"type":"Opportunity"},"Id":SF_ID,"OwnerId":SF_PREVIOUS,
            "IsClosed":false,"IsWon":false,"LastModifiedDate":FIRST,"CloseDate":"2027-04-10",
            "OpenEmployee_Signed_Order__c":null,"OpenEmployee_Handoff__c":null,"Amount":84599,
            "Description":"private notes"})
    } else {
        json!({"id":HS_ID,"archived":false,"updatedAt":ORIGINAL,"properties":{
            "hs_object_id":HS_ID,"hubspot_owner_id":null,"closedate":"2027-04-10T00:00:00.000Z",
            "hs_is_closed":"false","hs_is_closed_won":"false","amount":"84599",
            "openemployee_signed_order":null,"openemployee_handoff":null,"description":"private notes"}})
    }
}

async fn get_record(
    State(provider): State<Provider>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
) -> Json<Value> {
    authenticated_call(&headers);
    let (body, revoke, expire) = {
        let mut data = provider.data.lock().unwrap();
        data.reads += 1;
        (
            data.body.clone(),
            data.revoke_during_read.take(),
            data.expire_during_read,
        )
    };
    let closed = body["IsClosed"] == true || body["properties"]["hs_is_closed"] == "true";
    if provider.sf {
        let fields = if closed {
            "Id,IsClosed,IsWon,LastModifiedDate,OpenEmployee_Signed_Order__c,OpenEmployee_Handoff__c"
        } else {
            "Id,OwnerId,CloseDate,IsClosed,IsWon,LastModifiedDate"
        };
        assert_eq!(query, BTreeMap::from([("fields".into(), fields.into())]));
    } else {
        let fields = if closed {
            "hs_is_closed,hs_is_closed_won,openemployee_signed_order,openemployee_handoff"
        } else {
            "hubspot_owner_id,closedate,hs_is_closed,hs_is_closed_won"
        };
        assert_eq!(
            query,
            BTreeMap::from([
                ("properties".into(), fields.into()),
                ("archived".into(), "false".into())
            ])
        );
    }
    if let Some(connection) = revoke {
        sqlx::query("UPDATE eligible_bindings SET enabled=false WHERE connection_id=$1 AND capability='crm.opportunity.assign'")
            .bind(connection).execute(&provider.pool).await.unwrap();
    }
    if expire {
        sqlx::query(
            "UPDATE approvals SET expires_at=clock_timestamp() WHERE proposal_id IN
            (SELECT id FROM proposals WHERE state='dispatching')",
        )
        .execute(&provider.pool)
        .await
        .unwrap();
    }
    Json(body)
}

async fn update(
    State(provider): State<Provider>,
    headers: HeaderMap,
    Query(query): Query<BTreeMap<String, String>>,
    Json(body): Json<Value>,
) -> Response {
    authenticated_call(&headers);
    assert!(query.is_empty(), "read fields must not alter a PATCH");
    let mut data = provider.data.lock().unwrap();
    data.writes.push(body.clone());
    let (name, key, expected, version, minute) = match data.writes.len() {
        1 => (
            "OwnerId",
            "hubspot_owner_id",
            if provider.sf { SF_OWNER } else { HS_OWNER },
            UPDATED,
            "00",
        ),
        2 => (
            "CloseDate",
            "closedate",
            if provider.sf {
                "2027-04-28"
            } else {
                "2027-04-28T00:00:00.000Z"
            },
            FORECAST,
            "01",
        ),
        3 => (
            "OpenEmployee_Handoff__c",
            "openemployee_handoff",
            "F-81",
            HANDED_OFF,
            "03",
        ),
        _ => panic!("unexpected second business effect"),
    };
    if provider.sf {
        assert_eq!(
            headers["if-unmodified-since"],
            format!("Sun, 15 Mar 2026 10:{minute}:00 GMT")
        );
        assert_eq!(body, json!({(name):expected}));
        data.body[name] = json!(expected);
        data.body["LastModifiedDate"] = json!(version);
    } else {
        assert!(!headers.contains_key("if-unmodified-since"));
        assert_eq!(body, json!({"properties":{(key):expected}}));
        data.body["properties"][key] = json!(expected);
        data.body["updatedAt"] = json!(version);
    }
    if data.timeout {
        // The upstream committed, the gateway timed out, and an inconsistent
        // replica briefly answers for a different deal with the same owner.
        data.body["id"] = json!("702");
        return StatusCode::GATEWAY_TIMEOUT.into_response();
    }
    if provider.sf {
        StatusCode::NO_CONTENT.into_response()
    } else {
        Json(data.body.clone()).into_response()
    }
}

async fn pending_read(pool: sqlx::PgPool, sf: bool, recipient: &str) -> (Run, Arc<Mutex<Record>>) {
    let data = Arc::new(Mutex::new(Record {
        body: record(sf),
        ..Default::default()
    }));
    let (preset, prefix, route, id, previous, stamp) = if sf {
        (
            Preset::Salesforce,
            "/services/data/v62.0",
            format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
            SF_ID,
            SF_PREVIOUS,
            FIRST,
        )
    } else {
        (
            Preset::Hubspot,
            "/crm/v3",
            format!("/crm/v3/objects/deals/{HS_ID}"),
            HS_ID,
            "unassigned",
            ORIGINAL,
        )
    };
    let router = Router::new()
        .route(&route, get(get_record).patch(update))
        .with_state(Provider {
            sf,
            data: data.clone(),
            pool: pool.clone(),
        });
    let run=Run::start(pool,router,preset,prefix,SALES,id,json!([
        {"capability":"crm.opportunity.read","resource":id,"arguments":{}},
        {"capability":"crm.opportunity.assign","resource":id,"arguments":{"owner":recipient,"previous_owner":previous,"updated_at":stamp}},
        {"capability":"crm.forecast.update","resource":id,"arguments":{"previous_close_date":"2027-04-10","close_date":"2027-04-28","updated_at":UPDATED}},
        {"capability":"crm.order.handoff","resource":id,"arguments":{"order":"SO-77","handoff":"F-81","updated_at":WON}}
    ])).await;
    (run, data)
}

async fn arrange(pool: sqlx::PgPool, sf: bool, recipient: &str) -> (Run, Arc<Mutex<Record>>) {
    let (run, data) = pending_read(pool, sf, recipient).await;
    let (id, previous, stamp) = if sf {
        (SF_ID, SF_PREVIOUS, FIRST)
    } else {
        (HS_ID, "unassigned", ORIGINAL)
    };
    assert_eq!(
        run.verified().await,
        json!({"id":id,"owner":previous,"updated_at":stamp,
        "close_date":"2027-04-10","date_only":true,"closed":false,"won":false})
    );
    (run, data)
}

async fn cycle(pool: sqlx::PgPool, sf: bool) -> Vec<Value> {
    let (id, owner) = if sf {
        (SF_ID, SF_OWNER)
    } else {
        (HS_ID, HS_OWNER)
    };
    let (run, data) = arrange(pool, sf, owner).await;
    run.approve().await;
    assert!(data.lock().unwrap().writes.is_empty());
    assert_eq!(
        run.verified().await,
        json!({"id":id,"owner":owner,"updated_at":UPDATED})
    );
    run.approve().await;
    assert_eq!(
        run.verified().await,
        json!({"id":id,"close_date":"2027-04-28","updated_at":FORECAST})
    );
    sign_order(&data, sf);
    run.approve().await;
    assert_eq!(
        run.verified().await,
        json!({"id":id,"order":"SO-77","handoff":"F-81","updated_at":HANDED_OFF})
    );
    run.finish().await;
    let current = data.lock().unwrap();
    assert_eq!(current.reads, 7);
    current.writes.clone()
}

fn sign_order(data: &Mutex<Record>, sf: bool) {
    // Only the independent deal desk records signature and closes the deal.
    let mut current = data.lock().unwrap();
    let b = &mut current.body;
    if sf {
        b["IsClosed"] = json!(true);
        b["IsWon"] = json!(true);
        b["LastModifiedDate"] = json!(WON);
        b["OpenEmployee_Signed_Order__c"] = json!("SO-77");
    } else {
        b["properties"]["hs_is_closed"] = json!("true");
        b["properties"]["hs_is_closed_won"] = json!("true");
        b["properties"]["openemployee_signed_order"] = json!("SO-77");
        b["updatedAt"] = json!(WON);
    }
}

enum Stage {
    Forecast,
    Handoff,
}

async fn interrupt_after_assignment(pool: sqlx::PgPool, sf: bool, stage: Stage) {
    let (deal, owner, version, route) = if sf {
        (
            SF_ID,
            SF_OWNER,
            "LastModifiedDate",
            format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
        )
    } else {
        (
            HS_ID,
            HS_OWNER,
            "updatedAt",
            format!("/crm/v3/objects/deals/{HS_ID}"),
        )
    };
    let (run, data) = arrange(pool, sf, owner).await;
    run.approve().await;
    assert_eq!(
        run.verified().await,
        json!({"id":deal,"owner":owner,"updated_at":UPDATED})
    );
    run.approve().await;
    let forecast = json!({"id":deal,"close_date":"2027-04-28","updated_at":FORECAST});
    let (prior, expected, count) = match stage {
        Stage::Forecast => (UPDATED, forecast, 2),
        Stage::Handoff => {
            assert_eq!(run.verified().await, forecast);
            sign_order(&data, sf);
            run.approve().await;
            (
                WON,
                json!({"id":deal,"order":"SO-77","handoff":"F-81","updated_at":HANDED_OFF}),
                3,
            )
        }
    };
    let (runtime, db, id) = run.interrupted(2, &route).await;
    let post = std::mem::replace(&mut data.lock().unwrap().body[version], json!(prior));
    assert!(
        !runtime
            .reconcile(&db, &run.admin, id, Some(&run.key))
            .await
            .unwrap()
    );
    data.lock().unwrap().body[version] = post;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, &route).await,
        expected
    );
    assert_eq!(data.lock().unwrap().writes.len(), count);
}

write_faults!(write_salesforce_assign, "crm.opportunity.assign", |pool| {
    let (run, _) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    (
        run,
        2,
        format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
    )
});

write_faults!(write_salesforce_forecast, "crm.forecast.update", |pool| {
    let (run, _) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], UPDATED);
    run.approve().await;
    (
        run,
        2,
        format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
    )
});

write_faults!(write_salesforce_handoff, "crm.order.handoff", |pool| {
    let (run, data) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], UPDATED);
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], FORECAST);
    sign_order(&data, true);
    run.approve().await;
    (
        run,
        2,
        format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
    )
});

write_faults!(write_hubspot_assign, "crm.opportunity.assign", |pool| {
    let (run, _) = arrange(pool, false, HS_OWNER).await;
    run.approve().await;
    (run, 2, format!("/crm/v3/objects/deals/{HS_ID}"))
});

write_faults!(write_hubspot_forecast, "crm.forecast.update", |pool| {
    let (run, _) = arrange(pool, false, HS_OWNER).await;
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], UPDATED);
    run.approve().await;
    (run, 2, format!("/crm/v3/objects/deals/{HS_ID}"))
});

write_faults!(write_hubspot_handoff, "crm.order.handoff", |pool| {
    let (run, data) = arrange(pool, false, HS_OWNER).await;
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], UPDATED);
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], FORECAST);
    sign_order(&data, false);
    run.approve().await;
    (run, 2, format!("/crm/v3/objects/deals/{HS_ID}"))
});

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_interrupted_forecast_requires_a_new_version(pool: sqlx::PgPool) {
    interrupt_after_assignment(pool, true, Stage::Forecast).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_interrupted_handoff_requires_a_new_version(pool: sqlx::PgPool) {
    interrupt_after_assignment(pool, true, Stage::Handoff).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_interrupted_forecast_requires_a_new_version(pool: sqlx::PgPool) {
    interrupt_after_assignment(pool, false, Stage::Forecast).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_interrupted_handoff_requires_a_new_version(pool: sqlx::PgPool) {
    interrupt_after_assignment(pool, false, Stage::Handoff).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_verifies_owner_forecast_and_signed_order_handoff(pool: sqlx::PgPool) {
    assert_eq!(
        cycle(pool, true).await,
        vec![
            json!({"OwnerId":SF_OWNER}),
            json!({"CloseDate":"2027-04-28"}),
            json!({"OpenEmployee_Handoff__c":"F-81"})
        ]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_verifies_owner_forecast_and_signed_order_handoff(pool: sqlx::PgPool) {
    assert_eq!(
        cycle(pool, false).await,
        vec![
            json!({"properties":{"hubspot_owner_id":HS_OWNER}}),
            json!({"properties":{"closedate":"2027-04-28T00:00:00.000Z"}}),
            json!({"properties":{"openemployee_handoff":"F-81"}})
        ]
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn stale_salesforce_version_stops_before_dispatch(pool: sqlx::PgPool) {
    let (run, data) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    data.lock().unwrap().body["LastModifiedDate"] = json!(UPDATED);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(data.lock().unwrap().writes.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn approval_expiring_during_preflight_stops_the_patch(pool: sqlx::PgPool) {
    let (run, data) = arrange(pool, false, HS_OWNER).await;
    run.approve().await;
    data.lock().unwrap().expire_during_read = true;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(data.lock().unwrap().writes.is_empty());
}

#[test]
fn protects_non_date_values_closed_opportunities_and_external_order_references() {
    use super::super::crm::{can_change, proof};
    let effect = |id: &str, cap: &str, args: Value| Effect {
        capability: cap.to_owned(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: id.into(),
        },
        arguments: serde_json::from_value(args).unwrap(),
    };
    let forecast = effect(
        HS_ID,
        "crm.forecast.update",
        json!({
        "updated_at":ORIGINAL,"previous_close_date":"2027-04-10","close_date":"2027-04-28"}),
    );
    for (path, value) in [
        ("/archived", json!(true)),
        ("/properties/closedate", json!("2027-04-10T14:30:00Z")),
        ("/properties/hs_is_closed", json!("true")),
        ("/properties/hs_object_id", json!("700")),
    ] {
        let mut edited = record(false);
        *edited.pointer_mut(path).unwrap() = value;
        assert!(!can_change(HUBSPOT, &edited, &forecast));
    }
    let handoff = effect(
        SF_ID,
        "crm.order.handoff",
        json!({"updated_at":WON,"order":"SO-77","handoff":"F-81"}),
    );
    let mut current = record(true);
    current["IsWon"] = json!(true);
    current["IsClosed"] = json!(true);
    current["LastModifiedDate"] = json!(WON);
    current["OpenEmployee_Signed_Order__c"] = json!("SO-77");
    assert!(can_change(SALESFORCE, &current, &handoff));
    for (path, value) in [
        ("/Id", json!("006Ab000001XYzbIAG")),
        ("/IsWon", json!(false)),
        ("/attributes/type", json!("Account")),
        ("/OpenEmployee_Signed_Order__c", json!("SO-90")),
        ("/OpenEmployee_Handoff__c", json!("F-77")),
    ] {
        let mut edited = current.clone();
        *edited.pointer_mut(path).unwrap() = value;
        assert!(!can_change(SALESFORCE, &edited, &handoff));
        edited["LastModifiedDate"] = json!(HANDED_OFF);
        assert!(proof(SALESFORCE, &edited, &handoff).is_none());
    }
    current
        .as_object_mut()
        .unwrap()
        .remove("OpenEmployee_Handoff__c");
    assert!(!can_change(SALESFORCE, &current, &handoff));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn revoked_during_preflight_cannot_reuse_prior_authority(pool: sqlx::PgPool) {
    let (run, data) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    data.lock().unwrap().revoke_during_read = Some(run.connection);
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let current = data.lock().unwrap();
    assert_eq!(current.reads, 2);
    assert!(current.writes.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_owner_outside_the_binding_never_reaches_the_provider(pool: sqlx::PgPool) {
    let (run, data) = arrange(pool, false, "902").await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let current = data.lock().unwrap();
    assert_eq!(current.reads, 1);
    assert!(current.writes.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_lost_hubspot_response_needs_exact_readback_and_never_a_second_patch(pool: sqlx::PgPool) {
    let (run, data) = arrange(pool, false, HS_OWNER).await;
    run.approve().await;
    data.lock().unwrap().timeout = true;
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("wrong deal must block")
    };
    let verify = || {
        run.runtime
            .reconcile(&run.store, &run.admin, attempt_id, Some(&run.key))
    };
    assert_eq!(run.step().await, Step::Idle);
    assert!(!verify().await.unwrap());
    {
        let mut current = data.lock().unwrap();
        current.body["id"] = json!(HS_ID);
        current.body["updatedAt"] = json!(ORIGINAL);
    }
    assert!(!verify().await.unwrap());
    data.lock().unwrap().body["updatedAt"] = json!(UPDATED);
    assert!(verify().await.unwrap());
    assert!(
        verify().await.is_err(),
        "a settled attempt cannot be reconciled twice"
    );
    assert_eq!(data.lock().unwrap().writes.len(), 1);
    assert_eq!(
        run.receipt(attempt_id).await,
        json!({"id":HS_ID,"owner":HS_OWNER,"updated_at":UPDATED})
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_denied_write_is_not_credited_or_repeated(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    run.deny_write(&format!(
        "/services/data/v62.0/sobjects/Opportunity/{SF_ID}"
    ))
    .await;
    assert_eq!(site.lock().unwrap().writes.len(), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_lost_reply_waits_for_complete_evidence_once(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    let route = &format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}");
    let id = run.lost_reply(route).await;
    assert_eq!(
        run.recover_once(&run.runtime, &run.store, id, 1, route)
            .await,
        json!({"id":SF_ID,"owner":SF_OWNER,"updated_at":UPDATED})
    );
    assert_eq!(site.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    let route = &format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}");
    let (runtime, db, id) = run.interrupted(2, route).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        json!({"id":SF_ID,"owner":SF_OWNER,"updated_at":UPDATED})
    );
    assert_eq!(site.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_revocation_during_preflight_fences_dispatch(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false, HS_OWNER).await;
    run.approve().await;
    run.revoke_preflight(&format!("/crm/v3/objects/deals/{HS_ID}"))
        .await;
    assert_eq!(site.lock().unwrap().writes.len(), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_interrupted_dispatch_rejects_late_and_partial_readbacks(pool: sqlx::PgPool) {
    let (run, site) = arrange(pool, false, HS_OWNER).await;
    run.approve().await;
    let route = &format!("/crm/v3/objects/deals/{HS_ID}");
    let (runtime, db, id) = run.interrupted(2, route).await;
    assert_eq!(
        run.recover_once(&runtime, &db, id, 1, route).await,
        json!({"id":HS_ID,"owner":HS_OWNER,"updated_at":UPDATED})
    );
    assert_eq!(site.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, true, SF_OWNER).await.0;
    let evidence = run
        .interrupted_read(
            1,
            &format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
            "crm.opportunity.read",
        )
        .await;
    assert_eq!(evidence["id"], SF_ID);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, data) = arrange(pool, true, SF_OWNER).await;
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], UPDATED);
    let assigned = data.lock().unwrap().body.clone();
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], FORECAST);
    let path = format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}");
    run.old_replica_after_write(1, &path, assigned).await;
    assert_eq!(data.lock().unwrap().writes.len(), 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, true, SF_OWNER).await.0;
    run.stale_read(
        1,
        &format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
        "/LastModifiedDate",
        json!("2026-03-15T09:59:00Z"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, true, SF_OWNER).await.0;
    let evidence = run
        .retry_worker_read(
            1,
            &format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
            "/Id",
            json!("006Ab000001XYzbIAG"),
        )
        .await;
    assert_eq!(evidence["id"], SF_ID);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn salesforce_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, true, SF_OWNER).await.0;
    run.revoke_read(
        1,
        &format!("/services/data/v62.0/sobjects/Opportunity/{SF_ID}"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false, HS_OWNER).await.0;
    let evidence = run
        .interrupted_read(
            1,
            &format!("/crm/v3/objects/deals/{HS_ID}"),
            "crm.opportunity.read",
        )
        .await;
    assert_eq!(evidence["id"], HS_ID);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_rejects_old_replica_after_write(pool: sqlx::PgPool) {
    let (run, data) = arrange(pool, false, HS_OWNER).await;
    run.approve().await;
    assert_eq!(run.verified().await["updated_at"], UPDATED);
    let path = format!("/crm/v3/objects/deals/{HS_ID}");
    run.old_replica_after_write(1, &path, record(false)).await;
    assert_eq!(data.lock().unwrap().writes.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_stale_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false, HS_OWNER).await.0;
    run.stale_read(
        1,
        &format!("/crm/v3/objects/deals/{HS_ID}"),
        "/updatedAt",
        json!("2026-03-15T09:59:00Z"),
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = pending_read(pool, false, HS_OWNER).await.0;
    let evidence = run
        .retry_worker_read(
            1,
            &format!("/crm/v3/objects/deals/{HS_ID}"),
            "/id",
            json!("702"),
        )
        .await;
    assert_eq!(evidence["id"], HS_ID);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn hubspot_withdrawal_during_worker_read(pool: sqlx::PgPool) {
    let run = pending_read(pool, false, HS_OWNER).await.0;
    run.revoke_read(1, &format!("/crm/v3/objects/deals/{HS_ID}"))
        .await;
}
