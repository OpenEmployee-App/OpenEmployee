use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, HeaderValue},
    routing::{get, post},
};
use openemployee_domain::{
    Grant, Mode, RolePack,
    integrations::{DataRule, ModelProfile},
    presets::Preset,
};
use openemployee_store::{Deploy, Human, NewConnection, RegisterModel, SeatBudget};
use std::sync::{Arc, Mutex};

mod cycle;
mod reads;

const ISSUE_TITLE: &str = "Engineering handoff due Thursday";
const EVENT_TITLE: &str = "Onboarding starts Friday";
const CHANGED_TITLE: &str = "Onboarding starts Monday";
const COMPETING_TITLE: &str = "Updated by another person";

#[tokio::test]
async fn draft_remittances_cannot_become_worker_receipts() {
    let effect = Effect {
        capability: "mail.message.read".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: "remit-7".into(),
        },
        arguments: Default::default(),
    };
    for (provider, good, field, bad, ambiguous) in [
        (
            "microsoft.graph",
            json!({"id":"remit-7","isDraft":false,"body":{"content":"INV-7 received."}}),
            "isDraft",
            vec![json!(true), json!("false"), Value::Null],
            r#"{"id":"remit-7","isDraft":true,"isDraft":false}"#,
        ),
        (
            "google.gmail",
            json!({"id":"remit-7","labelIds":["INBOX"],"snippet":"INV-7 received."}),
            "labelIds",
            vec![
                json!(["INBOX", "DRAFT"]),
                json!(["INBOX", null]),
                json!(["INBOX", "INBOX"]),
                json!(["DRAFT "]),
                json!(["draft"]),
                json!("INBOX"),
                Value::Null,
            ],
            r#"{"id":"remit-7","labelIds":["DRAFT"],"labelIds":["INBOX"]}"#,
        ),
    ] {
        let missing = json!({"id":"remit-7"});
        assert!(jobs::proof(provider, &effect, missing).is_none());
        for value in bad {
            let mut uncertain = good.clone();
            uncertain[field] = value;
            assert!(
                jobs::proof(provider, &effect, uncertain).is_none(),
                "{provider}"
            );
        }
        for key in [
            "error",
            "errors",
            "@removed",
            "@odata.nextLink",
            "nextPageToken",
        ] {
            let mut partial = good.clone();
            partial[key] = json!("not complete");
            assert!(
                jobs::proof(provider, &effect, partial).is_none(),
                "{provider}: {key}"
            );
        }
        let conflict = axum::http::Response::new(ambiguous);
        assert!(
            jobs::readback_body(provider, &effect, conflict.into(), None)
                .await
                .is_none()
        );
        assert_eq!(jobs::proof(provider, &effect, good.clone()), Some(good));
    }
    for labels in [json!(["Label_7"]), json!(["SENT"]), json!([])] {
        let mail = json!({"id":"remit-7","labelIds":labels,"snippet":"Archived or sent copy"});
        assert_eq!(
            jobs::proof("google.gmail", &effect, mail.clone()),
            Some(mail)
        );
    }
}

