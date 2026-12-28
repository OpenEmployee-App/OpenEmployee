//! Inject faults on the provider side of a broker fixture, never on the model route.
use super::*;
use axum::{
    extract::{Request, State},
    http::{Method, StatusCode, header},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
};
use openemployee_store::Revocable;

enum Fault {
    Partial,
    Record(String),
    ChangedField(String, Value),
    ConflictingTarget(&'static str, Value),
    MixedError,
    Refuse(StatusCode),
    Revoke(Box<(Store, Human, Uuid)>),
    Pause(Arc<PauseReply>),
    LoseReply,
}

#[derive(Default)]
struct Data {
    requests: Vec<(Method, String, bool)>,
    accepted: Vec<String>,
    fault: Option<(usize, Fault)>,
    editing_record: bool,
}

#[derive(Clone, Default)]
pub(super) struct Probe(Arc<Mutex<Data>>);

impl Probe {
    pub(super) fn layer(&self, app: Router) -> Router {
        app.layer(from_fn_with_state(self.clone(), serve))
    }

    fn arm(&self, n: usize, fault: Fault) {
        *self.0.lock().unwrap() = Data {
            editing_record: matches!(
                fault,
                Fault::MixedError | Fault::ChangedField(..) | Fault::ConflictingTarget(..)
            ),
            fault: Some((n, fault)),
            ..Data::default()
        };
    }

    fn check(&self, n: usize, route: &str, write: Option<usize>) {
        let state = self.0.lock().unwrap();
        assert_eq!(state.requests.len(), n);
        assert_eq!(state.requests[n - 1].1, route);
        assert!(state.fault.is_none());
        // A fixture panic closes the connection, which can also hold a task.
        assert!(
            !state.editing_record,
            "provider never built the intended reply"
        );
        for (i, (method, path, fresh)) in state.requests.iter().enumerate() {
            if Some(i + 1) == write {
                assert_ne!(method, Method::GET, "{path}");
            } else {
                assert_eq!(method, Method::GET, "{path}");
                assert!(*fresh, "{path}");
            }
        }
    }
}

async fn serve(State(probe): State<Probe>, req: Request, next: Next) -> Response {
    let fault = {
        let mut state = probe.0.lock().unwrap();
        state.requests.push((
            req.method().clone(),
            req.uri().path().into(),
            req.headers()
                .get(header::CACHE_CONTROL)
                .is_some_and(|v| v == "no-cache"),
        ));
        let n = state.requests.len();
        state
            .fault
            .take_if(|(i, _)| *i == n)
            .map(|(_, fault)| fault)
    };
    if let Some(Fault::Refuse(code)) = fault {
        return code.into_response();
    }
    let write = (req.method() != Method::GET).then(|| req.uri().path().to_owned());
    let mut response = next.run(req).await;
    if let Some(path) = write
        && response.status().is_success()
    {
        probe.0.lock().unwrap().accepted.push(path);
    }
    match fault {
        Some(Fault::Record(body)) => {
            return ([(header::CONTENT_TYPE, "application/json")], body).into_response();
        }
        Some(Fault::Partial) => {
            response
                .headers_mut()
                .insert(header::CONTENT_RANGE, "bytes 0-99/500".parse().unwrap());
        }
        Some(
            fault @ (Fault::MixedError | Fault::ChangedField(..) | Fault::ConflictingTarget(..)),
        ) => {
            let bytes = axum::body::to_bytes(response.into_body(), 1_048_576)
                .await
                .unwrap();
            let mut body: Value = serde_json::from_slice(&bytes).unwrap();
            let edited = match fault {
                Fault::MixedError => {
                    body["error"] = json!({"message": "incomplete results"});
                    Json(body).into_response()
                }
                Fault::ChangedField(pointer, other) => {
                    let field = body.pointer_mut(&pointer).unwrap();
                    assert_ne!(*field, other);
                    *field = other;
                    Json(body).into_response()
                }
                Fault::ConflictingTarget(pointer, other) => {
                    let field = body.pointer(pointer).unwrap();
                    assert_ne!(*field, other);
                    let name = json!(pointer.rsplit('/').next().unwrap());
                    let member = format!("{name}:{field}");
                    let original = body.to_string();
                    assert_eq!(original.matches(&member).count(), 1);
                    let conflict = original.replace(&member, &format!("{name}:{other},{member}"));
                    // Last-value-wins parsing would show exactly the expected record.
                    assert_eq!(serde_json::from_str::<Value>(&conflict).unwrap(), body);
                    ([(header::CONTENT_TYPE, "application/json")], conflict).into_response()
                }
                _ => unreachable!(),
            };
            probe.0.lock().unwrap().editing_record = false;
            return edited;
        }
        Some(Fault::Revoke(authority)) => {
            let (store, actor, connection) = *authority;
            store
                .revoke(&actor, Revocable::Connection, connection)
                .await
                .unwrap();
        }
        Some(Fault::Pause(pause)) => pause.after_change().await,
        Some(Fault::LoseReply) => {
            let mut state = probe.0.lock().unwrap();
            state.fault = Some((state.requests.len() + 1, Fault::Partial));
            return StatusCode::BAD_GATEWAY.into_response();
        }
        _ => {}
    }
    response
}

impl Run {
    async fn receipt_count(&self) -> usize {
        self.store
            .detail(&self.admin, self.task)
            .await
            .unwrap()
            .receipts
            .len()
    }

