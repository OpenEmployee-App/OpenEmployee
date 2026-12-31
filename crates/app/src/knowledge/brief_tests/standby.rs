use super::*;
use openemployee_store::{Deploy, SeatBudget, StandbyRequest};

struct Setup {
    store: Store,
    owner: Human,
    task: Uuid,
    first: Uuid,
    second: Uuid,
    collection: Uuid,
    replacement: Uuid,
}

impl Setup {
    async fn new(pool: sqlx::PgPool) -> Self {
        let (store, owner, first, task) = guidance::setup(pool.clone(), "http://127.0.0.1:1").await;
        let (team_id, role, digest, primary): (Uuid, String, String, Uuid) =
            sqlx::query_as("SELECT team_id,role,role_digest,primary_model FROM seats WHERE id=$1")
                .bind(first)
                .fetch_one(&pool)
                .await
                .unwrap();
        let second = store
            .deploy(
                &owner,
                Deploy {
                    team_id,
                    role,
                    digest: digest.clone(),
                    primary,
                    mode: openemployee_domain::Mode::Supervised,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: false,
                    name: "Jordan's backup".into(),
                },
            )
            .await
            .unwrap();
        store
            .seat_budget(
                &owner,
                second,
                SeatBudget {
                    daily_ceiling: 0,
                    priority_reserve: 0,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
        let settings = store.research_settings(&owner, second).await.unwrap();
        let replacement = serde_json::from_value(settings["principal_id"].clone()).unwrap();
        let collection =
            sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
                .fetch_one(&pool)
                .await
                .unwrap();
        store
            .set_collection_grant(
                &owner,
                collection,
                2,
                replacement,
                Some(CollectionGrant {
                    principal_id: replacement,
                    can_publish: false,
                    can_delegate: false,
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
        store
            .configure_research(
                &owner,
                second,
                ResearchSettings {
                    revision: 0,
                    role_digest: digest,
                    policy: Some(ResearchPolicy {
                        duty: settings["duties"][0]["id"].as_str().unwrap().into(),
                        deep: false,
                        longer_brief_replies: false,
                        brief_reply_tokens: None,
                        direct_brief_replies: false,
                        guided_brief_replies: false,
                        review_packet_findings: false,
                        collections: [collection].into(),
                    }),
                },
            )
            .await
            .unwrap();
        Self {
            store,
            owner,
            task,
            first,
            second,
            collection,
            replacement,
        }
    }

    fn request(&self, version: Option<Uuid>) -> StandbyRequest {
        StandbyRequest {
            revision: 1,
            version,
            destination: self.second,
            duration_minutes: 60,
        }
    }

    async fn assign(&self, version: Option<Uuid>) -> Uuid {
        let rule = self
            .store
            .set_standby(&self.owner, self.task, self.request(version))
            .await
            .unwrap();
        serde_json::from_value(rule["id"].clone()).unwrap()
    }

    async fn expire(&self) {
        sqlx::query(
            "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
        )
        .bind(self.task)
        .execute(self.store.postgres())
        .await
        .unwrap();
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_research_assignment_preempts_the_standbys_due_study(pool: sqlx::PgPool) {
    use openemployee_store::study::{Configure, Policy, Topic};
    let f = Setup::new(pool).await;
    let s = &f.store;
    s.configure_study(
        &f.owner,
        f.second,
        Configure {
            expected_revision: 0,
            policy: Policy {
                enabled: true,
                topics: vec![Topic {
                    collection_id: f.collection,
                    query: "Delivery".into(),
                }],
                interval_minutes: 5,
                daily_searches: 1,
                daily_ceiling: 0,
            },
        },
    )
    .await
    .unwrap();
    f.assign(None).await;
    s.claim_live().await.unwrap().unwrap();
    let reading = s.claim_study().await.unwrap().unwrap();
    assert_eq!(reading.seat_id, f.second);
    f.expire().await;
    s.sweep_expired().await.unwrap();
    assert_eq!(
        s.detail(&f.owner, f.task).await.unwrap().task.seat_id,
        f.second
    );
    let state = s.study_status(&f.owner, f.second).await.unwrap();
    assert_eq!(state["history"][0]["state"], "interrupted");
    assert!(
        s.start_model_call(reading.model.id, CallOrigin::Processing(reading.id))
            .await
            .is_err()
    );
    assert_eq!(s.claim_live().await.unwrap().unwrap().task_id(), f.task);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_and_restored_rules_cannot_move_work(pool: sqlx::PgPool) {
    let f = Setup::new(pool.clone()).await;
    let s = &f.store;
    let stale = f.assign(None).await;
    sqlx::query(
        "UPDATE research_standbys SET created_at=now()-interval '2 hours',
        expires_at=now()-interval '1 hour' WHERE id=$1",
    )
    .bind(stale)
    .execute(&pool)
    .await
    .unwrap();
    s.claim_live().await.unwrap().unwrap();
    f.expire().await;
    s.sweep_expired().await.unwrap();
    assert_eq!(
        s.detail(&f.owner, f.task).await.unwrap().task.seat_id,
        f.first
    );
    let restored = f.assign(Some(stale)).await;
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    let token = s.recovery_session(f.owner.id()).await.unwrap();
    let admin = s.authenticate(&token).await.unwrap();
    for seat in [f.first, f.second] {
        s.pause_seat(&admin, seat, false).await.unwrap();
    }
    s.claim_live().await.unwrap().unwrap();
    f.expire().await;
    s.sweep_expired().await.unwrap();
    let statuses: Vec<String> =
        sqlx::query_scalar("SELECT result FROM research_standbys WHERE id IN ($1,$2) ORDER BY seq")
            .bind(stale)
            .bind(restored)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(statuses, ["elapsed", "restored"]);
    assert_eq!(
        s.detail(&admin, f.task).await.unwrap().task.seat_id,
        f.first
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_execution_moves_once_without_transferring_the_promise(pool: sqlx::PgPool) {
    let f = Setup::new(pool.clone()).await;
    let s = &f.store;
    let before = s.detail(&f.owner, f.task).await.unwrap();
    assert!(before.can_set_standby);
    let promise = s
        .create_commitment(
            &f.owner,
            f.task,
            "Document the receiving code",
            chrono::Utc::now() + chrono::Duration::hours(2),
        )
        .await
        .unwrap();
    let list = s.standbys(&f.owner, f.task, "jordan").await.unwrap();
    assert_eq!(list["candidates"][0]["id"], json!(f.second));
    let rule = f.assign(None).await;
    let old = s.claim_live().await.unwrap().unwrap();
    let prior = s.plan_live(&old).await.unwrap();
    assert!(!prior.brief_context().unwrap().1.is_empty());
    f.expire().await;
    let second_replica = Store::from_pool(pool.clone()).await.unwrap();
    let (one, two) = tokio::join!(s.sweep_expired(), second_replica.sweep_expired());
    assert_eq!(one.unwrap() + two.unwrap(), 1);
    assert!(s.plan_live(&old).await.is_err());
    let moved = s.detail(&f.owner, f.task).await.unwrap();
    assert_eq!((moved.task.seat_id, moved.task.revision), (f.second, 2));
    assert_eq!(moved.pinned_model, Some(prior.model.id));
    let next = second_replica.claim_live().await.unwrap().unwrap();
    assert_eq!(next.task_id(), f.task);
    let taken = second_replica.plan_live(&next).await.unwrap();
    assert_eq!(taken.model.id, prior.model.id);
    assert!(matches!(
        s.start_model_call(prior.model.id, CallOrigin::Task(prior.reservation))
            .await,
        Err(Error::Denied)
    ));
    assert_eq!(
        taken.brief_context().unwrap().1,
        prior.brief_context().unwrap().1
    );
    assert!(s.claim_live().await.unwrap().is_none());
    let commitments = s.commitments(&f.owner).await.unwrap();
    assert!(
        commitments
            .iter()
            .any(|p| p.id == promise.id && p.seat_id == f.first && p.state == "planned")
    );
    let status: String = sqlx::query_scalar("SELECT result FROM research_standbys WHERE id=$1")
        .bind(rule)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "transferred");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_pause_or_withdrawn_source_prevents_recovery_on_another_seat(pool: sqlx::PgPool) {
    let f = Setup::new(pool.clone()).await;
    let s = &f.store;
    let original = f.assign(None).await;
    s.withdraw_standby(&f.owner, f.task, original)
        .await
        .unwrap();
    assert!(matches!(
        s.set_standby(&f.owner, f.task, f.request(None)).await,
        Err(Error::Conflict(_))
    ));
    let next = f.assign(Some(original)).await;
    s.claim_live().await.unwrap().unwrap();
    s.pause_seat(&f.owner, f.first, true).await.unwrap();
    s.pause_seat(&f.owner, f.first, false).await.unwrap();
    assert_eq!(s.sweep_expired().await.unwrap(), 1);
    assert_eq!(
        s.detail(&f.owner, f.task).await.unwrap().task.seat_id,
        f.first
    );
    let last = f.assign(Some(next)).await;
    s.claim_live().await.unwrap().unwrap();
    s.set_collection_grant(&f.owner, f.collection, 3, f.replacement, None)
        .await
        .unwrap();
    f.expire().await;
    assert_eq!(s.sweep_expired().await.unwrap(), 1);
    let current = s.detail(&f.owner, f.task).await.unwrap();
    assert_eq!((current.task.seat_id, current.task.revision), (f.first, 1));
    let status: String = sqlx::query_scalar("SELECT result FROM research_standbys WHERE id=$1")
        .bind(last)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(status, "skipped");
    assert!(
        s.standbys(&f.owner, f.task, "").await.unwrap()["candidates"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
