use super::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::Response,
    routing::{get, post},
};
use openemployee_store::{
    Store,
    sessions::{EndSignIns, SignIns},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    after: Option<Uuid>,
}

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/local/sessions", get(list))
        .route("/api/v1/local/sessions/revoke", post(end))
        .layer(DefaultBodyLimit::max(1024))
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

async fn list(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<SignIns>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(store.own_sessions(&who, page.after).await?))
}

async fn end(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<EndSignIns>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    let ended = store.end_other_sessions(&who, input).await?;
    Ok(Json(json!({"ended":ended})))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn personal_sessions_require_live_ownership_and_return_only_safe_fields(
        pool: sqlx::PgPool,
    ) {
        let store = Store::from_pool(pool).await.unwrap();
        let owner = store.bootstrap("Company", "Admin").await.unwrap();
        let admin = store.authenticate(&owner).await.unwrap();
        let id = store
            .add_employee(&admin, "Private Employee")
            .await
            .unwrap()
            .id;
        let first = store.employee_session(&admin, id).await.unwrap();
        let second = store.employee_session(&admin, id).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!(
            "http://{}/api/v1/local/sessions",
            listener.local_addr().unwrap()
        );
        let app = routes().with_state(store);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let read = |token: &str| client.get(&root).bearer_auth(token).send();
        let revoke = |token: &str, body: Value| {
            client
                .post(format!("{root}/revoke"))
                .bearer_auth(token)
                .json(&body)
                .send()
        };
        let response = read(&first).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        let body: Value = response.json().await.unwrap();
        assert_eq!(body.as_object().unwrap().len(), 6);
        assert_eq!(body["others"].as_array().unwrap().len(), 1);
        for row in [&body["current"], &body["others"][0]] {
            assert_eq!(row.as_object().unwrap().len(), 4);
            assert_eq!(row["method"], "local");
            assert!(row["issued_at"].is_string() && row["expires_at"].is_string());
            assert!(row["id"].as_str().unwrap().parse::<Uuid>().is_ok());
        }
        assert!(!body.to_string().contains("oe_"));
        let target = &body["others"][0]["id"];
        let action = json!({"scope":"one","id":target});
        assert_eq!(
            revoke(&owner, action.clone()).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            revoke(&first, json!({"scope":"one","id":target,"principal_id":id}))
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            revoke(&first, json!({"scope":"one","id":"invalid"}))
                .await
                .unwrap()
                .status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let ended: Value = revoke(&first, action.clone())
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(ended, json!({"ended":1}));
        assert_eq!(
            revoke(&first, action).await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let withdrawn = read(&second).await.unwrap();
        assert_eq!(withdrawn.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            withdrawn.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        assert_eq!(read(&first).await.unwrap().status(), StatusCode::OK);
        server.abort();
    }
}