    async fn expect_hold(&self, fault: Fault, n: usize, route: &str, write: Option<usize>) {
        let previous = self.receipt_count().await;
        self.provider.arm(n, fault);
        assert_eq!(self.step().await, Step::Held { task_id: self.task });
        assert_eq!(self.step().await, Step::Idle);
        assert_eq!(self.receipt_count().await, previous);
        self.provider.check(n, route, write);
    }

    pub(super) async fn refuse_partial(&self, n: usize, route: &str) {
        self.expect_hold(Fault::Partial, n, route, None).await;
    }

    pub(super) async fn read_failures(&self, route: &str, records: Vec<String>) -> Value {
        self.recover_read(1, route, records.into_iter().map(Fault::Record))
            .await
    }

    pub(super) async fn retry_worker_read(
        &self,
        n: usize,
        route: &str,
        pointer: &'static str,
        other: Value,
    ) -> Value {
        self.recover_read(
            n,
            route,
            [
                Fault::ChangedField(pointer.into(), other.clone()),
                Fault::ConflictingTarget(pointer, other),
            ],
        )
        .await
    }

    async fn recover_read(
        &self,
        n: usize,
        route: &str,
        records: impl IntoIterator<Item = Fault>,
    ) -> Value {
        let previous = self.receipt_count().await;
        let refusals = [
            Fault::Refuse(StatusCode::FORBIDDEN),
            Fault::Refuse(StatusCode::TOO_MANY_REQUESTS),
            Fault::Partial,
            Fault::MixedError,
        ];
        for fault in refusals.into_iter().chain(records) {
            self.expect_hold(fault, n, route, None).await;
            let detail = self.store.detail(&self.admin, self.task).await.unwrap();
            self.store
                .retry_held(&self.admin, self.task, detail.task.revision)
                .await
                .unwrap();
        }
        let receipt = self.verified().await;
        self.provider.check(2 * n, route, None);
        assert_eq!(self.receipt_count().await, previous + 1);
        receipt
    }

    pub(super) async fn stale_read(&self, n: usize, route: &str, field: &str, stale: Value) {
        self.verified().await;
        self.provider.check(n, route, None);
        self.reject_regression(n, route, Fault::ChangedField(field.into(), stale))
            .await;
    }

    pub(super) async fn old_replica_after_write(&self, n: usize, route: &str, before: Value) {
        assert!(self.receipt_count().await >= 2);
        self.reject_regression(n, route, Fault::Record(before.to_string()))
            .await;
    }

