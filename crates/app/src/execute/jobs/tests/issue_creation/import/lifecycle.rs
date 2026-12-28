//! Two publication policies, one repository and one independently owned issue.
use super::*;
use openemployee_store::NotificationConfig;

async fn selective_seat(f: &Fixture) -> Uuid {
    let store = &f.run.store;
    let admin = &f.run.admin;
    let (sqlx::types::Json(mut role), primary, bindings): (
        sqlx::types::Json<RolePack>,
        Uuid,
        Vec<Uuid>,
    ) = sqlx::query_as(
        "SELECT r.pack,s.primary_model,ARRAY(SELECT binding_id FROM grants WHERE seat_id=s.id)
         FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         WHERE s.id=$1",
    )
    .bind(f.seat)
    .fetch_one(store.postgres())
    .await
    .unwrap();
    role.issue_publication = issue_create::Rule::default();
    let digest = store.publish_role(admin, role.clone()).await.unwrap();
    let seat = store
        .deploy(
            admin,
            Deploy {
                team_id: f.team,
                role: role.role,
                digest,
                name: "Selective coordinator".into(),
                mode: Mode::Supervised,
                primary,
                fallback: None,
                bindings: bindings.into_iter().collect(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    store
        .seat_budget(
            admin,
            seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    store
        .bind_tracker_assignee(
            admin,
            f.run.connection,
            TrackerBinding {
                external_actor: "next-owner".into(),
                seat_id: seat,
            },
        )
        .await
        .unwrap();
    seat
}

async fn notify(f: &Fixture, delivery: &str, number: &str, issue: &str) {
    let store = &f.run.store;
    let access = store
        .tracker_notification_access(f.run.connection)
        .await
        .unwrap();
    store
        .notify_tracker(
            access,
            delivery,
            &openemployee_domain::sha256(delivery.as_bytes()),
            &[number.into(), issue.into()],
        )
        .await
        .unwrap();
}

async fn publish_once(f: &Fixture, task: Uuid, number: u64, issue: u64) {
    let store = &f.run.store;
    let admin = &f.run.admin;
    let review = store.detail(admin, task).await.unwrap().review.unwrap();
    assert_eq!(review.effect.arguments["title"], TITLE);
    assert!(
        !review.effect.arguments["body"]
            .as_str()
            .unwrap()
            .contains("Private")
    );
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    f.site.lock().unwrap().next_issue = Some((number, issue));
    assert!(matches!(f.run.step().await,Step::Verified { task_id, .. } if task_id==task));
    let published = store
        .issue_publication(admin, task)
        .await
        .unwrap()
        .published
        .unwrap();
    assert_eq!(published.issue_id, issue.to_string());
    assert_eq!(published.number, number.to_string());
    let current = store.detail(admin, task).await.unwrap().task;
    assert_eq!(current.state, "queued");
    store
        .close_manually(admin, task, current.revision, "Handled separately")
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn publications_do_not_echo_when_a_separate_issue_changes_owners(pool: sqlx::PgPool) {
    let f = Fixture::start(pool.clone()).await;
    let original = f.site.lock().unwrap().item.take().unwrap();
    let store = &f.run.store;
    let admin = &f.run.admin;
    let other = selective_seat(&f).await;
    let request_task = || store.submit(admin, other, "Private item", json!({}), "selected");
    let selected = request_task().await.unwrap();
    assert_eq!(selected.state, "queued");
    let status = store.issue_publication(admin, selected.id).await.unwrap();
    assert!(status.pending.is_none() && status.choices.len() == 1);
    assert!(
        store
            .issue_publication(admin, f.run.task)
            .await
            .unwrap()
            .role_draft
    );
    let choose = || store.propose_issue(admin, selected.id, request(&f.run));
    let (a, b) = tokio::join!(choose(), choose());
    assert_ne!(a.is_ok(), b.is_ok());
    let selected_review = store.issue_publication(admin, selected.id).await.unwrap();
    assert!(selected_review.pending.is_some() && !selected_review.role_draft);
    assert!(f.site.lock().unwrap().sent.is_empty());
    publish_once(&f, f.run.task, 8, 672).await;
    publish_once(&f, selected.id, 9, 673).await;
    assert_eq!(request_task().await.unwrap().id, selected.id);
    assert!(choose().await.is_err());
    f.site.lock().unwrap().item = Some(original);

    let confirmation = f.preview().await;
    let receipt = f.send(&confirmation, StatusCode::OK).await;
    let id: Uuid = serde_json::from_value(receipt["task_id"].clone()).unwrap();
    let promise = store
        .create_commitment(
            admin,
            id,
            "Verify the original dispatch",
            chrono::Utc::now() + chrono::Duration::hours(2),
        )
        .await
        .unwrap();
    store
        .configure_tracker_notifications(
            admin,
            f.run.connection,
            Some((
                NotificationConfig {
                    source_id: "42".into(),
                    signing_secret: Uuid::new_v4().to_string(),
                },
                &f.run.key,
            )),
        )
        .await
        .unwrap();
    let poll = || f.run.runtime.track(store, id, Some(&f.run.key));
    poll().await.unwrap();
    let first = store.claim_live().await.unwrap().unwrap();
    assert_eq!(first.task_id(), id);
    for _ in 0..2 {
        notify(&f, "publication-echo", "8", "672").await;
        assert!(
            store
                .tracker_health(admin, id)
                .await
                .unwrap()
                .unwrap()
                .fresh
        );
    }
    f.site.lock().unwrap().item.as_mut().unwrap()["assignees"] =
        json!([{"login":"next-owner","id":106}]);
    notify(&f, "move", "7", "671").await;
    poll().await.unwrap();
    assert!(store.pending_proposal(&first).await.is_err());
    let moved = store.detail(admin, id).await.unwrap().task;
    assert_eq!(moved.seat_id, other);
    let second = store.claim_live().await.unwrap().unwrap();
    assert_eq!(second.task_id(), id);
    notify(&f, "move", "7", "671").await;
    assert!(
        store
            .tracker_health(admin, id)
            .await
            .unwrap()
            .unwrap()
            .fresh
    );
    f.site.lock().unwrap().item.as_mut().unwrap()["assignees"] =
        json!([{"login":"unmapped","id":107}]);
    notify(&f, "hold", "7", "671").await;
    poll().await.unwrap();
    assert!(store.pending_proposal(&second).await.is_err());
    assert!(store.claim_live().await.unwrap().is_none());
    assert_eq!(store.detail(admin, id).await.unwrap().task.state, "waiting");
    assert_eq!(f.send(&confirmation, StatusCode::OK).await, receipt);
    let commitments = store.commitments(admin).await.unwrap();
    assert_eq!(commitments.len(), 1);
    assert_eq!(
        (commitments[0].id, commitments[0].seat_id),
        (promise.id, f.seat)
    );
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM tasks),(SELECT count(*) FROM issue_publications),
         (SELECT count(*) FROM tracker_links),(SELECT count(*) FROM tracker_deliveries)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (3, 2, 1, 3));
    assert_eq!(f.site.lock().unwrap().sent.len(), 2);
}
