use super::*;

async fn list(
    http: &Transport,
    collection: Option<&str>,
    cursor: Option<&str>,
    limit: u32,
) -> Result<Page<Value>> {
    let start = cursor
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| Error::InvalidInput)?;
    let req = match collection {
        None => http.get(&["spots"])?.query(&[("right", "view")]),
        Some(c) => http.get(&["items"])?.query(&[("spot", c)]),
    };
    let mut data = http
        .fetch(req.query(&[("start", start), ("limit", limit)]))
        .await?;
    record_sync::clean(&data)?;
    let items = match data["collection"].take() {
        Value::Array(a) if a.len() <= limit as usize => a,
        _ => return Err(Error::Malformed),
    };
    let mut seen = std::collections::BTreeSet::new();
    for row in &items {
        record_sync::clean(row)?;
        let id = string(row, "id")?;
        if check_id(id).is_err() || !seen.insert(id) {
            return Err(Error::Malformed);
        }
    }
    let next = if items.len() == limit as usize {
        Some(
            start
                .checked_add(limit)
                .ok_or(Error::Malformed)?
                .to_string(),
        )
    } else {
        None
    };
    Ok(Page { items, next })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = list(http, None, cursor, 50).await?;
    let items = page
        .items
        .iter()
        .map(|v| {
            Ok(Collection {
                id: string(v, "id")?.into(),
                name: string(v, "title")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: page.next,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let window = scan_window::Window::open("highspot:1:", collection, cursor)?;
    let token = window.current_token().map(str::to_owned);
    let page = window
        .read(|c| async move { listing(http, collection, c.as_deref()).await })
        .await?;
    let mut current = vec![];
    let mut items = Vec::new();
    for row in &page.items {
        current.push(row.id.as_str());
        if let Some(doc) = content(http, collection, &row.id).await? {
            if let Some(stamp) = row.row.get("date_updated") {
                let date = timestamp(stamp.as_str().ok_or(Error::Malformed)?)?;
                if doc.updated_at != Some(date) {
                    return Err(Error::Unavailable);
                }
            }
            items.push(doc);
        }
    }
    let checked = listing(http, collection, token.as_deref()).await?;
    if checked.items.iter().map(|r| r.id.as_str()).ne(current)
        || checked
            .items
            .iter()
            .zip(&page.items)
            .any(|(a, b)| a.version != b.version)
    {
        return Err(Error::CursorExpired);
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
    let page = list(http, Some(collection), cursor, 4).await?;
    record_sync::references(page, cursor, |v| {
        let id = string(&v, "id")?.to_owned();
        Ok(record_sync::PageRef {
            id,
            version: v["date_updated"].to_string(),
            row: v,
        })
    })
}

async fn membership(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let mut cursor = None;
    for _ in 0..5 {
        let page = list(http, Some(collection), cursor.as_deref(), 50).await?;
        if page.items.iter().any(|r| r["id"] == id) {
            return Ok(());
        }
        if page.next.is_none() {
            return Err(Error::Denied);
        }
        cursor = page.next;
    }
    Err(Error::ResponseTooLarge)
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    membership(http, collection, id).await?;
    let doc = content(http, collection, id)
        .await?
        .ok_or(Error::Unsupported)?;
    membership(http, collection, id).await?;
    Ok(doc)
}

async fn metadata(http: &Transport, id: &str) -> Result<Value> {
    let row = http.fetch(http.get(&["items", id])?).await?;
    record_sync::clean(&row)?;
    if row["id"] != id {
        return Err(Error::Malformed);
    }
    row["can_download"].as_bool().ok_or(Error::Malformed)?;
    string(&row, "content_type")?;
    Ok(row)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    membership(http, collection, id).await?;
    let row = metadata(http, id).await?;
    membership(http, collection, id).await?;
    if row["can_download"] != true {
        return Err(Error::Denied);
    }
    timestamp(string(&row, "date_updated")?)?;
    match string(&row, "content_type")? {
        "WebLink" => Ok(()),
        "File" if !object::text_extension(string(&row, "content_name")?) => Ok(()),
        "File" => Err(Error::CursorExpired),
        _ => Err(Error::Unsupported),
    }
}

async fn content(http: &Transport, collection: &str, id: &str) -> Result<Option<Document>> {
    let row = metadata(http, id).await?;
    if row["can_download"] != true
        || row["content_type"] != "File"
        || !object::text_extension(string(&row, "content_name")?)
    {
        return Ok(None);
    }
    let title = string(&row, "title")?;
    let when = string(&row, "date_updated")?;
    let text = http.text(http.get(&["items", id, "content"])?).await?;
    let current = metadata(http, id).await?;
    if current["can_download"] != true || current["content_type"] != "File" {
        return Err(Error::Denied);
    }
    if current["date_updated"] != when
        || current["title"] != title
        || current["content_name"] != row["content_name"]
    {
        return Err(Error::Unavailable);
    }
    Ok(Some(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[when, title, &text]),
        text,
        url: None,
        updated_at: Some(timestamp(when)?),
        access: Access::Revalidate,
    }))
}
