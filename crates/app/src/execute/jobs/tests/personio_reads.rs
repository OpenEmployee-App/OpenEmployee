use super::personio::{OPERATIONS, RECORD, employment};
use super::*;

const PROFILE: &str = "/v2/persons/5005";
const EMPLOYMENT: &str = "/v2/persons/5005/employments/2306b77a-35fb-4b1d-8044-3b14f7f2ca65";

async fn reader(pool: sqlx::PgPool, route: &str) -> Run {
    let (capability, resource, record) = match route {
        EMPLOYMENT => ("hr.employment.read", RECORD, employment()),
        PROFILE => (
            "hr.profile.read",
            "5005",
            json!({"id":"5005","status":"ACTIVE","updated_at":UPDATED,
                "preferred_name":"Rae","email":"private@example.invalid"}),
        ),
        _ => unreachable!(),
    };
    let app = Router::new().route(
        route,
        get(move |headers: HeaderMap| async move {
            authenticated_call(&headers);
            assert_eq!(headers["cache-control"], "no-cache");
            Json(record)
        }),
    );
    Run::start(
        pool,
        app,
        Preset::Personio,
        "/v2",
        OPERATIONS,
        resource,
        json!([{"capability":capability,"resource":resource,"arguments":{}}]),
    )
    .await
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn profile_read_retries_only_after_review_and_requires_one_person(pool: sqlx::PgPool) {
    let run = reader(pool, PROFILE).await;
    let record = json!({"id":"5005","status":"ACTIVE","updated_at":ORIGINAL,"preferred_name":null});
    let mut other = record.clone();
    other["id"] = json!("5006");
    let mut missing = record.clone();
    missing.as_object_mut().unwrap().remove("preferred_name");
    let conflicting = record.to_string().replace(
        r#""status":"ACTIVE""#,
        r#""status":"INACTIVE","sta\u0074us":"ACTIVE""#,
    );
    let receipt = run
        .read_failures(
            PROFILE,
            vec![other.to_string(), missing.to_string(), conflicting],
        )
        .await;
    assert_eq!(
        receipt,
        json!({"id":"5005","status":"ACTIVE",
        "updated_at":UPDATED,"preferred_name":"Rae"})
    );
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn employment_read_retries_only_after_review_and_requires_both_ids(pool: sqlx::PgPool) {
    let run = reader(pool, EMPLOYMENT).await;
    let mut other_person = employment();
    other_person["person"]["id"] = json!("5006");
    let mut other_record = employment();
    other_record["id"] = json!("2306b77a-35fb-4b1d-8044-3b14f7f2ca66");
    let conflicting = employment().to_string().replace(
        r#""person":{"id":"5005"}"#,
        r#""person":{"id":"5006","id":"5005"}"#,
    );
    let receipt = run
        .read_failures(
            EMPLOYMENT,
            vec![
                other_person.to_string(),
                other_record.to_string(),
                conflicting,
            ],
        )
        .await;
    assert_eq!(
        receipt,
        json!({"id":"2306b77a-35fb-4b1d-8044-3b14f7f2ca65",
        "person":{"id":"5005"},"status":"ONBOARDING","updated_at":ORIGINAL,
        "employment_start_date":"2026-04-01"})
    );
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn profile_read_withholds_a_reply_after_revocation(pool: sqlx::PgPool) {
    reader(pool, PROFILE).await.revoke_preflight(PROFILE).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn employment_read_withholds_a_reply_after_revocation(pool: sqlx::PgPool) {
    reader(pool, EMPLOYMENT)
        .await
        .revoke_preflight(EMPLOYMENT)
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn interrupted_profile_read_never_invents_a_receipt(pool: sqlx::PgPool) {
    let receipt = reader(pool, PROFILE)
        .await
        .interrupted_read(1, PROFILE, "hr.profile.read")
        .await;
    assert_eq!(receipt["preferred_name"], "Rae");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn interrupted_employment_read_never_invents_a_receipt(pool: sqlx::PgPool) {
    reader(pool, EMPLOYMENT)
        .await
        .interrupted_read(1, EMPLOYMENT, "hr.employment.read")
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn profile_stale_worker_read(pool: sqlx::PgPool) {
    reader(pool, PROFILE)
        .await
        .stale_read(1, PROFILE, "/updated_at", json!("2026-03-15T09:59:00Z"))
        .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn employment_stale_worker_read(pool: sqlx::PgPool) {
    reader(pool, EMPLOYMENT)
        .await
        .stale_read(1, EMPLOYMENT, "/updated_at", json!("2026-03-15T09:59:00Z"))
        .await;
}
