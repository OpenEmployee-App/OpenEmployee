use super::*;
use record_sync::{PageRef, clean};

async fn page(
    http: &Transport,
    path: &[&str],
    limit: usize,
    cursor: Option<&str>,
) -> Result<Page<Value>> {
    let mut req = http.get(path)?.query(&[("limit", limit)]);
    if let Some(c) = cursor {
        req = req.query(&[("pageToken", c)]);
    }
    if path.last() == Some(&"content") {
        req = req.query(&[("contentFormat", "plainText")]);
    }
    let mut data = http.fetch(req).await?;
    clean(&data)?;
    let items = match data["items"].take() {
        Value::Array(a) if a.len() <= limit => a,
        _ => return Err(Error::Malformed),
    };
    let next = match data.get("nextPageToken") {
        None => None,
        Some(Value::String(c)) if Some(c.as_str()) == cursor => return Err(Error::CursorExpired),
        Some(Value::String(c))
            if validate_cursor(Some(c)).is_ok() && Some(c.as_str()) != cursor =>
        {
            Some(c.clone())
        }
        _ => return Err(Error::Malformed),
    };
    if data.get("nextPageLink").is_some() && next.is_none() {
        return Err(Error::Malformed);
    }
    if next.is_some() && items.is_empty() && path.last() != Some(&"content") {
        return Err(Error::Malformed);
    }
    Ok(Page { items, next })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = page(http, &["docs"], 50, cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| {
            clean(v)?;
            Ok(Collection {
                id: string(v, "id")?.into(),
                name: string(v, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: page.next,
    })
}

#[derive(PartialEq, Eq)]
enum State {
    Visible,
    Hidden,
    Other,
}

fn state(v: &Value) -> Result<State> {
    clean(v)?;
    check_id(string(v, "id")?).map_err(|_| Error::Malformed)?;
    let hidden = v["isHidden"].as_bool().ok_or(Error::Malformed)?;
    let effective = v["isEffectivelyHidden"].as_bool().ok_or(Error::Malformed)?;
    let kind = string(v, "contentType")?;
    if hidden || effective {
        return Ok(State::Hidden);
    }
    match kind {
        "canvas" => Ok(State::Visible),
        "embed" | "syncPage" => Ok(State::Other),
        _ => Err(Error::Malformed),
    }
}
pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let page = scan_window::Window::open("coda:1:", collection, cursor)?
        .read(|c| async move {
            let page = page(http, &["docs", collection, "pages"], 4, c.as_deref()).await?;
            record_sync::references(page, c.as_deref(), |row| {
                state(&row)?;
                let id = string(&row, "id")?.to_owned();
                let updated = string(&row, "updatedAt")?;
                timestamp(updated)?;
                let version = revision(&[
                    updated,
                    string(&row, "name")?,
                    string(&row, "contentType")?,
                    if row["isHidden"] == true { "1" } else { "0" },
                    if row["isEffectivelyHidden"] == true {
                        "1"
                    } else {
                        "0"
                    },
                ]);
                Ok(PageRef { id, version, row })
            })
        })
        .await?;
    let mut items = Vec::new();
    for item in page.items {
        if state(&item.row)? == State::Visible {
            items.push(document(http, collection, &item.row).await?);
        }
    }
    Ok(Page {
        items,
        next: page.next,
    })
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    document(http, collection, &metadata(http, collection, id).await?).await
}

async fn metadata(http: &Transport, collection: &str, id: &str) -> Result<Value> {
    let row = http
        .fetch(http.get(&["docs", collection, "pages", id])?)
        .await?;
    if row["id"] != id {
        return Err(Error::Malformed);
    }
    Ok(row)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let row = metadata(http, collection, id).await?;
    timestamp(string(&row, "updatedAt")?)?;
    match state(&row)? {
        State::Hidden => Err(Error::Denied),
        State::Visible => Err(Error::CursorExpired),
        State::Other => Ok(()),
    }
}

async fn document(http: &Transport, collection: &str, row: &Value) -> Result<Document> {
    if state(row)? != State::Visible {
        return Err(Error::Denied);
    }
    let id = string(row, "id")?;
    let title = string(row, "name")?;
    let updated = string(row, "updatedAt")?;
    let body = page(
        http,
        &["docs", collection, "pages", id, "content"],
        500,
        None,
    )
    .await?;
    if body.next.is_some() {
        return Err(Error::ResponseTooLarge);
    }
    let mut lines = Vec::new();
    for item in &body.items {
        clean(item)?;
        if let Some(v) = item.get("itemContent") {
            clean(v)?;
            if v["format"] != "plainText" {
                return Err(Error::Malformed);
            }
            lines.push(
                v["content"]
                    .as_str()
                    .filter(|s| !s.contains('\0'))
                    .ok_or(Error::Malformed)?,
            );
        }
    }
    let current = http
        .fetch(http.get(&["docs", collection, "pages", id])?)
        .await?;
    if state(&current)? != State::Visible {
        return Err(Error::Denied);
    }
    if current["id"] != id || current["updatedAt"] != updated || current["name"] != title {
        return Err(Error::Unavailable);
    }
    let text = lines.join("\n");
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[updated, title, &text]),
        text,
        updated_at: Some(timestamp(updated)?),
        url: source_url(&current, "browserLink"),
        access: Access::Revalidate,
    })
}