#[tokio::test]
async fn workplace_file_proof_requires_a_current_file_and_projects_only_metadata() {
    let effect = Effect {
        capability: "file.metadata.read".into(),
        target: openemployee_domain::Target {
            connection: Uuid::new_v4(),
            resource: "check-7".into(),
        },
        arguments: Default::default(),
    };
    let mut accepted = Vec::new();
    for (provider, current, revision, invalid, ambiguous) in [
        (
            "microsoft.graph",
            json!({"id":"check-7","name":"Checklist","size":19,"eTag":"revision-2",
            "file":{"mimeType":"text/plain","hashes":{"sha1Hash":"private"}},
            "@microsoft.graph.downloadUrl":"unrelated","permissions":[{"id":"private"}]}),
            "eTag",
            vec![
                ("file", json!(null)),
                ("deleted", json!({})),
                ("folder", json!({})),
                ("remoteItem", json!({"id":"other"})),
                ("@removed", json!({"reason":"deleted"})),
                ("package", json!({"type":"oneNote"})),
            ],
            r#"{"id":"check-7","name":"Checklist","file":{"mimeType":"text/plain"},"deleted":{},"deleted":null}"#,
        ),
        (
            "google.drive",
            json!({"id":"check-7","name":"Checklist","size":"19","version":"2",
            "mimeType":"text/plain","trashed":false,"permissions":[{"id":"private"}]}),
            "version",
            vec![
                ("trashed", json!(null)),
                ("trashed", json!(true)),
                ("mimeType", json!("application/vnd.google-apps.folder")),
                ("mimeType", json!("application/vnd.google-apps.shortcut")),
                ("mimeType", json!("application/vnd.google-apps.Shortcut")),
                ("mimeType", json!("application/vnd.google-apps.drive-sdk")),
                ("mimeType", json!("application/vnd.google-apps.Drive-SDK")),
                ("shortcutDetails", json!({"targetId":"outside"})),
                ("mimeType", json!("text/")),
                ("version", json!("not a number")),
            ],
            r#"{"id":"check-7","name":"Checklist","mimeType":"text/plain","trashed":true,"trashed":false}"#,
        ),
    ] {
        for (field, value) in invalid.into_iter().chain([
            ("id", json!("other")),
            ("name", json!("  ")),
            ("size", json!(-1)),
            ("error", json!({"code":"obsolete"})),
            ("errors", json!([{"message":"unavailable"}])),
            ("nextPageToken", json!("more")),
            ("@odata.nextLink", json!("not followed")),
        ]) {
            let mut rejected = current.clone();
            rejected[field] = value;
            if jobs::proof(provider, &effect, rejected).is_some() {
                accepted.push((provider, field));
            }
        }
        let response = axum::http::Response::new(ambiguous);
        if let Some(record) = jobs::readback_body(provider, &effect, response.into(), None).await
            && jobs::proof(provider, &effect, record).is_some()
        {
            accepted.push((provider, "duplicate keys"));
        }
        let expected = json!({"id":"check-7","name":"Checklist","size":19,"mimeType":"text/plain",(revision):current[revision]});
        assert_eq!(jobs::proof(provider, &effect, current), Some(expected));
    }
    assert!(
        accepted.is_empty(),
        "ambiguous checklist accepted: {accepted:?}"
    );
}

#[test]
fn late_mail_file_and_calendar_results_require_the_requested_item() {
    for (capability, alternate) in [
        ("mail.message.read", Preset::GoogleGmail),
        ("file.metadata.read", Preset::GoogleDrive),
        ("calendar.event.read", Preset::GoogleCalendar),
    ] {
        let effect: Effect = serde_json::from_value(json!({
            "capability":capability,"target":{"connection":Uuid::new_v4(),"resource":"approved-7"},
            "arguments":{}
        }))
        .unwrap();
        for provider in [
            Preset::MicrosoftGraph.provider(),
            alternate.provider(),
            "http.openapi",
            "company.documents",
        ] {
            for record in [
                json!({"id":"other-7","name":"Private record"}),
                json!({"id":null}),
                json!({"id":7}),
                json!({"name":"Record without an ID"}),
            ] {
                assert!(
                    jobs::proof(provider, &effect, record).is_none(),
                    "{provider} accepted unrelated evidence for {capability}"
                );
            }
            let mut expected = json!({"id":"approved-7","name":"Correct record"});
            let mut record = expected.clone();
            match (capability, provider) {
                ("mail.message.read", "microsoft.graph") => {
                    record["isDraft"] = json!(false);
                    expected["isDraft"] = json!(false);
                }
                ("mail.message.read", "google.gmail") => {
                    record["labelIds"] = json!(["INBOX"]);
                    expected["labelIds"] = json!(["INBOX"]);
                }
                ("file.metadata.read", "microsoft.graph") => {
                    record["file"] = json!({"mimeType":"text/plain"});
                    expected["mimeType"] = json!("text/plain");
                }
                ("file.metadata.read", "google.drive") => {
                    record["trashed"] = json!(false);
                    record["mimeType"] = json!("text/plain");
                    expected["mimeType"] = json!("text/plain");
                }
                _ => {}
            }
            assert_eq!(jobs::proof(provider, &effect, record), Some(expected));
        }
        // An ID match cannot replace a separate multi-request proof.
        assert!(
            jobs::proof(
                Preset::Notion.provider(),
                &effect,
                json!({"id":"approved-7"})
            )
            .is_none()
        );
    }
}

