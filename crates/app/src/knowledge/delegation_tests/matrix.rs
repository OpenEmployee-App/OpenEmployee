use super::*;
use independent::Paths;
use openemployee_domain::calculation::{
    Formula, Operand, Operator, ResultValue, Step as CalculationStep,
};
use openemployee_domain::{Effect, Target};
use openemployee_store::worker_sources::Refresh;
use openemployee_store::{
    CallStatus, Human,
    calculation::{Selection, Specification},
};

pub(super) fn invoice() -> Value {
    json!({"number":20,"state":"open","title":"Cobalt adjustments","body":"Credit 17.75 plus 2.25",
        "html_url":"https://github.com/owner/repo/issues/20","updated_at":"2026-01-10T10:00:00Z"})
}

fn sum(item: &KnowledgeHit, manifest: Uuid) -> Specification {
    Specification {
        manifests: vec![manifest],
        output_unit: None,
        column_rows: vec![],
        inputs: ["17.75", "2.25"]
            .map(|number| Selection {
                citation_id: item.citation_id,
                offset: item.excerpt.find(number).unwrap(),
            })
            .into(),
        formula: Formula {
            steps: vec![CalculationStep {
                operator: Operator::Sum,
                arguments: vec![Operand::Input(0), Operand::Input(1)],
            }],
            places: 2,
        },
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn withdrawal_after_reservation_withholds_the_private_model_request(pool: sqlx::PgPool) {
    Box::pin(review(pool, Scenario::BeforeDispatch)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn new_and_preexisting_mixed_source_requests_cannot_run(pool: sqlx::PgPool) {
    Box::pin(review(pool, Scenario::Mixed)).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn private_and_worker_access_do_not_merge_across_readers_or_items(pool: sqlx::PgPool) {
    Box::pin(review(pool, Scenario::Matrix)).await;
}

impl Paths<'_> {
    pub(super) async fn before_dispatch(&self, grant: Uuid) {
        use openemployee_store::CallOrigin;
        let task = self
            .store
            .submit(
                self.employee,
                self.seat,
                "Private review",
                json!({"personal_research":grant}),
                "review",
            )
            .await
            .unwrap();
        let lease = self.store.claim_live().await.unwrap().unwrap();
        assert_eq!(task.id, lease.task_id());
        assert!(matches!(
            self.store
                .begin_worker_search(&lease, Some(self.collection), "Terms")
                .await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            self.store.pin_task_knowledge(&lease, &[]).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            self.store
                .investigate(&lease, openemployee_store::Investigation::ReviewSet)
                .await,
            Err(Error::Denied)
        ));
        let access = self.store.delegated_read(&lease).await.unwrap().unwrap();
        let doc = delegation::read(self.store, &access, self.key)
            .await
            .unwrap();
        let (model, reservation, _) = self
            .store
            .prepare_delegated_read(
                &lease,
                grant,
                json!({"title":doc.title,"text":doc.text,"revision":doc.revision}),
            )
            .await
            .unwrap();
        assert!(matches!(
            self.store
                .start_model_call(model.id, CallOrigin::Task(reservation))
                .await,
            Err(Error::Denied)
        ));
        self.store
            .revoke_delegation(self.employee, grant)
            .await
            .unwrap();
        assert!(matches!(
            self.store
                .start_model_call(model.id, CallOrigin::Document(reservation))
                .await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            self.store
                .start_model_call(model.id, CallOrigin::Task(reservation))
                .await,
            Err(Error::Denied)
        ));
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM model_calls WHERE reservation_id=$1"
            )
            .bind(reservation)
            .fetch_one(self.store.postgres())
            .await
            .unwrap(),
            0
        );
    }

    async fn read_only(&self) {
        use openemployee_domain::{Grant, presets::issue_comment};
        let (team, generation): (Uuid, i64) = sqlx::query_as(
            "SELECT s.team_id,c.generation FROM seats s CROSS JOIN knowledge_collections c
             WHERE s.id=$1 AND c.id=$2",
        )
        .bind(self.seat)
        .bind(self.collection)
        .fetch_one(self.store.postgres())
        .await
        .unwrap();
        let posting = Grant {
            connection: self.connection,
            capability: issue_comment::CAPABILITY.into(),
            resource: "19".into(),
            include_children: false,
            require_review: true,
            expires_at: None,
            arguments: [
                ("repository".into(), vec![json!("owner/repo")]),
                ("issue_id".into(), vec![json!("19")]),
                ("author_id".into(), vec![json!("72")]),
            ]
            .into(),
        };
        assert!(issue_comment::valid_grant(
            issue_comment::PROVIDER,
            &posting
        ));
        assert!(matches!(
            self.store.allow_binding(self.admin, team, posting).await,
            Err(Error::Denied)
        ));
        for can_publish in [false, true] {
            let grant = CollectionGrant {
                principal_id: self.worker,
                can_delegate: !can_publish,
                can_publish,
                expires_at: None,
            };
            assert!(matches!(
                self.store
                    .set_collection_grant(
                        self.admin,
                        self.collection,
                        generation,
                        self.worker,
                        Some(grant)
                    )
                    .await,
                Err(Error::Denied | Error::Invalid(_))
            ));
        }
    }

    async fn review_as_owner(&self, grant: Uuid, others: [&Human; 3]) -> Uuid {
        for actor in others {
            assert!(matches!(
                self.store
                    .submit(
                        actor,
                        self.seat,
                        "Borrow",
                        json!({"personal_research":grant}),
                        "borrow"
                    )
                    .await,
                Err(Error::Denied)
            ));
        }
        let task = self
            .store
            .submit(
                self.employee,
                self.seat,
                "Private review",
                json!({"personal_research":grant}),
                "review",
            )
            .await
            .unwrap();
        let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(
            Box::pin(runtime.step(self.store, Some(self.key)))
                .await
                .unwrap(),
            Step::Held { task_id: task.id }
        );
        self.store
            .personal_evidence(self.employee, task.id)
            .await
            .unwrap();
        task.id
    }

    async fn two_items(&self) -> (Uuid, KnowledgeHit, KnowledgeHit) {
        self.ordinary_read("before-binding").await;
        assert!(self.worker_proof().await.is_none());
        self.bind(false).await;
        self.ordinary_read("service-first").await;
        let worker = self.worker_proof().await.unwrap();
        self.read_only().await;
        assert_eq!(self.lookup("Cobalt").await.len(), 1);
        self.worker_query("service-excluded", "Cobalt").await;
        assert!(self.worker_item("20").await.is_none());
        let shared = self.hits(self.employee, "Friday").await.remove(0);
        let private = self.hits(self.employee, "Cobalt").await.remove(0);
        assert_eq!(
            (shared.external_id.as_str(), private.external_id.as_str()),
            ("19", "20")
        );
        for hit in [&shared, &private] {
            self.store
                .checked_citation(self.employee, hit.citation_id)
                .await
                .unwrap();
        }
        (worker, shared, private)
    }

    pub(super) async fn matrix(&self, grant: Uuid, issued: &str, personal: Uuid) {
        let (requester, token) = self.requester().await;
        let unverified = self.store.authenticate(issued).await.unwrap();
        let others = [self.admin, &requester, &unverified];
        let task = Box::pin(self.review_as_owner(grant, others)).await;
        let (worker, shared, private) = self.two_items().await;
        let profile = sqlx::query_scalar("SELECT primary_model FROM seats WHERE id=$1")
            .bind(self.seat)
            .fetch_one(self.store.postgres())
            .await
            .unwrap();
        let manifest = self
            .store
            .record_evidence(self.employee, profile, &[shared.clone(), private.clone()])
            .await
            .unwrap();
        let single = self
            .store
            .record_evidence(self.employee, profile, std::slice::from_ref(&private))
            .await
            .unwrap();
        let specification = sum(&private, manifest);
        let review = self
            .store
            .preview_calculation(self.employee, Uuid::new_v4(), specification.clone())
            .await
            .unwrap();
        let approved = self
            .store
            .approve_calculation(self.employee, review.id, &review.digest)
            .await
            .unwrap();
        assert!(matches!(&approved.steps[0], ResultValue::Decimal{display,..} if display=="20.00"));
        let pending = self
            .store
            .preview_calculation(self.employee, Uuid::new_v4(), specification.clone())
            .await
            .unwrap();
        for actor in others {
            assert!(self.store.personal_evidence(actor, task).await.is_err());
            assert!(
                self.store
                    .knowledge_evidence(actor, manifest)
                    .await
                    .is_err()
            );
            assert!(
                self.store
                    .calculation_proof(actor, review.id)
                    .await
                    .is_err()
            );
            for (query, hit) in [("Friday", &shared), ("Cobalt", &private)] {
                assert!(self.hits(actor, query).await.is_empty());
                assert!(
                    self.store
                        .checked_citation(actor, hit.citation_id)
                        .await
                        .is_err()
                );
            }
        }
        for route in [
            format!("tasks/{task}/private-report"),
            format!("citations/{}", private.citation_id),
            format!("citations/{}/numbers", private.citation_id),
            format!("evidence/{manifest}"),
            format!("calculations/{}", review.id),
        ] {
            for session in [None, Some(token.as_str()), Some(issued)] {
                self.protected_get(session, &route).await;
            }
        }
        let in_flight = self
            .store
            .reserve_knowledge(self.employee, profile, None, Uuid::new_v4(), &[manifest])
            .await
            .unwrap();
        let meter = self
            .store
            .start_model_call(profile, in_flight.origin)
            .await
            .unwrap();
        let replica = Store::from_pool(self.store.postgres().clone())
            .await
            .unwrap();
        // Both numbers came from item 20. The processor also saw 19, so
        // losing 19 must withhold the total even while 20 remains readable.
        self.gate.deny_personal_read(true);
        assert!(self.lookup("Friday").await.is_empty());
        self.store
            .finish_model_call(meter, CallStatus::Success, None, None)
            .await
            .unwrap();
        assert!(
            replica
                .check_processing(self.employee, &in_flight)
                .await
                .is_err()
        );
        assert!(
            replica
                .reserve_knowledge(self.employee, profile, None, Uuid::new_v4(), &[manifest])
                .await
                .is_err()
        );
        assert!(
            replica
                .knowledge_evidence(self.employee, manifest)
                .await
                .is_err()
        );
        assert!(
            replica
                .checked_citation(self.employee, shared.citation_id)
                .await
                .is_err()
        );
        assert!(
            replica
                .record_evidence(self.employee, profile, std::slice::from_ref(&shared))
                .await
                .is_err()
        );
        assert!(self.hits(self.employee, "Friday").await.is_empty());
        assert!(
            replica
                .preview_calculation(self.employee, Uuid::new_v4(), specification)
                .await
                .is_err()
        );
        assert!(
            replica
                .approve_calculation(self.employee, pending.id, &pending.digest)
                .await
                .is_err()
        );
        assert!(
            replica
                .calculation_proof(self.employee, review.id)
                .await
                .is_err()
        );
        for route in [
            format!("citations/{}", shared.citation_id),
            format!("evidence/{manifest}"),
            format!("calculations/{}", review.id),
        ] {
            self.protected_get(Some(self.token), &route).await;
        }
        assert_eq!(
            replica
                .knowledge_evidence(self.employee, single)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(self.worker_proof().await, Some(worker));
        self.ordinary_read("after-partial-denial").await;
        assert_eq!(self.worker_proof().await, Some(worker));
        self.gate.deny_personal_read(false);
        assert_eq!(self.lookup("Friday").await.len(), 1);
        replica
            .checked_citation(self.employee, shared.citation_id)
            .await
            .unwrap();
        self.replace_account(personal, task, worker, single, [shared, private])
            .await;
    }

    async fn replace_account(
        &self,
        personal: Uuid,
        task: Uuid,
        worker: Uuid,
        single: Uuid,
        items: [KnowledgeHit; 2],
    ) {
        self.store
            .revoke_source_identity(self.employee, personal)
            .await
            .unwrap();
        for item in items {
            assert!(
                self.store
                    .checked_citation(self.employee, item.citation_id)
                    .await
                    .is_err()
            );
            assert!(
                self.store
                    .calculation_rows(self.employee, item.citation_id, None, false)
                    .await
                    .is_err()
            );
        }
        assert_eq!(self.worker_proof().await, Some(worker));
        self.bind(true).await;
        assert!(self.hits(self.employee, "Cobalt").await.is_empty());
        assert!(
            self.store
                .knowledge_evidence(self.employee, single)
                .await
                .is_err()
        );
        assert!(
            self.store
                .personal_evidence(self.employee, task)
                .await
                .is_err()
        );
        assert_eq!(self.lookup("Cobalt").await.len(), 1);
        assert!(
            self.store
                .knowledge_evidence(self.employee, single)
                .await
                .is_err()
        );
        assert_eq!(self.hits(self.employee, "Cobalt").await.len(), 1);
        assert_eq!(self.worker_proof().await, Some(worker));
    }

    async fn requester(&self) -> (Human, String) {
        use sha2::Digest;
        let id = self
            .store
            .add_employee(self.admin, "Requester")
            .await
            .unwrap()
            .id;
        self.store
            .set_requester(self.admin, self.seat, id, true)
            .await
            .unwrap();
        let token = self.store.employee_session(self.admin, id).await.unwrap();
        sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE digest=$1")
            .bind(sha2::Sha256::digest(token.as_bytes()).to_vec())
            .execute(self.store.postgres())
            .await
            .unwrap();
        let actor = self.store.authenticate(&token).await.unwrap();
        assert!(self.store.independently_verified(&actor).await.unwrap());
        (actor, token)
    }

    async fn lookup(&self, query: &str) -> Vec<Value> {
        self.client
            .post(format!(
                "{}/api/v1/knowledge/collections/{}/lookup",
                self.base, self.collection
            ))
            .bearer_auth(self.token)
            .json(&json!({"query":query}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn hits(&self, actor: &Human, query: &str) -> Vec<KnowledgeHit> {
        self.store
            .search_knowledge(
                actor,
                KnowledgeQuery {
                    collection_id: Some(self.collection),
                    query: query.into(),
                    limit: None,
                },
            )
            .await
            .unwrap()
    }

    async fn protected_get(&self, token: Option<&str>, path: &str) {
        let mut request = self
            .client
            .get(format!("{}/api/v1/knowledge/{path}", self.base));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.unwrap();
        if token.is_none() {
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        } else {
            assert!(
                matches!(
                    response.status(),
                    StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
                ),
                "{path}: {}",
                response.status()
            );
        }
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        let body = response.text().await.unwrap();
        for text in [
            "Friday",
            "Internal",
            "Terms",
            "Cobalt",
            "17.75",
            "2.25",
            "20.00",
            "github.com",
            "citation_id",
            "object_id",
            "\"count\"",
            "\"hits\"",
        ] {
            assert!(!body.contains(text), "{path} exposed {text}");
        }
    }

    pub(super) async fn check_mixed(&self, grant: Uuid, shared: Uuid) {
        let service = self.bind(false).await;
        self.ordinary_read("service-first").await;
        assert!(self.worker_proof().await.is_some());
        let mixed = self
            .store
            .submit(
                self.employee,
                self.seat,
                "Private review",
                json!({"personal_research":grant,"knowledge_citations":[shared]}),
                "mixed",
            )
            .await;
        assert!(
            matches!(mixed, Err(Error::Invalid(_))),
            "a personal review cannot read through the service identity"
        );
        let task = self
            .store
            .submit(
                self.employee,
                self.seat,
                "Friday",
                json!({"personal_research":grant}),
                "review",
            )
            .await
            .unwrap();
        assert!(matches!(
            self.store
                .revise(
                    self.employee,
                    task.id,
                    1,
                    "Changed",
                    json!({"personal_research":grant})
                )
                .await,
            Err(Error::Invalid(_))
        ));
        // Older installations accepted mixed work. Simulate a queued task
        // carried across the upgrade, before a new executor claims it.
        sqlx::query("UPDATE tasks SET input=input || $2 WHERE id=$1")
            .bind(task.id)
            .bind(json!({"knowledge_citations":[shared]}))
            .execute(self.store.postgres())
            .await
            .unwrap();
        let lease = self.store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task.id);
        assert!(
            self.store
                .worker_candidates(&lease, Refresh::Initial)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            self.store
                .worker_candidates(&lease, Refresh::Dependencies)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            self.store.plan_live(&lease).await,
            Err(Error::Denied)
        ));
        let tool = Effect {
            capability: "document.read".into(),
            target: Target {
                connection: self.connection,
                resource: "19".into(),
            },
            arguments: Default::default(),
        };
        assert!(matches!(
            self.store.propose(&lease, tool).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            self.store.prepare_live(&lease, Uuid::new_v4()).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            self.store.delegated_read(&lease).await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            self.store
                .prepare_delegated_read(&lease, grant, json!({}))
                .await,
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            self.store
                .finish_delegated_read(&lease, grant, "1", "Incomplete", self.key)
                .await,
            Err(Error::Invalid(_))
        ));
        self.store
            .hold(&lease, "private-review-checked")
            .await
            .unwrap();
        self.store
            .revoke_source_identity(self.admin, service)
            .await
            .unwrap();
        assert!(self.worker_proof().await.is_none());
        self.store
            .checked_citation(self.employee, shared)
            .await
            .unwrap();
    }
}
