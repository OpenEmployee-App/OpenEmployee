//! Local operating settings, independent of Enterprise directory and audit.
use crate::api::{ApiError, actor};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::Response,
    routing::{get, put},
};
use openemployee_store::{
    Store,
    local_access::{EmployeeDeparture, GroupUpdate, RoleUpdate},
    query_history::{HistoryPolicy, Window},
};
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) fn routes() -> Router<Store> {
    let admin = Router::new()
        .route("/access", get(access))
        .route("/my-access", get(my_access))
        .route("/employees/{id}/departure", put(departure))
        .route("/activity", get(activity).put(save_activity))
        .route("/groups/{id}", put(group))
        .route("/roles/{id}", put(role))
        .route("/query-policy", get(policy).put(save_policy))
        .route("/query-options", get(options))
        .route("/queries", get(history))
        .route("/queries/export", get(export))
        .route("/analytics", get(analytics))
        .layer(axum::middleware::map_response(
            |mut response: Response| async move {
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                response
            },
        ));
    Router::new().nest("/api/v1/local", admin)
}

fn reporting(mut view: Value) -> Json<Value> {
    view["endpoint"] = json!(crate::activity::ENDPOINT);
    view["mode"] = json!(if view["fixture"] == true {
        "fixture"
    } else if crate::activity::DISTRIBUTION {
        "daily"
    } else {
        "development"
    });
    Json(view)
}

async fn activity(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    Ok(reporting(
        store
            .activity_settings(&actor(&store, &headers).await?)
            .await?,
    ))
}

async fn save_activity(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::activity::ActivityChange>,
) -> Result<Json<Value>, ApiError> {
    Ok(reporting(
        store
            .change_activity_settings(&actor(&store, &headers).await?, input)
            .await?,
    ))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SelfOnly {}

async fn my_access(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(_): Query<SelfOnly>,
) -> Result<Json<Value>, ApiError> {
    let employee = actor(&store, &headers).await?;
    Ok(Json(store.personal_access(&employee).await?))
}

async fn access(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store.local_access(&actor(&store, &headers).await?).await?,
    ))
}

async fn departure(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<EmployeeDeparture>,
) -> Result<Json<Value>, ApiError> {
    store
        .close_local_employee(&actor(&store, &headers).await?, id, input)
        .await?;
    Ok(Json(json!({"id":id,"closed":true})))
}