    async fn reject_regression(&self, n: usize, route: &str, fault: Fault) {
        let prior = self
            .store
            .detail(&self.admin, self.task)
            .await
            .unwrap()
            .receipts;
        // Each fixture starts by reading this record. Repeat that exact read,
        // even after one or more reviewed edits have been committed.
        let sqlx::types::Json(effect): sqlx::types::Json<Effect> = sqlx::query_scalar(
            "SELECT effect FROM proposals WHERE task_id=$1 AND state='verified'
             ORDER BY revision LIMIT 1",
        )
        .bind(self.task)
        .fetch_one(self.store.postgres())
        .await
        .unwrap();
        let read = async || {
            let lease = self.store.claim_live().await.unwrap().unwrap();
            let id = self.store.propose(&lease, effect.clone()).await.unwrap();
            self.runtime
                .dispatch_proposal(&self.store, &lease, Some(&self.key), id)
                .await
                .unwrap()
        };
        self.provider.arm(n, fault);
        assert_eq!(read().await, Step::Held { task_id: self.task });
        assert_eq!(self.step().await, Step::Idle);
        self.provider.check(n, route, None);
        let detail = self.store.detail(&self.admin, self.task).await.unwrap();
        assert_eq!(
            detail.wait,
            Some(openemployee_store::TaskWait::ConflictingRead)
        );
        assert_eq!(detail.receipts.len(), prior.len());
        for (kept, original) in detail.receipts.iter().zip(&prior) {
            assert_eq!(kept.attempt_id, original.attempt_id);
            assert_eq!(kept.evidence, original.evidence);
        }
        self.store
            .retry_held(&self.admin, self.task, detail.task.revision)
            .await
            .unwrap();
        assert!(matches!(read().await, Step::Verified { .. }));
        self.provider.check(2 * n, route, None);
        assert_eq!(self.receipt_count().await, prior.len() + 1);
        assert!(
            self.store
                .detail(&self.admin, self.task)
                .await
                .unwrap()
                .wait
                .is_none()
        );
    }

    pub(super) async fn interrupted_read(&self, n: usize, route: &str, capability: &str) -> Value {
        let previous = self.receipt_count().await;
        let pause = Arc::new(PauseReply::default());
        self.provider.arm(n, Fault::Pause(pause.clone()));
        let mut late = std::pin::pin!(self.runtime.step(&self.store, Some(&self.key)));
        tokio::select! {
            _ = pause.applied.notified() => {},
            result = &mut late => panic!("read did not reach its last request: {result:?}"),
        }
        let db = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        let (old, effect): (Uuid, Value) = sqlx::query_as(
            "SELECT a.id,p.effect FROM attempts a JOIN proposals p ON a.proposal_id=p.id
             WHERE p.task_id=$1 AND a.outcome='dispatching' AND p.state='dispatching'",
        )
        .bind(self.task)
        .fetch_one(db.postgres())
        .await
        .unwrap();
        assert_eq!(effect["capability"], capability);
        self.expire_reader(&db).await;
        let held = db.detail(&self.admin, self.task).await.unwrap();
        assert_eq!(held.task.state, "waiting");
        assert_eq!(
            held.wait,
            Some(openemployee_store::TaskWait::InterruptedRead)
        );
        assert_eq!(held.receipts.len(), previous);
        let runtime = Runtime::new(Duration::from_secs(15)).unwrap();
        assert_eq!(
            runtime.step(&db, Some(&self.key)).await.unwrap(),
            Step::Idle
        );
        assert!(
            runtime
                .reconcile(&db, &self.admin, old, Some(&self.key))
                .await
                .is_err()
        );
        self.provider.check(n, route, None);
        db.retry_held(&self.admin, self.task, held.task.revision)
            .await
            .unwrap();
        assert!(
            db.detail(&self.admin, self.task)
                .await
                .unwrap()
                .wait
                .is_none()
        );
        assert!(
            db.retry_held(&self.admin, self.task, held.task.revision)
                .await
                .is_err()
        );
        let Step::Verified {
            task_id,
            attempt_id,
        } = runtime.step(&db, Some(&self.key)).await.unwrap()
        else {
            panic!("expected a fresh observation after explicit retry")
        };
        assert_eq!(task_id, self.task);
        assert_ne!(old, attempt_id);
        pause.resume.notify_one();
        assert!(!matches!(late.await, Ok(Step::Verified { .. })));
        self.provider.check(2 * n, route, None);
        assert_eq!(self.receipt_count().await, previous + 1);
        let confirmed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM attempts a JOIN proposals p ON p.id=a.proposal_id
                JOIN receipts r ON r.attempt_id=a.id AND r.verified
                JOIN attempts prior ON prior.id=$1 JOIN proposals original ON original.id=prior.proposal_id
                WHERE a.id=$2 AND a.outcome='verified' AND p.state='verified'
                AND p.task_id=original.task_id AND p.revision>original.revision AND p.effect=original.effect
                AND prior.outcome='rejected' AND original.state='rejected'
                AND NOT EXISTS(SELECT FROM receipts WHERE attempt_id=prior.id))")
            .bind(old).bind(attempt_id).fetch_one(db.postgres()).await.unwrap();
        assert!(confirmed);
        self.receipt(attempt_id).await
    }

