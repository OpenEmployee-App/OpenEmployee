use super::*;
use axum::{Json, Router, http::HeaderMap, routing::post};
use openemployee_store::{Error, activity::ActivityChange};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

mod delivery_window;

fn preference(revision: i64, include_counts: bool, include_usage: bool) -> ActivityChange {
    ActivityChange {
        revision,
        include_counts: Some(include_counts),
        include_usage,
    }
}

async fn installation_only(store: &Store, id: Uuid) {
    let wire = store.activity_payload(id).await.unwrap().unwrap();
    let contract: Value =
        serde_json::from_str(include_str!("../../../../fixtures/activity/report-v1.json")).unwrap();
    let mut expected = contract["installation"].clone();
    expected["day"] = json!(wire.day);
    expected["report_id"] = json!(id);
    assert_eq!(serde_json::to_value(&wire).unwrap(), expected);
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn prior_withdrawal_keeps_counts_off_and_does_not_mint_a_second_daily_id(pool: sqlx::PgPool) {
    use sqlx::migrate::Migrator;
    let prior = Migrator {
        migrations: openemployee_store::MIGRATOR
            .iter()
            .filter(|m| m.version <= 125)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    prior.run(&pool).await.unwrap();
    sqlx::query(
        "UPDATE installation_activity SET enabled=false,
         withheld_through=(now() AT TIME ZONE 'UTC')::date",
    )
    .execute(&pool)
    .await
    .unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Company", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    assert_eq!(
        store.activity_settings(&admin).await.unwrap()["include_counts"],
        false
    );
    assert!(store.claim_activity().await.unwrap().is_none());
    sqlx::query("UPDATE installation_activity SET withheld_through=withheld_through-1")
        .execute(&pool)
        .await
        .unwrap();
    let id = store.claim_activity().await.unwrap().unwrap();
    installation_only(&store, id).await;
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn upgrades_keep_the_existing_choice_until_prior_consent_is_required(pool: sqlx::PgPool) {
    use sqlx::migrate::Migrator;
    let prior = Migrator {
        migrations: openemployee_store::MIGRATOR
            .iter()
            .filter(|m| m.version < 125)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    prior.run(&pool).await.unwrap();
    sqlx::query(
        "UPDATE installation_activity SET usage_since=now()-interval '2 days',
        report_id=gen_random_uuid(),report_day=(now() AT TIME ZONE 'UTC')::date,
        humans=2,agents=1,tasks_created=7,tasks_completed=3,attempts=1,next_attempt_at=now()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Company", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let initial = store.activity_settings(&admin).await.unwrap();
    assert_eq!(initial["include_counts"], true);
    assert_eq!(initial["include_usage"], true);
    let id = store.claim_activity().await.unwrap().unwrap();
    assert!(
        store
            .activity_payload(id)
            .await
            .unwrap()
            .unwrap()
            .usage
            .is_some()
    );
    let replica = Store::from_pool(pool).await.unwrap();
    let (first, second) = tokio::join!(
        store.require_activity_consent(),
        replica.require_activity_consent()
    );
    first.unwrap();
    second.unwrap();
    let waiting = replica.activity_settings(&admin).await.unwrap();
    assert_eq!(waiting["include_counts"], false);
    assert_eq!(waiting["include_usage"], false);
    assert_eq!(waiting["revision"], 2);
    installation_only(&replica, id).await;
    assert!(store.claim_activity().await.unwrap().is_none());
    assert!(
        store
            .change_activity_settings(&admin, preference(1, true, true))
            .await
            .is_err()
    );
    store
        .change_activity_settings(&admin, preference(2, true, false))
        .await
        .unwrap();
    replica.require_activity_consent().await.unwrap();
    assert_eq!(
        store.activity_settings(&admin).await.unwrap()["include_counts"],
        true
    );
    assert!(replica.claim_activity().await.unwrap().is_none());
    installation_only(&replica, id).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn withdrawal_strips_optional_counts_without_replacing_the_daily_report(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    store.require_activity_consent().await.unwrap();
    let token = store.bootstrap("Company", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let first = store.claim_activity().await.unwrap().unwrap();
    installation_only(&store, first).await;
    let revision = store.activity_settings(&admin).await.unwrap()["revision"]
        .as_i64()
        .unwrap();
    assert!(matches!(
        store
            .change_activity_settings(&admin, preference(revision, false, true))
            .await,
        Err(Error::Invalid(_))
    ));
    store
        .change_activity_settings(&admin, preference(revision, true, true))
        .await
        .unwrap();
    // A mid-day opt-in does not enrich an already attempted report.
    installation_only(&store, first).await;
    sqlx::query("UPDATE installation_activity SET report_day=report_day-1,usage_since=now()-interval '3 days'")
        .execute(&pool).await.unwrap();
    let id = store.claim_activity().await.unwrap().unwrap();
    assert_ne!(first, id);
    assert!(
        store
            .activity_payload(id)
            .await
            .unwrap()
            .unwrap()
            .usage
            .is_some()
    );
    let off = store
        .change_activity_settings(&admin, preference(revision + 1, false, false))
        .await
        .unwrap();
    assert_eq!(off["attempts"], 1);
    assert!(off["day"].is_string() && off["next_attempt_at"].is_string());
    let legacy: ActivityChange = serde_json::from_value(json!({
        "revision":revision+2, "include_usage":true
    }))
    .unwrap();
    assert!(matches!(
        store.change_activity_settings(&admin, legacy).await,
        Err(Error::Invalid(_))
    ));
    for field in [
        "delivered_at",
        "usage_since",
        "humans",
        "agents",
        "tasks_created",
        "tasks_completed",
    ] {
        assert!(off[field].is_null(), "{field}");
    }
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    installation_only(&restarted, id).await;
    sqlx::query("UPDATE installation_activity SET next_attempt_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(restarted.claim_activity().await.unwrap(), Some(id));
    installation_only(&restarted, id).await;
    restarted.acknowledge_activity(id).await.unwrap();
    assert!(restarted.activity_payload(id).await.unwrap().is_none());
    assert!(restarted.claim_activity().await.unwrap().is_none());
    store
        .change_activity_settings(&admin, preference(revision + 2, true, false))
        .await
        .unwrap();
    assert!(restarted.claim_activity().await.unwrap().is_none());
    sqlx::query("UPDATE installation_activity SET report_day=report_day-1")
        .execute(&pool)
        .await
        .unwrap();
    let next = restarted.claim_activity().await.unwrap().unwrap();
    assert_ne!(next, id);
    assert!(
        restarted
            .activity_payload(next)
            .await
            .unwrap()
            .unwrap()
            .usage
            .is_none()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn unconfigured_and_fixture_installations_never_report(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    assert!(store.claim_activity().await.unwrap().is_none());
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    assert_eq!(
        store.activity_settings(&admin).await.unwrap()["fixture"],
        true
    );
    assert!(store.claim_activity().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn replicas_share_one_daily_report_without_identities_or_automatic_extras(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store
        .bootstrap("Private company", "Operations")
        .await
        .unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let user = store.add_employee(&owner, "Alice").await.unwrap();
    let viewer = store
        .authenticate(&store.employee_session(&owner, user.id).await.unwrap())
        .await
        .unwrap();
    let set = |revision, include_usage| preference(revision, true, include_usage);
    let defaults = store.activity_settings(&owner).await.unwrap();
    assert_eq!(defaults["include_counts"], true);
    assert_eq!(defaults["include_usage"], false);
    assert!(matches!(
        store.activity_settings(&viewer).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.change_activity_settings(&viewer, set(1, true)).await,
        Err(Error::Denied)
    ));
    let team = store.add_team(&owner, "Escalations").await.unwrap().id;
    let seat = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO principals(id,name,kind,enabled) VALUES
         ($1,'Private seat','agent',true),(gen_random_uuid(),'Old employee','employee',false),
         (gen_random_uuid(),'Unassigned','agent',true)",
    )
    .bind(seat)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO role_versions(role,digest,pack) VALUES('internal','r1','{}')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO seats(id,team_id,principal_id,name,role,role_digest,mode,paused)
         VALUES($1,$2,$1,'Private seat','internal','r1','supervised',true)",
    )
    .bind(seat)
    .bind(team)
    .execute(&pool)
    .await
    .unwrap();
    let another = Store::from_pool(pool.clone()).await.unwrap();
    let (a, b) = tokio::join!(store.claim_activity(), another.claim_activity());
    let ids = Vec::from_iter([a.unwrap(), b.unwrap()].into_iter().flatten());
    assert_eq!(ids.len(), 1);
    let id = ids[0];
    let report = store.activity_payload(id).await.unwrap().unwrap();
    assert_eq!(id.get_version_num(), 4);
    // The collector independently consumes the same synthetic wire example.
    let contract: Value =
        serde_json::from_str(include_str!("../../../../fixtures/activity/report-v1.json")).unwrap();
    let mut expected = contract["required"].clone();
    expected["day"] = json!(report.day);
    expected["report_id"] = json!(id);
    assert_eq!(serde_json::to_value(&report).unwrap(), expected);
    assert_eq!(
        store
            .change_activity_settings(&owner, set(1, true))
            .await
            .unwrap()["revision"],
        2
    );
    assert!(matches!(
        store.change_activity_settings(&owner, set(1, false)).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(store.activity_payload(id).await.unwrap().unwrap(), report);
    // Simulate a day rollover without ever backfilling before consent.
    sqlx::query("UPDATE installation_activity SET report_day=report_day-1")
        .execute(&pool)
        .await
        .unwrap();
    let next = store.claim_activity().await.unwrap().unwrap();
    assert_ne!(id, next);
    assert!(
        store
            .activity_payload(next)
            .await
            .unwrap()
            .unwrap()
            .usage
            .is_none()
    );
    sqlx::query("UPDATE installation_activity SET report_day=report_day-1,usage_since=now()-interval '3 days'")
        .execute(&pool).await.unwrap();
    let task = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO tasks(id,seat_id,requester_id,title,input,state,created_at)
        VALUES($1,$2,$3,'Private task','{}','done',now()-interval '24 hours')",
    )
    .bind(task)
    .bind(seat)
    .bind(owner.id())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO history(actor_id,task_id,event,detail,at) VALUES
        ($1,$2,'task.outcome_verified','{}',now()-interval '24 hours')",
    )
    .bind(owner.id())
    .bind(task)
    .execute(&pool)
    .await
    .unwrap();
    let current = store.claim_activity().await.unwrap().unwrap();
    store.acknowledge_activity(id).await.unwrap();
    let wire =
        serde_json::to_value(store.activity_payload(current).await.unwrap().unwrap()).unwrap();
    expected["report_id"] = json!(current);
    expected["usage"] = contract["optional"]["usage"].clone();
    assert_eq!(wire, expected);
    store
        .change_activity_settings(&owner, set(2, false))
        .await
        .unwrap();
    assert!(
        store
            .activity_payload(current)
            .await
            .unwrap()
            .unwrap()
            .usage
            .is_none()
    );
    assert!(store.activity_payload(next).await.unwrap().is_none());
    assert!(
        !store.activity_settings(&owner).await.unwrap()["include_usage"]
            .as_bool()
            .unwrap()
    );
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE installation_activity SET report_day=report_day-1")
        .execute(&pool)
        .await
        .unwrap();
    let fresh = store.claim_activity().await.unwrap().unwrap();
    assert_eq!(
        store
            .activity_payload(fresh)
            .await
            .unwrap()
            .unwrap()
            .counts
            .unwrap()
            .agents,
        0
    );
}

// Exercise the real HTTP boundary, including a failure followed by a retry.
// The fixture records only synthetic reports and rejects extra headers.
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn delivery_recovers_without_redirects_credentials_or_duplicate_snapshots(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let owner = store
        .bootstrap("Never disclose", "Private Name")
        .await
        .unwrap();
    let owner = store.authenticate(&owner).await.unwrap();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let seen = observed.clone();
    let app = Router::new().route(
        "/v1/activity",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let seen = seen.clone();
            async move {
                for key in ["authorization", "cookie", "referer", "x-api-key"] {
                    assert!(!headers.contains_key(key));
                }
                assert_eq!(headers["content-type"], "application/json");
                let mut reports = seen.lock().unwrap();
                reports.push(body);
                if reports.len() == 1 {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [("location", "/v1/activity")],
                    )
                } else {
                    (StatusCode::NO_CONTENT, [("location", "/unused")])
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/activity", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = client().build().unwrap();
    store.require_activity_consent().await.unwrap();
    attempt(&store, &client, &url).await.unwrap();
    assert!(store.activity_settings(&owner).await.unwrap()["delivered_at"].is_null());
    store
        .add_employee(&owner, "Added after snapshot")
        .await
        .unwrap();
    attempt(&store, &client, &url).await.unwrap();
    assert_eq!(observed.lock().unwrap().len(), 1);
    sqlx::query("UPDATE installation_activity SET next_attempt_at=now()")
        .execute(&pool)
        .await
        .unwrap();
    let restarted = Store::from_pool(pool).await.unwrap();
    attempt(&restarted, &client, &url).await.unwrap();
    attempt(&restarted, &client, &url).await.unwrap();
    let status = restarted.activity_settings(&owner).await.unwrap();
    assert!(status["delivered_at"].is_string());
    sqlx::query("UPDATE installation_activity SET report_day=report_day-1")
        .execute(restarted.postgres())
        .await
        .unwrap();
    attempt(&restarted, &client, &url).await.unwrap();
    let reports = observed.lock().unwrap();
    assert_eq!(reports.len(), 3);
    assert_eq!(reports[0], reports[1]);
    assert_ne!(reports[0]["report_id"], reports[2]["report_id"]);
    for body in reports.iter() {
        assert_eq!(body.as_object().unwrap().len(), 3);
        assert_eq!(body["version"], 1);
        assert!(body["report_id"].is_string());
    }
    assert_eq!(reports[0]["day"], status["day"]);
    server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn offline_retries_end_at_three_and_never_replay_a_missed_day(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    store.bootstrap("Offline", "Owner").await.unwrap();
    let id = store.claim_activity().await.unwrap().unwrap();
    for attempt in 2..=4 {
        sqlx::query("UPDATE installation_activity SET next_attempt_at=now()")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            store.claim_activity().await.unwrap(),
            (attempt <= 3).then_some(id)
        );
    }
    sqlx::query("UPDATE installation_activity SET report_day=report_day-7")
        .execute(&pool)
        .await
        .unwrap();
    assert!(store.activity_payload(id).await.unwrap().is_none());
    let next = store.claim_activity().await.unwrap().unwrap();
    assert_ne!(next, id);
    assert!(store.activity_payload(next).await.unwrap().is_some());
}
