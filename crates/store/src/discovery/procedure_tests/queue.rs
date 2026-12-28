use super::*;
use crate::routing::{Configure, Reference, Relationship, Request, Transfer};
use std::sync::Arc;
use tokio::{sync::Barrier, task::JoinSet};

fn request(queue_id: Uuid, kind: Relationship) -> Request {
    Request {
        queue_id,
        reference: Some(Reference {
            kind,
            code: "CA-91".into(),
        }),
        title: "Confirm arrival".into(),
        instructions: "Check today's arrival.".into(),
    }
}

impl Site {
    async fn join_queue(&self, seat: Uuid) -> Uuid {
        let revision = sqlx::query_scalar("SELECT control_revision FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(self.store.postgres())
            .await
            .unwrap();
        self.store
            .configure_routing(
                &self.editor,
                seat,
                Configure {
                    expected_revision: revision,
                    max_open: 1,
                },
            )
            .await
            .unwrap();
        sqlx::query_scalar("SELECT queue_id FROM queue_members WHERE seat_id=$1")
            .bind(seat)
            .fetch_one(self.store.postgres())
            .await
            .unwrap()
    }

    async fn spare(&self) -> Uuid {
        let primary = sqlx::query_scalar("SELECT primary_model FROM seats WHERE id=$1")
            .bind(self.seat)
            .fetch_one(self.store.postgres())
            .await
            .unwrap();
        self.store
            .deploy(
                &self.admin,
                Deploy {
                    team_id: self.team,
                    name: "Overflow".into(),
                    role: "reviewer".into(),
                    digest: self.digest.clone(),
                    mode: Mode::Supervised,
                    primary,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: true,
                },
            )
            .await
            .unwrap()
    }
}

// Two principals each retry their own request 50 times against one slot.
// No request timing determines which principal should win.
async fn compete(f: &Site, queue: Uuid, spare: Uuid) -> (Human, Uuid) {
    let mut batch = JoinSet::new();
    let gate = Arc::new(Barrier::new(100));
    for i in 0..100 {
        let (actor, kind) = if i % 2 == 0 {
            (f.editor.clone(), Relationship::Customer)
        } else {
            (f.admin.clone(), Relationship::Project)
        };
        let db = f.store.clone();
        let release = gate.clone();
        batch.spawn(async move {
            release.wait().await;
            let result = db
                .route_request(&actor, request(queue, kind), "same-key")
                .await;
            (actor, result)
        });
    }
    let mut accepted = vec![];
    let mut declined = vec![];
    while let Some(answer) = batch.join_next().await {
        let (actor, result) = answer.unwrap();
        match result {
            Ok(task) => {
                assert_eq!(task.seat_id, spare);
                accepted.push((actor, task.id));
            }
            Err(Error::Conflict(message))
                if message.starts_with("No eligible employee has space") =>
            {
                assert!(!message.contains("CA-91") && !message.contains("procedure"));
                declined.push(actor.id());
            }
            Err(error) => panic!("unexpected queue outcome: {error}"),
        }
    }
    assert_eq!((accepted.len(), declined.len()), (50, 50));
    let (winner, task) = accepted.pop().unwrap();
    assert!(
        accepted
            .iter()
            .all(|(actor, id)| actor.id() == winner.id() && *id == task)
    );
    assert!(declined.iter().all(|id| *id != winner.id()));
    (winner, task)
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn idle_review_and_routed_requests_share_capacity_without_moving_the_customer(
    pool: sqlx::PgPool,
) {
    let f = Site::new(pool.clone()).await;
    let queue = f.join_queue(f.seat).await;
    let s = &f.store;
    let recurring = || request(queue, Relationship::Customer);
    let reference = || recurring().reference.unwrap();
    let owner = || s.queue_relationship(&f.editor, queue, reference());
    let initial = s
        .route_request(&f.editor, recurring(), "initial")
        .await
        .unwrap();
    assert_eq!(initial.seat_id, f.seat);
    s.cancel(&f.editor, initial.id, initial.revision)
        .await
        .unwrap();
    let spare = f.spare().await;
    assert_eq!(f.join_queue(spare).await, queue);
    let revision = owner().await.unwrap().revision;
    f.authorize().await;
    f.enable().await;
    f.publish("delivery", 1, crate::KnowledgeUse::Procedure)
        .await;
    let review = s.discover_due().await.unwrap().unwrap();
    s.pause_seat(&f.editor, spare, true).await.unwrap();
    assert!(matches!(
        s.route_request(&f.editor, recurring(), "paused").await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        s.transfer_relationship(
            &f.editor,
            queue,
            Transfer {
                reference: reference(),
                destination: spare,
                expected_revision: revision,
            }
        )
        .await,
        Err(Error::Conflict(_))
    ));
    s.pause_seat(&f.editor, spare, false).await.unwrap();
    let (winner, urgent) = compete(&f, queue, spare).await;
    assert_eq!(owner().await.unwrap().owner.unwrap().id, f.seat);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM routed_tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
    s.set_priority(&f.editor, urgent, 1, 95).await.unwrap();
    let replica = Store::from_pool(pool.clone()).await.unwrap();
    let high = replica.claim_live().await.unwrap().unwrap();
    assert_eq!(high.task_id(), urgent);
    assert_eq!(high.input, json!({"request":"Check today's arrival."}));
    replica.hold(&high, "waiting_customer").await.unwrap();
    f.due().await;
    assert!(s.discover_due().await.unwrap().is_none());
    let low = replica.claim_live().await.unwrap().unwrap();
    assert_eq!(low.task_id(), review);
    assert!(low.research_only());
    let prepared = s.plan_live(&low).await.unwrap();
    f.grant(2, false).await;
    assert!(
        replica
            .start_model_call(
                prepared.model.id,
                crate::CallOrigin::Task(prepared.reservation)
            )
            .await
            .is_err()
    );
    s.hold(&low, "procedure_withdrawn").await.unwrap();
    let refreshed = owner().await.unwrap();
    s.transfer_relationship(
        &f.editor,
        queue,
        Transfer {
            reference: reference(),
            destination: spare,
            expected_revision: refreshed.revision,
        },
    )
    .await
    .unwrap();
    assert_eq!(owner().await.unwrap().owner.unwrap().id, spare);
    // A held assignment still counts against capacity. A lost response
    // still resolves even after the preference changes.
    assert!(matches!(
        s.route_request(&f.editor, recurring(), "paused").await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        s.route_request(&f.editor, recurring(), "initial")
            .await
            .unwrap()
            .id,
        initial.id
    );
    s.cancel(&winner, urgent, 1).await.unwrap();
    let next = s
        .route_request(&f.editor, recurring(), "paused")
        .await
        .unwrap();
    assert_eq!(next.seat_id, spare);
    assert_eq!(
        s.discovery(&f.editor, f.seat, None)
            .await
            .unwrap()
            .started_today,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}