    async fn interrupted_without_contract(&self, change: &'static str) {
        let pause = Arc::new(PauseReply::default());
        self.provider.arm(1, Fault::Pause(pause.clone()));
        let mut late = std::pin::pin!(self.runtime.step(&self.store, Some(&self.key)));
        tokio::select! {
            _ = pause.applied.notified() => {},
            result = &mut late => panic!("expected a pending read, got {result:?}"),
        }
        let changed = sqlx::query(change)
            .bind(self.connection)
            .execute(self.store.postgres())
            .await
            .unwrap();
        assert_eq!(changed.rows_affected(), 1);
        self.expire_reader(&self.store).await;
        let held = self.store.detail(&self.admin, self.task).await.unwrap();
        assert_eq!(held.task.state, "needs_reconciliation");
        assert!(held.wait.is_none());
        assert!(
            self.store
                .retry_held(&self.admin, self.task, held.task.revision)
                .await
                .is_err()
        );
        pause.resume.notify_one();
        assert!(!matches!(late.await, Ok(Step::Verified { .. })));
        assert_eq!(self.receipt_count().await, 0);
        assert_eq!(self.step().await, Step::Idle);
        self.provider.check(1, "/api/v2/tickets/52", None);
    }

    async fn expire_reader(&self, db: &Store) {
        let changed = sqlx::query(
            "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
        )
        .bind(self.task)
        .execute(db.postgres())
        .await
        .unwrap();
        assert_eq!(changed.rows_affected(), 1);
        assert_eq!(db.sweep_expired().await.unwrap(), 1);
        assert_eq!(db.sweep_expired().await.unwrap(), 0);
    }

    pub(super) async fn revoke_read(&self, n: usize, route: &str) {
        self.expect_hold(
            Fault::Revoke(Box::new((
                self.store.clone(),
                self.admin.clone(),
                self.connection,
            ))),
            n,
            route,
            None,
        )
        .await;
    }

    pub(super) async fn revoke_preflight(&self, route: &str) {
        self.revoke_read(1, route).await;
    }

    pub(super) async fn withdrawn_after_write(&self, capability: &str, n: usize, route: &str) {
        let prior = self
            .store
            .detail(&self.admin, self.task)
            .await
            .unwrap()
            .receipts;
        self.provider.arm(
            n,
            Fault::Revoke(Box::new((
                self.store.clone(),
                self.admin.clone(),
                self.connection,
            ))),
        );
        // The provider has handled the request before the test withdraws
        // the grant. The broker can no longer perform a fresh readback.
        let Step::Reconciliation {
            task_id,
            attempt_id,
        } = self.step().await
        else {
            panic!("expected an uncertain dispatch of {capability}");
        };
        assert_eq!(task_id, self.task);
        let pending: String = sqlx::query_scalar(
            "SELECT p.effect->>'capability' FROM proposals p
             JOIN attempts a ON a.proposal_id=p.id WHERE p.task_id=$1 AND a.id=$2
             AND p.state='uncertain' AND a.outcome='uncertain'
             AND NOT EXISTS (SELECT FROM receipts r WHERE r.attempt_id=a.id)",
        )
        .bind(self.task)
        .bind(attempt_id)
        .fetch_one(self.store.postgres())
        .await
        .unwrap();
        assert_eq!(pending, capability);
        self.verify_stopped_write(n, route, Some(n), attempt_id, "needs_reconciliation", prior)
            .await;
    }

    pub(super) async fn refused_preflight(&self, capability: &str, n: usize, route: &str) {
        self.check_refusal(capability, n, route, StatusCode::FORBIDDEN, None)
            .await;
    }

