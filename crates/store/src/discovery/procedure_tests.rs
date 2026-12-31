use super::*;
use crate::{CollectionGrant, Deploy, RegisterModel, ResearchPolicy, ResearchSettings, SeatBudget};
use openemployee_domain::Mode;
mod commitments;
mod queue;

struct Site {
    store: Store,
    admin: Human,
    editor: Human,
    team: Uuid,
    seat: Uuid,
    worker: Uuid,
    collection: Uuid,
    digest: String,
}

impl Site {
    async fn new(pool: sqlx::PgPool) -> Self {
        Self::with_rule(pool, DiscoverySource::ProcedureChanges).await
    }

    async fn with_rule(pool: sqlx::PgPool, source: DiscoverySource) -> Self {
        let store = Store { pool };
        let admin = store
            .authenticate(&store.bootstrap("Example", "Admin").await.unwrap())
            .await
            .unwrap();
        let team = store.add_team(&admin, "Operations").await.unwrap().id;
        let editor = Human::internal(store.add_employee(&admin, "Owner").await.unwrap().id);
        store
            .add_membership(&admin, editor.id(), team, "owner")
            .await
            .unwrap();
        let collection = store
            .create_collection(&editor, Uuid::new_v4(), "Local policies")
            .await
            .unwrap();
        let model = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: serde_json::from_value(
                        json!({"label":"Test","model":"local","endpoint":"http://127.0.0.1:1",
                "data":{"scope":"all_authorized"},"max_call_micros":12}),
                    )
                    .unwrap(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let pack:RolePack = serde_json::from_value(json!({
            "schema_version":1,"role":"reviewer","title":"Procedure reviewer","mission":"Review current policies.",
            "duties":[{"id":"update","description":"Check requirements.","evidence":["Cite a current requirement."]}],
            "discovery":{"source":source,"duty":"update","cadence_minutes":10,"horizon_minutes":120,"daily_limit":2},
            "capabilities":[]
        })).unwrap();
        let digest = store.publish_role(&admin, pack).await.unwrap();
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team,
                    name: "Reviewer".into(),
                    role: "reviewer".into(),
                    digest: digest.clone(),
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: true,
                },
            )
            .await
            .unwrap();
        let worker = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(store.postgres())
            .await
            .unwrap();
        store.company_budget(&admin, 120).await.unwrap();
        store
            .seat_budget(
                &admin,
                seat,
                SeatBudget {
                    daily_ceiling: 100,
                    priority_reserve: 20,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
        Self {
            store,
            admin,
            editor,
            team,
            seat,
            worker,
            collection,
            digest,
        }
    }

    async fn grant(&self, generation: i64, enabled: bool) -> i64 {
        self.store
            .set_collection_grant(
                &self.editor,
                self.collection,
                generation,
                self.worker,
                enabled.then_some(CollectionGrant {
                    principal_id: self.worker,
                    can_publish: false,
                    can_delegate: false,
                    expires_at: None,
                }),
            )
            .await
            .unwrap()
    }

    async fn authorize(&self) {
        self.grant(1, true).await;
        self.store
            .configure_research(
                &self.editor,
                self.seat,
                ResearchSettings {
                    role_digest: self.digest.clone(),
                    revision: 0,
                    policy: Some(ResearchPolicy {
                        duty: "update".into(),
                        deep: false,
                        longer_brief_replies: false,
                        brief_reply_tokens: None,
                        direct_brief_replies: false,
                        guided_brief_replies: false,
                        review_packet_findings: false,
                        collections: [self.collection].into(),
                    }),
                },
            )
            .await
            .unwrap();
    }

    fn config(&self, collection_id: Option<Uuid>) -> Option<DiscoveryConfig> {
        Some(DiscoveryConfig {
            role_digest: self.digest.clone(),
            enabled: true,
            collection_id,
        })
    }

    async fn enable(&self) -> DiscoveryStatus {
        self.store
            .discovery(&self.editor, self.seat, self.config(Some(self.collection)))
            .await
            .unwrap()
    }

    fn document(
        key: &str,
        revision: i64,
        authority: crate::KnowledgeUse,
    ) -> crate::KnowledgeDocument {
        crate::KnowledgeDocument {
            external_id: key.into(),
            source_revision: format!("revision-{revision}"),
            title: "Private renewal policy".into(),
            url: None,
            authority,
            effective_from: None,
            effective_until: None,
            records: vec![crate::KnowledgeRecord {
                locator: "Terms".into(),
                text: format!("Verify the delivery date for batch {revision}."),
            }],
        }
    }

    async fn publish(&self, key: &str, revision: i64, authority: crate::KnowledgeUse) {
        self.store
            .publish_knowledge(
                &self.editor,
                self.collection,
                revision - 1,
                Self::document(key, revision, authority),
            )
            .await
            .unwrap();
    }

    async fn due(&self) {
        sqlx::query("UPDATE seat_discovery SET next_scan=clock_timestamp()-interval '4 days' WHERE seat_id=$1")
            .bind(self.seat).execute(self.store.postgres()).await.unwrap();
    }

    async fn plan(&self) -> (Lease, crate::Planning) {
        self.authorize().await;
        self.enable().await;
        self.publish("delivery", 1, crate::KnowledgeUse::Procedure)
            .await;
        let lease = self.store.claim_live().await.unwrap().unwrap();
        let plan = self.store.plan_live(&lease).await.unwrap();
        (lease, plan)
    }

    async fn record_call(&self, plan: &crate::Planning) {
        let meter = self
            .store
            .start_model_call(plan.model.id, crate::CallOrigin::Task(plan.reservation))
            .await
            .unwrap();
        self.store
            .finish_model_call(meter, crate::CallStatus::Success, None, None)
            .await
            .unwrap();
    }
}

fn finding(plan: &crate::Planning, value: &str) -> crate::Finding {
    let seen = &plan.knowledge.as_ref().unwrap()["passages"][0]["citation"];
    serde_json::from_value(json!({"decision":"prepare","facts":{"requirement":value},
        "citations":[seen],"support":{"requirement":{"kind":"verbatim","citation":seen}}}))
    .unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn procedure_dispatch_requires_the_current_unaltered_source_policy(pool: sqlx::PgPool) {
    use openemployee_domain::content::{DetectionMode, SourceRule};
    let f = Site::new(pool.clone()).await;
    let (lease, plan) = f.plan().await;
    f.store
        .set_source_rules(
            &f.editor,
            f.seat,
            crate::UpdateSources {
                expected_revision: 0,
                rules: vec![SourceRule {
                    id: "batch-mask".into(),
                    literal: "batch".into(),
                    mode: DetectionMode::Redact,
                    source: format!("knowledge.collection.{}", f.collection),
                }],
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        f.store
            .start_model_call(plan.model.id, crate::CallOrigin::Task(plan.reservation))
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        f.store.plan_live(&lease).await,
        Err(Error::Conflict(
            "required knowledge is not available for this model"
        ))
    ));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn procedure_reviews_do_not_refresh_unrelated_synchronized_matches(pool: sqlx::PgPool) {
    use crate::{NewSource, worker_sources::Refresh};

    let f = Site::new(pool.clone()).await;
    f.grant(1, true).await;
    let source = f
        .store
        .register_knowledge_source(
            &f.admin,
            NewSource {
                label: "External index".into(),
                provider: "web".into(),
                endpoint: "http://127.0.0.1:1".into(),
                index_credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let other = f
        .store
        .create_collection(&f.editor, Uuid::new_v4(), "External")
        .await
        .unwrap();
    f.store
        .set_collection_grant(
            &f.editor,
            other,
            1,
            f.worker,
            Some(CollectionGrant {
                principal_id: f.worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let title = "Review a changed procedure";
    let mut doc = Site::document("unrelated", 1, crate::KnowledgeUse::Procedure);
    doc.title = title.into();
    f.store
        .publish_knowledge(&f.editor, other, 0, doc)
        .await
        .unwrap();
    // Seed the indexed item without granting fresh upstream read proof.
    sqlx::query("UPDATE knowledge_collections SET origin='synchronized',connection_id=$2,external_id='website' WHERE id=$1")
        .bind(other).bind(source).execute(&pool).await.unwrap();
    f.store
        .configure_research(
            &f.editor,
            f.seat,
            ResearchSettings {
                role_digest: f.digest.clone(),
                revision: 0,
                policy: Some(ResearchPolicy {
                    duty: "update".into(),
                    collections: [other, f.collection].into(),
                    deep: true,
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
    assert_eq!(f.enable().await.collections.len(), 1);
    f.publish("current", 1, crate::KnowledgeUse::Procedure)
        .await;
    let lease = f.store.claim_live().await.unwrap().unwrap();
    for stage in [
        Refresh::Initial,
        Refresh::Dependencies,
        Refresh::Search {
            query: title,
            collection: Some(other),
        },
    ] {
        assert!(
            f.store
                .worker_candidates(&lease, stage)
                .await
                .unwrap()
                .is_empty()
        );
    }
    f.store.hold(&lease, "review").await.unwrap();
    f.store
        .submit(&f.editor, f.seat, title, json!({}), "separate")
        .await
        .unwrap();
    let ordinary = f.store.claim_live().await.unwrap().unwrap();
    let candidates = f
        .store
        .worker_candidates(&ordinary, Refresh::Initial)
        .await
        .unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].item, "unrelated");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn scans_ignore_incomplete_or_inactive_packets_and_fence_superseded_work(pool: sqlx::PgPool) {
    let f = Site::new(pool.clone()).await;
    f.authorize().await;
    f.enable().await;
    for key in ["old", "future", "expired", "oversized", "many"] {
        let mut doc = Site::document(key, 1, crate::KnowledgeUse::Procedure);
        match key {
            "future" => doc.effective_from = Some(Utc::now() + chrono::Duration::days(1)),
            "expired" => doc.effective_until = Some(Utc::now() - chrono::Duration::days(1)),
            "oversized" => doc.records[0].text = "policy".repeat(2010),
            "many" => doc.records = vec![doc.records[0].clone(); 7],
            _ => {}
        }
        let published = f
            .store
            .publish_knowledge(&f.editor, f.collection, 0, doc)
            .await
            .unwrap();
        if key == "old" {
            sqlx::query("UPDATE knowledge_revisions SET observed_at=clock_timestamp()-interval '4 hours' WHERE object_id=$1")
                .bind(published.object_id).execute(&pool).await.unwrap();
        }
    }
    f.publish("withdrawn", 1, crate::KnowledgeUse::Procedure)
        .await;
    f.publish("withdrawn", 2, crate::KnowledgeUse::Reference)
        .await;
    assert!(f.store.discover_due().await.unwrap().is_none());
    f.due().await;
    f.publish("delivery", 1, crate::KnowledgeUse::Procedure)
        .await;
    let urgent = f
        .store
        .submit(&f.editor, f.seat, "Handle delay", json!({}), "incident")
        .await
        .unwrap();
    f.store
        .set_priority(&f.editor, urgent.id, urgent.revision, 100)
        .await
        .unwrap();
    assert!(f.store.discover_due().await.unwrap().is_none());
    assert_eq!(f.enable().await.started_today, 0);
    f.store
        .close_manually(&f.editor, urgent.id, urgent.revision, "Handled")
        .await
        .unwrap();
    let lease = f.store.claim_live().await.unwrap().unwrap();
    let plan = f.store.plan_live(&lease).await.unwrap();
    f.publish("delivery", 2, crate::KnowledgeUse::Procedure)
        .await;
    assert!(
        f.store
            .start_model_call(plan.model.id, crate::CallOrigin::Task(plan.reservation))
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn private_review_requires_verbatim_proof_and_never_grants_an_action(pool: sqlx::PgPool) {
    let f = Site::new(pool.clone()).await;
    let (lease, plan) = f.plan().await;
    assert!(matches!(
        f.store
            .begin_worker_search(&lease, Some(f.collection), "extra")
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        f.store
            .propose(
                &lease,
                openemployee_domain::Effect {
                    capability: "calendar.event.create".into(),
                    target: openemployee_domain::Target {
                        connection: Uuid::new_v4(),
                        resource: "calendar".into()
                    },
                    arguments: Default::default()
                }
            )
            .await,
        Err(Error::Denied)
    ));
    f.record_call(&plan).await;
    assert!(matches!(
        f.store
            .submit_finding(&lease, finding(&plan, "An invented obligation"), &plan)
            .await,
        Err(Error::Finding(_))
    ));
    let quote = "Verify the delivery date for batch 1.";
    f.store
        .submit_finding(&lease, finding(&plan, quote), &plan)
        .await
        .unwrap();
    let reviewed = f.store.detail(&f.editor, lease.task_id()).await.unwrap();
    assert_eq!(reviewed.task.state, "waiting");
    assert_eq!(reviewed.research_brief.unwrap().facts["requirement"], quote);
    assert!(
        f.store
            .detail(&f.admin, lease.task_id())
            .await
            .unwrap()
            .research_brief
            .is_none()
    );
    let event: Value = sqlx::query_scalar(
        "SELECT detail FROM history WHERE event='task.discovered' AND task_id=$1",
    )
    .bind(lease.task_id())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(event["source"], "procedure_changes");
    assert_eq!(event["duty"], "update");
    assert!(!event.to_string().contains(quote));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn revoked_procedure_grant_blocks_scan_and_the_already_prepared_dispatch(pool: sqlx::PgPool) {
    let f = Site::new(pool.clone()).await;
    let (lease, plan) = f.plan().await;
    f.grant(2, false).await;
    f.grant(3, true).await;
    let origin = crate::CallOrigin::Task(plan.reservation);
    assert!(
        f.store
            .start_model_call(plan.model.id, origin)
            .await
            .is_err()
    );
    f.store.hold(&lease, "source_changed").await.unwrap();
    f.store
        .close_manually(&f.editor, lease.task_id(), 1, "Superseded")
        .await
        .unwrap();
    f.publish("delivery", 2, crate::KnowledgeUse::Procedure)
        .await;
    f.due().await;
    assert!(f.store.discover_due().await.unwrap().is_none());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(f.enable().await.started_today, 1);
    // An explicit new opt-in permits the second revision, never the fenced call.
    f.due().await;
    assert!(f.store.discover_due().await.unwrap().is_some());
    assert!(
        f.store
            .start_model_call(plan.model.id, origin)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawing_the_watch_rejects_a_late_finding_even_if_reenabled(pool: sqlx::PgPool) {
    let f = Site::new(pool.clone()).await;
    let (lease, plan) = f.plan().await;
    f.record_call(&plan).await;
    f.store
        .discovery(
            &f.editor,
            f.seat,
            Some(DiscoveryConfig {
                role_digest: f.digest.clone(),
                enabled: false,
                collection_id: None,
            }),
        )
        .await
        .unwrap();
    assert!(f.enable().await.binding_current);
    let draft = finding(&plan, "Verify the delivery date for batch 1.");
    assert!(matches!(
        f.store.submit_finding(&lease, draft, &plan).await,
        Err(Error::Denied)
    ));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM research_briefs")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        f.store
            .company_spend(&f.admin)
            .await
            .unwrap()
            .task_reservations,
        12
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn assigned_work_and_owner_changes_outlive_an_idle_scan(pool: sqlx::PgPool) {
    let f = Site::new(pool.clone()).await;
    let s = &f.store;
    f.authorize().await;
    f.enable().await;
    f.publish("delivery", 1, crate::KnowledgeUse::Procedure)
        .await;
    let stale = s.discover_due().await.unwrap().unwrap();
    f.publish("another", 1, crate::KnowledgeUse::Procedure)
        .await;
    f.due().await;
    s.configure_study(
        &f.editor,
        f.seat,
        crate::study::Configure {
            expected_revision: 0,
            policy: crate::study::Policy {
                enabled: true,
                interval_minutes: 5,
                daily_searches: 1,
                daily_ceiling: 12,
                topics: vec![crate::study::Topic {
                    collection_id: f.collection,
                    query: "delivery".into(),
                }],
            },
        },
    )
    .await
    .unwrap();
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let mut held = vec![stale];
    for wave in 0..8 {
        let key = format!("arrival-{wave}");
        let urgent = || s.submit(&f.editor, f.seat, "Urgent shipment", json!({}), &key);
        let (ordinary, urgent, repeat) = tokio::join!(
            s.submit(&f.admin, f.seat, "Routine shipment", json!({}), &key),
            urgent(),
            urgent(),
        );
        let urgent = urgent.unwrap();
        assert_eq!(urgent.id, repeat.unwrap().id);
        s.set_priority(&f.editor, urgent.id, urgent.revision, 95)
            .await
            .unwrap();
        assert!(s.claim_study().await.unwrap().is_none());
        assert!(s.discover_due().await.unwrap().is_none());
        for expected in [urgent.id, ordinary.unwrap().id] {
            let lease = restarted.claim_live().await.unwrap().unwrap();
            assert_eq!(lease.task_id(), expected);
            assert!(s.claim_live().await.unwrap().is_none());
            s.hold(&lease, "awaiting_human").await.unwrap();
            held.push(expected);
        }

        if wave == 3 {
            // The owner broadens ordinary research at a checkpoint. A fresh
            // opt-in must not authorize the previously queued review.
            s.configure_research(
                &f.editor,
                f.seat,
                ResearchSettings {
                    role_digest: f.digest.clone(),
                    revision: 1,
                    policy: Some(ResearchPolicy {
                        duty: "update".into(),
                        deep: true,
                        longer_brief_replies: false,
                        brief_reply_tokens: None,
                        direct_brief_replies: false,
                        guided_brief_replies: false,
                        review_packet_findings: false,
                        collections: [f.collection].into(),
                    }),
                },
            )
            .await
            .unwrap();
            let previous = s.discovery(&f.editor, f.seat, None).await.unwrap();
            assert!(previous.enabled && !previous.binding_current);
            assert!(f.enable().await.binding_current);
        }
    }
    let old = restarted.claim_live().await.unwrap().unwrap();
    assert_eq!(old.task_id(), stale);
    assert!(s.plan_live(&old).await.is_err());
    s.hold(&old, "owner_changed_research").await.unwrap();
    assert_eq!(
        s.company_spend(&f.admin).await.unwrap().task_reservations,
        0
    );

    // Waiting tasks allow study, but not new discovery. Even a short new
    // assignment invalidates the pending study without erasing its charge.
    let reading = restarted.claim_study().await.unwrap().unwrap();
    assert!(s.discover_due().await.unwrap().is_none());
    let rush = s
        .submit(&f.editor, f.seat, "Last pickup", json!({}), "rush")
        .await
        .unwrap();
    s.set_priority(&f.editor, rush.id, rush.revision, 95)
        .await
        .unwrap();
    let lease = s.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), rush.id);
    s.hold(&lease, "awaiting_human").await.unwrap();
    held.push(rush.id);
    for task in held {
        s.close_manually(&f.editor, task, 1, "Reviewed")
            .await
            .unwrap();
    }
    assert!(
        s.start_model_call(reading.model.id, crate::CallOrigin::Processing(reading.id))
            .await
            .is_err()
    );
    s.finish_study(reading.id, None).await.unwrap();
    let (a, b) = tokio::join!(s.discover_due(), restarted.discover_due());
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.is_some(), b.is_some());
    let current = a.or(b).unwrap();
    assert_ne!(current, stale);
    let lease = s.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), current);
    let plan = s.plan_live(&lease).await.unwrap();
    f.record_call(&plan).await;
    s.hold(&lease, "awaiting_human").await.unwrap();
    s.close_manually(&f.editor, current, 1, "Reviewed")
        .await
        .unwrap();
    f.publish("third", 1, crate::KnowledgeUse::Procedure).await;
    f.due().await;
    assert!(s.discover_due().await.unwrap().is_none());
    assert_eq!(
        s.discovery(&f.editor, f.seat, None)
            .await
            .unwrap()
            .started_today,
        2
    );
    let spend = s.company_spend(&f.admin).await.unwrap();
    assert_eq!(
        (spend.task_reservations, spend.processing_reservations),
        (12, 12)
    );
    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(calls, 1);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn pending_review_rechecks_current_limits_without_recharging(pool: sqlx::PgPool) {
    let f = Site::new(pool.clone()).await;
    let (lease, plan) = f.plan().await;
    let send = || {
        f.store
            .start_model_call(plan.model.id, crate::CallOrigin::Task(plan.reservation))
    };
    let budget = |ordinary| SeatBudget {
        daily_ceiling: ordinary,
        priority_reserve: 24,
        reserve_priority: 80,
    };
    f.store
        .seat_budget(&f.admin, f.seat, budget(0))
        .await
        .unwrap();
    let ordinary_blocked = send().await.is_err();
    f.store
        .seat_budget(&f.admin, f.seat, budget(12))
        .await
        .unwrap();
    f.store.company_budget(&f.admin, 11).await.unwrap();
    let company_blocked = send().await.is_err();
    let sent: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!((ordinary_blocked, company_blocked, sent), (true, true, 0));
    // Restoring exactly the already reserved ceiling should suffice, once.
    f.store.company_budget(&f.admin, 12).await.unwrap();
    f.record_call(&plan).await;
    assert!(send().await.is_err());
    let spend = f.store.company_spend(&f.admin).await.unwrap();
    assert_eq!(spend.task_reservations, 12);
    f.store.hold(&lease, "awaiting_human").await.unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn procedure_scans_honor_caps_and_prefer_new_assignments_after_restart(pool: sqlx::PgPool) {
    let f = Site::new(pool.clone()).await;
    f.authorize().await;
    f.enable().await;
    f.publish("not-a-procedure", 1, crate::KnowledgeUse::Reference)
        .await;
    f.publish("delivery", 1, crate::KnowledgeUse::Procedure)
        .await;
    f.store.company_budget(&f.admin, 11).await.unwrap();
    assert!(f.store.discover_due().await.unwrap().is_none());
    f.store.company_budget(&f.admin, 120).await.unwrap();
    assert!(f.store.discover_due().await.unwrap().is_none());
    f.due().await;
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let (a, b) = tokio::join!(f.store.discover_due(), restarted.discover_due());
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a.is_some(), b.is_some());
    let task = a.or(b).unwrap();
    let assigned = f
        .store
        .submit(&f.editor, f.seat, "Named work", json!({}), "immediate")
        .await
        .unwrap();
    let first = restarted.claim_live().await.unwrap().unwrap();
    assert_eq!(first.task_id(), assigned.id);
    f.store.hold(&first, "awaiting_human").await.unwrap();
    let review = restarted.claim_live().await.unwrap().unwrap();
    assert_eq!(review.task_id(), task);
    assert!(review.research_only());
    assert!(!review.input.to_string().contains("Private renewal policy"));
    let plan = f.store.plan_live(&review).await.unwrap();
    let knowledge = plan.knowledge.as_ref().unwrap();
    assert_eq!(knowledge["passages"].as_array().unwrap().len(), 1);
    assert_eq!(knowledge["searches_remaining"], 0);
    assert_eq!(knowledge["passages"][0]["authority"], "procedure");
    assert!(matches!(
        f.store
            .investigate(&review, crate::Investigation::ReviewSet)
            .await,
        Err(Error::Denied)
    ));
    f.store.hold(&review, "awaiting_human").await.unwrap();
    for id in [task, assigned.id] {
        f.store
            .close_manually(&f.editor, id, 1, "Reviewed")
            .await
            .unwrap();
    }
    f.due().await;
    assert!(restarted.discover_due().await.unwrap().is_none());
    f.publish("delivery", 2, crate::KnowledgeUse::Procedure)
        .await;
    assert!(restarted.discover_due().await.unwrap().is_none());
    f.due().await;
    let second = restarted.discover_due().await.unwrap().unwrap();
    assert_ne!(second, task);
    f.store
        .close_manually(&f.editor, second, 1, "Reviewed")
        .await
        .unwrap();
    f.publish("delivery", 3, crate::KnowledgeUse::Procedure)
        .await;
    f.due().await;
    assert!(restarted.discover_due().await.unwrap().is_none());
    assert_eq!(f.enable().await.started_today, 2);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn procedure_opt_in_requires_both_readers_and_current_approval(pool: sqlx::PgPool) {
    let f = Site::new(pool).await;
    let get = || f.store.discovery(&f.editor, f.seat, None);
    assert!(get().await.unwrap().collections.is_empty());
    assert!(matches!(
        f.store
            .discovery(&f.editor, f.seat, f.config(Some(f.collection)))
            .await,
        Err(Error::Denied)
    ));
    f.authorize().await;
    let status = get().await.unwrap();
    assert!(!status.enabled);
    assert_eq!(status.collections[0].id, f.collection);
    assert!(matches!(
        f.store.discovery(&f.editor, f.seat, f.config(None)).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        f.store
            .discovery(&f.admin, f.seat, f.config(Some(f.collection)))
            .await,
        Err(Error::Denied)
    ));
    let enabled = f.enable().await;
    assert!(enabled.binding_current);
    assert_eq!(enabled.collection_id, Some(f.collection));
    let hidden = f.store.discovery(&f.admin, f.seat, None).await.unwrap();
    assert!(hidden.collections.is_empty() && hidden.collection_id.is_none());
    f.grant(2, false).await;
    assert!(!get().await.unwrap().binding_current);
    f.grant(3, true).await;
    assert!(!get().await.unwrap().binding_current);
    assert!(f.enable().await.binding_current);
    for role in ["member", "owner"] {
        f.store
            .add_membership(&f.admin, f.editor.id(), f.team, role)
            .await
            .unwrap();
    }
    assert!(!get().await.unwrap().enabled);
}
