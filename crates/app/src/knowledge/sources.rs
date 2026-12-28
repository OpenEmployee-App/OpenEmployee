use super::*;
use crate::api::CredentialKey;
use axum::Extension;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use openemployee_connectors::{Access, Client, Manifest, manifests};
use openemployee_store::{BindSource, Error, NewSource, SelectSource, SourceView};

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/sources", get(sources).post(register))
        .route("/source-registrations/{request}", get(registration))
        .route("/sources/{connection}/select", post(select))
        .route("/sources/{connection}/preview", post(preview))
        .route("/sources/{connection}/bind", post(bind))
        .route("/sources/{connection}/workers", get(worker_accounts))
        .route("/identities", get(personal_accounts))
        .route("/identities/{id}", delete(unbind))
        .route("/sources/{connection}/fetch", post(fetch))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountPage {
    after: Option<Uuid>,
}

async fn personal_accounts(
    State(store): State<Store>,
    headers: HeaderMap,
    Query(page): Query<AccountPage>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        store.personal_source_accounts(&who, page.after).await?,
    ))
}

async fn worker_accounts(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(connection): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    Ok(Json(
        store.worker_source_accounts(&human, connection).await?,
    ))
}

pub(super) fn manifest(provider: &str) -> Result<&'static Manifest, Error> {
    manifests()
        .iter()
        .find(|v| v.provider == provider)
        .ok_or(Error::Invalid("knowledge provider"))
}

async fn register(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Json(spec): Json<NewSource>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let mut keys = headers.get_all("idempotency-key").iter();
    let request = keys
        .next()
        .map(|value| {
            value
                .to_str()
                .ok()
                .and_then(|s| Uuid::parse_str(s).ok())
                .filter(|id| !id.is_nil() && keys.next().is_none())
                .ok_or(ApiError::BadInput("Provide one UUID Idempotency-Key."))
        })
        .transpose()?;
    let m = manifest(&spec.provider)?;
    if let Some(secret) = spec.index_credential.as_deref() {
        if m.access != Access::Revalidate
            || !m.operations.contains(&"scan")
            || matches!(m.provider, "wikipedia" | "web" | "google.sites")
        {
            return Err(Error::Invalid("indexing mode").into());
        }
        Client::new(m.provider, &spec.endpoint, secret).map_err(provider_error)?;
    }
    if matches!(m.provider, "wikipedia" | "web" | "google.sites") {
        Client::new(m.provider, &spec.endpoint, "").map_err(provider_error)?;
    }
    let id = store
        .register_knowledge_source_once(&human, spec, key.0.as_deref(), request)
        .await?;
    Ok(Json(json!({"id":id})))
}

async fn registration(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(request): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let human = actor(&store, &headers).await?;
    let id = store.source_registration(&human, request).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"id":id})),
    ))
}