    pub(super) async fn refused_confirmation(
        &self,
        capability: &str,
        write: usize,
        target: &str,
        reads: usize,
        proof: &str,
    ) {
        let previous = self
            .store
            .detail(&self.admin, self.task)
            .await
            .unwrap()
            .receipts;
        // Refuse the record itself, not an earlier identity or schema check.
        self.provider
            .arm(write + reads, Fault::Refuse(StatusCode::FORBIDDEN));
        let Step::Reconciliation {
            task_id,
            attempt_id,
        } = self.step().await
        else {
            panic!("missing confirmation was not held: {capability}");
        };
        assert_eq!(task_id, self.task);
        self.provider.check(write + reads, proof, Some(write));
        assert_eq!(self.provider.0.lock().unwrap().accepted, [target]);
        let db = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        let runtime = Runtime::new(Duration::from_secs(15)).unwrap();
        assert_eq!(
            runtime.step(&db, Some(&self.key)).await.unwrap(),
            Step::Idle
        );
        let held = db.detail(&self.admin, self.task).await.unwrap();
        assert_eq!(held.task.state, "needs_reconciliation");
        assert_eq!(held.result_check.unwrap().attempt_id, attempt_id);
        assert_eq!(held.receipts.len(), previous.len());
        for (old, kept) in previous.iter().zip(&held.receipts) {
            assert_eq!(old.attempt_id, kept.attempt_id);
            assert_eq!(old.evidence, kept.evidence);
        }
        let actual: String = sqlx::query_scalar(
            "SELECT p.effect->>'capability' FROM proposals p JOIN attempts a ON a.proposal_id=p.id
             WHERE p.task_id=$1 AND a.id=$2 AND p.state='uncertain' AND a.outcome='uncertain'",
        )
        .bind(self.task)
        .bind(attempt_id)
        .fetch_one(db.postgres())
        .await
        .unwrap();
        assert_eq!(actual, capability);
        self.provider.check(write + reads, proof, Some(write));
        self.recover_once(&runtime, &db, attempt_id, reads, proof)
            .await;
    }

    pub(super) async fn refused_write(
        &self,
        capability: &str,
        n: usize,
        route: &str,
        status: StatusCode,
    ) {
        self.check_refusal(capability, n, route, status, Some(n))
            .await;
    }

    async fn check_refusal(
        &self,
        capability: &str,
        n: usize,
        route: &str,
        status: StatusCode,
        write: Option<usize>,
    ) {
        let prior = self
            .store
            .detail(&self.admin, self.task)
            .await
            .unwrap()
            .receipts;
        self.expect_hold(Fault::Refuse(status), n, route, write)
            .await;
        let (id, rejected): (Uuid, String) = sqlx::query_as(
            "SELECT a.id,p.effect->>'capability' FROM proposals p
             JOIN attempts a ON a.proposal_id=p.id
             WHERE p.task_id=$1 AND p.state='rejected' AND a.outcome='rejected'
             AND NOT EXISTS (SELECT FROM receipts r WHERE r.attempt_id=a.id)",
        )
        .bind(self.task)
        .fetch_one(self.store.postgres())
        .await
        .unwrap();
        assert_eq!(rejected, capability);
        self.verify_stopped_write(n, route, write, id, "waiting", prior)
            .await;
        let held = self.store.detail(&self.admin, self.task).await.unwrap();
        let expected = match status {
            _ if write.is_none() => openemployee_store::TaskWait::WritePreflightFailed,
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => {
                openemployee_store::TaskWait::WriteAccessDenied
            }
            StatusCode::TOO_MANY_REQUESTS => openemployee_store::TaskWait::WriteRateLimited,
            _ => panic!("not an access or rate refusal"),
        };
        assert_eq!(held.wait, Some(expected));
    }

