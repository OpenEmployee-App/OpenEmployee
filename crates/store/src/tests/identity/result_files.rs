use super::*;
use crate::{CardSettings, Draft, PublishAudience, result_files::Selection};

async fn published(store: &Store, admin: &Human, task: Uuid) -> Uuid {
    let draft = store
        .save_artifact(
            admin,
            Draft {
                task,
                label: "Confidential statement.csv".into(),
                prior: None,
                days: 30,
            },
            &"b".repeat(64),
            81,
        )
        .await
        .unwrap();
    assert!(
        store
            .preview_result_file(admin, task, draft.id)
            .await
            .is_err()
    );
    store
        .publish_artifact(admin, draft.id, PublishAudience::Requester)
        .await
        .unwrap();
    draft.id
}

async fn review(store: &Store, admin: &Human, task: Uuid, id: Uuid, provider: &str) -> Selection {
    let item = store.preview_result_file(admin, task, id).await.unwrap();
    assert_eq!(item["destination"], provider);
    Selection {
        revision_id: id,
        sha256: item["sha256"].as_str().unwrap().into(),
        approval_digest: item["approval_digest"].as_str().unwrap().into(),
    }
}

fn settings() -> Option<CardSettings> {
    Some(CardSettings {
        desk_url: "https://desk.example.org".into(),
        approvals: false,
    })
}

