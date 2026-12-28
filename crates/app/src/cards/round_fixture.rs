use chrono::{Duration, Utc};
use openemployee_store::{
    Human, Store,
    rounds::{Plan, Report},
};
use uuid::Uuid;

// Set up via an actual reviewer's work session. The private command must
// still work after every session belonging to that reviewer is revoked.
pub async fn assigned(
    store: &Store,
    admin: &Human,
    employee: Uuid,
    manager: Uuid,
    parent: Uuid,
) -> Uuid {
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(manager)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    store
        .add_membership(admin, employee, team, "reviewer")
        .await
        .unwrap();
    let owner = store
        .authenticate(&store.employee_session(admin, employee).await.unwrap())
        .await
        .unwrap();
    let report = store.fixture_standby(admin, manager).await.unwrap();
    store
        .set_requester(admin, report, employee, true)
        .await
        .unwrap();
    let plan = Plan {
        revision: 1,
        project: "private-project".into(),
        duty: "match".into(),
        period: "today".into(),
        work_item: "invoice".into(),
        zone: "UTC".into(),
        outcome: "Private outcome".into(),
        check_at: Utc::now() + Duration::hours(1),
        due_at: Utc::now() + Duration::hours(2),
        reports: vec![Report {
            seat_id: report,
            question: "Private question".into(),
            evidence: "Private proof".into(),
        }],
    };
    store
        .plan_round(&owner, parent, plan, "private-round")
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
        .bind(employee)
        .execute(store.postgres())
        .await
        .unwrap();
    sqlx::query("UPDATE seats SET paused=true WHERE id=$1")
        .bind(report)
        .execute(store.postgres())
        .await
        .unwrap();
    team
}

pub async fn activity(store: &Store) -> Vec<i64> {
    sqlx::query_scalar(
        "SELECT ARRAY[
        (SELECT count(*) FROM tasks), (SELECT count(*) FROM commitments),
        (SELECT count(*) FROM leases), (SELECT count(*) FROM model_reservations),
        (SELECT count(*) FROM sessions), (SELECT count(*) FROM chat_card_callbacks),
        (SELECT count(*) FROM slack_deliveries), (SELECT count(*) FROM teams_deliveries),
        (SELECT count(*) FROM intake), (SELECT count(*) FROM history)
    ]",
    )
    .fetch_one(store.postgres())
    .await
    .unwrap()
}