    async fn verify_stopped_write(
        &self,
        n: usize,
        route: &str,
        write: Option<usize>,
        id: Uuid,
        state: &str,
        prior: Vec<openemployee_store::ResultReceipt>,
    ) {
        let db = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        let restarted = Runtime::new(Duration::from_secs(15)).unwrap();
        assert_eq!(
            restarted.step(&db, Some(&self.key)).await.unwrap(),
            Step::Idle
        );
        assert!(
            restarted
                .reconcile(&db, &self.admin, id, Some(&self.key))
                .await
                .is_err()
        );
        self.provider.check(n, route, write);
        let after = db.detail(&self.admin, self.task).await.unwrap();
        assert_eq!(after.task.state, state);
        assert_eq!(after.receipts.len(), prior.len());
        for (old, kept) in prior.iter().zip(&after.receipts) {
            assert_eq!(old.attempt_id, kept.attempt_id);
            assert_eq!(old.evidence, kept.evidence);
        }
    }

    pub(super) async fn deny_write(&self, route: &str) {
        self.expect_hold(Fault::Refuse(StatusCode::FORBIDDEN), 2, route, Some(2))
            .await;
    }

    pub(super) async fn interrupted(&self, n: usize, route: &str) -> (Runtime, Store, Uuid) {
        let pause = Arc::new(PauseReply::default());
        self.provider.arm(n, Fault::Pause(pause.clone()));
        let saved = self.interrupt_after_change(&pause).await;
        self.provider.check(n, route, Some(n));
        saved
    }

    pub(super) async fn lost_reply(&self, route: &str) -> Uuid {
        let previous = self.receipt_count().await;
        self.provider.arm(2, Fault::LoseReply);
        let Step::Reconciliation {
            task_id,
            attempt_id,
        } = self.step().await
        else {
            panic!("expected uncertain dispatch");
        };
        assert_eq!(task_id, self.task);
        assert_eq!(self.step().await, Step::Idle);
        assert_eq!(self.receipt_count().await, previous);
        self.provider.check(3, route, Some(2));
        attempt_id
    }

    // Simulate an operator revisiting the original attempt while the provider
    // is still unhealthy. Only fresh complete evidence may settle it, once.
    pub(super) async fn recover_once(
        &self,
        runtime: &Runtime,
        db: &Store,
        id: Uuid,
        n: usize,
        route: &str,
    ) -> Value {
        let previous = self.receipt_count().await;
        let read = || runtime.reconcile(db, &self.admin, id, Some(&self.key));
        for fault in [
            Fault::Refuse(StatusCode::FORBIDDEN),
            Fault::Refuse(StatusCode::TOO_MANY_REQUESTS),
            Fault::Partial,
            Fault::MixedError,
        ] {
            self.provider.arm(n, fault);
            assert!(!read().await.unwrap());
            self.provider.check(n, route, None);
            assert_eq!(runtime.step(db, Some(&self.key)).await.unwrap(), Step::Idle);
            assert_eq!(self.receipt_count().await, previous);
        }
        // One reviewer already has a successful read in flight when another
        // settles the attempt. Its late reply must not create a second receipt.
        let pause = Arc::new(PauseReply::default());
        self.provider.arm(n, Fault::Pause(pause.clone()));
        let mut late = std::pin::pin!(read());
        tokio::select! {
            _ = pause.applied.notified() => {},
            result = &mut late => panic!("review missed the final read: {result:?}"),
        }
        assert!(read().await.unwrap());
        pause.resume.notify_one();
        assert!(!matches!(late.await, Ok(true)));
        assert!(read().await.is_err());
        self.provider.check(n * 2, route, None);
        assert_eq!(self.receipt_count().await, previous + 1);
        self.receipt(id).await
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn interrupted_read_with_a_changed_operation_stays_uncertain(pool: sqlx::PgPool) {
    let (run, _, writes) = zendesk(pool).await;
    run.interrupted_without_contract(
        "UPDATE operations SET definition=jsonb_set(definition, '{fixed_query}', '{\"version\":\"next\"}')
         WHERE connection_id=$1 AND capability='support.case.read'",
    ).await;
    assert!(writes.lock().unwrap().is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn interrupted_read_without_its_original_scope_stays_uncertain(pool: sqlx::PgPool) {
    let (run, _, writes) = zendesk(pool).await;
    run.interrupted_without_contract(
        "UPDATE attempts SET run_scope=NULL WHERE connection=$1 AND outcome='dispatching'",
    )
    .await;
    assert!(writes.lock().unwrap().is_empty());
}