async fn group(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<GroupUpdate>,
) -> Result<Json<Value>, ApiError> {
    let revision = store
        .set_local_group(&actor(&store, &headers).await?, id, input)
        .await?;
    Ok(Json(json!({"revision":revision})))
}
async fn role(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<RoleUpdate>,
) -> Result<Json<Value>, ApiError> {
    let revision = store
        .set_local_role(&actor(&store, &headers).await?, id, input)
        .await?;
    Ok(Json(json!({"revision":revision})))
}
async fn options(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .history_options(&actor(&store, &headers).await?)
            .await?,
    ))
}
async fn policy(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<HistoryPolicy>, ApiError> {
    Ok(Json(
        store
            .history_policy(&actor(&store, &headers).await?)
            .await?,
    ))
}
async fn save_policy(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<HistoryPolicy>,
) -> Result<Json<HistoryPolicy>, ApiError> {
    Ok(Json(
        store
            .set_history_policy(&actor(&store, &headers).await?, input)
            .await?,
    ))
}
async fn analytics(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(window): Query<Window>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .query_analytics(&actor(&store, &headers).await?, window)
            .await?,
    ))
}
async fn history(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(window): Query<Window>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .query_history_report(&actor(&store, &headers).await?, window, false)
            .await?,
    ))
}
async fn export(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(window): Query<Window>,
) -> Result<([(axum::http::HeaderName, &'static str); 1], Json<Value>), ApiError> {
    let page = store
        .query_history_report(&actor(&store, &headers).await?, window, true)
        .await?;
    Ok((
        [(
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"search-history.json\"",
        )],
        Json(page),
    ))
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
    #[ignore = "requires a disposable Postgres cluster"]
    async fn departure_is_reviewed_local_only_and_cannot_reopen_a_previous_identity(
        pool: sqlx::PgPool,
    ) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let employee = store.add_employee(&admin, "J. Rivera").await.unwrap().id;
        let namesake = store.add_employee(&admin, "J. Rivera").await.unwrap().id;
        let token = store.employee_session(&admin, employee).await.unwrap();
        let peer = store.employee_session(&admin, namesake).await.unwrap();
        let seat = fixture.seats[0];
        store
            .set_requester(&admin, seat, employee, true)
            .await
            .unwrap();
        let task = store
            .submit(
                &store.authenticate(&token).await.unwrap(),
                seat,
                "Check this account",
                json!({}),
                "departure",
            )
            .await
            .unwrap();
        let managed = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO principals(id,name,kind) VALUES($1,'Directory account','employee')",
        )
        .bind(managed)
        .execute(&pool)
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/api/v1/local", listener.local_addr().unwrap());
        let app = routes().with_state(store.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let inspect = || async {
            let value: Value = client
                .get(format!("{url}/access"))
                .bearer_auth(&fixture.admin_token)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            let row = |id: Uuid| {
                value["people"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["id"] == id.to_string())
                    .unwrap()
                    .clone()
            };
            assert!(row(managed)["local_revision"].is_null());
            row(employee)
        };
        let close = |actor: &str, id: Uuid, row: &Value| {
            client
                .put(format!("{url}/employees/{id}/departure"))
                .bearer_auth(actor)
                .json(
                    &json!({"expected_revision":row["local_revision"],"confirm_name":row["name"]}),
                )
                .send()
        };
        let first = inspect().await;
        let key = &fixture.admin_token;
        assert_eq!(
            close(&peer, employee, &first).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            close(key, managed, &first).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            close(key, namesake, &first).await.unwrap().status(),
            StatusCode::CONFLICT
        );
        for enabled in [false, true] {
            sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
                .bind(employee)
                .bind(enabled)
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(
            close(key, employee, &first).await.unwrap().status(),
            StatusCode::CONFLICT
        );
        let current = inspect().await;
        let active = store.employee_session(&admin, employee).await.unwrap();
        let (a, b) = tokio::join!(
            close(key, employee, &current),
            close(key, employee, &current)
        );
        let mut statuses = [a.unwrap().status(), b.unwrap().status()];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::NOT_FOUND]);
        let ended = inspect().await;
        assert_eq!(ended["enabled"], false);
        assert!(ended["closed_at"].is_string() && ended["local_revision"].is_null());
        assert!(store.authenticate(&active).await.is_err());
        assert!(store.employee_session(&admin, employee).await.is_err());
        assert!(store.authenticate(&peer).await.is_ok());
        assert!(store.detail(&admin, task.id).await.is_ok());
        assert!(
            sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
                .bind(employee)
                .execute(&pool)
                .await
                .is_err()
        );
        let new = store.add_employee(&admin, "J. Rivera").await.unwrap().id;
        let caller = store
            .authenticate(&store.employee_session(&admin, new).await.unwrap())
            .await
            .unwrap();
        assert!(store.detail(&caller, task.id).await.is_err());
        assert!(
            store
                .submit(&caller, seat, "Rejoined", json!({}), "new")
                .await
                .is_err()
        );
        let closures:i64=sqlx::query_scalar("SELECT count(*) FROM history WHERE event='employee.closed' AND actor_id=$1 AND detail->>'id'=$2")
            .bind(admin.id()).bind(employee.to_string()).fetch_one(&pool).await.unwrap();
        assert_eq!(closures, 1);
        server.abort();
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn personal_access_is_self_only_read_only_and_uncached(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let token = store.bootstrap("Reporting", "Owner").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let id = store
            .add_employee(&admin, "Not for a directory listing")
            .await
            .unwrap()
            .id;
        let employee = store.employee_session(&admin, id).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/v1/local/my-access",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, routes().with_state(store))
                .await
                .unwrap()
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let get = |token: &str| client.get(&url).bearer_auth(token).send();
        assert_eq!(
            client.get(&url).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(format!("{url}?principal_id={id}"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            client
                .put(&url)
                .bearer_auth(&token)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        for (key, is_admin) in [(&token, true), (&employee, false)] {
            let response = get(key).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
            let body: Value = response.json().await.unwrap();
            assert_eq!(body["admin"], is_admin);
            assert_eq!(body["independently_verified"], false);
            assert_eq!(body.as_object().unwrap().len(), 4);
            let items = body["permissions"].as_array().unwrap();
            assert_eq!(
                items.len(),
                openemployee_store::local_access::Permission::ALL.len()
            );
            assert!(
                items
                    .iter()
                    .all(|p| p["granted"] == is_admin && p["source_count"] == 0)
            );
            assert!(!body.to_string().contains("Not for a directory listing"));
        }
        let inspections: i64 =
            sqlx::query_scalar("SELECT count(*) FROM history WHERE event='local_access.inspected'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(inspections, 0);
        sqlx::query("UPDATE sessions SET revoked_at=now() WHERE principal_id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            get(&employee).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        server.abort();
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn export_rechecks_permissions_on_every_page(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Reporting", "Owner").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let analyst = store.add_employee(&admin, "Analyst").await.unwrap().id;
        let session = store.employee_session(&admin, analyst).await.unwrap();
        // Equal timestamps exercise the second part of the keyset cursor.
        sqlx::query(
            "INSERT INTO knowledge_queries(id,principal_id,hits,elapsed_ms,at)
            SELECT gen_random_uuid(),$1,n,12,statement_timestamp() FROM generate_series(0,101) n",
        )
        .bind(analyst)
        .execute(store.postgres())
        .await
        .unwrap();
        let app = routes().with_state(store);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}/api/v1/local", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("{root}/queries/export");
        let role = format!("{root}/roles/{}", Uuid::new_v4());
        let grant = |revision, enabled| {
            client.put(&role).bearer_auth(&token).json(&json!({
                "label":"Analyst", "enabled":enabled, "expected_revision":revision,
                "people":[analyst], "groups":[], "permissions":["read_query_history","export_queries"]
            })).send()
        };
        let read = |url: &str| client.get(url).bearer_auth(&session).send();
        let unauth = client.get(&url).send().await.unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(unauth.headers()[header::CACHE_CONTROL], "private, no-store");
        assert_eq!(grant(0, true).await.unwrap().status(), StatusCode::OK);
        assert_eq!(grant(0, true).await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(read(&url).await.unwrap().status(), StatusCode::FORBIDDEN);
        let policy = format!("{root}/query-policy");
        let mut settings: Value = client
            .get(&policy)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        settings["allow_export"] = json!(true);
        assert_eq!(
            client
                .put(&policy)
                .bearer_auth(&session)
                .json(&settings)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            client
                .put(&policy)
                .bearer_auth(&token)
                .json(&settings)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let export = read(&url).await.unwrap();
        assert!(
            export.headers()[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .starts_with("attachment;")
        );
        let first: Value = export.json().await.unwrap();
        let rows = first["items"].as_array().unwrap();
        assert_eq!(rows.len(), 100);
        assert!(
            rows.iter()
                .all(|r| r.get("actor_id").is_none() && r.get("query").is_none())
        );
        let page2 = format!("{url}?before={}", first["next_before"].as_str().unwrap());
        let second: Value = read(&page2).await.unwrap().json().await.unwrap();
        assert_eq!(second["items"].as_array().unwrap().len(), 2);
        assert!(second["next_before"].is_null());
        assert!(
            second["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| !rows.contains(r))
        );
        assert_eq!(grant(1, false).await.unwrap().status(), StatusCode::OK);
        assert_eq!(read(&page2).await.unwrap().status(), StatusCode::FORBIDDEN);
        server.abort();
    }
}
