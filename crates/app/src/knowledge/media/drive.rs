//! Fetch the original only for an independently verified, consenting user.
//! A scan or metadata refresh must never sample the file.
use super::*;
use openemployee_connectors::{Client, DriveMedia};
use openemployee_store::{SourceAccess, media::DriveSource};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Select {
    configuration: Uuid,
    external_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StageDrive {
    source: DriveSource,
    consent: Consent,
}

fn client(access: &SourceAccess, key: &CredentialKey) -> Result<Client, ApiError> {
    if access.provider != "google.drive" || access.origin.as_deref() != Some("synchronized") {
        return Err(Error::Denied.into());
    }
    let personal = access.credential(key.0.as_deref())?;
    Client::new(&access.provider, &access.endpoint, &personal).map_err(|_| Error::Denied.into())
}

async fn check(
    store: &Store,
    who: &Human,
    access: &SourceAccess,
    client: &Client,
    item: &str,
    revision: &str,
) -> Result<DriveMedia, ApiError> {
    let folder = access.external_id.as_deref().ok_or(Error::Denied)?;
    let ticket = store.begin_source_read(who, access, item, revision).await?;
    let selected = client
        .drive_media(folder, item)
        .await
        .map_err(|e| match e {
            openemployee_connectors::Error::Denied | openemployee_connectors::Error::Missing => {
                Error::NotFound
            }
            _ => Error::Conflict("Drive metadata unavailable"),
        })?;
    if selected.document.revision != revision
        || !store
            .confirm_source_read(
                who,
                access,
                ticket,
                &super::super::sync::normalize(selected.document.clone(), folder)?,
            )
            .await?
    {
        return Err(Error::Conflict("Drive metadata changed; refresh the source").into());
    }
    Ok(selected)
}

pub(super) async fn verify(
    store: &Store,
    who: &Human,
    key: &CredentialKey,
    collection: Uuid,
    item: &str,
) -> Result<(Client, DriveMedia, SourceAccess), ApiError> {
    if let Some(connection) = store.renewable_collection(who, collection).await? {
        super::super::oauth::renew(store, who, connection, key.0.as_deref()).await?;
    }
    let (access, items) = store.source_candidates(who, collection, item).await?;
    let (_, revision) = items
        .iter()
        .find(|(id, revision)| id == item && revision.starts_with("drive-media:"))
        .ok_or(Error::Denied)?;
    let client = client(&access, key)?;
    let file = check(store, who, &access, &client, item, revision).await?;
    Ok((client, file, access))
}

pub(super) async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<Select>,
) -> Result<Json<DriveSource>, ApiError> {
    let who = actor(&store, &headers).await?;
    let (_, file, _) = verify(&store, &who, &key, collection, &input.external_id).await?;
    Ok(Json(
        store
            .drive_media_source(&who, collection, input.configuration, &file)
            .await?,
    ))
}

pub(super) async fn stage(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(collection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<StageDrive>,
) -> Result<Json<Review>, ApiError> {
    let who = actor(&store, &headers).await?;
    let (client, file, access) =
        verify(&store, &who, &key, collection, &input.source.external_id).await?;
    let live = store
        .drive_media_source(&who, collection, input.consent.configuration, &file)
        .await?;
    if input.source != live {
        return Err(Error::Conflict("Drive selection changed; preview the file again").into());
    }
    let scope = store
        .drive_media_scope(&who, collection, input.consent, live)
        .await?;
    let download = store
        .begin_source_read(&who, &access, &file.document.id, &file.document.revision)
        .await?;
    let bytes = client
        .download_drive_media(&file)
        .await
        .map_err(|_| Error::Conflict("Drive file changed or unavailable"))?;
    if !store
        .confirm_source_read(
            &who,
            &access,
            download,
            &super::super::sync::normalize(file.document.clone(), &file.document.collection)?,
        )
        .await?
    {
        return Err(Error::Denied.into());
    }
    let samples = project(file.format, bytes).await?;
    let result = encode(&store, &who, &key, scope, samples).await?;
    Ok(Json(
        store
            .stage_media(
                &who,
                &result.run,
                result.segments,
                result.vectors,
                result.truncated,
            )
            .await?,
    ))
}

pub(super) async fn refresh(
    store: &Store,
    who: &Human,
    key: &CredentialKey,
    collection: Uuid,
    request: openemployee_store::media::DriveRequest<'_>,
) -> Result<(), ApiError> {
    let Some((access, items)) = store.drive_media_targets(who, collection, request).await? else {
        return Ok(());
    };
    let client = client(&access, key)?;
    for (item, revision) in items.into_iter().collect::<std::collections::BTreeSet<_>>() {
        match check(store, who, &access, &client, &item, &revision).await {
            Ok(_) | Err(ApiError::Store(Error::NotFound)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
