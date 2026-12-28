use super::*;
use crate::{CallOrigin, Error};

impl Site {
    async fn promise(&self, key: &str) -> Uuid {
        let task = self
            .store
            .submit(&self.admin, self.seat, "Delivery", json!({}), key)
            .await
            .unwrap();
        let promise = self
            .store
            .create_commitment(
                &self.editor,
                task.id,
                "Review the gate release",
                Utc::now() + chrono::Duration::minutes(15),
            )
            .await
            .unwrap();
        self.store
            .close_manually(
                &self.editor,
                task.id,
                task.revision,
                "Initial request closed",
            )
            .await
            .unwrap();
        promise.id
    }

    async fn watch_promises(&self, enabled: bool) -> DiscoveryStatus {
        self.store
            .discovery(
                &self.editor,
                self.seat,
                Some(DiscoveryConfig {
                    enabled,
                    role_digest: self.digest.clone(),
                    collection_id: None,
                }),
            )
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_replacement_watch_cannot_reuse_previous_approval(pool: sqlx::PgPool) {
    let f = Site::with_rule(pool.clone(), DiscoverySource::OpenCommitments).await;
    let promise = f.promise("opening").await;
    assert!(f.watch_promises(true).await.binding_current);
    let lease = f.store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.input["commitment_id"], json!(promise));
    let detail = f.store.detail(&f.editor, lease.task_id()).await.unwrap();
    assert!(
        detail
            .recent_activity
            .iter()
            .any(|entry| entry.event == "task.commitment_watch")
    );
    assert!(
        !json!(detail.recent_activity)
            .to_string()
            .contains("gate release")
    );
    let peer = Human::internal(f.store.add_employee(&f.admin, "Peer").await.unwrap().id);
    f.store
        .add_membership(&f.admin, peer.id(), f.team, "member")
        .await
        .unwrap();
    assert!(
        f.store
            .detail(&peer, lease.task_id())
            .await
            .unwrap()
            .recent_activity
            .is_empty()
    );
    let first = f.store.plan_live(&lease).await.unwrap();
    // An identical retry from the original owner keeps their activation.
    f.watch_promises(true).await;
    f.record_call(&first).await;
    let pending = f.store.plan_live(&lease).await.unwrap();
    assert!(!f.watch_promises(false).await.enabled);
    assert_eq!(f.watch_promises(true).await.started_today, 1);
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert!(matches!(
        restarted
            .start_model_call(pending.model.id, CallOrigin::Task(pending.reservation))
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(restarted.plan_live(&lease).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    restarted.hold(&lease, "watch_replaced").await.unwrap();
    restarted
        .close_manually(&f.editor, lease.task_id(), 1, "Resolve separately")
        .await
        .unwrap();
    f.due().await;
    assert!(restarted.discover_due().await.unwrap().is_none());
    let original: (String, Uuid) =
        sqlx::query_as("SELECT state,seat_id FROM commitments WHERE id=$1")
            .bind(promise)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(original, ("planned".into(), f.seat));
    let next = f.promise("second").await;
    f.due().await;
    let followup = restarted.claim_live().await.unwrap().unwrap();
    assert_eq!(followup.input["commitment_id"], json!(next));
    let prepared = restarted.plan_live(&followup).await.unwrap();
    for role in ["member", "owner"] {
        f.store
            .add_membership(&f.admin, f.editor.id(), f.team, role)
            .await
            .unwrap();
        assert!(
            !f.store
                .discovery(&f.admin, f.seat, None)
                .await
                .unwrap()
                .enabled
        );
    }
    assert_eq!(f.watch_promises(true).await.started_today, 2);
    assert!(
        restarted
            .start_model_call(prepared.model.id, CallOrigin::Task(prepared.reservation))
            .await
            .is_err()
    );
    assert!(restarted.plan_live(&followup).await.is_err());
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn pre_activation_followups_retain_history_without_borrowing_the_current_watch(
    pool: sqlx::PgPool,
) {
    use sqlx::migrate::Migrator;
    Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 166)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let f = Site::with_rule(pool.clone(), DiscoverySource::OpenCommitments).await;
    let promise = f.promise("legacy").await;
    f.watch_promises(true).await;
    let task = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
        VALUES($1,$2,$3,'Follow up on an open commitment',$4,'queued')",
    )
    .bind(task)
    .bind(f.seat)
    .bind(f.worker)
    .bind(json!({"source":SOURCE,"duty":"update","commitment_id":promise}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO discovered_work(task_id,seat_id,role_digest,commitment_id,commitment_revision)
                 SELECT $1,seat_id,$2,id,revision FROM commitments WHERE id=$3",
    )
    .bind(task)
    .bind(&f.digest)
    .bind(promise)
    .execute(&pool)
    .await
    .unwrap();
    let upgraded = Store::from_pool(pool.clone()).await.unwrap();
    let status = upgraded.discovery(&f.editor, f.seat, None).await.unwrap();
    assert!(status.enabled && status.binding_current);
    assert_eq!(status.started_today, 1);
    let lease = upgraded.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task);
    assert!(matches!(
        upgraded.plan_live(&lease).await,
        Err(Error::Conflict(_))
    ));
    upgraded.hold(&lease, "legacy_watch").await.unwrap();
    upgraded
        .close_manually(&f.editor, task, 1, "Review separately")
        .await
        .unwrap();
    f.due().await;
    assert!(upgraded.discover_due().await.unwrap().is_none());
    let next = f.promise("new-work").await;
    f.due().await;
    let fresh = upgraded.claim_live().await.unwrap().unwrap();
    assert_eq!(fresh.input["commitment_id"], json!(next));
    upgraded.plan_live(&fresh).await.unwrap();
    assert_eq!(
        upgraded
            .discovery(&f.editor, f.seat, None)
            .await
            .unwrap()
            .started_today,
        2
    );
}
