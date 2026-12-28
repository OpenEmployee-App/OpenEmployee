use super::*;
use crate::api::CredentialKey;
use axum::Extension;
use openemployee_connectors::{Access, Client, Document};
use openemployee_store::{Delegate, DelegatedRead, Delegation, Error, Keyring};

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/delegations", get(grants).post(grant))
        .route("/collections/{id}/delegation-choices", get(choices))
        .route("/delegations/{id}", delete(revoke))
        .route("/tasks/{task}/private-report", get(report))
}

async fn choices(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    Ok(Json(
        store
            .delegation_choices(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn grants(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<Vec<Delegation>>, ApiError> {
    Ok(Json(
        store
            .delegated_sources(&actor(&store, &headers).await?)
            .await?,
    ))
}

async fn grant(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<Delegate>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let collection = store
        .collections(&human)
        .await?
        .into_iter()
        .find(|c| c.id == input.collection && c.can_delegate)
        .ok_or(Error::Denied)?;
    let source = store
        .knowledge_sources(&human)
        .await?
        .into_iter()
        .find(|s| Some(s.id) == collection.connection_id && s.identity.is_some())
        .ok_or(Error::Denied)?;
    let m = sources::manifest(&source.provider)?;
    if m.access != Access::Revalidate || !m.operations.contains(&"read") {
        return Err(Error::Denied.into());
    }
    Ok(Json(
        json!({"id":store.delegate_source(&human,input).await?}),
    ))
}

async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_delegation(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn read(
    store: &Store,
    access: &DelegatedRead,
    key: &Keyring,
) -> Result<Document, Error> {
    let secret = access.credential(key)?;
    let client =
        Client::new(&access.provider, &access.endpoint, &secret).map_err(|_| Error::Denied)?;
    let proof = store.suspend_delegated_source_proof(access).await?;
    let current = match client.read_located(&access.external_id, &access.item).await {
        Ok(current) => current,
        Err(openemployee_connectors::Error::LoginRejected) => {
            store.reject_delegated_imap_login(access).await?;
            return Err(Error::NotFound);
        }
        Err(_) => return Err(Error::NotFound),
    };
    if current.document.access != Access::Revalidate
        || current.document.text.len() > 48_000
        || current.document.title.len() > 1024
    {
        return Err(Error::Invalid("bounded source item"));
    }
    if let Some(proof) = proof {
        store
            .resume_source_proof(proof, || {
                sync::normalize(current.clone(), &access.external_id)
            })
            .await?;
    }
    Ok(current.document)
}

async fn report(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Path(task): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let key = key.0.as_deref().ok_or(Error::Denied)?;
    let human = actor(&store, &headers).await?;
    let access = store.personal_evidence(&human, task).await?;
    let doc = read(&store, &access, key).await?;
    Ok(Json(
        store
            .open_personal_report(&human, task, &doc.revision, key)
            .await?,
    ))
}
