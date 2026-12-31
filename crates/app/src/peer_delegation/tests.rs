use super::*;
use crate::execute::Runtime;
use axum::routing::put;
use chrono::{Duration, Utc};
use openemployee_domain::{
    Effect, Grant, Mode, RolePack, Target,
    integrations::{DataRule, ModelProfile},
    presets::Preset,
};
use openemployee_store::{Deploy, Error, Human, NewConnection, RegisterModel, SeatBudget, Step};
use serde_json::json;
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

mod continuity;
mod coordination;
mod lifecycle;
mod promises;
mod round_outage;
mod terms;
mod withdrawal;

struct Case {
    store: Store,
    admin: Human,
    sender: Human,
    recipient: Human,
    source: Uuid,
    destination: Uuid,
    task: Uuid,
    promise: Uuid,
    owner_token: String,
    recipient_token: String,
    unverified: String,
    operation: Effect,
    runtime: Runtime,
    handler: tokio::task::JoinHandle<()>,
    site: Arc<Site>,
    recipient_team: Uuid,
}

#[derive(Default)]
struct Site {
    writes: AtomicUsize,
    reads: AtomicUsize,
    calls: AtomicUsize,
    title: Mutex<String>,
    applied: Mutex<Option<Uuid>>,
    impersonate: AtomicUsize,
    lost_write: AtomicUsize,
    wait_for_capacity: AtomicUsize,
    planning: tokio::sync::Notify,
    respond: tokio::sync::Notify,
}

impl Drop for Case {
    fn drop(&mut self) {
        self.handler.abort();
    }
}

async fn owner(store: &Store, admin: &Human, team: Uuid, name: &str) -> (Human, String) {
    let person = store.add_employee(admin, name).await.unwrap();
    store
        .add_membership(admin, person.id, team, "owner")
        .await
        .unwrap();
    let token = store.employee_session(admin, person.id).await.unwrap();
    // Synthetic IdP sign-in; never grant an administrator-created session
    // independent approval rights in the product.
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(person.id)
        .execute(store.postgres())
        .await
        .unwrap();
    (store.authenticate(&token).await.unwrap(), token)
}

impl Case {
    fn offer(&self) -> Offer {
        Offer {
            id: Uuid::new_v4(),
            revision: 1,
            commitment_id: self.promise,
            destination: self.destination,
            source_duty: "schedule".into(),
            recipient_duty: "access".into(),
            title: "Confirm the access ticket".into(),
            instruction: "Check the agreed handoff ticket for Engineering.".into(),
            capability: self.operation.capability.clone(),
            expires_at: Utc::now() + Duration::hours(1),
        }
    }
    fn terms(&self, view: &Value) -> Acceptance {
        Acceptance {
            digest: view["digest"].as_str().unwrap().into(),
            effect: self.operation.clone(),
            max_open_tasks: 1,
        }
    }
    async fn accepted(&self) -> Uuid {
        let request = self.offer();
        let id = request.id;
        let view = self
            .store
            .offer_delegation(&self.sender, self.task, request)
            .await
            .unwrap();
        self.store
            .accept_delegation(&self.recipient, id, self.terms(&view))
            .await
            .unwrap();
        id
    }
    async fn step(&self) -> Step {
        self.runtime.step(&self.store, None).await.unwrap()
    }
    async fn child(&self, id: Uuid) -> Uuid {
        let response = self.store.delegation(&self.recipient, id).await.unwrap();
        serde_json::from_value(response["child_id"].clone()).unwrap()
    }

    async fn new(pool: sqlx::PgPool, write: bool) -> Self {
        Self::with_roles(pool, write, false).await
    }