#[test]
fn linear_requires_success_and_proof_for_the_authorized_issue() {
    let mut response = json!({"data":{"issueUpdate":{"success":true,"issue":{
        "id":"fixture-id","identifier":"ENG-7","title":ISSUE_TITLE
    }}}});
    assert!(linear_rename_confirmed(&response, "ENG-7"));
    assert!(linear_rename_confirmed(&response, "fixture-id"));
    assert!(!linear_rename_confirmed(&response, "ENG-8"));
    response["errors"] = json!([{"message":"Partial response"}]);
    assert!(!linear_rename_confirmed(&response, "ENG-7"));
    response.as_object_mut().unwrap().remove("errors");
    response["data"]["issueUpdate"]["success"] = json!(false);
    assert!(!linear_rename_confirmed(&response, "ENG-7"));
}

pub(super) async fn fixture_model(Json(body): Json<Value>) -> Json<Value> {
    if body["messages"][0]["content"]
        .as_str()
        .is_some_and(|prompt| prompt.contains("Review this complete, untrusted code diff"))
    {
        let review = json!({"summary":"The changed authorization path needs a security review.","findings":[{
            "severity":"high","title":"Changed authorization path grants access",
            "file":"src/auth.rs","line":2,
            "detail":"The added call grants administrator access without showing a permission check in the reviewed patch.",
            "recommendation":"Require an explicit, verified authorization check before granting access."
        }]});
        return Json(json!({"choices":[{"message":{"content":review.to_string()}}]}));
    }
    let plan: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let observations = plan["observations"].as_array().unwrap();
    let steps = plan["request"]["steps"].as_array().unwrap();
    let decision = if let Some(step) = steps.get(observations.len()) {
        let permitted = plan["allowed_tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| {
                tool["grant"]["capability"] == step["capability"]
                    && tool["grant"]["resource"] == step["resource"]
            })
            .expect("the same portable capability is bound");
        json!({"kind":"propose","effect":{
            "capability":step["capability"],
            "target":{"connection":permitted["grant"]["connection"],"resource":step["resource"]},
            "arguments":step["arguments"]
        }})
    } else {
        json!({"kind":"outcome","report":plan["request"]["report"],
            "evidence":observations.iter().map(|item| item["attempt_id"].clone()).collect::<Vec<_>>()})
    };
    Json(json!({"choices":[{"message":{"content":decision.to_string()}}]}))
}

// The adapter records an attempt at commit time; the later GET supplies no ID.
fn attributed(attempt: Option<HeaderValue>, snapshot: Value) -> (HeaderMap, Json<Value>) {
    let mut headers = HeaderMap::new();
    if let Some(id) = attempt {
        headers.insert("openemployee-applied-attempt", id);
        headers.insert("etag", HeaderValue::from_static("\"version-7\""));
    }
    (headers, Json(snapshot))
}

fn record(
    app: Router,
    url: &str,
    field: &'static str,
    inbox: Arc<Mutex<cycle::Inbox>>,
    writes: Arc<std::sync::atomic::AtomicUsize>,
) -> Router {
    let value = Arc::new(Mutex::new(("Original".to_string(), 0, None::<HeaderValue>)));
    let render = move |current: &str| match field {
        "issue" => json!({"key":"ENG-7","fields":{"summary":current,"comment":"provider-private"}}),
        event => json!({"id":"start-7",(event):current,"description":"provider-private"}),
    };
    let read = get({
        let value = value.clone();
        move |headers: HeaderMap| {
            assert!(!headers.contains_key("x-request-id"));
            let mut state = value.lock().unwrap();
            let mut snapshot = render(&state.0);
            // The same title on another record cannot prove this change.
            let remaining = state.1;
            if remaining > 1 {
                if field == "issue" {
                    snapshot["key"] = json!("OTHER-9");
                } else {
                    snapshot["id"] = json!("start-9");
                }
            }
            // Also return one exact match without attribution.
            if remaining > 0 {
                state.1 -= 1;
            }
            let marker = if remaining == 1 {
                None
            } else {
                state.2.clone()
            };
            async move { attributed(marker, snapshot) }
        }
    });
    let write = move |headers: HeaderMap, Json(change): Json<Value>| {
        let value = value.clone();
        let inbox = inbox.clone();
        writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async move {
            use axum::response::IntoResponse;
            let title = if field == "issue" {
                &change["fields"]["summary"]
            } else {
                &change[field]
            };
            if title == COMPETING_TITLE {
                *value.lock().unwrap() = (COMPETING_TITLE.into(), 0, None);
                return axum::http::StatusCode::CONFLICT.into_response();
            }
            let expected = if field == "issue" {
                ISSUE_TITLE
            } else {
                match inbox.lock().unwrap().checklist_revision {
                    Some("2") => EVENT_TITLE,
                    Some("3") => CHANGED_TITLE,
                    _ => panic!("a withdrawn checklist cannot support an update"),
                }
            };
            assert_eq!(
                change,
                match field {
                    "issue" => json!({"fields":{"summary":expected}}),
                    other => json!({(other):expected}),
                }
            );
            *value.lock().unwrap() = (expected.into(), 3, headers.get("x-request-id").cloned());
            Json(render(expected)).into_response()
        }
    };
    app.route(
        url,
        if field == "issue" {
            read.put(write)
        } else {
            read.patch(write)
        },
    )
}

