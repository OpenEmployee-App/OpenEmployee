use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, header},
    response::{Html, IntoResponse},
    routing::get,
};
use openemployee_domain::{
    Grant, Mode, RolePack,
    browser::{BrowserGuide, Control, CountRange, DateRange, Form},
    integrations::{DataRule, ModelProfile},
};
use openemployee_store::{
    Deploy, NewConnection, RegisterModel, WorkspaceCodeGrant, WorkspaceProvider,
};
use std::sync::{Arc, Mutex};

const HOST: &str = "invoice-portal";
const CHANGED: &str = include_str!("../../../../fixtures/portal/changed.html");
const CHOICES: &str = include_str!("../../../../fixtures/portal/choice-changed.html");
const DELIVERY: &str = include_str!("../../../../fixtures/portal/delivery-changed.html");
const COUNTS: &str = r#"<form action="/stock/1043" method="post"><button>Record count</button>
  <input type="number" name="quantity" min="0" max="80"></form>
<form action="/stock/1042" method="post"><button>Record count</button>
  <input type="number" name="quantity" min="0" max="48" value="17"></form>"#;

#[derive(Default)]
struct Portal {
    stale: bool,
    writes: usize,
    verified: bool,
    readback: &'static str,
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn portal_rechecks_the_exact_record_after_wake_and_requires_readback(pool: sqlx::PgPool) {
    exercise_portal(pool, Control::Text).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn portal_choices_require_the_exact_approved_option_and_readback(pool: sqlx::PgPool) {
    exercise_portal(pool, Control::SingleChoice).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn portal_delivery_requires_confirmation_a_current_window_and_exact_readback(
    pool: sqlx::PgPool,
) {
    exercise_portal(pool, Control::Date).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn count_needs_exact_confirmation_live_bounds_and_numeric_proof(pool: sqlx::PgPool) {
    exercise_portal(pool, Control::Count).await;
}

async fn exercise_portal(pool: sqlx::PgPool, control: Control) {
    let choice = control == Control::SingleChoice;
    let date = control == Control::Date;
    let count = control == Control::Count;
    let confirm = date || count;
    let page = match control {
        Control::Text => CHANGED,
        Control::SingleChoice => CHOICES,
        Control::Date => DELIVERY,
        Control::Count => COUNTS,
    };
    let (path, readback, field, value, label) = if count {
        (
            "/stock/1042",
            "/counts/1042",
            "quantity",
            "42",
            "Record count",
        )
    } else if date {
        (
            "/orders/1042",
            "/dispatch/1042",
            "delivery_date",
            "2028-02-29",
            "Confirm arrival",
        )
    } else {
        (
            "/invoices/1042",
            "/records/1042",
            "status",
            "matched",
            if choice {
                "Record match"
            } else {
                "Confirm match"
            },
        )
    };
    let approved = move || if count { json!(42) } else { json!(value) };
    let operation: Operation = serde_json::from_str(if count {
        r#"{"capability":"stock.count.set","method":"post","resource_depth":1,
        "path":[{"kind":"literal","text":"stock"},{"kind":"resource"}],
        "arguments":{"quantity":{"kind":"integer","required":true,"allowed":[42]}},
        "body":{"quantity":{"$arg":"quantity"}},
        "verification":{"kind":"readback","path":[{"kind":"literal","text":"counts"},{"kind":"resource"}],
        "pointer":"/quantity","argument":"quantity"}}"#
    } else if date {
        include_str!("../../../../fixtures/portal/delivery-operation.json")
    } else {
        include_str!("../../../../fixtures/portal/operation.json")
    })
    .unwrap();
    let capability = operation.capability.clone();
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Invoice portal", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Finance").await.unwrap();
    let mut role: RolePack = serde_json::from_str(if count {
        r#"{"schema_version":1,"role":"stock-coordinator","title":"Stock coordinator",
            "mission":"Record a verified physical count.",
            "duties":[{"id":"count","description":"Record one approved count.",
                       "evidence":["The stock record shows the approved quantity."]}],
            "capabilities":["stock.count.set","workspace.browser"]}"#
    } else if date {
        include_str!("../../../../fixtures/portal/delivery-role.json")
    } else {
        include_str!("../../../../fixtures/portal/role.json")
    })
    .unwrap();
    role.browser_guides.push(BrowserGuide {
        duty: role.duties[0].id.clone(),
        capability: capability.clone(),
        field: field.into(),
        control,
        submit_labels: if count {
            vec!["Save count".into(), "Record count".into()]
        } else if date {
            vec!["Save delivery date".into(), "Confirm arrival".into()]
        } else {
            vec!["Confirm match".into(), "Record match".into()]
        },
    });
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let portal = Arc::new(Mutex::new(Portal::default()));
    let read = portal.clone();
    let write = portal.clone();
    let proof = portal.clone();
    let api = Router::new()
        .route(
            path,
            get(move || async move {
                let version = if read.lock().unwrap().stale {
                    "\"v2\""
                } else {
                    "\"v1\""
                };
                ([(header::ETAG, version)], Html(page))
            })
            .post(move |headers: HeaderMap, body: String| async move {
                assert_eq!(headers[header::IF_MATCH], "\"v1\"");
                assert_eq!(
                    headers[header::CONTENT_TYPE],
                    "application/x-www-form-urlencoded"
                );
                assert_eq!(body, format!("{field}={value}"));
                write.lock().unwrap().writes += 1;
                "accepted"
            }),
        )
        .route(
            readback,
            get(move |headers: HeaderMap| async move {
                let previous = if count {
                    json!(17)
                } else if date {
                    json!("2028-03-02")
                } else {
                    json!("pending")
                };
                assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
                assert_eq!(headers[header::ACCEPT], "application/json");
                let proof = proof.lock().unwrap();
                let mut record = json!({"id":"1042",
                    (field):if proof.verified {approved()}else{previous},
                    "private_notes":"unrelated context must not enter the receipt"});
                match proof.readback {
                    "wrong_type" => record[field] = if count { json!("42") } else { json!(42) },
                    "other" => record["id"] = json!("1043"),
                    "missing" => {
                        record.as_object_mut().unwrap().remove("id");
                    }
                    "duplicate" => {
                        let raw = format!(r#"{{"id":"1043",{}"#, &record.to_string()[1..]);
                        return ([(header::CONTENT_TYPE, "application/json")], raw).into_response();
                    }
                    "partial" => {
                        return (axum::http::StatusCode::PARTIAL_CONTENT, Json(record))
                            .into_response();
                    }
                    _ => {}
                }
                Json(record).into_response()
            }),
        );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", socket.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(socket, api).await.unwrap() });
    let model = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Unused fixture model".into(),
                    endpoint: endpoint.clone(),
                    model: "fixture".into(),
                    data: DataRule::AllAuthorized,
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    teams: Default::default(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let connector = store
        .register_connection(
            &admin,
            NewConnection {
                team_id: Some(team.id),
                label: "Portal".into(),
                provider: "browser.form".into(),
                endpoint,
                credential: None,
                operations: vec![operation],
            },
            None,
        )
        .await
        .unwrap();
    let binding = store
        .allow_binding(
            &admin,
            team.id,
            Grant {
                capability: capability.clone(),
                connection: connector.id,
                resource: "1042".into(),
                include_children: false,
                require_review: !confirm,
                expires_at: None,
                arguments: Default::default(),
            },
        )
        .await
        .unwrap();
    let seat = store
        .deploy(
            &admin,
            Deploy {
                team_id: team.id,
                name: "Billing".into(),
                role: role.role,
                digest,
                mode: Mode::Supervised,
                primary: model.id,
                fallback: None,
                bindings: [binding].into(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    if confirm {
        // Isolate the confirmation rule from supervised mode and the grant.
        // Model replay qualification is outside this simulated browser fixture.
        sqlx::query("UPDATE seats SET mode='autonomous' WHERE id=$1")
            .bind(seat)
            .execute(store.postgres())
            .await
            .unwrap();
    }
    store
        .configure_workspace_host(HOST, WorkspaceProvider::Libvirt, 1, 300)
        .await
        .unwrap();
    store
        .grant_workspace_browser(
            &admin,
            seat,
            WorkspaceCodeGrant {
                host: HOST.into(),
                enabled: true,
            },
        )
        .await
        .unwrap();
    let mut controller = store
        .workspace_controller(HOST, WorkspaceProvider::Libvirt)
        .await
        .unwrap();
    if confirm {
        let tools = store
            .seat_tools(&admin, seat, Default::default())
            .await
            .unwrap();
        let [tool] = tools.items.as_slice() else {
            panic!("expected one portal tool")
        };
        assert_eq!(tool.review, "required");
    }
    let runtime = Runtime::new(Duration::from_secs(3)).unwrap();
    for case in [
        "ambiguous",
        "wrong_control",
        "missing_code",
        "outside_window",
        "stale",
        "expired",
        "uncertain",
        "verified",
    ] {
        if (!choice && case == "missing_code") || (!confirm && case == "outside_window") {
            continue;
        }
        portal.lock().unwrap().stale = false;
        let task = store
            .submit(&admin, seat, "Update record 1042", json!({}), case)
            .await
            .unwrap();
        // Housekeeping can briefly hold the claim transaction after a long
        // shared fixture run. Retry the bounded local claim instead of
        // turning that transient wait into an unrelated panic.
        let mut lease = None;
        for _ in 0..20 {
            lease = store.claim_live().await.unwrap();
            if lease.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let lease = lease.expect("fixture task was not claimable after the bounded wait");
        assert_eq!(lease.task_id(), task.id);
        let effect=serde_json::from_value(json!({"capability":capability,"target":{"connection":connector.id,"resource":"1042"},"arguments":{(field):approved()}})).unwrap();
        let proposal = store.propose(&lease, effect).await.unwrap();
        assert!(matches!(
            store.prepare_live(&lease, proposal).await.unwrap(),
            Preparation::WaitingReview
        ));
        assert!(controller.next().await.unwrap().is_none());
        let pending = store.detail(&admin, task.id).await.unwrap().review.unwrap();
        store
            .approve(&admin, proposal, &pending.digest)
            .await
            .unwrap();
        assert!(matches!(
            runtime.step(&store, None).await.unwrap(),
            Step::Held { .. }
        ));
        if case == "ambiguous" {
            let boot = controller.next().await.unwrap().unwrap();
            controller.finish(&boot, true).await.unwrap();
        }
        let job = controller.browser_job().await.unwrap().unwrap();
        assert_eq!(job.page, page);
        let record = Form {
            action: path.into(),
            field: field.into(),
            submit_label: label.into(),
            choices: if case == "missing_code" {
                Some(vec!["pending".into(), "review".into()])
            } else if !confirm && choice != (case == "wrong_control") {
                Some(vec!["matched".into(), "pending".into()])
            } else {
                None
            },
            date: (date && case != "wrong_control").then(|| DateRange {
                min: if case == "outside_window" {
                    "2028-03-01"
                } else {
                    "2028-02-29"
                }
                .into(),
                max: "2028-03-04".into(),
            }),
            count: (count && case != "wrong_control").then_some(CountRange {
                min: 0,
                max: if case == "outside_window" { 40 } else { 48 },
            }),
        };
        let mut other = record.clone();
        if case != "ambiguous" {
            other.action = path.replace("1042", "1043");
        }
        controller
            .finish_browser(job, &[other, record])
            .await
            .unwrap();
        assert_eq!(
            store.workspace(&admin, seat).await.unwrap().active_leases,
            0
        );
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT page IS NULL FROM workspace_browser_jobs WHERE proposal_id=$1"
            )
            .bind(proposal)
            .fetch_one(store.postgres())
            .await
            .unwrap()
        );
        if matches!(
            case,
            "ambiguous" | "wrong_control" | "missing_code" | "outside_window"
        ) {
            assert!(store.claim_live().await.unwrap().is_none());
            assert_eq!(portal.lock().unwrap().writes, 0);
            continue;
        }
        if case == "stale" {
            portal.lock().unwrap().stale = true;
        }
        if case == "expired" {
            sqlx::query("UPDATE approvals SET expires_at=clock_timestamp()-interval '1 second' WHERE proposal_id=$1")
                .bind(proposal).execute(store.postgres()).await.unwrap();
        }
        if case == "verified" {
            portal.lock().unwrap().verified = true;
        }
        let result = runtime.step(&store, None).await.unwrap();
        match case {
            "stale" | "expired" => {
                assert!(matches!(
                    result,
                    Step::Held { .. } | Step::AwaitingApproval { .. }
                ));
                assert_eq!(portal.lock().unwrap().writes, 0);
            }
            "uncertain" => {
                let Step::Reconciliation { attempt_id, .. } = result else {
                    panic!("missing reconciliation: {result:?}")
                };
                assert_eq!(portal.lock().unwrap().writes, 1);
                assert!(matches!(
                    runtime.step(&store, None).await.unwrap(),
                    Step::Idle
                ));
                portal.lock().unwrap().verified = true;
                for reason in ["other", "missing", "duplicate", "partial", "wrong_type"] {
                    portal.lock().unwrap().readback = reason;
                    assert!(
                        !runtime
                            .reconcile(&store, &admin, attempt_id, None)
                            .await
                            .unwrap(),
                        "invalid {reason} readback confirmed this change"
                    );
                    assert_eq!(portal.lock().unwrap().writes, 1);
                }
                portal.lock().unwrap().readback = "";
                assert!(
                    runtime
                        .reconcile(&store, &admin, attempt_id, None)
                        .await
                        .unwrap()
                );
                let receipt: Value =
                    sqlx::query_scalar("SELECT evidence FROM receipts WHERE attempt_id=$1")
                        .bind(attempt_id)
                        .fetch_one(store.postgres())
                        .await
                        .unwrap();
                assert_eq!(receipt, json!({"id":"1042",(field):approved()}));
                assert_eq!(portal.lock().unwrap().writes, 1);
                let resumed = store.claim_live().await.unwrap().unwrap();
                store.hold(&resumed, "fixture_completed").await.unwrap();
            }
            _ => {
                assert!(matches!(result, Step::Verified { .. }), "{result:?}");
                assert_eq!(portal.lock().unwrap().writes, 2);
            }
        }
    }
    server.abort();
}
