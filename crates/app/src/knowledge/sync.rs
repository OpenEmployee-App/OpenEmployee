use super::*;
use crate::api::CredentialKey;
use axum::Extension;
use openemployee_connectors::{Access, Client, Document, Error as ProviderError, LocatedDocument};
use openemployee_store::{
    Error, Human, Keyring, KnowledgeRecord, KnowledgeUse, SourceAccess, SyncStatus,
};

pub(super) async fn status(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<SyncStatus>, ApiError> {
    Ok(Json(
        store
            .sync_status(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Management {
    generation: i64,
    paused: bool,
    #[serde(default)]
    restart: bool,
}

pub(super) async fn manage(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Management>,
) -> Result<StatusCode, ApiError> {
    store
        .manage_sync(
            &actor(&store, &headers).await?,
            id,
            input.generation,
            input.paused,
            input.restart,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn normalize(
    input: impl Into<LocatedDocument>,
    collection: &str,
) -> Result<KnowledgeDocument, Error> {
    let LocatedDocument { document, records } = input.into();
    if document.collection != collection || document.access != Access::Revalidate {
        return Err(Error::Denied);
    }
    let title = document.title.trim().to_string();
    let records = if records.is_empty() {
        vec![KnowledgeRecord {
            locator: "Body".into(),
            text: if document.text.trim().is_empty() {
                title.clone()
            } else {
                document.text
            },
        }]
    } else {
        records
            .into_iter()
            .map(|record| KnowledgeRecord {
                locator: record.locator,
                text: record.text,
            })
            .collect()
    };
    let url = document
        .url
        .filter(|u| KnowledgeDocument::valid_citation_url(u, &document.id));
    Ok(KnowledgeDocument {
        external_id: document.id,
        source_revision: document.revision,
        title,
        authority: KnowledgeUse::Reference,
        effective_from: None,
        effective_until: None,
        url,
        records,
    })
}

pub(crate) async fn poll(store: &Store, key: &Keyring) -> Result<bool, Error> {
    let Some(mut scan) = store.claim_scan().await? else {
        return Ok(false);
    };
    let load = async {
        let manifest = sources::manifest(&scan.provider).map_err(|_| ProviderError::Unsupported)?;
        if manifest.access != Access::Revalidate || !manifest.operations.contains(&"scan") {
            return Err(ProviderError::Unsupported);
        }
        scan.checked_departure_page(store, key).await
    }
    .await;
    let outcome = match load {
        Ok(page) => {
            let docs = page
                .items
                .into_iter()
                .map(|d| normalize(d, &scan.external_id))
                .collect::<Result<Vec<_>, _>>();
            let result = match docs {
                Ok(docs) => {
                    store
                        .finish_scan(&scan, key, docs, page.next.as_deref())
                        .await
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(()) => return Ok(true),
                Err(e @ Error::Db(_)) => return Err(e),
                Err(error) => (scan.page_failure(&error), None),
            }
        }
        Err(e) => {
            let delay = if let ProviderError::Throttled {
                retry_after_seconds,
            } = e
            {
                retry_after_seconds.map(|v| v.min(u64::from(u32::MAX)) as u32)
            } else {
                None
            };
            (e.class(), delay)
        }
    };
    match store.fail_scan(&scan, outcome.0, outcome.1).await {
        Ok(()) | Err(Error::Conflict(_)) => Ok(true),
        Err(e) => Err(e),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Lookup {
    query: String,
}

pub(super) async fn confirm_mail_citation(
    store: &Store,
    human: &Human,
    access: &SourceAccess,
    hit: &KnowledgeHit,
    key: &CredentialKey,
) -> Result<(), Error> {
    let secret = access.credential(key.0.as_deref())?;
    let client = Client::new("imap", &access.endpoint, &secret).map_err(|_| Error::Denied)?;
    checked_read(
        store,
        human,
        access,
        &client,
        &hit.external_id,
        &hit.source_revision,
    )
    .await?
    .ok_or(Error::NotFound)?;
    Ok(())
}

async fn checked_read(
    store: &Store,
    human: &Human,
    permit: &SourceAccess,
    client: &Client,
    item: &str,
    revision: &str,
) -> Result<Option<Document>, Error> {
    let scope = permit.external_id.as_deref().ok_or(Error::Denied)?;
    let check = store
        .begin_source_read(human, permit, item, revision)
        .await?;
    let located = match client.read_located(scope, item).await {
        Ok(doc) => doc,
        Err(ProviderError::LoginRejected) => {
            store.reject_imap_login(permit).await?;
            return Err(Error::Denied);
        }
        Err(ProviderError::Denied | ProviderError::Missing) => return Ok(None),
        Err(other) => return Err(Error::Conflict(other.class())),
    };
    let doc = located.document.clone();
    if doc.id != item
        || doc.revision != revision
        || !store
            .confirm_source_read(human, permit, check, &normalize(located, scope)?)
            .await?
    {
        return Ok(None);
    }
    Ok(Some(doc))
}

pub(super) async fn lookup(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Json(req): Json<Lookup>,
) -> Result<Json<Vec<Document>>, ApiError> {
    let human = actor(&store, &headers).await?;
    if let Some(connection) = store.renewable_collection(&human, id).await? {
        super::oauth::renew(&store, &human, connection, key.0.as_deref()).await?;
    }
    let (permit, candidates) = store
        .source_candidates(&human, id, req.query.trim())
        .await?;
    let secret = permit.credential(key.0.as_deref())?;
    let client =
        Client::new(&permit.provider, &permit.endpoint, &secret).map_err(|_| Error::Denied)?;
    let mut docs = Vec::new();
    for (item, revision) in candidates {
        if let Some(doc) = checked_read(&store, &human, &permit, &client, &item, &revision).await? {
            docs.push(doc);
        }
    }
    let items: Vec<_> = docs.iter().map(|doc| doc.id.as_str()).collect();
    let current = store.readable_source_items(&human, &permit, &items).await?;
    docs.retain(|doc| {
        current
            .iter()
            .any(|(id, revision)| *id == doc.id && *revision == doc.revision)
    });
    Ok(Json(docs))
}
