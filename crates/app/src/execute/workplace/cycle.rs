//! Loopback state for the same assignments under each provider combination.
use super::*;
use axum::{extract::Query, http::StatusCode};

pub(super) async fn employee(store: &Store, admin: &Human, name: &str) -> Human {
    let person = store.add_employee(admin, name).await.unwrap();
    let session = store.employee_session(admin, person.id).await.unwrap();
    store.authenticate(&session).await.unwrap()
}

pub(super) async fn deploy(store: &Store, admin: &Human, deployment: Deploy) -> Uuid {
    let seat = store.deploy(admin, deployment).await.unwrap();
    store
        .seat_budget(
            admin,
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

pub(super) async fn audience(
    store: &Store,
    requester: &Human,
    other: &Human,
    task: Uuid,
    shared: Option<&str>,
) {
    let view = store.detail(requester, task).await.unwrap();
    assert_eq!(view.shared_result.as_deref(), shared);
    assert!(
        view.receipts.is_empty()
            && view.outcome.is_none()
            && view.review.is_none()
            && !view.can_review
    );
    assert!(matches!(
        store.detail(other, task).await,
        Err(Error::NotFound)
    ));
}

pub(super) async fn accounting(
    pool: &sqlx::PgPool,
    task: Uuid,
    owner: Uuid,
    digest: &str,
    verified: i64,
    transferred: bool,
) {
    let attempts: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),
                count(*) FILTER(WHERE a.outcome='verified' AND a.seat_id=$2 AND s.role_digest=$3),
                count(*) FILTER(WHERE a.outcome='rejected')
           FROM attempts a JOIN proposals p ON p.id=a.proposal_id
           JOIN seats s ON s.id=a.seat_id WHERE p.task_id=$1",
    )
    .bind(task)
    .bind(owner)
    .bind(digest)
    .fetch_one(pool)
    .await
    .unwrap();
    let retry = i64::from(!transferred);
    assert_eq!(attempts, (verified + retry, verified, retry));
    let calls: (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),
                count(*) FILTER(WHERE c.status='success' AND c.input_tokens=50 AND c.output_tokens=10),
                count(DISTINCT r.seat_id)
           FROM model_calls c JOIN model_reservations r ON r.id=c.reservation_id WHERE r.task_id=$1",
    )
    .bind(task)
    .fetch_one(pool)
    .await
    .unwrap();
    // Each task has one interrupted step, each supported action, and a final review.
    assert_eq!(
        calls,
        (verified + 2, verified + 2, 1 + i64::from(transferred))
    );
}

#[derive(Default)]
pub(super) struct Inbox {
    pub remittance: bool,
    pub draft: bool,
    pub ambiguous_file: bool,
    pub checklist_revision: Option<&'static str>,
}

// Count only the 24 assignments with a commitment. Separate negative
// probes deliberately send additional refused requests.
pub(super) async fn interventions(pool: &sqlx::PgPool, admin: &Human) {
    let events: Vec<(String, i64)> = sqlx::query_as(
        "SELECT h.event,count(*) FROM history h
         JOIN commitment_tasks c ON c.task_id=h.task_id
         WHERE h.actor_id=$1 GROUP BY h.event",
    )
    .bind(admin.id())
    .fetch_all(pool)
    .await
    .unwrap();
    let counts: BTreeMap<_, _> = events.into_iter().collect();
    for (event, expected) in [
        ("commitment.recorded", 24),
        ("task.retry_requested", 16),
        ("task.transferred", 8),
        ("effect.approved", 16),
        ("effect.reconciled", 13),
        ("task.outcome_verified", 24),
    ] {
        assert_eq!(counts.get(event), Some(&expected), "{event}");
    }
}

