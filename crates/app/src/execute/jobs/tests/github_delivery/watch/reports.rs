//! Synthetic metadata, pre-existing reports and metering receipts only.
use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn policy_or_budget_denial_cannot_spend_or_mark_a_missing_report_complete(
    pool: sqlx::PgPool,
) {
    use openemployee_store::pull_watch::{SecurityResult, SecurityReviewPreparation};

    let f = Sample::fixture(pool.clone()).await;
    let watch = f.create().await;
    let store = &f.run.store;
    sqlx::query(
        "UPDATE model_profiles SET profile=jsonb_set(profile,'{max_call_micros}','150000')
                 WHERE id=(SELECT primary_model FROM seats WHERE id=$1)",
    )
    .bind(f.seat)
    .execute(&pool)
    .await
    .unwrap();
    f.trigger(watch, "pull_request", &push(17, HEAD)).await;
    let job = store.claim_pull_review().await.unwrap().unwrap();
    assert!(matches!(
        store.prepare_security_review(&job, HEAD).await.unwrap(),
        SecurityReviewPreparation::Budget
    ));
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_model_sources":["github.pull.diff"]}))
        .bind(f.run.admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.prepare_security_review(&job, HEAD).await.unwrap(),
        SecurityReviewPreparation::SourcePolicy
    ));
    store
        .finish_pull_review(
            &job,
            Reading {
                head: Some(HEAD.into()),
                pull_id: Some("PR_17".into()),
                outcome: Outcome::Draft,
                security: Some(SecurityResult {
                    head: HEAD.into(),
                    state: "unavailable",
                    report: Some(json!({"reason":"budget"})),
                }),
            },
        )
        .await
        .unwrap();
    let denied = f.latest(watch).await;
    assert_eq!(denied["security"]["reason"], "source_policy");
    assert!(denied["security"]["report"].is_null());
    sqlx::query(
        "INSERT INTO company_control_versions(revision,rules,created_by) VALUES(2,'{}',$1)",
    )
    .bind(f.run.admin.id())
    .execute(&pool)
    .await
    .unwrap();
    let prior = f.latest(watch).await;
    assert_eq!(prior["security"]["reason"], "budget");
    assert!(prior["security"]["report"].is_null() && prior["usage"].is_null());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM processing_reservations WHERE purpose='security_review'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn draft_rate_limit_and_refusal_have_distinct_desk_outcomes(pool: sqlx::PgPool) {
    let f = Sample::fixture(pool.clone()).await;
    let watch = f.create().await;
    f.trigger(watch, "pull_request", &push(17, HEAD)).await;
    // A report is already stored. These reads must need no new model work.
    sqlx::query(
        "UPDATE github_pull_reviews SET security_state='complete', security_report=$1,
                 security_head=$2,security_checked_at=clock_timestamp() WHERE watch_id=$3",
    )
    .bind(json!({"summary":"Recorded for the draft.","findings":[]}))
    .bind(HEAD)
    .bind(watch)
    .execute(&pool)
    .await
    .unwrap();
    f.state.lock().unwrap().rest["draft"] = json!(true);
    let draft = f.inspect(watch, "pending").await;
    assert_eq!(draft["reason"], "draft");
    assert_eq!(
        draft["security"]["report"]["summary"],
        "Recorded for the draft."
    );
    for (status, delay, expected) in [
        (
            StatusCode::TOO_MANY_REQUESTS,
            Some("420"),
            "provider_throttled",
        ),
        (StatusCode::FORBIDDEN, Some("420"), "provider_throttled"),
        (StatusCode::FORBIDDEN, None, "provider_refused"),
    ] {
        sqlx::query(
            "UPDATE github_pull_reviews SET next_check_at=clock_timestamp() WHERE watch_id=$1",
        )
        .bind(watch)
        .execute(&pool)
        .await
        .unwrap();
        f.state.lock().unwrap().metadata_status = Some((status, delay));
        let result = f.inspect(watch, "unavailable").await;
        assert_eq!(result["reason"], expected);
        if delay.is_some() {
            assert!(sqlx::query_scalar::<_,bool>(
                "SELECT next_check_at>=checked_at+interval '419 seconds' FROM github_pull_reviews WHERE watch_id=$1")
                .bind(watch).fetch_one(&pool).await.unwrap());
        } else {
            assert!(result["security"].is_null() && result["usage"].is_null());
            assert!(result["next_check_at"].is_null());
        }
    }
    assert_eq!(f.state.lock().unwrap().queries, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM model_calls WHERE purpose='security_review'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
}