async fn sources(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Vec<SourceView>>, ApiError> {
    Ok(Json(
        store
            .knowledge_sources(&actor(&store, &headers).await?)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    external_id: String,
    identity: Option<Uuid>,
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(connection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<Preview>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let external = &input.external_id;
    let key = key.0.as_deref();
    let authorize = || store.source_preview_access(&human, connection, external);
    let permit = authorize().await?;
    if permit.identity != input.identity {
        return Err(Error::Denied.into());
    }
    let provider = manifest(&permit.provider)?;
    if provider.access != Access::Revalidate
        || !provider.operations.contains(&"scan")
        || !provider.operations.contains(&"read")
    {
        return Err(Error::Invalid("unsupported synchronization").into());
    }
    if permit.provider == "notion"
        && !Uuid::parse_str(external).is_ok_and(|id| !id.is_nil() && id.to_string() == *external)
    {
        return Err(Error::Invalid("Notion page ID").into());
    }
    let reader = permit.credential(key)?;
    let client =
        Client::new(&permit.provider, &permit.endpoint, &reader).map_err(provider_error)?;
    // Sample only the first page. Never persist a document, return a cursor,
    // or consult the indexing credential to fill gaps in personal access.
    // One batch can involve several requests, each with its own timeout.
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        client.scan_located(external, None),
    )
    .await
    .map_err(|_| ApiError::SourcePreviewTimeout)?;
    let page = reader_response(&store, &permit, result).await?;
    let count = page.items.len();
    let mut bytes = 0usize;
    for item in page.items {
        let doc = sync::normalize(item, external)?;
        bytes += doc.records.iter().map(|r| r.text.len()).sum::<usize>();
    }
    if authorize().await? != permit {
        return Err(Error::Denied.into());
    }
    Ok(Json(
        json!({"items":count,"text_bytes":bytes,"more":page.next.is_some()}),
    ))
}

async fn select(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(connection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<SelectSource>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let source = store
        .knowledge_sources(&human)
        .await?
        .into_iter()
        .find(|v| v.id == connection && v.owned)
        .ok_or(Error::Denied)?;
    let m = manifest(&source.provider)?;
    if input.synchronized
        && (!m.operations.contains(&"scan")
            || !m.operations.contains(&"read")
            || m.access != Access::Revalidate)
    {
        return Err(Error::Invalid("unsupported synchronization").into());
    }
    let id = if source.provider == "notion" {
        store
            .select_notion_page(
                &human,
                connection,
                input,
                key.0.as_deref().ok_or(Error::Denied)?,
            )
            .await?
    } else {
        store.select_source(&human, connection, input).await?
    };
    Ok(Json(json!({"id":id})))
}

async fn bind(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(connection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<BindSource>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let source = store
        .knowledge_sources(&human)
        .await?
        .into_iter()
        .find(|v| v.id == connection)
        .ok_or(Error::Denied)?;
    Client::new(&source.provider, &source.endpoint, &input.credential).map_err(provider_error)?;
    let id = store
        .bind_source_identity(
            &human,
            connection,
            input,
            key.0.as_deref().ok_or(Error::Invalid("credential key"))?,
        )
        .await?;
    Ok(Json(json!({"id":id})))
}

async fn unbind(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_source_identity(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Fetch {
    Discover {
        cursor: Option<String>,
        query: Option<String>,
    },
    Search {
        collection: Uuid,
        query: String,
        cursor: Option<String>,
    },
    Read {
        collection: Uuid,
        item: String,
    },
}

fn provider_error(failure: openemployee_connectors::Error) -> Error {
    use openemployee_connectors::Error as Failure;
    match failure {
        Failure::Denied | Failure::LoginRejected => Error::Denied,
        Failure::Missing => Error::NotFound,
        Failure::InvalidInput | Failure::Unsupported => Error::Invalid("provider operation"),
        other => Error::Conflict(other.class()),
    }
}

async fn reader_response<T>(
    store: &Store,
    access: &openemployee_store::SourceAccess,
    result: Result<T, openemployee_connectors::Error>,
) -> Result<T, Error> {
    if matches!(result, Err(openemployee_connectors::Error::LoginRejected)) {
        store.reject_imap_login(access).await?;
    }
    result.map_err(provider_error)
}

async fn fetch(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(connection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<Fetch>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let (collection, query, token) = match &input {
        Fetch::Discover { cursor, query } => (None, query.as_deref(), cursor.as_ref()),
        Fetch::Search {
            collection,
            query,
            cursor,
        } => (Some(*collection), Some(query.as_str()), cursor.as_ref()),
        Fetch::Read { collection, .. } => (Some(*collection), None, None),
    };
    let key = key.0.as_deref();
    super::oauth::renew(&store, &human, connection, key).await?;
    let permit = store.source_access(&human, connection, collection).await?;
    let secret = permit.credential(key)?;
    let client =
        Client::new(&permit.provider, &permit.endpoint, &secret).map_err(provider_error)?;
    let scope = openemployee_domain::sha256(
        &serde_json::to_vec(&json!([
            human.id(),
            collection,
            query,
            permit.generation,
            permit.identity,
            permit.binding
        ]))
        .map_err(Error::Json)?,
    );
    let cursor = token
        .map(|token| -> Result<String, Error> {
            if token.len() > 24_576 {
                return Err(Error::Denied);
            }
            let data = URL_SAFE_NO_PAD.decode(token).map_err(|_| Error::Denied)?;
            let raw =
                key.ok_or(Error::Denied)?
                    .open_extension("knowledge.page", connection, &data)?;
            let (original, value, deadline): (String, String, i64) =
                serde_json::from_str(&raw).map_err(|_| Error::Denied)?;
            if original != scope || deadline <= Utc::now().timestamp() {
                return Err(Error::Denied);
            }
            Ok(value)
        })
        .transpose()?;
    let (items, next) = match (&input, permit.external_id.as_deref()) {
        (Fetch::Discover { query, .. }, None) => {
            let result = match query {
                Some(query) => client.discover_by_title(query, cursor.as_deref()).await,
                None => client.discover(cursor.as_deref()).await,
            };
            let page = reader_response(&store, &permit, result).await?;
            (json!(page.items), page.next)
        }
        (Fetch::Search { query, .. }, Some(id)) => {
            let result = client.search_located(id, query, cursor.as_deref()).await;
            let page = reader_response(&store, &permit, result).await?;
            if page.items.iter().any(|d| d.document.collection != id) {
                return Err(Error::Denied.into());
            }
            if permit.origin.as_deref() == Some("synchronized") && !page.items.is_empty() {
                let hits = page
                    .items
                    .iter()
                    .cloned()
                    .map(|item| sync::normalize(item, id))
                    .collect::<Result<Vec<_>, _>>()?;
                store.observe_source_hits(&human, &permit, &hits).await?;
            }
            let items = page
                .items
                .into_iter()
                .map(|item| item.document)
                .collect::<Vec<_>>();
            (json!(items), page.next)
        }
        (Fetch::Read { item, .. }, Some(id)) => {
            let prior = store.suspend_source_proof(&human, &permit, item).await?;
            let result = client.read_located(id, item).await;
            let doc = reader_response(&store, &permit, result).await?;
            let live = json!([doc.document]);
            if let Some(check) = prior {
                store
                    .resume_source_proof(check, || sync::normalize(doc, id))
                    .await?;
            }
            (live, None)
        }
        _ => return Err(Error::Denied.into()),
    };
    store.check_source_access(&human, &permit).await?;
    let next = next
        .map(|v| -> Result<String, Error> {
            let raw = json!([scope, v, Utc::now().timestamp() + 900]).to_string();
            let bytes = key
                .ok_or(Error::Conflict(
                    "a credential key is required for pagination",
                ))?
                .seal_extension("knowledge.page", connection, &raw)?;
            Ok(URL_SAFE_NO_PAD.encode(bytes))
        })
        .transpose()?;
    Ok(Json(json!({"items":items,"next":next})))
}
