//! Review completed work without granting access to private task sources.
use crate::api::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::get,
};
use openemployee_store::Store;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

pub(crate) fn routes() -> Router<Store> {
    Router::new()
        .route(
            "/api/v1/seats/{id}/qualifications",
            get(history).post(start_qualification),
        )
        .route(
            "/api/v1/qualifications/{id}",
            get(qualification).post(finish_qualification),
        )
        .route("/api/v1/qualifications/{id}/outcomes", get(outcomes))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    before: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    scope: Option<String>,
}

async fn history(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    Query(page): Query<Page>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .qualification_history(&actor(&store, &headers).await?, seat, page.before)
            .await?,
    ))
}

async fn outcomes(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    Query(page): Query<Page>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .qualification_outcomes(&actor(&store, &headers).await?, id, page.before)
            .await?,
    ))
}

async fn start_qualification(
    State(store): State<Store>,
    Path(seat): Path<Uuid>,
    headers: HeaderMap,
    Query(preview): Query<Preview>,
    Json(input): Json<openemployee_store::StartQualification>,
) -> Result<(StatusCode, Json<openemployee_store::Qualification>), ApiError> {
    let report = store
        .start_qualification_for_scope(
            &actor(&store, &headers).await?,
            seat,
            input,
            preview.scope.as_deref(),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(report)))
}

async fn qualification(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<openemployee_store::Qualification>, ApiError> {
    Ok(Json(
        store
            .qualification(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn finish_qualification(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(evidence): Json<Vec<openemployee_store::DutyEvidence>>,
) -> Result<Json<openemployee_store::Qualification>, ApiError> {
    Ok(Json(
        store
            .finish_qualification(&actor(&store, &headers).await?, id, evidence)
            .await?,
    ))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeSet;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn qualification_history_keeps_tied_dates_and_rechecks_every_request(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool).await.unwrap();
        let seed = store.seed_fixture().await.unwrap();
        let seat = seed.seats[0];
        let admin = store.authenticate(&seed.admin_token).await.unwrap();
        let employee = store.add_employee(&admin, "Reviewer").await.unwrap().id;
        let token = store.employee_session(&admin, employee).await.unwrap();
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(store.postgres())
            .await
            .unwrap();
        store
            .add_membership(&admin, employee, team, "reviewer")
            .await
            .unwrap();
        let app = routes().with_state(store.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let list = format!("{base}/seats/{seat}/qualifications");
        let read = |url: &str| client.get(url).bearer_auth(&token).send();
        let unauth = client.get(&list).send().await.unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(unauth.headers()[header::CACHE_CONTROL], "private, no-store");
        let body = json!({"minimum_days":14,"maximum_intervention_minutes":0,
            "other_material_work":[{"id":"deadline","kind":"time_commitment","description":"Finish the monthly review."}]});
        let response = client
            .post(&list)
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let report: Value = response.json().await.unwrap();
        assert!(report["configuration"].get("budget").is_none());
        assert!(report["configuration"].get("company_ceiling").is_none());
        let id = report["id"].as_str().unwrap();
        let details = format!("{base}/qualifications/{id}");
        let outcomes = format!("{details}/outcomes");
        assert_eq!(
            read(&outcomes)
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()["items"],
            json!([])
        );
        assert_eq!(report["requirements"][2]["id"], "deadline");
        assert_eq!(
            client
                .post(format!("{list}?scope=obsolete"))
                .bearer_auth(&token)
                .json(&body)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        sqlx::query("INSERT INTO qualification_reports(id,seat_id,created_by,scope,configuration,requirements,
              minimum_days,maximum_intervention_minutes,started_at)
            SELECT gen_random_uuid(),seat_id,created_by,scope,configuration,requirements,
              minimum_days,maximum_intervention_minutes,started_at FROM qualification_reports
              CROSS JOIN generate_series(1,21) WHERE id=$1")
            .bind(id.parse::<Uuid>().unwrap()).execute(store.postgres()).await.unwrap();
        let first: Value = read(&list).await.unwrap().json().await.unwrap();
        let next = format!("{list}?before={}", first["next"].as_str().unwrap());
        let second: Value = read(&next).await.unwrap().json().await.unwrap();
        assert!(second["next"].is_null());
        let ids: BTreeSet<_> = first["items"]
            .as_array()
            .unwrap()
            .iter()
            .chain(second["items"].as_array().unwrap())
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), 22);
        let close = || {
            client
                .post(&details)
                .bearer_auth(&token)
                .json(&json!([]))
                .send()
        };
        let result: Value = close().await.unwrap().json().await.unwrap();
        assert!(result["result"]["observation"].get("assigned").is_none());
        assert_eq!(
            result["result"]["observation"]["assigned_cost_complete"],
            true
        );
        assert!(result["configuration"].get("budget").is_none());
        assert_eq!(result["result"]["gaps"].as_array().unwrap().len(), 3);
        assert_eq!(result["result"]["coverage_complete"], false);
        assert_eq!(close().await.unwrap().status(), StatusCode::CONFLICT);
        store
            .add_membership(&admin, employee, team, "member")
            .await
            .unwrap();
        for path in [&list, &next, &details, &outcomes] {
            assert_eq!(read(path).await.unwrap().status(), StatusCode::NOT_FOUND);
        }
        server.abort();
    }
}
