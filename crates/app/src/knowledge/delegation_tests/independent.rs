use super::*;
use openemployee_store::{Human, worker_sources::Refresh};
use std::{sync::atomic::AtomicBool, time::Duration};
use tokio::sync::Notify;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn private_and_worker_grants_remain_independent_during_report_delivery(pool: sqlx::PgPool) {
    Box::pin(review(pool, Scenario::Independent)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn departure_during_delivery_ends_all_private_drafts_but_keeps_worker_proof(
    pool: sqlx::PgPool,
) {
    Box::pin(review(pool, Scenario::DeliveryDeparture)).await;
}

pub(super) async fn close(store: &Store, admin: &Human, employee: Uuid) {
    let people = store.local_access(admin).await.unwrap();
    let record = people["people"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == employee.to_string())
        .unwrap();
    store
        .close_local_employee(
            admin,
            employee,
            openemployee_store::local_access::EmployeeDeparture {
                expected_revision: serde_json::from_value(record["local_revision"].clone())
                    .unwrap(),
                confirm_name: "Employee".into(),
            },
        )
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_newer_denial_fences_another_tasks_reply_even_without_prior_search(pool: sqlx::PgPool) {
    Box::pin(review(pool, Scenario::NoPriorSearch)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_live_only_denial_fences_an_earlier_private_report(pool: sqlx::PgPool) {
    Box::pin(review(pool, Scenario::LiveWithdrawal)).await;
}

#[derive(Default)]
pub(super) struct ReadGate {
    pub worker_reads: AtomicUsize,
    block: AtomicBool,
    deny: AtomicBool,
    started: Notify,
    resume: Notify,
}

impl ReadGate {
    pub(super) fn deny_personal_read(&self, denied: bool) {
        self.deny.store(denied, Ordering::SeqCst);
    }

    pub async fn before_response(&self) -> Result<(), StatusCode> {
        if self.deny.load(Ordering::SeqCst) {
            return Err(StatusCode::NOT_FOUND);
        }
        if self.block.swap(false, Ordering::SeqCst) {
            self.started.notify_one();
            self.resume.notified().await;
        }
        Ok(())
    }
}

pub(super) struct Paths<'a> {
    pub store: &'a Store,
    pub admin: &'a Human,
    pub employee: &'a Human,
    pub worker: Uuid,
    pub connection: Uuid,
    pub collection: Uuid,
    pub seat: Uuid,
    pub client: &'a reqwest::Client,
    pub key: &'a Keyring,
    pub base: &'a str,
    pub token: &'a str,
    pub gate: &'a ReadGate,
}

impl Paths<'_> {
    async fn assert_ended(&self, task: Uuid) {
        let (revoked, expired, cleared, kept): (bool, bool, bool, bool) = sqlx::query_as(
            "SELECT g.revoked_at IS NOT NULL, d.expires_at<=clock_timestamp(),
                d.report IS NULL AND d.source_revision IS NULL,
                d.model_id IS NOT NULL AND d.recorded_at IS NOT NULL AND t.requester_id=$2
            FROM task_delegations d JOIN knowledge_delegations g ON g.id=d.grant_id
            JOIN tasks t ON t.id=d.task_id WHERE d.task_id=$1",
        )
        .bind(task)
        .bind(self.employee.id())
        .fetch_one(self.store.postgres())
        .await
        .unwrap();
        assert!(revoked, "the personal delegation is still outstanding");
        assert!(cleared, "the canceled private draft is still stored");
        assert!(expired, "the task's personal exception has not ended");
        assert!(kept, "lost report provenance or original requester");
    }

    pub async fn close_during_delivery(&self, task: Uuid, additional: Delegate) {
        self.bind(false).await;
        self.ordinary_read("worker-before-departure").await;
        let binding = self.worker_proof().await.unwrap();
        let (_, other) = self.another_review(additional).await;
        for id in [task, other] {
            self.store
                .personal_evidence(self.employee, id)
                .await
                .unwrap();
        }
        let replica = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        let response = self
            .during_report(task, close(&replica, self.admin, self.employee.id()))
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(!response.text().await.unwrap().contains("Friday"));
        assert!(self.store.authenticate(self.token).await.is_err());
        assert_eq!(self.worker_proof().await, Some(binding));
        for id in [task, other] {
            assert!(replica.personal_evidence(self.employee, id).await.is_err());
            self.assert_ended(id).await;
        }
    }

    pub(super) async fn bind(&self, personal: bool) -> Uuid {
        let actor = if personal { self.employee } else { self.admin };
        self.store
            .bind_source_identity(
                actor,
                self.connection,
                BindSource {
                    principal_id: if personal {
                        self.employee.id()
                    } else {
                        self.worker
                    },
                    subject: if personal { "account" } else { "worker" }.into(),
                    credential: if personal {
                        "personal-only"
                    } else {
                        "worker-only"
                    }
                    .into(),
                    expires_at: Utc::now() + chrono::Duration::days(7),
                },
                self.key,
            )
            .await
            .unwrap()
    }

    pub(super) async fn ordinary_read(&self, label: &str) {
        self.worker_query(label, "Friday").await;
    }

    pub(super) async fn worker_query(&self, label: &str, query: &str) {
        let task = self
            .store
            .submit(self.admin, self.seat, query, json!({}), label)
            .await
            .unwrap();
        let lease = self.store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task.id);
        assert!(self.store.delegated_read(&lease).await.unwrap().is_none());
        worker_sources::refresh(self.store, &lease, Some(self.key), Refresh::Initial)
            .await
            .unwrap();
        self.store.hold(&lease, "fixture_review").await.unwrap();
    }

    pub(super) async fn worker_proof(&self) -> Option<Uuid> {
        self.worker_item("19").await
    }

    pub(super) async fn worker_item(&self, item: &str) -> Option<Uuid> {
        sqlx::query_scalar(
            "SELECT DISTINCT binding FROM readable_passages
            WHERE collection_id=$1 AND external_id=$3 AND principal_id=$2",
        )
        .bind(self.collection)
        .bind(self.worker)
        .bind(item)
        .fetch_optional(self.store.postgres())
        .await
        .unwrap()
    }

    async fn during_report(
        &self,
        task: Uuid,
        revoke: impl Future<Output = ()>,
    ) -> reqwest::Response {
        self.gate.block.store(true, Ordering::SeqCst);
        let report = self
            .client
            .get(format!(
                "{}/api/v1/knowledge/tasks/{task}/private-report",
                self.base
            ))
            .bearer_auth(self.token)
            .send();
        let withdraw = async {
            tokio::time::timeout(Duration::from_secs(8), self.gate.started.notified())
                .await
                .unwrap();
            revoke.await;
            self.gate.resume.notify_one();
        };
        let (response, ()) = tokio::join!(report, withdraw);
        response.unwrap()
    }

    async fn another_review(&self, additional: Delegate) -> (Uuid, Uuid) {
        let standing = self
            .store
            .delegate_source(self.employee, additional)
            .await
            .unwrap();
        let next = self
            .store
            .submit(
                self.employee,
                self.seat,
                "Another private review",
                json!({"personal_research":standing}),
                "another-review",
            )
            .await
            .unwrap();
        let runtime = Runtime::new(Duration::from_secs(10)).unwrap();
        assert_eq!(
            runtime.step(self.store, Some(self.key)).await.unwrap(),
            Step::Held { task_id: next.id }
        );
        (standing, next.id)
    }

    pub async fn newer_denial(&self, task: Uuid, additional: Delegate, synchronized: bool) {
        let (_, other) = self.another_review(additional).await;
        let other_report = || {
            self.client
                .get(format!(
                    "{}/api/v1/knowledge/tasks/{other}/private-report",
                    self.base
                ))
                .bearer_auth(self.token)
                .send()
        };
        let response = self
            .during_report(task, async {
                self.gate.deny.store(true, Ordering::SeqCst);
                let denied = if synchronized {
                    other_report().await.unwrap()
                } else {
                    self.client
                        .post(format!(
                            "{}/api/v1/knowledge/sources/{}/fetch",
                            self.base, self.connection
                        ))
                        .bearer_auth(self.token)
                        .json(&json!({"operation":"read","collection":self.collection,"item":"19"}))
                        .send()
                        .await
                        .unwrap()
                };
                assert_eq!(denied.status(), StatusCode::NOT_FOUND);
                assert!(!denied.text().await.unwrap().contains("Friday"));
                if !synchronized {
                    // Fresh access may be exercised while the first reply is
                    // still in flight. It must not authorize that older reply.
                    self.gate.deny.store(false, Ordering::SeqCst);
                    assert_eq!(other_report().await.unwrap().status(), StatusCode::OK);
                }
            })
            .await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "a late response cannot overtake a newer denial"
        );
        assert!(!response.text().await.unwrap().contains("Friday"));
        self.gate.deny.store(false, Ordering::SeqCst);
        assert_eq!(other_report().await.unwrap().status(), StatusCode::OK);
        if !synchronized {
            let expired = self
                .during_report(task, async {
                    let pending = sqlx::query(
                        "UPDATE knowledge_pending_personal_reads SET expires_at=clock_timestamp()",
                    )
                    .execute(self.store.postgres())
                    .await
                    .unwrap();
                    assert_eq!(pending.rows_affected(), 1);
                })
                .await;
            assert_eq!(expired.status(), StatusCode::FORBIDDEN);
            assert!(!expired.text().await.unwrap().contains("Friday"));
            let unaffected = self
                .during_report(task, async {
                    let other_item = self
                        .client
                        .post(format!(
                            "{}/api/v1/knowledge/sources/{}/fetch",
                            self.base, self.connection
                        ))
                        .bearer_auth(self.token)
                        .json(&json!({"operation":"read","collection":self.collection,"item":"20"}))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(other_item.status(), StatusCode::NOT_FOUND);
                })
                .await;
            assert_eq!(unaffected.status(), StatusCode::OK);
            return;
        }
        assert!(
            self.store
                .search_knowledge(
                    self.employee,
                    KnowledgeQuery {
                        collection_id: Some(self.collection),
                        query: "Friday".into(),
                        limit: None
                    }
                )
                .await
                .unwrap()
                .is_empty(),
            "a live read cannot issue an indexed search grant"
        );
    }

    pub async fn exercise(&self, task: Uuid, personal_identity: Uuid, additional: Delegate) {
        let worker_identity = self.bind(false).await;
        self.ordinary_read("worker-first").await;
        let first_binding = self.worker_proof().await.unwrap();
        let (standing, next) = self.another_review(additional).await;
        let response = self
            .during_report(task, async {
                self.store
                    .revoke_source_identity(self.admin, worker_identity)
                    .await
                    .unwrap();
            })
            .await;
        assert!(self.worker_proof().await.is_none());
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "worker disconnect must not revoke personal access"
        );
        assert_eq!(
            response.json::<Value>().await.unwrap()["report"],
            "Deadline: Friday"
        );
        self.bind(false).await;
        assert!(
            self.worker_proof().await.is_none(),
            "a replacement needs its own fresh read"
        );
        self.ordinary_read("worker-again").await;
        let fresh_binding = self.worker_proof().await.unwrap();
        assert_ne!(first_binding, fresh_binding);
        assert_eq!(self.gate.worker_reads.load(Ordering::SeqCst), 2);

        let response = self
            .during_report(next, async {
                self.store
                    .revoke_delegation(self.employee, standing)
                    .await
                    .unwrap();
            })
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(!response.text().await.unwrap().contains("Friday"));
        assert_eq!(self.worker_proof().await, Some(fresh_binding));
        assert!(
            self.store
                .personal_evidence(self.employee, task)
                .await
                .is_ok()
        );
        assert!(
            self.store
                .personal_evidence(self.employee, next)
                .await
                .is_err()
        );

        let response = self
            .during_report(task, async {
                self.store
                    .revoke_source_identity(self.employee, personal_identity)
                    .await
                    .unwrap();
            })
            .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(!response.text().await.unwrap().contains("Friday"));
        self.store
            .revoke_source_identity(self.employee, personal_identity)
            .await
            .unwrap();
        self.assert_ended(task).await;
        self.assert_ended(next).await;
        self.bind(true).await;
        for old in [task, next] {
            assert!(
                self.store
                    .personal_evidence(self.employee, old)
                    .await
                    .is_err()
            );
        }
        assert_eq!(self.worker_proof().await, Some(fresh_binding));
    }
}
