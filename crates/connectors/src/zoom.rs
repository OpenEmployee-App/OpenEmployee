use super::*;

fn clean(v: &Value) -> Result<()> {
    record_sync::clean(v)?;
    if v.get("code").is_some_and(|v| v != 0) {
        return Err(Error::Malformed);
    }
    Ok(())
}

async fn owner(http: &Transport) -> Result<String> {
    let data = http.fetch(http.get(&["users", "me"])?).await?;
    clean(&data)?;
    let id = string(&data, "id")?;
    check_id(id).map_err(|_| Error::Malformed)?;
    Ok(id.into())
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    Ok(Page {
        items: vec![Collection {
            id: owner(http).await?,
            name: "My Zoom recording transcripts".into(),
        }],
        next: None,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let page = scan_window::Window::open("zoom:1:", collection, cursor)?
        .read(|c| async move { listing(http, collection, c.as_deref()).await })
        .await?;
    // An empty window has no host IDs to validate.
    if owner(http).await? != collection {
        return Err(Error::Denied);
    }
    let mut items = Vec::new();
    for item in page.items {
        if item.row == true {
            items.push(read(http, collection, &item.id).await?);
        }
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

async fn listing(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<record_sync::PageRef>> {
    let mut req = http
        .get(&["users", "me", "recordings"])?
        .query(&[("page_size", "4")]);
    if let Some(token) = cursor {
        req = req.query(&[("next_page_token", token)]);
    }
    let mut data = http.fetch(req).await?;
    clean(&data)?;
    let items = match data["meetings"].take() {
        Value::Array(a) if a.len() <= 4 => a,
        _ => return Err(Error::Malformed),
    };
    let next = match data.get("next_page_token") {
        None => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) if Some(s.as_str()) == cursor => return Err(Error::CursorExpired),
        Some(Value::String(s)) if validate_cursor(Some(s)).is_ok() => Some(s.clone()),
        _ => return Err(Error::Malformed),
    };
    record_sync::references(Page { items, next }, cursor, |row| {
        record_sync::clean(&row)?;
        if row["host_id"] != collection {
            return Err(Error::Denied);
        }
        let id = object::id(string(&row, "uuid")?)?;
        let files = row["recording_files"].as_array().ok_or(Error::Malformed)?;
        let mut ready = false;
        let mut states = Vec::new();
        for file in files {
            record_sync::clean(file)?;
            if string(file, "file_type")? == "TRANSCRIPT" {
                let status = string(file, "status")?;
                ready |= status == "completed";
                states.push(status);
            }
        }
        Ok(record_sync::PageRef {
            id,
            version: revision(&states),
            row: ready.into(),
        })
    })
}

async fn metadata(http: &Transport, collection: &str, id: &str) -> Result<Value> {
    let uuid = object::key(id)?;
    let row = http.fetch(http.zoom_metadata(&uuid)?).await?;
    clean(&row)?;
    if row["host_id"] != collection || row["meeting_id"] != uuid {
        return Err(Error::Denied);
    }
    let allowed = row["can_download"].as_bool().ok_or(Error::Malformed)?;
    if allowed
        && row["download_restriction_reason"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        return Err(Error::Denied);
    }
    if !allowed && row["download_restriction_reason"] != "DELETED_OR_TRASHED" {
        return Err(match row["download_restriction_reason"].as_str() {
            Some("NOT_READY") => Error::Unavailable,
            Some("NO_TRANSCRIPT_DATA") => Error::Missing,
            _ => Error::Denied,
        });
    }
    if !allowed
        && row
            .get("download_url")
            .is_some_and(|s| !s.is_null() && s != "")
    {
        return Err(Error::Malformed);
    }
    Ok(row)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let row = metadata(http, collection, id).await?;
    if row["can_download"] == false && row["download_restriction_reason"] == "DELETED_OR_TRASHED" {
        return Ok(());
    }
    Err(Error::CursorExpired)
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let row = metadata(http, collection, id).await?;
    if row["can_download"] != true {
        return Err(Error::Missing);
    }
    let title = string(&row, "meeting_topic")?;
    let when = string(&row, "transcript_created_time")?;
    let updated_at = timestamp(when)?;
    let text = http.zoom_text(string(&row, "download_url")?).await?;
    let after = metadata(http, collection, id).await?;
    if after["can_download"] != true {
        return Err(Error::Missing);
    }
    if after["meeting_topic"] != title || after["transcript_created_time"] != when {
        return Err(Error::Unavailable);
    }
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[when, title, &text]),
        text,
        url: None,
        updated_at: Some(updated_at),
        access: Access::Revalidate,
    })
}
