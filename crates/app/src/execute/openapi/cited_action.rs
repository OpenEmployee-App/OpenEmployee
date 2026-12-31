//! The supervised write must remain tied to the sources the worker received.
use super::*;
use axum::{extract::State, routing::post};
use openemployee_store::{
    CardAction, CardEvent, CardIssue, CardSettings, ChatActor, CollectionGrant, KnowledgeDocument,
    KnowledgeHit, KnowledgeQuery, KnowledgeRecord, KnowledgeUse, ResearchPolicy, ResearchSettings,
    SeatBudget,
    precedence::{Attestation, Passage},
};
use std::sync::Mutex;

mod deadlines;

const MATCH: &str = "INV-7: remittance confirmed, mark matched.";
const DISPUTE: &str = "INV-7: remittance disputed, do not match.";

#[derive(Default)]
struct Observed {
    calls: Mutex<Vec<Value>>,
    writes: AtomicUsize,
    reads: AtomicUsize,
}

async fn plan(State(log): State<Arc<Observed>>, Json(body): Json<Value>) -> Json<Value> {
    let input: Value =
        serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
    let sources = &input["knowledge"]["passages"];
    log.calls.lock().unwrap().push(sources.clone());
    let next = if let Some(receipt) = input["observations"].as_array().unwrap().first() {
        assert_eq!(
            receipt["evidence"],
            json!({"id":"INV-7","status":"matched"})
        );
        json!({"kind":"outcome","report":"Invoice INV-7 matched.",
            "evidence":[receipt["attempt_id"]]})
    } else if sources[0]["owner_precedence"]["status"] == "governing"
        && sources[0]["text"] == MATCH
        && sources[1]["text"] == DISPUTE
    {
        json!({"kind":"propose","effect":{"capability":"billing.reconcile",
            "target":{"connection":input["allowed_tools"][0]["grant"]["connection"],"resource":"INV-7"},
            "arguments":{"status":"matched"}}})
    } else {
        json!({"kind":"hold"})
    };
    Json(json!({"choices":[{"message":{"content":next.to_string()}}]}))
}

async fn apply(State(log): State<Arc<Observed>>, Json(body): Json<Value>) -> StatusCode {
    assert_eq!(body, json!({"status":"matched"}));
    log.writes.fetch_add(1, Ordering::SeqCst);
    StatusCode::NO_CONTENT
}

async fn read(State(log): State<Arc<Observed>>, headers: HeaderMap) -> Json<Value> {
    assert_eq!(headers["cache-control"], "no-cache");
    log.reads.fetch_add(1, Ordering::SeqCst);
    assert_eq!(log.writes.load(Ordering::SeqCst), 1);
    Json(json!({"id":"INV-7","status":"matched"}))
}

struct Case {
    ledger: Ledger,
    runtime: Runtime,
    observed: Arc<Observed>,
    server: tokio::task::JoinHandle<()>,
    collection: Uuid,
    worker: Uuid,
    reviewer: Uuid,
    current: KnowledgeHit,
    prior: KnowledgeHit,
    decision: Uuid,
    generation: i64,
}

