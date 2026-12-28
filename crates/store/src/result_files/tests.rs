use crate::{MIGRATOR, Store};
use serde_json::json;
use sqlx::migrate::Migrator;

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn old_text_results_are_not_reinterpreted_or_enqueued(pool: sqlx::PgPool) {
    let previous = Migrator {
        migrations: MIGRATOR
            .iter()
            .filter(|m| m.version < 163)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let task = store
        .submit(
            &admin,
            fixture.seats[0],
            "Earlier report",
            json!({}),
            "text-only",
        )
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET state='done' WHERE id=$1")
        .bind(task.id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(include_str!("../tests/verified-report.sql"))
        .bind(task.id)
        .bind("Private working notes")
        .execute(&pool)
        .await
        .unwrap();
    let text = "Reviewed. See the earlier note about /workspace/summary.csv";
    sqlx::query("UPDATE task_outcomes SET reviewed_by=$2,shared_result=$3 WHERE task_id=$1")
        .bind(task.id)
        .bind(admin.id())
        .bind(text)
        .execute(&pool)
        .await
        .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    let intact: bool = sqlx::query_scalar(
        "SELECT shared_result=$2 AND reviewed_by=$3 AND report='Private working notes'
         AND NOT EXISTS(SELECT FROM reviewed_result_files)
         AND NOT EXISTS(SELECT FROM slack_deliveries)
         AND NOT EXISTS(SELECT FROM teams_deliveries)
         FROM task_outcomes WHERE task_id=$1",
    )
    .bind(task.id)
    .bind(text)
    .bind(admin.id())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(intact);
}