    async fn with_roles(pool: sqlx::PgPool, write: bool, two_way: bool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store
            .bootstrap("Peer fixtures", "Site admin")
            .await
            .unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let source_team = store.add_team(&admin, "Operations").await.unwrap().id;
        let recipient_team = store.add_team(&admin, "Engineering").await.unwrap().id;
        let (sender, owner_token) = owner(&store, &admin, source_team, "Source owner").await;
        let (recipient, recipient_token) =
            owner(&store, &admin, recipient_team, "Receiving owner").await;
        let unverified = store
            .employee_session(&admin, recipient.id())
            .await
            .unwrap();
        let site = Arc::new(Site::default());
        let model = site.clone();
        let observe = site.clone();
        let change = site.clone();
        let app=Router::new()
            .route("/model",post(move |Json(body):Json<Value>|{
                let model=model.clone();
                async move {
                    model.calls.fetch_add(1,Ordering::SeqCst);
                    let data:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                    assert!(!data.to_string().contains("destination-private"));
                    assert!(!data.to_string().contains("ENG-7"));
                    let scope=&data["peer_delegations"]["choices"][0];
                    if scope["status"] == "available"
                        && model.wait_for_capacity.swap(0,Ordering::SeqCst) != 0 {
                        model.planning.notify_one();
                        model.respond.notified().await;
                    }
                    let decision=match scope["status"].as_str(){
                        Some("available") if model.impersonate.load(Ordering::SeqCst)!=0 =>
                            json!({"kind":"delegate","id":scope["id"],"requester_id":Uuid::new_v4()}),
                        Some("available")=>json!({"kind":"delegate","id":scope["id"]}),
                        Some("reviewed")=>json!({"kind":"outcome","report":"The assigned check was reviewed.",
                            "evidence":[scope["evidence"]]}),
                        _=>json!({"kind":"hold"}),
                    };
                    Json(json!({"choices":[{"message":{"content":decision.to_string()}}]}))
                }
            }))
            .route("/jira/rest/api/3/issue/ENG-7",put(move |headers:HeaderMap, Json(body):Json<Value>|{
                let change=change.clone();
                async move{
                    assert_eq!(body,json!({"fields":{"summary":"Review ready"}}));
                    let attempt = headers["x-request-id"].to_str().unwrap().parse::<Uuid>().unwrap();
                    *change.applied.lock().unwrap() = Some(attempt);
                    change.writes.fetch_add(1,Ordering::SeqCst);
                    *change.title.lock().unwrap()="Review ready".into();
                    if change.lost_write.load(Ordering::SeqCst)>0 {return StatusCode::GATEWAY_TIMEOUT;}
                    StatusCode::NO_CONTENT
                }
            }).get(move|headers:HeaderMap|{
                let observe=observe.clone();
                async move{
                    observe.reads.fetch_add(1,Ordering::SeqCst);
                    assert!(!headers.contains_key("x-request-id"));
                    assert!(!headers.contains_key("openemployee-applied-attempt"));
                    let title=observe.title.lock().unwrap().clone();
                    let mode=observe.lost_write.load(Ordering::SeqCst);
                    let key=if mode==1 {"ENG-8"} else {"ENG-7"};
                    let mut proof=HeaderMap::new();
                    if let Some(own)=*observe.applied.lock().unwrap() {
                        let attempt=if mode==2 {Uuid::new_v4()} else {own};
                        let value=HeaderValue::from_str(&attempt.to_string()).unwrap();
                        if mode!=3 { proof.insert("openemployee-applied-attempt",value.clone()); }
                        if mode==4 { proof.append("openemployee-applied-attempt",value); }
                        if mode!=5 { proof.insert(header::ETAG, HeaderValue::from_static("\"issue-v42\"")); }
                    }
                    (proof,Json(json!({"key":key,"fields":{"summary":title,"comment":"destination-private"}})))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handler = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let model = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: "Peer fixture".into(),
                        endpoint: format!("{base}/model"),
                        model: "fixture".into(),
                        data: DataRule::AllAuthorized,
                        teams: Default::default(),
                        seats: Default::default(),
                        quote_review_tokens: Default::default(),
                        direct_task_replies: false,
                        omit_knowledge_answer_response_format: false,
                        omit_worker_response_format: false,
                        max_call_micros: Some(0),
                    },
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let app = store
            .register_connection(
                &admin,
                NewConnection {
                    label: "Issue tracker".into(),
                    provider: Preset::JiraCloud.provider().into(),
                    team_id: Some(recipient_team),
                    endpoint: format!("{base}/jira"),
                    operations: Preset::JiraCloud.operations(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let capability = if write {
            "tracker.issue.rename"
        } else {
            "tracker.issue.read"
        };
        let binding = store
            .allow_binding(
                &admin,
                recipient_team,
                Grant {
                    connection: app,
                    resource: "ENG-7".into(),
                    capability: capability.into(),
                    include_children: false,
                    require_review: false,
                    arguments: Default::default(),
                    expires_at: None,
                },
            )
            .await
            .unwrap();
        let mut seats = Vec::new();
        for (team, name, capabilities, bindings) in [
            (
                source_team,
                "sender",
                vec!["task.delegate".into()],
                BTreeSet::new(),
            ),
            (
                recipient_team,
                "recipient",
                vec!["task.receive".into(), capability.into()],
                [binding].into(),
            ),
        ] {
            let mut pack: RolePack =
                serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json"))
                    .unwrap();
            pack.role = name.into();
            pack.capabilities = capabilities;
            if two_way {
                pack.capabilities = vec![
                    "task.delegate".into(),
                    "task.receive".into(),
                    capability.into(),
                ];
            }
            let digest = store.publish_role(&admin, pack).await.unwrap();
            let id = store
                .deploy(
                    &admin,
                    Deploy {
                        team_id: team,
                        name: name.into(),
                        role: name.into(),
                        digest,
                        mode: Mode::Supervised,
                        primary: model,
                        fallback: None,
                        bindings,
                        company_requests: false,
                    },
                )
                .await
                .unwrap();
            store
                .seat_budget(
                    &admin,
                    id,
                    SeatBudget {
                        daily_ceiling: 0,
                        priority_reserve: 0,
                        reserve_priority: 80,
                    },
                )
                .await
                .unwrap();
            seats.push(id);
        }
        store.company_budget(&admin, 0).await.unwrap();
        let (source, destination) = (seats[0], seats[1]);
        let task = store
            .submit(
                &admin,
                source,
                "Internal parent",
                json!({"request":"Source-private notes"}),
                "origin",
            )
            .await
            .unwrap()
            .id;
        let promise = store
            .create_commitment(
                &sender,
                task,
                "Private promise",
                Utc::now() + Duration::hours(2),
            )
            .await
            .unwrap()
            .id;
        Self {
            store,
            admin,
            sender,
            recipient,
            source,
            destination,
            task,
            promise,
            owner_token,
            recipient_token,
            unverified,
            runtime: Runtime::new(std::time::Duration::from_secs(15)).unwrap(),
            handler,
            site,
            recipient_team,
            operation: Effect {
                capability: capability.into(),
                target: Target {
                    connection: app,
                    resource: "ENG-7".into(),
                },
                arguments: if write {
                    [("title".into(), json!("Review ready"))].into()
                } else {
                    Default::default()
                },
            },
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn desk_shows_only_visible_receivers_and_keeps_each_teams_details_private(
    pool: sqlx::PgPool,
) {
    let c = Case::new(pool, true).await;
    let choices = c
        .store
        .handoff_options(&c.sender, c.task, "Engineering")
        .await
        .unwrap();
    assert_eq!(choices["kind"], "available");
    assert_eq!(choices["commitments"][0]["id"], json!(c.promise));
    assert_eq!(choices["recipients"][0]["id"], json!(c.destination));
    assert_eq!(choices["recipients"][0]["can_rename"], true);
    assert!(!choices.to_string().contains("ENG-7"));
    assert!(
        c.store
            .handoff_options(&c.recipient, c.task, "")
            .await
            .is_err()
    );
    sqlx::query("UPDATE seats SET public_profile=false WHERE id=$1")
        .bind(c.destination)
        .execute(c.store.postgres())
        .await
        .unwrap();
    assert_eq!(
        c.store
            .handoff_options(&c.sender, c.task, "")
            .await
            .unwrap()["recipients"],
        json!([])
    );
    assert!(
        c.store
            .offer_delegation(&c.sender, c.task, c.offer())
            .await
            .is_err()
    );
    sqlx::query("UPDATE seats SET public_profile=true WHERE id=$1")
        .bind(c.destination)
        .execute(c.store.postgres())
        .await
        .unwrap();
    let input = c.offer();
    let id = input.id;
    c.store
        .offer_delegation(&c.sender, c.task, input)
        .await
        .unwrap();
    let inbox = c
        .store
        .handoff_inbox(&c.recipient, "sender", "review", None)
        .await
        .unwrap();
    assert_eq!(inbox["counts"]["review"], 1);
    assert_eq!(inbox["items"][0]["id"], json!(id));
    assert!(!inbox.to_string().contains("Private promise"));
    let summary = c
        .store
        .decisions(&c.recipient, Default::default())
        .await
        .unwrap();
    assert_eq!(
        json!(summary),
        json!({"items":[], "next_after":null, "incoming_handoffs":1})
    );
    let temporary = c.store.authenticate(&c.unverified).await.unwrap();
    for user in [&c.sender, &temporary] {
        let page = c.store.decisions(user, Default::default()).await.unwrap();
        assert!(page.incoming_handoffs.is_none());
    }
    let filter = openemployee_store::decisions::Query {
        seat: Some(c.destination),
        ..Default::default()
    };
    assert!(
        c.store
            .decisions(&c.recipient, filter)
            .await
            .unwrap()
            .incoming_handoffs
            .is_none()
    );
    let target = c.store.handoff_review(&c.recipient, id).await.unwrap();
    assert_eq!(target["can_accept"], true);
    assert_eq!(target["trackers"][0]["issue"], "ENG-7");
    assert!(target.get("task").is_none() && !target.to_string().contains("Source-private"));
    let sender = c.store.handoff_review(&c.sender, id).await.unwrap();
    assert_eq!(sender["can_accept"], false);
    assert!(sender.get("trackers").is_none());
    assert!(!sender.to_string().contains("ENG-7"));
    let binding: Uuid = sqlx::query_scalar("SELECT binding_id FROM grants WHERE seat_id=$1")
        .bind(c.destination)
        .fetch_one(c.store.postgres())
        .await
        .unwrap();
    c.store
        .revoke(&c.admin, openemployee_store::Revocable::Binding, binding)
        .await
        .unwrap();
    assert_eq!(
        c.store.handoff_review(&c.recipient, id).await.unwrap()["trackers"],
        json!([])
    );
    assert!(
        c.store
            .accept_delegation(&c.recipient, id, c.terms(&target))
            .await
            .is_err()
    );
    sqlx::query("UPDATE seats SET public_profile=false WHERE id=$1")
        .bind(c.source)
        .execute(c.store.postgres())
        .await
        .unwrap();
    let hidden = c
        .store
        .handoff_inbox(&c.recipient, "sender", "all", None)
        .await
        .unwrap();
    assert_eq!(hidden["counts"]["all"], 0);
    assert_eq!(hidden["items"], json!([]));
    assert!(c.store.handoff_review(&c.recipient, id).await.unwrap()["sender"].is_null());
    c.store
        .add_membership(&c.admin, c.recipient.id(), c.recipient_team, "member")
        .await
        .unwrap();
    assert!(
        c.store
            .decisions(&c.recipient, Default::default())
            .await
            .unwrap()
            .incoming_handoffs
            .is_none()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn sending_owner_can_resume_the_same_revision_only_after_acceptance(pool: sqlx::PgPool) {
    let c = Case::new(pool, false).await;
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let input = c.offer();
    let id = input.id;
    let offered = c
        .store
        .offer_delegation(&c.sender, c.task, input)
        .await
        .unwrap();
    assert!(c.store.resume_handoff(&c.sender, id).await.is_err());
    c.store
        .accept_delegation(&c.recipient, id, c.terms(&offered))
        .await
        .unwrap();
    assert!(c.store.resume_handoff(&c.recipient, id).await.is_err());
    assert_eq!(
        c.store.handoff_review(&c.sender, id).await.unwrap()["can_resume"],
        true
    );
    assert!(matches!(
        c.store
            .resume_mobile_handoff(&c.sender, Uuid::new_v4(), id)
            .await,
        Err(Error::MobileSessionEnded)
    ));
    assert_eq!(
        c.store.handoff_review(&c.sender, id).await.unwrap()["can_resume"],
        true
    );
    c.store.resume_handoff(&c.sender, id).await.unwrap();
    assert!(c.store.resume_handoff(&c.sender, id).await.is_err());
    let resumed = c.store.detail(&c.sender, c.task).await.unwrap().task;
    assert_eq!(resumed.state, "queued");
    assert_eq!(resumed.revision, 1);
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    let assigned = c
        .store
        .handoff_options(&c.sender, c.task, "")
        .await
        .unwrap();
    assert_eq!(assigned["progress"]["status"], "assigned");
    assert_eq!(assigned["progress"]["receiver"]["team"], "Engineering");
    assert!(!assigned.to_string().contains(&child.to_string()));
    assert!(!assigned.to_string().contains("ENG-7"));
    assert_eq!(
        c.store
            .handoff_options(&c.recipient, child, "")
            .await
            .unwrap()["kind"],
        "received"
    );
    assert!(c.store.resume_handoff(&c.sender, id).await.is_err());
    c.store
        .revoke_peer_delegation(&c.recipient, id)
        .await
        .unwrap();
    let stopped = c
        .store
        .handoff_options(&c.sender, c.task, "")
        .await
        .unwrap();
    assert_eq!(stopped["progress"]["status"], "revoked");
    assert_eq!(stopped["progress"]["available"], false);
    assert!(stopped["progress"]["verified_at"].is_null());
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn peer_assignment_uses_a_worker_identity_private_evidence_and_reviewed_return(
    pool: sqlx::PgPool,
) {
    let c = Case::new(pool, false).await;
    let id = c.accepted().await;
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let recovery = json!(c.store.model_recovery(&c.sender, c.task).await.unwrap());
    assert_eq!(recovery["blocked"], "handoff");
    assert!(recovery["alternative"].is_null());
    let child = c.child(id).await;
    let (worker,requester,input,parent):(Uuid,Uuid,Value,Uuid)=sqlx::query_as(
        "SELECT s.principal_id,t.requester_id,t.input,t.parent_id FROM tasks t JOIN seats s ON s.id=$2 WHERE t.id=$1")
        .bind(child).bind(c.source).fetch_one(c.store.postgres()).await.unwrap();
    assert_eq!(parent, c.task);
    assert_eq!(requester, worker);
    assert_ne!(requester, c.sender.id());
    assert_eq!(
        input,
        json!({"assignment":{"instruction":c.offer().instruction,"duty":"access"}})
    );
    assert!(c.store.detail(&c.sender, child).await.is_err());
    assert!(c.store.detail(&c.recipient, c.task).await.is_err());
    assert!(
        c.store
            .fulfill_commitment(&c.sender, c.promise, 1)
            .await
            .is_err()
    );
    let Step::Verified { task_id, .. } = c.step().await else {
        panic!("expected a checked provider receipt")
    };
    assert_eq!(task_id, child);
    assert_eq!(c.site.calls.load(Ordering::SeqCst), 1);
    assert_eq!(c.step().await, Step::OutcomeReview { task_id: child });
    let private = c.store.detail(&c.recipient, child).await.unwrap();
    assert_eq!(private.receipts.len(), 1);
    let inbox = c
        .store
        .decisions(&c.recipient, Default::default())
        .await
        .unwrap();
    assert_eq!(inbox.items.len(), 1);
    assert_eq!(
        inbox.items[0].kind,
        openemployee_store::decisions::Kind::Verify
    );
    assert_eq!(inbox.items[0].task_id, child);
    assert_eq!(inbox.items[0].title, c.offer().title);
    assert!(!json!(inbox).to_string().contains("destination-private"));
    assert!(
        c.store
            .decisions(&c.sender, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let temporary = c.store.authenticate(&c.unverified).await.unwrap();
    assert!(
        c.store
            .decisions(&temporary, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(
        private.receipts[0]
            .evidence
            .to_string()
            .contains("destination-private")
    );
    assert!(
        c.store
            .verify_outcome(
                &c.recipient,
                child,
                private.task.revision,
                Some("no automatic forwarding")
            )
            .await
            .is_err()
    );
    c.store
        .verify_outcome(&c.recipient, child, private.task.revision, None)
        .await
        .unwrap();
    let returned = c
        .store
        .handoff_options(&c.sender, c.task, "")
        .await
        .unwrap();
    assert_eq!(returned["progress"]["id"], json!(id));
    assert_eq!(returned["progress"]["status"], "reviewed");
    assert!(returned["progress"]["verified_at"].is_string());
    assert_eq!(returned["kind"], "available");
    for private in ["ENG-7", "destination-private", &child.to_string()] {
        assert!(!returned.to_string().contains(private));
    }
    assert_eq!(c.step().await, Step::OutcomeReview { task_id: c.task });
    let source = c.store.detail(&c.sender, c.task).await.unwrap();
    assert_eq!(source.outcome.as_ref().unwrap().evidence, [id]);
    let returned = c
        .store
        .decisions(&c.sender, Default::default())
        .await
        .unwrap();
    assert_eq!(returned.items.len(), 1);
    assert_eq!(returned.items[0].task_id, c.task);
    assert!(
        c.store
            .decisions(&c.recipient, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(
        !serde_json::to_string(&source)
            .unwrap()
            .contains("destination-private")
    );
    c.store
        .verify_outcome(&c.sender, c.task, source.task.revision, None)
        .await
        .unwrap();
    c.store
        .fulfill_commitment(&c.sender, c.promise, 1)
        .await
        .unwrap();
    let promise = c.store.commitments(&c.sender).await.unwrap().remove(0);
    assert_eq!(promise.seat_id, c.source);
    assert_eq!(promise.state, "fulfilled");
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 1);
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
    assert_eq!(c.site.calls.load(Ordering::SeqCst), 2);
    assert_eq!(c.step().await, Step::Idle);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn peer_change_needs_a_separate_exact_approval_before_one_external_write(pool: sqlx::PgPool) {
    let c = Case::new(pool, true).await;
    let id = c.accepted().await;
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    assert_eq!(c.step().await, Step::AwaitingApproval { task_id: child });
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
    let review = c
        .store
        .detail(&c.recipient, child)
        .await
        .unwrap()
        .review
        .unwrap();
    assert_eq!(review.effect.0, c.operation);
    let temporary = c.store.authenticate(&c.unverified).await.unwrap();
    assert!(
        c.store
            .decisions(&temporary, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let approved = c
        .store
        .decisions(&c.recipient, Default::default())
        .await
        .unwrap();
    assert_eq!(approved.items.len(), 1);
    assert_eq!(
        approved.items[0].kind,
        openemployee_store::decisions::Kind::Approve
    );
    assert_eq!(approved.items[0].task_id, child);
    assert!(approved.items[0].due_at.is_some());
    assert!(matches!(
        c.store.approve(&temporary, review.id, &review.digest).await,
        Err(Error::Denied)
    ));
    assert!(
        c.store
            .approve(&c.sender, review.id, &review.digest)
            .await
            .is_err()
    );
    assert!(
        c.store
            .approve(&c.recipient, review.id, "stale")
            .await
            .is_err()
    );
    c.store
        .approve(&c.recipient, review.id, &review.digest)
        .await
        .unwrap();
    assert!(
        c.store
            .decisions(&c.recipient, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(matches!(c.step().await,Step::Verified{task_id,..} if task_id==child));
    assert_eq!(c.step().await, Step::OutcomeReview { task_id: child });
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 1);
    assert_eq!(c.site.calls.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn lost_peer_write_only_recovers_against_the_original_item_without_repeating(
    pool: sqlx::PgPool,
) {
    let c = Case::new(pool, true).await;
    let id = c.accepted().await;
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    assert_eq!(c.step().await, Step::AwaitingApproval { task_id: child });
    let review = c
        .store
        .detail(&c.recipient, child)
        .await
        .unwrap()
        .review
        .unwrap();
    c.store
        .approve(&c.recipient, review.id, &review.digest)
        .await
        .unwrap();
    c.site.lost_write.store(1, Ordering::SeqCst);
    let Step::Reconciliation {
        task_id,
        attempt_id,
    } = c.step().await
    else {
        panic!("missing reconciliation")
    };
    assert_eq!(task_id, child);
    assert_eq!(c.step().await, Step::Idle);
    let checks = c
        .store
        .decisions(&c.recipient, Default::default())
        .await
        .unwrap();
    assert_eq!(checks.items.len(), 1);
    assert_eq!(
        checks.items[0].kind,
        openemployee_store::decisions::Kind::Reconcile
    );
    assert_eq!(checks.items[0].task_id, child);
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert!(
        !c.runtime
            .reconcile(&c.store, &c.recipient, attempt_id, None)
            .await
            .unwrap()
    );
    assert!(
        c.store
            .detail(&c.recipient, child)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    assert!(
        c.store
            .fulfill_commitment(&c.sender, c.promise, 1)
            .await
            .is_err()
    );
    c.site.lost_write.store(0, Ordering::SeqCst);
    assert!(
        c.runtime
            .reconcile(&c.store, &c.recipient, attempt_id, None)
            .await
            .unwrap()
    );
    assert_eq!(c.step().await, Step::OutcomeReview { task_id: child });
    let recovered = c.store.detail(&c.recipient, child).await.unwrap();
    assert_eq!(recovered.receipts[0].attempt_id, attempt_id);
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(c.site.calls.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn peer_http_checks_both_owners_exact_action_and_separate_private_views(pool: sqlx::PgPool) {
    let c = Case::new(pool, false).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let router = routes().with_state(c.store.clone());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let request = c.offer();
    let id = request.id;
    let url = format!("{base}/tasks/{}/peer-delegations", c.task);
    let details = format!("{base}/peer-delegations/{id}");
    let accept = format!("{details}/accept");
    let post = |url: &str, token: &str, value: Value| {
        client.post(url).bearer_auth(token).json(&value).send()
    };
    let as_json = serde_json::to_value(&request).unwrap();
    assert!(
        post(&url, &c.recipient_token, as_json.clone())
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    let original = post(&url, &c.owner_token, as_json.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(original.headers()["cache-control"], "private, no-store");
    let saved: Value = original.json().await.unwrap();
    assert_eq!(
        post(&url, &c.owner_token, as_json)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        saved
    );
    assert_eq!(saved["status"], "offered");
    let get = |token: &str| client.get(&details).bearer_auth(token).send();
    let receiver: Value = get(&c.recipient_token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(receiver.get("task_id").is_none() && receiver.get("commitment_id").is_none());
    assert!(!receiver.to_string().contains("Private promise"));
    assert!(!receiver.to_string().contains("Source-private"));
    let list = format!("{base}/peer-delegations");
    let page: Value = client
        .get(&list)
        .bearer_auth(&c.recipient_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["items"], json!([receiver]));
    assert!(page["next"].is_null());
    let after: Value = client
        .get(&list)
        .query(&[("before", id)])
        .bearer_auth(&c.recipient_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["items"], json!([]));
    assert!(
        client
            .get(&list)
            .bearer_auth(&c.unverified)
            .send()
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    let terms = serde_json::to_value(c.terms(&receiver)).unwrap();
    for token in [&c.owner_token, &c.unverified] {
        assert!(
            post(&accept, token, terms.clone())
                .await
                .unwrap()
                .status()
                .is_client_error()
        );
    }
    for (path, value) in [
        ("/digest", json!("stale")),
        ("/effect/target/resource", json!("ENG-8")),
        ("/max_open_tasks", json!(0)),
    ] {
        let mut altered = terms.clone();
        *altered.pointer_mut(path).unwrap() = value;
        assert!(
            post(&accept, &c.recipient_token, altered)
                .await
                .unwrap()
                .status()
                .is_client_error(),
            "{path}"
        );
    }
    let approved: Value = post(&accept, &c.recipient_token, terms.clone())
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(approved["status"], "accepted");
    assert_eq!(approved["acceptance"], terms);
    let source: Value = get(&c.owner_token).await.unwrap().json().await.unwrap();
    assert!(source.get("acceptance").is_none());
    assert!(!source.to_string().contains("ENG-7"));
    assert_eq!(
        client
            .delete(&details)
            .bearer_auth(&c.owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
    assert_eq!(
        c.store.delegation(&c.sender, id).await.unwrap()["status"],
        "revoked"
    );
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn peer_capacity_and_lease_are_rechecked_before_allocating_one_child(pool: sqlx::PgPool) {
    let c = Case::new(pool, false).await;
    let id = c.accepted().await;
    let busy = c
        .store
        .submit(
            &c.admin,
            c.destination,
            "Current assignment",
            json!({}),
            "busy",
        )
        .await
        .unwrap();
    let source = c.store.claim_live().await.unwrap().unwrap();
    assert_eq!(source.task_id(), c.task);
    assert!(matches!(
        c.store.delegate_peer(&source, id).await,
        Err(Error::Conflict(_))
    ));
    assert!(c.store.delegation(&c.recipient, id).await.unwrap()["child_id"].is_null());
    let wrong = c.store.claim_live().await.unwrap().unwrap();
    assert!(matches!(
        c.store.delegate_peer(&wrong, id).await,
        Err(Error::Denied)
    ));
    c.store
        .cancel(&c.admin, busy.id, busy.revision)
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        c.store.delegate_peer(&source, id),
        c.store.delegate_peer(&source, id)
    );
    assert_ne!(first.is_ok(), second.is_ok());
    let child = first.or(second).unwrap();
    assert_eq!(c.child(id).await, child);
    let restarted = Store::from_pool(c.store.postgres().clone()).await.unwrap();
    assert!(restarted.delegate_peer(&source, id).await.is_err());
    assert!(
        restarted
            .transfer(&c.admin, child, c.source, 1)
            .await
            .is_err()
    );
    assert!(restarted.retry_held(&c.admin, c.task, 1).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks WHERE parent_id=$1")
            .bind(c.task)
            .fetch_one(c.store.postgres())
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn peer_cannot_impersonate_or_broaden_an_assignment(pool: sqlx::PgPool) {
    let c = Case::new(pool, false).await;
    let id = c.accepted().await;
    c.site.impersonate.store(1, Ordering::SeqCst);
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    assert!(c.store.delegation(&c.recipient, id).await.unwrap()["child_id"].is_null());
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
    assert!(
        c.store
            .commitments(&c.sender)
            .await
            .unwrap()
            .iter()
            .all(|p| p.state == "planned")
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn peer_role_loss_after_approval_prevents_a_write(pool: sqlx::PgPool) {
    let c = Case::new(pool, true).await;
    let id = c.accepted().await;
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    let lease = c.store.claim_live().await.unwrap().unwrap();
    let mut changed = c.operation.clone();
    changed
        .arguments
        .insert("title".into(), json!("A different change"));
    assert!(matches!(
        c.store.propose(&lease, changed).await,
        Err(Error::Denied)
    ));
    let proposal = c.store.propose(&lease, c.operation.clone()).await.unwrap();
    assert!(matches!(
        c.store.prepare_live(&lease, proposal).await.unwrap(),
        openemployee_store::Preparation::WaitingReview
    ));
    let review = c
        .store
        .detail(&c.recipient, child)
        .await
        .unwrap()
        .review
        .unwrap();
    c.store
        .approve(&c.recipient, review.id, &review.digest)
        .await
        .unwrap();
    c.store
        .add_membership(&c.admin, c.recipient.id(), c.recipient_team, "member")
        .await
        .unwrap();
    assert_eq!(c.step().await, Step::Held { task_id: child });
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
    assert!(
        c.store
            .fulfill_commitment(&c.sender, c.promise, 1)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_or_unbound_offer_cannot_consume_a_receiving_slot(pool: sqlx::PgPool) {
    let c = Case::new(pool, false).await;
    let id = c.accepted().await;
    let lease = c.store.claim_live().await.unwrap().unwrap();
    sqlx::query("UPDATE peer_delegations SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(id)
        .execute(c.store.postgres())
        .await
        .unwrap();
    assert!(matches!(
        c.store.delegate_peer(&lease, id).await,
        Err(Error::Denied)
    ));
    c.store.revoke_peer_delegation(&c.sender, id).await.unwrap();
    let other = c.accepted().await;
    let binding: Uuid = sqlx::query_scalar("SELECT binding_id FROM grants WHERE seat_id=$1")
        .bind(c.destination)
        .fetch_one(c.store.postgres())
        .await
        .unwrap();
    c.store
        .revoke(&c.admin, openemployee_store::Revocable::Binding, binding)
        .await
        .unwrap();
    assert!(matches!(
        c.store.delegate_peer(&lease, other).await,
        Err(Error::Denied)
    ));
    assert!(c.store.delegation(&c.recipient, other).await.unwrap()["child_id"].is_null());
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn two_senders_compete_for_one_available_receiver_slot(pool: sqlx::PgPool) {
    let c = Case::new(pool, false).await;
    let id = c.accepted().await;
    let (team_id, role, digest, primary): (Uuid, String, String, Uuid) =
        sqlx::query_as("SELECT team_id,role,role_digest,primary_model FROM seats WHERE id=$1")
            .bind(c.source)
            .fetch_one(c.store.postgres())
            .await
            .unwrap();
    let second = c
        .store
        .deploy(
            &c.admin,
            Deploy {
                team_id,
                role,
                digest,
                primary,
                name: "Second sender".into(),
                mode: Mode::Supervised,
                bindings: BTreeSet::new(),
                fallback: None,
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let task = c
        .store
        .submit(&c.admin, second, "Next work item", json!({}), "next")
        .await
        .unwrap();
    let commitment = c
        .store
        .create_commitment(
            &c.sender,
            task.id,
            "Check the next item",
            Utc::now() + Duration::hours(2),
        )
        .await
        .unwrap();
    let request = Offer {
        commitment_id: commitment.id,
        ..c.offer()
    };
    let other = request.id;
    let view = c
        .store
        .offer_delegation(&c.sender, task.id, request)
        .await
        .unwrap();
    c.store
        .accept_delegation(&c.recipient, other, c.terms(&view))
        .await
        .unwrap();
    let first = c.store.claim_live().await.unwrap().unwrap();
    let second = c.store.claim_live().await.unwrap().unwrap();
    let (first, second) = if first.task_id() == c.task {
        (first, second)
    } else {
        (second, first)
    };
    let (a, b) = tokio::join!(
        c.store.delegate_peer(&first, id),
        c.store.delegate_peer(&second, other)
    );
    assert_ne!(a.is_ok(), b.is_ok());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks WHERE seat_id=$1")
            .bind(c.destination)
            .fetch_one(c.store.postgres())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM peer_delegations WHERE child_id IS NOT NULL"
        )
        .fetch_one(c.store.postgres())
        .await
        .unwrap(),
        1
    );
}