pub(super) fn workplace(inbox: Arc<Mutex<Inbox>>) -> Router {
    let mut app = Router::new().route("/model", post(model));
    for (graph, mail, file) in [
        (
            true,
            "/graph/v1.0/me/messages/remit-7",
            "/graph/v1.0/me/drive/items/check-7",
        ),
        (
            false,
            "/gmail/v1/users/me/messages/remit-7",
            "/drive/v3/files/check-7",
        ),
    ] {
        let source = inbox.clone();
        app = app.route(
            mail,
            get(move |headers: HeaderMap| {
                assert_eq!(headers["cache-control"], "no-cache");
                let (delivered, draft) = {
                    let inbox = source.lock().unwrap();
                    (inbox.remittance, inbox.draft)
                };
                async move {
                    if !delivered && !draft {
                        return Err(StatusCode::NOT_FOUND);
                    }
                    let text = "Remittance for invoice INV-7 received.";
                    Ok(Json(if graph {
                        json!({"id":"remit-7","isDraft":!delivered,"body":{"content":text}})
                    } else {
                        json!({"id":"remit-7","labelIds":[if delivered {"INBOX"} else {"DRAFT"}],"snippet":text})
                    }))
                }
            }),
        );
        let source = inbox.clone();
        app = app.route(file, get(move |headers: HeaderMap, Query(params): Query<BTreeMap<String, String>>| {
            assert_eq!(headers["cache-control"], "no-cache");
            let (revision, ambiguous) = {
                let data = source.lock().unwrap();
                (data.checklist_revision, data.ambiguous_file)
            };
            async move {
                let mut item = json!({"id":"check-7","name":"Onboarding checklist","permissions":["provider-private"]});
                if graph {
                    assert_eq!(params.len(), 1);
                    assert_eq!(params["$select"], "id,name,size,eTag,file,folder,package,remoteItem,deleted");
                    item["file"] = json!({"mimeType":"text/plain"});
                    item["eTag"] = json!(revision.unwrap_or("1"));
                    if revision.is_none() && ambiguous {
                        item["@removed"] = json!({"reason":"deleted"});
                    } else if revision.is_none() {
                        item["deleted"] = json!({});
                    }
                } else {
                    // This approved checklist lives in a shared drive. Drive v3
                    // can mask it as missing unless the caller supports both kinds.
                    if params.get("supportsAllDrives").map(String::as_str) != Some("true") {
                        return Err(StatusCode::NOT_FOUND);
                    }
                    assert_eq!(params.len(), 2);
                    assert_eq!(params["fields"], "id,name,size,version,mimeType,trashed,shortcutDetails");
                    item["mimeType"] = json!("text/plain");
                    item["version"] = json!(revision.unwrap_or("1"));
                    item["trashed"] = json!(revision.is_none() && !ambiguous);
                    if revision.is_none() && ambiguous {
                        item["mimeType"] = json!("application/vnd.google-apps.drive-sdk");
                    }
                }
                Ok(Json(item))
            }
        }));
    }
    app
}

// Scripted by role, not by an expected report supplied in the task. Only
// the request can map a checklist revision to a permitted calendar label.
async fn model(Json(body): Json<Value>) -> Json<Value> {
    let plan: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let request = &plan["request"];
    if request.get("steps").is_some() {
        // The independent refused-write probes specify their exact payload.
        return fixture_model(Json(body)).await;
    }
    assert!(request.get("report").is_none());
    let observations = plan["observations"].as_array().unwrap();
    let propose = |capability: &str, arguments: Value| {
        let grant = &plan["allowed_tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["grant"]["capability"] == capability)
            .unwrap()["grant"];
        json!({"kind":"propose","effect":{"capability":capability,
            "target":{"connection":grant["connection"],"resource":grant["resource"]},"arguments":arguments}})
    };
    let outcome = |report: &str| {
        json!({"kind":"outcome","report":report,
        "evidence":observations.iter().map(|item| item["attempt_id"].clone()).collect::<Vec<_>>()})
    };
    let next = match (
        plan["role"]["role"].as_str().unwrap(),
        observations.as_slice(),
    ) {
        ("billing", []) => propose("mail.message.read", json!({})),
        ("billing", [mail]) => {
            let message = &mail["evidence"];
            let text = message
                .pointer("/body/content")
                .unwrap_or(&message["snippet"]);
            assert_eq!(
                *text,
                format!(
                    "Remittance for invoice {} received.",
                    request["invoice"].as_str().unwrap()
                )
            );
            outcome(text.as_str().unwrap())
        }
        ("customer-success", []) => {
            propose("tracker.issue.rename", json!({"title":request["handoff"]}))
        }
        ("customer-success", [ticket]) => {
            let item = &ticket["evidence"];
            let title = item
                .pointer("/fields/summary")
                .or_else(|| item.pointer("/data/issueUpdate/issue/title"))
                .unwrap_or(&item["title"]);
            assert_eq!(*title, request["handoff"]);
            outcome(title.as_str().unwrap())
        }
        ("operations", []) => propose("file.metadata.read", json!({})),
        ("operations", [_] | [_, _]) => {
            let file = observations
                .iter()
                .find(|row| row["effect"]["capability"] == "file.metadata.read")
                .unwrap();
            let item = &file["evidence"];
            let revision = item
                .get("eTag")
                .unwrap_or(&item["version"])
                .as_str()
                .unwrap();
            let title = request["title_by_revision"][revision].as_str().unwrap();
            match observations
                .iter()
                .find(|row| row["effect"]["capability"] == "calendar.event.rename")
            {
                None => propose("calendar.event.rename", json!({"title":title})),
                Some(event) => {
                    let item = &event["evidence"];
                    assert_eq!(item.get("subject").unwrap_or(&item["summary"]), title);
                    outcome(title)
                }
            }
        }
        _ => panic!("unexpected role or evidence"),
    };
    Json(json!({"choices":[{"message":{"content":next.to_string()}}],
        "usage":{"prompt_tokens":50,"completion_tokens":10,"total_tokens":60}}))
}
