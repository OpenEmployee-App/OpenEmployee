use super::*;
use crate::{EmployeeHelp, TaskLane};

async fn inspect(s: &Scenario, actor: &Human) -> (String, Option<EmployeeHelp>) {
    let list = s.store.task_board(actor, Default::default()).await.unwrap();
    let lanes = s.store.task_lanes(actor, Default::default()).await.unwrap();
    assert_eq!(list.snapshot, lanes.snapshot);
    let card = lanes
        .lanes
        .iter()
        .find(|l| l.lane == TaskLane::Waiting)
        .unwrap()
        .items
        .iter()
        .find(|row| row.id == s.task)
        .unwrap();
    let row = list.items.iter().find(|row| row.id == s.task).unwrap();
    let detail = s.store.detail(actor, s.task).await.unwrap();
    assert_eq!(card.employee_help, row.employee_help);
    assert_eq!(card.employee_help, detail.task.employee_help);
    for value in [json!(list), json!(lanes), json!(detail)] {
        let text = value.to_string();
        for secret in [
            "Private question",
            "Private reply",
            "U1",
            &s.connection.to_string(),
        ] {
            assert!(!text.contains(secret));
        }
    }
    (lanes.snapshot, detail.task.employee_help)
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn waiting_work_shows_reviewer_only_progress_and_rechecks_access(pool: PgPool) {
    let s = Scenario::setup(pool.clone()).await;
    let team: Uuid = sqlx::query_scalar(
        "SELECT s.team_id FROM seats s JOIN tasks t ON t.seat_id=s.id WHERE t.id=$1",
    )
    .bind(s.task)
    .fetch_one(&pool)
    .await
    .unwrap();
    s.store
        .add_membership(&s.admin, s.local.id(), team, "member")
        .await
        .unwrap();
    let empty = inspect(&s, &s.local).await;
    let first = s.issue("Private question A").await;
    let second = s.issue("Private question B").await;
    assert_eq!(inspect(&s, &s.local).await, empty);
    s.store
        .add_membership(&s.admin, s.local.id(), team, "reviewer")
        .await
        .unwrap();
    let (offered, Some(next)) = inspect(&s, &s.local).await else {
        panic!("missing open request")
    };
    assert_eq!(
        (
            next.name.as_str(),
            next.state.as_str(),
            next.pending,
            next.replies
        ),
        ("Colleague", "offered", 2, 0)
    );
    assert!(next.expires_at.is_some());
    let reply = |response| {
        s.store
            .respond_to_employee_request(&s.verified, first, Uuid::new_v4(), response)
    };
    reply(EmployeeResponse::Accept {}).await.unwrap();
    let (accepted, next) = inspect(&s, &s.local).await;
    assert_ne!(offered, accepted);
    assert_eq!(next.unwrap().state, "accepted");
    reply(EmployeeResponse::Complete {
        evidence: "Private reply".into(),
    })
    .await
    .unwrap();
    let (answered, next) = inspect(&s, &s.local).await;
    assert_ne!(accepted, answered);
    let next = next.unwrap();
    assert_eq!(
        (next.state.as_str(), next.pending, next.replies),
        ("offered", 1, 1)
    );
    s.store
        .withdraw_card(&s.admin, s.task, second)
        .await
        .unwrap();
    let (finished, next) = inspect(&s, &s.local).await;
    assert_ne!(finished, answered);
    let next = next.unwrap();
    assert_eq!(
        (next.state.as_str(), next.pending, next.replies),
        ("completed", 0, 1)
    );
    assert!(next.expires_at.is_none());
    s.store
        .add_membership(&s.admin, s.local.id(), team, "member")
        .await
        .unwrap();
    assert_eq!(inspect(&s, &s.local).await, empty);
    assert_eq!(inspect(&s, &s.admin).await.0, finished);
    sqlx::query("UPDATE tasks SET revision=revision+1 WHERE id=$1")
        .bind(s.task)
        .execute(&pool)
        .await
        .unwrap();
    assert!(inspect(&s, &s.admin).await.1.is_none());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_expired_or_unroutable_request_does_not_imply_someone_can_answer(pool: PgPool) {
    let s = Scenario::setup(pool.clone()).await;
    let baseline = inspect(&s, &s.admin).await;
    let first = s.issue("Private question").await;
    sqlx::query("UPDATE chat_cards SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(first)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(inspect(&s, &s.admin).await, baseline);
    s.issue("Private question B").await;
    assert!(inspect(&s, &s.admin).await.1.is_some());
    sqlx::query("DELETE FROM slack_actor_links WHERE connection_id=$1")
        .bind(s.connection)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(inspect(&s, &s.admin).await, baseline);
}
