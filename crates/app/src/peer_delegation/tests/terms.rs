use super::*;
use openemployee_store::{
    CollectionGrant, KnowledgeDocument, KnowledgeHit, KnowledgeRecord, KnowledgeUse,
};

async fn attach_private_procedure(c: &Case) -> (Uuid, i64) {
    let collection = c
        .store
        .create_collection(&c.admin, Uuid::new_v4(), "Private onboarding")
        .await
        .unwrap();
    let worker: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(c.source)
        .fetch_one(c.store.postgres())
        .await
        .unwrap();
    let mut generation = 1;
    for principal_id in [worker, c.sender.id()] {
        generation = c
            .store
            .set_collection_grant(
                &c.admin,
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
    c.store
        .publish_knowledge(
            &c.admin,
            collection,
            0,
            KnowledgeDocument {
                external_id: "PLAN-701".into(),
                source_revision: "v1".into(),
                title: "Internal only".into(),
                url: None,
                authority: KnowledgeUse::Procedure,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "1".into(),
                    text: "Confidential onboarding notes".into(),
                }],
            },
        )
        .await
        .unwrap();
    let hits:Vec<KnowledgeHit> = sqlx::query_as("SELECT *,content AS excerpt FROM readable_passages WHERE principal_id=$1 AND collection_id=$2")
        .bind(worker).bind(collection).fetch_all(c.store.postgres()).await.unwrap();
    assert_eq!(hits.len(), 1);
    let lease = c.store.claim_live().await.unwrap().unwrap();
    c.store.plan_live(&lease).await.unwrap();
    c.store.pin_task_knowledge(&lease, &hits).await.unwrap();
    c.store
        .hold(&lease, "model_requested_review")
        .await
        .unwrap();
    (collection, generation)
}

async fn withdraw_while_waiting<T>(
    c: &Case,
    (collection, generation): (Uuid, i64),
    action: impl Future<Output = T>,
) -> T {
    while_waiting_for_grant(c, action, async {
        c.store
            .set_collection_grant(&c.admin, collection, generation, c.sender.id(), None)
            .await
            .unwrap();
    })
    .await
}

// Wait for the actual row-lock conflict, not an estimated time to reach it.
pub(super) async fn while_waiting_for_grant<T>(
    c: &Case,
    action: impl Future<Output = T>,
    change: impl Future<Output = ()>,
) -> T {
    let pool = c.store.postgres();
    let mut editing = pool.begin().await.unwrap();
    let blocker: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM grants WHERE seat_id=$1 FOR UPDATE")
            .bind(c.destination)
            .fetch_one(&mut *editing)
            .await
            .unwrap();
    while_blocked(pool, editing, blocker, action, change).await
}

