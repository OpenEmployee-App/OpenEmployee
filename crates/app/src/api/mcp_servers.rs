use super::*;
use axum::extract::rejection::QueryRejection;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Page {
    connection_id: Option<Uuid>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

pub(super) async fn list(
    State(store): State<Store>,
    headers: HeaderMap,
    query: Result<Query<Page>, QueryRejection>,
) -> Response {
    let response = async {
        let who = actor(&store, &headers).await?;
        let Query(page) = query.map_err(|_| ApiError::BadInput("Invalid MCP page."))?;
        let data = store
            .mcp_servers(
                &who,
                page.connection_id,
                page.after,
                page.limit.unwrap_or(25),
            )
            .await?;
        Ok::<_, ApiError>(Json(data))
    }
    .await;
    ([(header::CACHE_CONTROL, "private, no-store")], response).into_response()
}