impl Drop for Case {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Case {
    async fn start(pool: sqlx::PgPool) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let ledger = Ledger::start(pool, &url).await;
        let observed = Arc::new(Observed::default());
        let app = Router::new()
            .route("/model", post(plan))
            .route("/invoices/INV-7", get(read).patch(apply))
            .with_state(observed.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let Ledger {
            store, admin, seat, ..
        } = &ledger;
        store.company_budget(admin, 0).await.unwrap();
        store
            .seat_budget(
                admin,
                *seat,
                SeatBudget {
                    daily_ceiling: 0,
                    priority_reserve: 0,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
        let config = store.research_settings(admin, *seat).await.unwrap();
        let worker = serde_json::from_value(config["principal_id"].clone()).unwrap();
        let collection = store
            .create_collection(admin, Uuid::new_v4(), "Remittances")
            .await
            .unwrap();
        let reviewer = store
            .add_employee(admin, "Billing reviewer")
            .await
            .unwrap()
            .id;
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(store.postgres())
            .await
            .unwrap();
        store
            .add_membership(admin, reviewer, team, "reviewer")
            .await
            .unwrap();
        let mut generation = 1;
        for principal_id in [worker, reviewer] {
            generation = store
                .set_collection_grant(
                    admin,
                    collection,
                    generation,
                    principal_id,
                    Some(CollectionGrant {
                        principal_id,
                        can_publish: false,
                        can_delegate: false,
                        expires_at: None,
                    }),
                )
                .await
                .unwrap();
        }
        store
            .configure_research(
                admin,
                *seat,
                ResearchSettings {
                    revision: 0,
                    role_digest: config["role_digest"].as_str().unwrap().into(),
                    policy: Some(ResearchPolicy {
                        duty: config["duties"][0]["id"].as_str().unwrap().into(),
                        collections: [collection].into(),
                        deep: false,
                        longer_brief_replies: false,
                        brief_reply_tokens: None,
                        direct_brief_replies: false,
                        guided_brief_replies: false,
                        review_packet_findings: false,
                    }),
                },
            )
            .await
            .unwrap();

        let publish = async |name: &str, text: &str| {
            store
                .publish_knowledge(
                    admin,
                    collection,
                    0,
                    KnowledgeDocument {
                        external_id: name.into(),
                        title: name.into(),
                        source_revision: "1".into(),
                        url: None,
                        authority: KnowledgeUse::Record,
                        effective_from: None,
                        effective_until: None,
                        records: vec![KnowledgeRecord {
                            locator: "Invoice".into(),
                            text: text.into(),
                        }],
                    },
                )
                .await
                .unwrap();
            let hits = store
                .search_knowledge(
                    admin,
                    KnowledgeQuery {
                        query: name.into(),
                        collection_id: Some(collection),
                        limit: Some(1),
                    },
                )
                .await
                .unwrap();
            assert_eq!(hits[0].excerpt, text);
            hits.into_iter().next().unwrap()
        };
        let prior = publish("remit-1", DISPUTE).await;
        let current = publish("remit-2", MATCH).await;
        let decision = Uuid::new_v4();
        let generation = store
            .attest_precedence(
                admin,
                collection,
                Attestation {
                    id: decision,
                    generation,
                    governing: Passage::from(&current),
                    alternative: Passage::from(&prior),
                },
            )
            .await
            .unwrap();
        Self {
            ledger,
            runtime: Runtime::new(Duration::from_secs(15)).unwrap(),
            observed,
            server,
            collection,
            worker,
            reviewer,
            current,
            prior,
            decision,
            generation,
        }
    }

    async fn proposal(&self) -> (Uuid, PendingReview) {
        let Ledger {
            store, admin, seat, ..
        } = &self.ledger;
        // Assign the older record only: the governing one must be retrieved
        // and paired by the application, not injected by the fixture.
        let task = store
            .submit(
                admin,
                *seat,
                "Check invoice",
                json!({
                    "knowledge_citations":[self.prior.citation_id]
                }),
                "assigned-source",
            )
            .await
            .unwrap()
            .id;
        assert_eq!(
            Box::pin(self.runtime.step(store, None)).await.unwrap(),
            Step::AwaitingApproval { task_id: task }
        );
        let (a, b) = (self.current.citation_id, self.prior.citation_id);
        {
            let calls = self.observed.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            let records = calls[0].as_array().unwrap();
            assert_eq!(records.len(), 2);
            for (record, id, peer, status, text) in [
                (&records[0], a, b, "governing", MATCH),
                (&records[1], b, a, "superseded", DISPUTE),
            ] {
                assert_eq!(record["citation"], json!(id));
                assert_eq!(record["text"], text);
                assert_eq!(
                    record["owner_precedence"],
                    json!({"paired_citation":peer,"status":status})
                );
            }
        }
        let pins: Vec<Uuid> = sqlx::query_scalar(
            "SELECT citation_id FROM task_knowledge_dependencies
            WHERE task_id=$1 AND principal_id=$2 AND precedence_id=$3",
        )
        .bind(task)
        .bind(self.worker)
        .bind(self.decision)
        .fetch_all(store.postgres())
        .await
        .unwrap();
        assert!(pins.len() == 2 && pins.contains(&a) && pins.contains(&b));
        let detail = store.detail(admin, task).await.unwrap();
        assert!(detail.receipts.is_empty());
        self.assert_io(0);
        (task, detail.review.unwrap())
    }

    fn assert_io(&self, count: usize) {
        assert_eq!(self.observed.calls.lock().unwrap().len(), 1);
        self.assert_ledger_io(count);
    }

    fn assert_ledger_io(&self, count: usize) {
        assert_eq!(self.observed.writes.load(Ordering::SeqCst), count);
        assert_eq!(self.observed.reads.load(Ordering::SeqCst), count);
    }
}

// Observe the write actually waiting on our lock, independent of SQL text,
// planner timing or the order in which the two futures are polled.
async fn wait_for_write(gate: &mut sqlx::PgConnection, table: &str) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
             AND relation=$1::text::regclass AND mode='RowExclusiveLock'
             AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
        )
        .bind(table)
        .fetch_one(&mut *gate)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("approval never reached the write");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawal_while_approval_waits_rolls_back_the_decision(pool: sqlx::PgPool) {
    stale_approval(pool, Change::WithdrawDecision).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn worker_revocation_during_approval_hides_the_now_stale_action(pool: sqlx::PgPool) {
    stale_approval(pool, Change::RevokeWorker).await;
}

enum Change {
    WithdrawDecision,
    RevokeWorker,
}

async fn stale_approval(pool: sqlx::PgPool, change: Change) {
    let case = Case::start(pool.clone()).await;
    let (task, review) = case.proposal().await;
    let Ledger { store, admin, .. } = &case.ledger;
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE approvals IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let withdraw = async {
        wait_for_write(&mut gate, "approvals").await;
        match change {
            Change::WithdrawDecision => store
                .withdraw_precedence(admin, case.collection, case.decision, case.generation)
                .await
                .unwrap(),
            Change::RevokeWorker => store
                .set_collection_grant(admin, case.collection, case.generation, case.worker, None)
                .await
                .unwrap(),
        };
        gate.commit().await.unwrap();
    };
    let (decision, ()) = tokio::join!(store.approve(admin, review.id, &review.digest), withdraw);
    let (state, approvals, events, attempts): (String, i64, i64, i64) = sqlx::query_as(
        "SELECT state,
         (SELECT count(*) FROM approvals WHERE proposal_id=$2),
         (SELECT count(*) FROM history WHERE task_id=$1 AND event='effect.approved'),
         (SELECT count(*) FROM attempts WHERE proposal_id=$2)
         FROM tasks WHERE id=$1",
    )
    .bind(task)
    .bind(review.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (state.as_str(), approvals, events, attempts),
        ("waiting_approval", 0, 0, 0)
    );
    match change {
        Change::WithdrawDecision => assert!(matches!(decision, Err(Error::Denied))),
        Change::RevokeWorker => assert!(matches!(decision, Err(Error::Conflict(_)))),
    }
    assert!(store.detail(admin, task).await.unwrap().review.is_none());
    assert!(
        store
            .decisions(admin, Default::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        Box::pin(case.runtime.step(store, None)).await.unwrap(),
        Step::Idle
    );
    case.assert_io(0);
}

async fn reviewer_chat(case: &Case) -> ChatActor {
    let Ledger { store, admin, .. } = &case.ledger;
    let (connection, tenant, object) = teams_actor(&case.ledger, case.reviewer).await;
    let actor = ChatActor {
        connection,
        provider: "teams",
        realm: tenant.to_string(),
        external_actor: object.to_string(),
    };
    store
        .configure_cards(
            admin,
            connection,
            Some(CardSettings {
                desk_url: "https://desk.example.org".into(),
                approvals: true,
            }),
        )
        .await
        .unwrap();
    actor
}

async fn offer(
    case: &Case,
    actor: &ChatActor,
    task: Uuid,
    proposal_id: Option<Uuid>,
) -> (Uuid, Uuid) {
    let Ledger { store, admin, .. } = &case.ledger;
    let revision = store.detail(admin, task).await.unwrap().task.revision;
    let card = store
        .issue_card(
            admin,
            task,
            CardIssue {
                connection: actor.connection,
                external_actor: actor.external_actor.clone(),
                employee_id: case.reviewer,
                revision,
                instruction: proposal_id.is_none().then(|| "Check invoice".into()),
                proposal_id,
            },
        )
        .await
        .unwrap();
    let inbox = store.card_inbox(actor).await.unwrap().unwrap();
    assert_eq!(inbox.task_id, task);
    (card, inbox.action_ref)
}

fn response(actor: &ChatActor, action_ref: Uuid, action: CardAction) -> CardEvent {
    CardEvent {
        actor: ChatActor {
            provider: actor.provider,
            connection: actor.connection,
            realm: actor.realm.clone(),
            external_actor: actor.external_actor.clone(),
        },
        event_id: format!("{action_ref}-{action:?}"),
        action_ref,
        evidence: (action == CardAction::Complete).then(|| "Saw confirmation".into()),
        action,
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reviewer_expiry_during_card_update_rolls_back_the_callback(pool: sqlx::PgPool) {
    let case = Case::start(pool.clone()).await;
    let (task, review) = case.proposal().await;
    let Ledger { store, admin, .. } = &case.ledger;
    let actor = reviewer_chat(&case).await;
    let (card, action_ref) = offer(&case, &actor, task, Some(review.id)).await;
    let event = response(&actor, action_ref, CardAction::Approve);

    // SHARE permits the card lookup and row lock but blocks the final
    // UPDATE, after the common approval path has queued the task.
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE chat_cards IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let expire = async {
        wait_for_write(&mut gate, "chat_cards").await;
        // Simulate a clock boundary for the reader alone. Revoking the
        // grant would also change the worker's collection generation.
        let update = sqlx::query(
            "UPDATE knowledge_members SET expires_at=clock_timestamp()
            WHERE collection_id=$1 AND principal_id=$2",
        )
        .bind(case.collection)
        .bind(case.reviewer)
        .execute(&mut *gate)
        .await
        .unwrap();
        assert_eq!(update.rows_affected(), 1);
        gate.commit().await.unwrap();
    };
    let (decision, ()) = tokio::join!(store.act_on_card(event), expire);
    let (state, callbacks, approved, worker_current, reviewer_reads): (
        String,
        i64,
        i64,
        bool,
        bool,
    ) = sqlx::query_as(
        "SELECT state,
         (SELECT count(*) FROM chat_card_callbacks WHERE card_id=$1),
         (SELECT count(*) FROM approvals WHERE proposal_id=$2),
         task_knowledge_current(task_id), task_knowledge_readable(task_id,employee_id)
         FROM chat_cards WHERE id=$1",
    )
    .bind(card)
    .bind(review.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (
            state.as_str(),
            callbacks,
            approved,
            worker_current,
            reviewer_reads
        ),
        ("offered", 0, 0, true, false)
    );
    assert!(matches!(decision, Err(Error::Denied)));
    case.assert_io(0);
    // A different, still-authorized reviewer can approve the exact proposal.
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    assert!(
        matches!(Box::pin(case.runtime.step(store, None)).await.unwrap(),
        Step::Verified { task_id, .. } if task_id == task)
    );
    case.assert_io(1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn approved_remittance_is_not_written_after_worker_source_loss(pool: sqlx::PgPool) {
    let case = Case::start(pool.clone()).await;
    let (task, review) = case.proposal().await;
    let Ledger { store, admin, .. } = &case.ledger;
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    store
        .set_collection_grant(admin, case.collection, case.generation, case.worker, None)
        .await
        .unwrap();
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(
        Box::pin(case.runtime.step(&restarted, None)).await.unwrap(),
        Step::Held { task_id: task }
    );
    assert_eq!(
        Box::pin(case.runtime.step(&restarted, None)).await.unwrap(),
        Step::Idle
    );
    let attempts: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts WHERE proposal_id=$1")
        .bind(review.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts, 0);
    case.assert_io(0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn current_cited_remittance_reaches_one_write_and_verified_readback(pool: sqlx::PgPool) {
    let case = Case::start(pool.clone()).await;
    let (task, review) = case.proposal().await;
    let Ledger { store, admin, .. } = &case.ledger;
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    let restarted = Store::from_pool(pool).await.unwrap();
    let step = Box::pin(case.runtime.step(&restarted, None)).await.unwrap();
    let Step::Verified {
        task_id,
        attempt_id,
    } = step
    else {
        panic!("expected proof, got {step:?}")
    };
    assert_eq!(task_id, task);
    let detail = restarted.detail(admin, task).await.unwrap();
    assert_eq!(detail.receipts.len(), 1);
    assert!(detail.receipts[0].verified);
    assert_eq!(detail.receipts[0].attempt_id, attempt_id);
    assert_eq!(
        detail.receipts[0].evidence,
        json!({"id":"INV-7","status":"matched"})
    );
    case.assert_io(1);
}