async fn while_blocked<T>(
    pool: &sqlx::PgPool,
    editing: sqlx::Transaction<'_, sqlx::Postgres>,
    blocker: i32,
    action: impl Future<Output = T>,
    change: impl Future<Output = ()>,
) -> T {
    let edit = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                   AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(blocker)
            .fetch_one(pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            change.await;
        })
        .await
        .unwrap();
        editing.rollback().await.unwrap();
    };
    tokio::join!(action, edit).0
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn returning_a_checked_write_revalidates_sender_access_after_parent_wait(pool: sqlx::PgPool) {
    let c = Case::new(pool.clone(), true).await;
    let (source, _) = attach_private_procedure(&c).await;
    let id = c.accepted().await;
    c.store.resume_handoff(&c.sender, id).await.unwrap();
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    assert_eq!(c.step().await, Step::AwaitingApproval { task_id: child });
    let approval = c
        .store
        .detail(&c.recipient, child)
        .await
        .unwrap()
        .review
        .unwrap();
    c.store
        .approve(&c.recipient, approval.id, &approval.digest)
        .await
        .unwrap();
    assert!(matches!(c.step().await,Step::Verified{task_id,..} if task_id==child));
    assert_eq!(c.step().await, Step::OutcomeReview { task_id: child });
    let pending = c.store.detail(&c.recipient, child).await.unwrap();
    assert_eq!(pending.receipts.len(), 1);
    let revision = pending.task.revision;
    let original = c.store.commitments(&c.sender).await.unwrap().remove(0);
    let mut editing = pool.begin().await.unwrap();
    let blocker = sqlx::query_scalar("SELECT pg_backend_pid() FROM tasks WHERE id=$1 FOR UPDATE")
        .bind(c.task)
        .fetch_one(&mut *editing)
        .await
        .unwrap();
    let result = while_blocked(
        &pool,
        editing,
        blocker,
        c.store.verify_outcome(&c.recipient, child, revision, None),
        async {
            // The source worker keeps its proof. Only its owner's inspection grant expires.
            sqlx::query(
                "UPDATE knowledge_members SET expires_at=clock_timestamp()-interval '1 second'
                       WHERE principal_id=$1 AND collection_id=$2",
            )
            .bind(c.sender.id())
            .bind(source)
            .execute(&pool)
            .await
            .unwrap();
        },
    )
    .await;
    assert!(
        matches!(result, Err(Error::Denied)),
        "returned evidence to a sender without access: {result:?}"
    );
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    let status: (String, i64, bool, i64) = sqlx::query_as(
        "SELECT t.state,t.revision,d.verified_at IS NULL,
            (SELECT count(*) FROM history WHERE event='peer.reviewed' AND task_id=t.id)
         FROM peer_delegations d JOIN tasks t ON t.id=d.task_id WHERE d.id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, ("waiting".into(), 1, true, 0));
    let child_state = restarted.detail(&c.recipient, child).await.unwrap();
    assert_eq!(child_state.receipts.len(), 1);
    assert_eq!(child_state.task.state, "waiting");
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 1);
    sqlx::query(
        "UPDATE knowledge_members SET expires_at=NULL WHERE principal_id=$1 AND collection_id=$2",
    )
    .bind(c.sender.id())
    .bind(source)
    .execute(&pool)
    .await
    .unwrap();
    let review = || restarted.verify_outcome(&c.recipient, child, revision, None);
    let (one, two) = tokio::join!(review(), review());
    assert_ne!(one.is_ok(), two.is_ok());
    let returned = restarted
        .handoff_options(&c.sender, c.task, "")
        .await
        .unwrap();
    assert_eq!(returned["progress"]["status"], "reviewed");
    assert_eq!(returned["progress"]["id"], json!(id));
    assert!(!returned.to_string().contains("destination-private"));
    let current = restarted.commitments(&c.sender).await.unwrap().remove(0);
    assert_eq!(
        (
            current.id,
            current.seat_id,
            current.due_at,
            current.revision
        ),
        (
            original.id,
            original.seat_id,
            original.due_at,
            original.revision
        )
    );
    assert_eq!(current.state, "planned");
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 1);
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn acceptance_rechecks_sender_evidence_after_grant_wait(pool: sqlx::PgPool) {
    let c = Case::new(pool, true).await;
    let source = attach_private_procedure(&c).await;
    let request = c.offer();
    let id = request.id;
    let view = c
        .store
        .offer_delegation(&c.sender, c.task, request)
        .await
        .unwrap();
    let result = withdraw_while_waiting(
        &c,
        source,
        c.store.accept_delegation(&c.recipient, id, c.terms(&view)),
    )
    .await;
    assert!(
        matches!(result, Err(Error::Denied)),
        "stale acceptance was saved: {result:?}"
    );
    let state = c.store.handoff_review(&c.recipient, id).await.unwrap();
    assert_eq!(state["status"], "offered");
    assert_eq!(state["can_accept"], false);
    assert!(state["child"].is_null());
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn private_progress_rechecks_sender_evidence_after_grant_wait(pool: sqlx::PgPool) {
    let c = Case::new(pool, true).await;
    let source = attach_private_procedure(&c).await;
    let id = c.accepted().await;
    let result =
        withdraw_while_waiting(&c, source, c.store.handoff_options(&c.sender, c.task, "")).await;
    assert!(
        matches!(result, Err(Error::NotFound)),
        "stale detail: {result:?}"
    );
    let shared = c.store.handoff_review(&c.sender, id).await.unwrap();
    assert_eq!(shared["available"], false);
    assert!(shared.get("task").is_none());
    assert!(shared.get("can_resume").is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn assignment_rechecks_sender_evidence_after_grant_wait(pool: sqlx::PgPool) {
    let c = Case::new(pool, true).await;
    let source = attach_private_procedure(&c).await;
    let id = c.accepted().await;
    c.store.resume_handoff(&c.sender, id).await.unwrap();
    let lease = c.store.claim_live().await.unwrap().unwrap();
    let result = withdraw_while_waiting(&c, source, c.store.delegate_peer(&lease, id)).await;
    assert!(
        matches!(result, Err(Error::Denied)),
        "stale assignment: {result:?}"
    );
    let state = c.store.handoff_review(&c.recipient, id).await.unwrap();
    assert_eq!(state["available"], false);
    assert!(state["child"].is_null());
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn dispatch_rechecks_sender_evidence_after_grant_wait(pool: sqlx::PgPool) {
    let c = Case::new(pool, true).await;
    let source = attach_private_procedure(&c).await;
    let id = c.accepted().await;
    c.store.resume_handoff(&c.sender, id).await.unwrap();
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
    let lease = c.store.claim_live().await.unwrap().unwrap();
    let openemployee_store::Preparation::Dispatch(permit) =
        c.store.prepare_live(&lease, review.id).await.unwrap()
    else {
        panic!("expected an approved write");
    };
    c.store
        .recheck_write_dispatch(&lease, &permit)
        .await
        .unwrap();
    let result =
        withdraw_while_waiting(&c, source, c.store.recheck_write_dispatch(&lease, &permit)).await;
    assert!(
        matches!(result, Err(Error::Denied)),
        "stale dispatch: {result:?}"
    );
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn changed_deadline_and_withdrawn_source_cannot_reuse_a_cross_team_approval(
    pool: sqlx::PgPool,
) {
    let c = Case::new(pool, true).await;
    let (collection, generation) = attach_private_procedure(&c).await;
    let request = c.offer();
    let first = request.id;
    let view = c
        .store
        .offer_delegation(&c.sender, c.task, request.clone())
        .await
        .unwrap();
    let replay = c
        .store
        .offer_delegation(&c.sender, c.task, request)
        .await
        .unwrap();
    assert_eq!(replay["digest"], view["digest"]);
    assert!(
        c.store
            .offer_delegation(&c.sender, c.task, c.offer())
            .await
            .is_err()
    );
    // Model a changed deadline in the system of record, before acceptance.
    sqlx::query("UPDATE commitments SET due_at=clock_timestamp()+interval '35 minutes', revision=revision+1 WHERE id=$1")
        .bind(c.promise).execute(c.store.postgres()).await.unwrap();
    assert_eq!(
        c.store.handoff_review(&c.recipient, first).await.unwrap()["can_accept"],
        false
    );
    assert!(
        c.store
            .accept_delegation(&c.recipient, first, c.terms(&view))
            .await
            .is_err()
    );
    c.store
        .revoke_peer_delegation(&c.sender, first)
        .await
        .unwrap();
    let next = Offer {
        expires_at: Utc::now() + Duration::minutes(20),
        ..c.offer()
    };
    let id = next.id;
    let fresh = c
        .store
        .offer_delegation(&c.sender, c.task, next)
        .await
        .unwrap();
    assert!(
        c.store
            .accept_delegation(&c.recipient, id, c.terms(&view))
            .await
            .is_err()
    );
    c.store
        .accept_delegation(&c.recipient, id, c.terms(&fresh))
        .await
        .unwrap();
    c.store.resume_handoff(&c.sender, id).await.unwrap();
    assert_eq!(c.step().await, Step::Held { task_id: c.task });
    let child = c.child(id).await;
    let received = c.store.handoff_review(&c.recipient, id).await.unwrap();
    for private in [
        "Internal only",
        "PLAN-701",
        "Private promise",
        "Source-private",
        &c.task.to_string(),
        &c.promise.to_string(),
    ] {
        assert!(!received.to_string().contains(private));
    }
    assert!(
        c.store
            .offer_delegation(
                &c.recipient,
                child,
                Offer {
                    destination: c.source,
                    ..c.offer()
                }
            )
            .await
            .is_err()
    );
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
    c.store
        .set_collection_grant(&c.admin, collection, generation, c.sender.id(), None)
        .await
        .unwrap();
    assert_eq!(c.step().await, Step::Held { task_id: child });
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
    assert_eq!(c.site.reads.load(Ordering::SeqCst), 0);
    let detail = c.store.handoff_review(&c.sender, id).await.unwrap();
    assert_eq!(detail["available"], false);
    assert!(detail.get("task").is_none());
    assert!(matches!(
        c.store.delegation(&c.sender, id).await,
        Err(Error::NotFound)
    ));
    let page = c.store.peer_delegations(&c.sender, None).await.unwrap();
    assert_eq!(page, json!({"items":[],"next":null}));
    let receiver = c.store.delegation(&c.recipient, id).await.unwrap();
    assert_eq!(receiver["child_id"], json!(child));
    assert!(receiver.get("task_id").is_none() && receiver.get("commitment_id").is_none());
    c.store.revoke_peer_delegation(&c.sender, id).await.unwrap();
    assert_eq!(
        c.store.handoff_review(&c.recipient, id).await.unwrap()["status"],
        "revoked"
    );
    assert!(
        c.store
            .fulfill_commitment(&c.sender, c.promise, 2)
            .await
            .is_err()
    );
}

async fn change_duty(c: &Case, who: &Human, seat: Uuid, name: &str, duty: &str) {
    let expected_digest: String = sqlx::query_scalar("SELECT role_digest FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(c.store.postgres())
        .await
        .unwrap();
    let mut pack = c
        .store
        .export_role(who, name, &expected_digest)
        .await
        .unwrap();
    let active = pack.duties.iter_mut().find(|d| d.id == duty).unwrap();
    active.description = "Check the replacement workflow, then ask for signoff.".into();
    let digest = c.store.publish_role(&c.admin, pack).await.unwrap();
    c.store
        .pin_role(
            who,
            seat,
            openemployee_store::RolePin {
                expected_digest,
                digest,
            },
        )
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn neither_team_can_keep_spending_a_previous_duty(pool: sqlx::PgPool) {
    let c = Case::new(pool, true).await;
    let offer = c.offer();
    let first = offer.id;
    let outgoing = c
        .store
        .offer_delegation(&c.sender, c.task, offer)
        .await
        .unwrap();
    change_duty(&c, &c.recipient, c.destination, "recipient", "access").await;
    assert!(
        c.store
            .accept_delegation(&c.recipient, first, c.terms(&outgoing))
            .await
            .is_err()
    );
    c.store
        .revoke_peer_delegation(&c.recipient, first)
        .await
        .unwrap();
    let second = c.accepted().await;
    change_duty(&c, &c.sender, c.source, "sender", "schedule").await;
    let lease = c.store.claim_live().await.unwrap().unwrap();
    assert!(
        c.store
            .plan_live(&lease)
            .await
            .unwrap()
            .peer_delegations
            .is_empty()
    );
    assert!(c.store.delegate_peer(&lease, second).await.is_err());
    assert!(c.store.delegation(&c.recipient, second).await.unwrap()["child_id"].is_null());
    c.store
        .revoke_peer_delegation(&c.sender, second)
        .await
        .unwrap();
    let replacement = c.accepted().await;
    let child = c.store.delegate_peer(&lease, replacement).await.unwrap();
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
    let source_team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(c.source)
        .fetch_one(c.store.postgres())
        .await
        .unwrap();
    for role in ["member", "owner"] {
        c.store
            .add_membership(&c.admin, c.sender.id(), source_team, role)
            .await
            .unwrap();
    }
    assert_eq!(c.step().await, Step::Held { task_id: child });
    assert_eq!(c.site.writes.load(Ordering::SeqCst), 0);
    assert_eq!(
        c.store.delegation(&c.sender, replacement).await.unwrap()["status"],
        "expired"
    );
    assert_eq!(
        c.store.commitments(&c.sender).await.unwrap()[0].seat_id,
        c.source
    );
}
