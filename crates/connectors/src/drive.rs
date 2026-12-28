use super::*;

mod media;
pub use media::DriveMedia;

const DOC: &str = "application/vnd.google-apps.document";
const TYPES: &[&str] = &[
    DOC,
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/json",
];
const FIELDS: &str =
    "id,name,mimeType,parents,version,modifiedTime,capabilities(canDownload),trashed,webViewLink";

fn drive_id(value: &str) -> Result<()> {
    check_id(value)?;
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

pub(super) fn rejected_page_token(data: &Value) -> bool {
    let error = &data["error"];
    error["code"] == 400
        && error["errors"].as_array().is_some_and(|errors| {
            !errors.is_empty()
                && errors.iter().all(|e| {
                    e["reason"] == "invalidPageToken"
                        || (e["reason"] == "invalid"
                            && e["locationType"] == "parameter"
                            && e["location"] == "pageToken")
                })
        })
}

async fn files(
    http: &Transport,
    query: &str,
    fields: &str,
    count: usize,
    cursor: Option<&str>,
) -> Result<Page<Value>> {
    let fields = format!("nextPageToken,incompleteSearch,files({fields})");
    let mut request = http.get(&["files"])?.query(&[
        ("q", query),
        ("fields", &fields),
        ("pageSize", &count.to_string()),
        ("supportsAllDrives", "true"),
        ("includeItemsFromAllDrives", "true"),
    ]);
    let mut data = if let Some(c) = cursor {
        request = request.query(&[("pageToken", c)]);
        http.fetch_continuation(request, rejected_page_token)
            .await?
    } else {
        http.fetch(request).await?
    };
    if data.get("error").is_some() || data.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    if data["incompleteSearch"] == true {
        return Err(Error::Unavailable);
    }
    if data.get("incompleteSearch").is_some_and(|v| v != false) {
        return Err(Error::Malformed);
    }
    let next = match data.get("nextPageToken") {
        None => None,
        Some(Value::String(c)) if Some(c.as_str()) == cursor => return Err(Error::CursorExpired),
        Some(Value::String(c)) if validate_cursor(Some(c)).is_ok() => Some(c.clone()),
        _ => return Err(Error::Malformed),
    };
    let items = match data["files"].take() {
        Value::Array(a) if a.len() <= count => a,
        _ => return Err(Error::Malformed),
    };
    // Reject an inconsistent list before any downloads or absence checks.
    let mut seen = std::collections::BTreeSet::new();
    for row in &items {
        let id = string(row, "id")?;
        drive_id(id).map_err(|_| Error::Malformed)?;
        if row.get("error").is_some() || row.get("errors").is_some() {
            return Err(Error::Malformed);
        }
        if !seen.insert(id) {
            return Err(if cursor.is_some() {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
    }
    Ok(Page { items, next })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = files(
        http,
        "trashed = false and mimeType = 'application/vnd.google-apps.folder'",
        "id,name",
        50,
        cursor,
    )
    .await?;
    let items = page
        .items
        .iter()
        .map(|row| {
            Ok(Collection {
                id: string(row, "id")?.to_owned(),
                name: string(row, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: page.next,
    })
}

pub(super) async fn list(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    listing(http, collection, query, cursor, false).await
}

async fn listing(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
    include_media: bool,
) -> Result<Page<Document>> {
    drive_id(collection)?;
    let types = TYPES
        .iter()
        .copied()
        .chain(
            media::TYPES
                .iter()
                .filter(|_| include_media)
                .map(|(mime, _)| *mime),
        )
        .map(|t| format!("mimeType = '{t}'"))
        .collect::<Vec<_>>()
        .join(" or ");
    let mut filter = format!("'{collection}' in parents and trashed = false and ({types})");
    if let Some(q) = query {
        let escaped = q.replace('\\', "\\\\").replace('\'', "\\'");
        filter.push_str(&format!(" and fullText contains '{escaped}'"));
    }
    let fields = if include_media { media::FIELDS } else { FIELDS };
    let page = files(http, &filter, fields, 4, cursor).await?;
    let mut items = Vec::with_capacity(page.items.len());
    for row in &page.items {
        if include_media && media::format(row).is_some() {
            items.push(media::describe(row, collection)?.document);
        } else {
            items.push(content(http, collection, row).await?);
        }
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

async fn metadata(http: &Transport, id: &str) -> Result<Value> {
    metadata_fields(http, id, FIELDS).await
}

async fn metadata_fields(http: &Transport, id: &str, fields: &str) -> Result<Value> {
    drive_id(id)?;
    let row = http
        .fetch(
            http.get(&["files", id])?
                .query(&[("fields", fields), ("supportsAllDrives", "true")]),
        )
        .await?;
    if string(&row, "id")? != id || row.get("error").is_some() || row.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    Ok(row)
}

impl Client {
    /// A Drive 404 can hide a permission loss. Only the exact file marked
    /// trashed, or a named new parent, confirms departure from this folder.
    pub async fn verify_drive_departure(&self, folder: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "google.drive" {
            return Err(Error::Unsupported);
        }
        drive_id(folder)?;
        let row = metadata(&client.http, id).await?;
        match row["trashed"].as_bool() {
            Some(true) => return Ok(()),
            Some(false) => {}
            None => return Err(Error::Malformed),
        }
        let [parent] = row["parents"]
            .as_array()
            .ok_or(Error::Malformed)?
            .as_slice()
        else {
            return Err(Error::Malformed);
        };
        let parent = parent.as_str().ok_or(Error::Malformed)?;
        drive_id(parent).map_err(|_| Error::Malformed)?;
        if parent == id {
            return Err(Error::Malformed);
        }
        if parent != folder {
            return Ok(());
        }
        access(&row, folder)?;
        // The listing silently missed a file that still belongs here.
        Err(Error::CursorExpired)
    }
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    drive_id(collection)?;
    let row = metadata(http, id).await?;
    if media::format(&row).is_some() {
        access(&row, collection)?;
        let fresh = metadata_fields(http, id, media::FIELDS).await?;
        if fresh["version"] != row["version"] || fresh["mimeType"] != row["mimeType"] {
            return Err(Error::Unavailable);
        }
        return Ok(media::describe(&fresh, collection)?.document);
    }
    content(http, collection, &row).await
}

fn access(row: &Value, collection: &str) -> Result<()> {
    if row["trashed"] != false
        || row.pointer("/capabilities/canDownload") != Some(&Value::Bool(true))
        || !row["parents"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == collection))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

fn allowed(row: &Value, collection: &str) -> Result<()> {
    access(row, collection)?;
    if !TYPES.contains(&string(row, "mimeType")?) {
        return Err(Error::Unsupported);
    }
    Ok(())
}

async fn content(http: &Transport, collection: &str, row: &Value) -> Result<Document> {
    allowed(row, collection)?;
    let id = string(row, "id")?;
    drive_id(id).map_err(|_| Error::Malformed)?;
    let version = string(row, "version")?;
    let name = string(row, "name")?;
    let content_request = if string(row, "mimeType")? == DOC {
        http.get(&["files", id, "export"])?
            .query(&[("mimeType", "text/plain")])
    } else {
        http.get(&["files", id])?
            .query(&[("alt", "media"), ("supportsAllDrives", "true")])
    };
    let text = http.text(content_request).await?;
    // A folder move, revoked download or new revision during the transfer
    // invalidates even a successful HTTP response.
    let current = metadata(http, id).await?;
    allowed(&current, collection)?;
    if string(&current, "version")? != version
        || string(&current, "name")? != name
        || string(&current, "mimeType")? != string(row, "mimeType")?
    {
        return Err(Error::Unavailable);
    }
    Ok(Document {
        id: id.to_owned(),
        collection: collection.into(),
        title: name.into(),
        revision: revision(&[version, name, &text]),
        text,
        url: source_url(&current, "webViewLink"),
        updated_at: Some(timestamp(string(&current, "modifiedTime")?)?),
        access: Access::Revalidate,
    })
}