// Hold the history insert after initial authorization. Registry updates on a
// separate connection can still revoke access while the journal is waiting.
async fn expire_during_log<T>(pool: &PgPool, file: Uuid, operation: impl Future<Output = T>) -> T {
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE history IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let expire = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                sqlx::query("SELECT pg_stat_clear_snapshot()")
                    .execute(&mut *gate)
                    .await
                    .unwrap();
                if sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                     AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
                )
                .fetch_one(&mut *gate)
                .await
                .unwrap()
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        sqlx::query("UPDATE artifact_revisions SET expires_at=clock_timestamp() WHERE id=$1")
            .bind(file)
            .execute(&mut *gate)
            .await
            .unwrap();
        gate.commit().await.unwrap();
    };
    tokio::join!(operation, expire).0
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiry_during_review_or_final_journaling_withholds_the_file(pool: PgPool) {
    let (store, admin, person, seat) = setup(pool.clone()).await;
    for provider in ["slack", "teams", "desk"] {
        let (task, connection) =
            pending_result(&store, seat, person.id(), provider == "teams").await;
        let file = published(&store, &admin, task).await;
        if provider == "desk" {
            let preview = store.preview_result_file(&admin, task, file);
            assert!(expire_during_log(&pool, file, preview).await.is_err());
            continue;
        }
        store
            .configure_cards(&admin, connection, settings())
            .await
            .unwrap();
        let choice = review(&store, &admin, task, file, provider).await;
        store
            .verify_selected_outcome(&admin, task, 1, None, Some(&choice))
            .await
            .unwrap();
        if provider == "teams" {
            let claim = store.claim_teams_delivery().await.unwrap().unwrap();
            let journal = store.journal_teams_post(&claim);
            assert!(!expire_during_log(&pool, file, journal).await.unwrap());
            store
                .defer_teams_delivery(&claim, crate::ChatDeferral::Blocked)
                .await
                .unwrap();
        } else {
            let claim = store.claim_slack_delivery().await.unwrap().unwrap();
            let journal = store.journal_slack_post(&claim, "D1");
            assert!(!expire_during_log(&pool, file, journal).await.unwrap());
            store
                .defer_slack_delivery(&claim, crate::ChatDeferral::Blocked)
                .await
                .unwrap();
        }
        let posted: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM history WHERE task_id=$1 AND event IN
             ('slack.result_journaled','teams.result_journaled'))",
        )
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!posted);
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn approved_files_follow_the_configured_requester_without_repeating_an_uncertain_send(
    pool: PgPool,
) {
    let (store, admin, person, seat) = setup(pool.clone()).await;
    for teams in [false, true] {
        let (task, connection) = pending_result(&store, seat, person.id(), teams).await;
        let file = published(&store, &admin, task).await;
        let stale = review(&store, &admin, task, file, "desk").await;
        store
            .configure_cards(&admin, connection, settings())
            .await
            .unwrap();
        assert!(
            store
                .verify_selected_outcome(&admin, task, 1, None, Some(&stale))
                .await
                .is_err()
        );
        let provider = if teams { "teams" } else { "slack" };
        let choice = review(&store, &admin, task, file, provider).await;
        assert!(
            store
                .verify_selected_outcome(&person, task, 1, None, Some(&choice))
                .await
                .is_err()
        );
        assert!(
            store
                .verify_selected_outcome(&admin, task, 1, Some("other result"), Some(&choice))
                .await
                .is_err()
        );
        store
            .verify_selected_outcome(&admin, task, 1, None, Some(&choice))
            .await
            .unwrap();
        assert!(
            store
                .verify_selected_outcome(&admin, task, 1, None, Some(&choice))
                .await
                .is_err()
        );
        let expected = format!(
            "A reviewed file is available. Sign in to view it: https://desk.example.org/?task={task}"
        );
        if teams {
            let d = store.claim_teams_delivery().await.unwrap().unwrap();
            assert_eq!(d.destination.result, expected);
            assert!(store.journal_teams_post(&d).await.unwrap());
            store.settle_teams_delivery(d, None).await.unwrap();
            assert!(store.claim_teams_delivery().await.unwrap().is_none());
        } else {
            let d = store.claim_slack_delivery().await.unwrap().unwrap();
            assert_eq!(d.route.result, expected);
            assert!(store.authorize_slack_chat(&d).await.unwrap());
            assert!(store.journal_slack_post(&d, "D1").await.unwrap());
            store.settle_slack_delivery(d, None).await.unwrap();
            assert!(store.claim_slack_delivery().await.unwrap().is_none());
        }
        let done = store.detail(&admin, task).await.unwrap();
        assert_eq!(done.task.state, "done");
        assert!(done.shared_result.is_none());
        let selected = done.shared_file.unwrap();
        assert_eq!(selected.id, file);
        assert_eq!(selected.notification.as_deref(), Some("uncertain"));
        assert_eq!(selected.destination.as_deref(), Some(provider));
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn idle_delivery_recovery_retries_reservations_but_fences_journaled_posts(pool: PgPool) {
    let (store, admin, person, seat) = setup(pool.clone()).await;
    for provider in ["teams", "slack"] {
        let (task, connection) =
            pending_result(&store, seat, person.id(), provider == "teams").await;
        store
            .configure_cards(&admin, connection, settings())
            .await
            .unwrap();
        let file = published(&store, &admin, task).await;
        let choice = review(&store, &admin, task, file, provider).await;
        store
            .verify_selected_outcome(&admin, task, 1, None, Some(&choice))
            .await
            .unwrap();

        let expire = || async {
            let sql = if provider == "teams" {
                "UPDATE teams_deliveries SET lease_until=clock_timestamp() WHERE task_id=$1"
            } else {
                "UPDATE slack_deliveries SET lease_until=clock_timestamp() WHERE task_id=$1"
            };
            assert_eq!(
                sqlx::query(sql)
                    .bind(task)
                    .execute(&pool)
                    .await
                    .unwrap()
                    .rows_affected(),
                1
            );
        };
        let recovered = Store::from_pool(pool.clone()).await.unwrap();
        if provider == "teams" {
            let old = store.claim_teams_delivery().await.unwrap().unwrap();
            expire().await;
            let next = recovered.claim_teams_delivery().await.unwrap().unwrap();
            assert!(!store.journal_teams_post(&old).await.unwrap());
            assert!(recovered.journal_teams_post(&next).await.unwrap());
            expire().await;
            assert!(store.claim_teams_delivery().await.unwrap().is_none());
            assert!(matches!(
                recovered
                    .settle_teams_delivery(next, Some("12345".into()))
                    .await,
                Err(Error::Conflict(_))
            ));
            assert!(store.claim_teams_delivery().await.unwrap().is_none());
        } else {
            let old = store.claim_slack_delivery().await.unwrap().unwrap();
            expire().await;
            let next = recovered.claim_slack_delivery().await.unwrap().unwrap();
            assert!(!store.journal_slack_post(&old, "D1").await.unwrap());
            assert!(recovered.journal_slack_post(&next, "D1").await.unwrap());
            expire().await;
            assert!(store.claim_slack_delivery().await.unwrap().is_none());
            assert!(matches!(
                recovered
                    .settle_slack_delivery(next, Some("17312.002".into()))
                    .await,
                Err(Error::Conflict(_))
            ));
            assert!(store.claim_slack_delivery().await.unwrap().is_none());
        }
        let detail = store.detail(&admin, task).await.unwrap();
        assert_eq!(
            detail.shared_file.unwrap().notification.as_deref(),
            Some("uncertain")
        );
        let attempts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM history WHERE task_id=$1 AND event IN
             ('slack.result_journaled','teams.result_journaled')",
        )
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(attempts, 1);
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_changed_destination_withdrawal_or_expiry_blocks_the_original_file_notice(pool: PgPool) {
    let (store, admin, person, seat) = setup(pool.clone()).await;
    for change in ["settings", "expired", "withdrawn", "different_chat"] {
        let teams = matches!(change, "expired" | "different_chat");
        let (task, connection) = pending_result(&store, seat, person.id(), teams).await;
        store
            .configure_cards(&admin, connection, settings())
            .await
            .unwrap();
        let file = published(&store, &admin, task).await;
        let choice = review(
            &store,
            &admin,
            task,
            file,
            if teams { "teams" } else { "slack" },
        )
        .await;
        store
            .verify_selected_outcome(&admin, task, 1, None, Some(&choice))
            .await
            .unwrap();
        if teams {
            let d = store.claim_teams_delivery().await.unwrap().unwrap();
            if change == "expired" {
                sqlx::query(
                    "UPDATE artifact_revisions SET expires_at=clock_timestamp() WHERE id=$1",
                )
                .bind(file)
                .execute(&pool)
                .await
                .unwrap();
                assert!(
                    store
                        .detail(&admin, task)
                        .await
                        .unwrap()
                        .shared_file
                        .is_none()
                );
            } else {
                sqlx::query(
                    "UPDATE teams_result_routes SET chat_id='changed' WHERE connection_id=$1",
                )
                .bind(connection)
                .execute(&pool)
                .await
                .unwrap();
            }
            assert!(!store.journal_teams_post(&d).await.unwrap());
            store
                .defer_teams_delivery(&d, crate::ChatDeferral::Blocked)
                .await
                .unwrap();
        } else {
            let d = store.claim_slack_delivery().await.unwrap().unwrap();
            if change == "withdrawn" {
                sqlx::query(
                    "UPDATE task_reply_routes SET withdrawn_at=clock_timestamp() WHERE task_id=$1",
                )
                .bind(task)
                .execute(&pool)
                .await
                .unwrap();
            } else {
                store
                    .configure_cards(&admin, connection, settings())
                    .await
                    .unwrap();
            }
            assert!(!store.journal_slack_post(&d, "D1").await.unwrap());
            store
                .defer_slack_delivery(&d, crate::ChatDeferral::Blocked)
                .await
                .unwrap();
        }
        assert_eq!(store.detail(&admin, task).await.unwrap().task.state, "done");
        assert!(store.claim_teams_delivery().await.unwrap().is_none());
        assert!(store.claim_slack_delivery().await.unwrap().is_none());
    }
}