async fn bind_provider(
    store: &Store,
    admin: &Human,
    root: &str,
    preset: Preset,
    path: &str,
) -> Uuid {
    store
        .register_connection(
            admin,
            NewConnection {
                team_id: None,
                label: preset.provider().into(),
                provider: preset.provider().into(),
                endpoint: format!("{root}{path}"),
                credential: None,
                operations: preset.operations(),
            },
            None,
        )
        .await
        .unwrap()
        .id
}

struct Work {
    capability: &'static str,
    resource: &'static str,
    connection: Uuid,
    arguments: Value,
    check_at: &'static str,
    expected: &'static str,
    review: bool,
}

// The same title on another issue or in another repository is not a receipt.
#[derive(Default)]
struct GitHub {
    patches: u32,
    after_write: u32,
    attempt: Option<HeaderValue>,
    title: String,
    pull_request: bool,
}

fn github_fixture(app: Router, root: &str, issue: Arc<Mutex<GitHub>>) -> Router {
    let repo = format!("{root}/repos/example/desk");
    let state = issue.clone();
    let read = get(move |headers: HeaderMap| {
        assert!(!headers.contains_key("x-request-id"));
        let mut state = state.lock().unwrap();
        let (repo, number) = if state.patches == 1 {
            state.after_write += 1;
            match state.after_write {
                1 => (repo.clone(), 8),
                2 => (format!("{repo}-other"), 7),
                _ => (repo.clone(), 7),
            }
        } else {
            (repo.clone(), 7)
        };
        let mut snapshot = json!({"number":number, "title":state.title,
            "url": format!("{repo}/issues/{number}"), "repository_url":repo, "body":"Private note"});
        if state.pull_request {
            snapshot["pull_request"] = json!({"url":format!("{repo}/pulls/{number}")});
        }
        let marker = if state.after_write == 3 {
            None
        } else {
            state.attempt.clone()
        };
        async move { attributed(marker, snapshot) }
    });
    app.route(
        "/repos/example/desk/issues/7",
        read.patch(move |headers: HeaderMap, Json(change): Json<Value>| {
            assert_eq!(change, json!({"title":ISSUE_TITLE}));
            let mut state = issue.lock().unwrap();
            state.patches += 1;
            state.after_write = 0;
            state.attempt = headers.get("x-request-id").cloned();
            state.title = ISSUE_TITLE.into();
            async move { Json(json!({"number":7,"title":ISSUE_TITLE})) }
        }),
    )
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn identical_role_versions_run_on_both_workplace_stacks_and_four_trackers(
    pool: sqlx::PgPool,
) {
    let (commitments, receipts) = Box::pin(role_cycles(pool)).await;
    assert_eq!(commitments, 24, "three roles on each of eight stacks");
    assert_eq!(receipts, 32, "distinct verified attempts across the matrix");
}

async fn workplace_model(store: &Store, admin: &Human, root: &str) -> Uuid {
    let model = store
        .register_model(
            admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Fixture model".into(),
                    endpoint: format!("{root}/model"),
                    model: "fixture".into(),
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    data: DataRule::AllAuthorized,
                    teams: Default::default(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    store.company_budget(admin, 0).await.unwrap();
    model.id
}

async fn role_cycles(pool: sqlx::PgPool) -> (usize, usize) {
    let (graph, google_cal, jira_cloud, jira_dc) =
        ("/graph/v1.0", "/calendar/v3", "/jira-cloud", "/jira-server");
    let inbox = Arc::new(Mutex::new(cycle::Inbox::default()));
    let mut app = cycle::workplace(inbox.clone()).route(
        "/linear/graphql",
        post(|Json(body): Json<Value>| async move {
            assert!(body["query"].as_str().unwrap().contains("issueUpdate"));
            assert_eq!(body["variables"], json!({"id":"ENG-7","title":ISSUE_TITLE}));
            Json(json!({"data":{"issueUpdate":{"success":true,"issue":{
                "id":"00000000-0000-0000-0000-000000000707","identifier":"ENG-7","title":ISSUE_TITLE
            }}}}))
        }),
    );
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for (url, field) in [
        ("/graph/v1.0/me/events/start-7", "subject"),
        ("/calendar/v3/calendars/primary/events/start-7", "summary"),
        ("/jira-cloud/rest/api/3/issue/ENG-7", "issue"),
        ("/jira-server/rest/api/2/issue/ENG-7", "issue"),
    ] {
        app = record(app, url, field, inbox.clone(), writes.clone());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let github = Arc::new(Mutex::new(GitHub {
        title: "Original".into(),
        ..Default::default()
    }));
    let app = github_fixture(app, &root, github.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store
        .bootstrap("Workplace fixtures", "Operator")
        .await
        .unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let requester = cycle::employee(&store, &admin, "Requester").await;
    let colleague = cycle::employee(&store, &admin, "Other employee").await;
    let team = store.add_team(&admin, "Reference company").await.unwrap();
    let model = workplace_model(&store, &admin, &root).await;
    let mut runtime = Runtime::new(Duration::from_secs(3)).unwrap();
    let packs = [
        include_str!("../../../../fixtures/roles/billing.json"),
        include_str!("../../../../fixtures/roles/customer-success.json"),
        include_str!("../../../../fixtures/roles/operations.json"),
    ];
    let mut roles = Vec::new();
    for pack in packs {
        let pack: RolePack = serde_json::from_str(pack).unwrap();
        let digest = store.publish_role(&admin, pack.clone()).await.unwrap();
        roles.push((pack.role, digest));
    }
    let mut distinct = std::collections::BTreeSet::new();
    for microsoft in [true, false] {
        let (mail, calendar, files) = if microsoft {
            let graph = bind_provider(&store, &admin, &root, Preset::MicrosoftGraph, graph).await;
            (graph, graph, graph)
        } else {
            (
                bind_provider(&store, &admin, &root, Preset::GoogleGmail, "/gmail/v1").await,
                bind_provider(&store, &admin, &root, Preset::GoogleCalendar, google_cal).await,
                bind_provider(&store, &admin, &root, Preset::GoogleDrive, "/drive/v3").await,
            )
        };
        for (tracker_preset, path, issue_at) in [
            (Preset::JiraCloud, jira_cloud, "/fields/summary"),
            (Preset::JiraDataCenter, jira_dc, "/fields/summary"),
            (Preset::Linear, "/linear", "/data/issueUpdate/issue/title"),
            (Preset::GithubIssues, "/repos/example/desk", "/title"),
        ] {
            let tracker = bind_provider(&store, &admin, &root, tracker_preset, path).await;
            let is_github = matches!(tracker_preset, Preset::GithubIssues);
            *inbox.lock().unwrap() = cycle::Inbox {
                draft: matches!(tracker_preset, Preset::JiraCloud | Preset::Linear),
                ambiguous_file: matches!(tracker_preset, Preset::JiraDataCenter | Preset::Linear),
                ..Default::default()
            };
            let (revision, event_title) = if matches!(
                tracker_preset,
                Preset::JiraDataCenter | Preset::GithubIssues
            ) {
                ("3", CHANGED_TITLE)
            } else {
                ("2", EVENT_TITLE)
            };
            let remittance = Work {
                capability: "mail.message.read",
                resource: "remit-7",
                connection: mail,
                arguments: json!({}),
                check_at: if microsoft {
                    "/body/content"
                } else {
                    "/snippet"
                },
                expected: "Remittance for invoice INV-7 received.",
                review: false,
            };
            let issue = Work {
                capability: "tracker.issue.rename",
                resource: if is_github { "7" } else { "ENG-7" },
                connection: tracker,
                arguments: json!({"title":ISSUE_TITLE}),
                check_at: issue_at,
                expected: ISSUE_TITLE,
                review: true,
            };
            let event = Work {
                capability: "calendar.event.rename",
                resource: "start-7",
                connection: calendar,
                arguments: json!({"title":event_title}),
                check_at: if microsoft { "/subject" } else { "/summary" },
                expected: event_title,
                review: true,
            };
            let checklist = Work {
                capability: "file.metadata.read",
                resource: "check-7",
                connection: files,
                arguments: json!({}),
                check_at: "/name",
                expected: "Onboarding checklist",
                review: false,
            };
            for ((role, digest), (request, objective, report, work)) in roles.iter().zip([
                (
                    json!({"invoice":"INV-7"}),
                    "Confirm receipt of remittance for INV-7",
                    remittance.expected,
                    vec![remittance],
                ),
                (
                    json!({"handoff":ISSUE_TITLE}),
                    "Update the engineering handoff label",
                    ISSUE_TITLE,
                    vec![issue],
                ),
                (
                    json!({"title_by_revision":{"2":EVENT_TITLE,"3":CHANGED_TITLE}}),
                    "Match the event label to the current onboarding checklist",
                    event_title,
                    vec![checklist, event],
                ),
            ]) {
                let mut bindings = std::collections::BTreeSet::new();
                let mut steps = Vec::new();
                for item in &work {
                    steps.push(json!({"capability":item.capability,"resource":item.resource,"arguments":item.arguments}));
                    let id = store
                        .allow_binding(
                            &admin,
                            team.id,
                            Grant {
                                capability: item.capability.into(),
                                connection: item.connection,
                                resource: item.resource.into(),
                                include_children: false,
                                require_review: false,
                                expires_at: None,
                                arguments: Default::default(),
                            },
                        )
                        .await
                        .unwrap();
                    bindings.insert(id);
                }
                let deployment = |name: String| Deploy {
                    team_id: team.id,
                    name,
                    role: role.clone(),
                    digest: digest.clone(),
                    mode: Mode::Supervised,
                    primary: model,
                    fallback: None,
                    bindings: bindings.clone(),
                    company_requests: false,
                };
                let name = format!("{role} {microsoft} {}", tracker_preset.provider());
                let seat = cycle::deploy(&store, &admin, deployment(name.clone())).await;
                store
                    .set_requester(&admin, seat, requester.id(), true)
                    .await
                    .unwrap();
                let task = store
                    .submit(
                        &requester,
                        seat,
                        objective,
                        request,
                        &format!("work-{}-{}-{role}", microsoft, tracker_preset.provider()),
                    )
                    .await
                    .unwrap();
                let promise = store
                    .create_commitment(
                        &admin,
                        task.id,
                        objective,
                        Utc::now() + chrono::Duration::days(1),
                    )
                    .await
                    .unwrap();
                let previous_writes = writes.load(std::sync::atomic::Ordering::SeqCst);
                let first = runtime.step(&store, None).await.unwrap();
                let held = store.detail(&admin, task.id).await.unwrap();
                assert!(held.receipts.is_empty());
                assert!(
                    store
                        .fulfill_commitment(&admin, promise.id, promise.revision)
                        .await
                        .is_err()
                );
                assert_eq!(
                    writes.load(std::sync::atomic::Ordering::SeqCst),
                    previous_writes
                );
                // Recreate the executor across the wait. Only the database
                // and provider know the current assignment and state.
                runtime = Runtime::new(Duration::from_secs(3)).unwrap();
                let owner = if role == "customer-success" {
                    assert_eq!(first, Step::AwaitingApproval { task_id: task.id });
                    let stale = held.review.unwrap();
                    let next =
                        cycle::deploy(&store, &admin, deployment(format!("{name} cover"))).await;
                    store
                        .transfer(&admin, task.id, next, held.task.revision)
                        .await
                        .unwrap();
                    assert!(
                        store
                            .approve(&admin, stale.id, &stale.digest)
                            .await
                            .is_err()
                    );
                    next
                } else {
                    assert_eq!(first, Step::Held { task_id: task.id });
                    if role == "billing" {
                        inbox.lock().unwrap().remittance = true;
                    } else {
                        inbox.lock().unwrap().checklist_revision = Some(revision);
                    }
                    store
                        .retry_held(&admin, task.id, held.task.revision)
                        .await
                        .unwrap();
                    seat
                };
                let mut proof = std::collections::BTreeSet::new();
                for item in &work {
                    let mut step = runtime.step(&store, None).await.unwrap();
                    if item.review {
                        assert_eq!(step, Step::AwaitingApproval { task_id: task.id });
                        let review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
                        assert_eq!(review.effect.target.connection, item.connection);
                        assert_eq!(review.effect.target.resource, item.resource);
                        assert_eq!(json!(review.effect.arguments), item.arguments);
                        assert!(
                            store
                                .approve(&requester, review.id, &review.digest)
                                .await
                                .is_err()
                        );
                        store
                            .approve(&admin, review.id, &review.digest)
                            .await
                            .unwrap();
                        step = runtime.step(&store, None).await.unwrap();
                    }
                    let github_check = item.connection == tracker && is_github && microsoft;
                    if github_check
                        || item.capability == "calendar.event.rename"
                        || (item.connection == tracker
                            && matches!(tracker_preset, Preset::JiraCloud | Preset::JiraDataCenter))
                    {
                        let Step::Reconciliation {
                            task_id,
                            attempt_id,
                        } = step
                        else {
                            panic!(
                                "{}: a different item must not verify this write: {step:?}",
                                item.capability
                            );
                        };
                        assert_eq!(task_id, task.id);
                        assert!(
                            store
                                .detail(&admin, task.id)
                                .await
                                .unwrap()
                                .receipts
                                .iter()
                                .all(|receipt| receipt.attempt_id != attempt_id)
                        );
                        assert!(
                            !runtime
                                .reconcile(&store, &admin, attempt_id, None)
                                .await
                                .unwrap()
                        );
                        assert!(
                            !runtime
                                .reconcile(&store, &admin, attempt_id, None)
                                .await
                                .unwrap(),
                            "an unattributed matching title cannot settle a disputed {}",
                            item.capability
                        );
                        assert!(
                            runtime
                                .reconcile(&store, &admin, attempt_id, None)
                                .await
                                .unwrap()
                        );
                        if github_check {
                            assert_eq!(github.lock().unwrap().patches, 1);
                        }
                        step = Step::Verified {
                            task_id,
                            attempt_id,
                        };
                    }
                    let Step::Verified {
                        task_id,
                        attempt_id,
                    } = step
                    else {
                        panic!("no proof for {}: {step:?}", item.capability)
                    };
                    assert_eq!(task_id, task.id);
                    assert!(distinct.insert(attempt_id));
                    assert!(proof.insert(attempt_id));
                    let detail = store.detail(&admin, task.id).await.unwrap();
                    let receipt = detail
                        .receipts
                        .iter()
                        .find(|r| r.attempt_id == attempt_id)
                        .unwrap();
                    assert!(!receipt.evidence.to_string().contains("provider-private"));
                    assert!(receipt.verified);
                    if item.capability == "file.metadata.read" {
                        assert_eq!(
                            receipt.evidence[if microsoft { "eTag" } else { "version" }],
                            revision
                        );
                    }
                    if receipt.evidence.get("applied_attempt").is_some() {
                        assert_eq!(receipt.evidence["applied_attempt"], attempt_id.to_string());
                        assert_eq!(
                            receipt.evidence["record_version_sha256"],
                            openemployee_domain::sha256(b"\"version-7\"")
                        );
                    }
                    if item.connection == tracker && is_github {
                        assert_eq!(receipt.evidence["number"], 7);
                        assert_eq!(receipt.evidence["title"], ISSUE_TITLE);
                        assert_eq!(
                            receipt.evidence.as_object().unwrap().len(),
                            if github_check { 4 } else { 2 }
                        );
                        github.lock().unwrap().title = "Original".into();
                    }
                    assert_eq!(
                        receipt
                            .evidence
                            .pointer(item.check_at)
                            .and_then(Value::as_str),
                        Some(item.expected)
                    );
                }
                assert_eq!(
                    runtime.step(&store, None).await.unwrap(),
                    Step::OutcomeReview { task_id: task.id }
                );
                let detail = store.detail(&admin, task.id).await.unwrap();
                assert_eq!(detail.task.seat_id, owner);
                let outcome = detail.outcome.unwrap();
                assert_eq!(outcome.report, report);
                assert_eq!(outcome.evidence.len(), proof.len());
                assert_eq!(
                    outcome
                        .evidence
                        .into_iter()
                        .collect::<std::collections::BTreeSet<_>>(),
                    proof
                );
                cycle::audience(&store, &requester, &colleague, task.id, None).await;
                store
                    .verify_outcome(&admin, task.id, detail.task.revision, Some(report))
                    .await
                    .unwrap();
                let result = store.detail(&admin, task.id).await.unwrap();
                assert_eq!(result.task.state, "done");
                assert_eq!(result.shared_result.as_deref(), Some(report));
                assert_eq!(result.receipts.len(), work.len());
                cycle::audience(&store, &requester, &colleague, task.id, Some(report)).await;
                let open = store
                    .commitments(&admin)
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|c| c.id == promise.id)
                    .unwrap();
                assert_eq!(
                    open.seat_id, seat,
                    "a takeover does not transfer independent promises"
                );
                assert_eq!(open.state, "planned");
                store
                    .fulfill_commitment(&admin, promise.id, promise.revision)
                    .await
                    .unwrap();
                cycle::accounting(
                    &pool,
                    task.id,
                    owner,
                    digest,
                    work.len() as i64,
                    owner != seat,
                )
                .await;
                let refused = work.iter().find(|item| match item.capability {
                    "calendar.event.rename" => matches!(tracker_preset, Preset::JiraCloud),
                    "tracker.issue.rename" => {
                        microsoft
                            && matches!(tracker_preset, Preset::JiraCloud | Preset::JiraDataCenter)
                    }
                    _ => false,
                });
                let pull_request = !microsoft && is_github && work[0].connection == tracker;
                if pull_request || refused.is_some() {
                    // A PR or a rejected update must not yield a receipt,
                    // even if a different writer chose the very same title.
                    if pull_request {
                        github.lock().unwrap().pull_request = true;
                    }
                    let steps = match refused {
                        Some(item) => vec![
                            json!({"capability":item.capability,"resource":item.resource,
                            "arguments":{"title":COMPETING_TITLE}}),
                        ],
                        None => steps,
                    };
                    let other = store
                        .submit(
                            &admin,
                            seat,
                            "Check a different request",
                            json!({"report":report,"steps":steps}),
                            &format!("refused-{microsoft}-{}-{role}", tracker_preset.provider()),
                        )
                        .await
                        .unwrap();
                    assert_eq!(
                        runtime.step(&store, None).await.unwrap(),
                        Step::AwaitingApproval { task_id: other.id }
                    );
                    let review = store
                        .detail(&admin, other.id)
                        .await
                        .unwrap()
                        .review
                        .unwrap();
                    store
                        .approve(&admin, review.id, &review.digest)
                        .await
                        .unwrap();
                    assert_eq!(
                        runtime.step(&store, None).await.unwrap(),
                        Step::Held { task_id: other.id }
                    );
                    assert!(
                        store
                            .detail(&admin, other.id)
                            .await
                            .unwrap()
                            .receipts
                            .is_empty()
                    );
                }
            }
        }
    }
    assert_eq!(github.lock().unwrap().patches, 2);
    cycle::interventions(&pool, &admin).await;
    let promises = store.commitments(&admin).await.unwrap();
    assert!(promises.iter().all(|p| p.state == "fulfilled"));
    assert!(store.commitments(&requester).await.unwrap().is_empty());
    assert_eq!(
        writes.load(std::sync::atomic::Ordering::SeqCst),
        16,
        "checking a disputed Jira or calendar change must not repeat it"
    );
    server.abort();
    (promises.len(), distinct.len())
}
