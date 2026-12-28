use super::*;

use record_sync::{PageRef, clean, number, numeric};

async fn list(http: &Transport, book: Option<&str>, cursor: Option<&str>) -> Result<Page<Value>> {
    let offset = cursor
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| Error::InvalidInput)?;
    let (req, limit) = if let Some(id) = book {
        (
            http.get(&["pages"])?
                .query(&[("filter[book_id]", numeric(id)?)]),
            8,
        )
    } else {
        (http.get(&["books"])?, 50)
    };
    let mut data = http
        .fetch(req.query(&[("count", limit), ("offset", offset)]))
        .await?;
    clean(&data)?;
    let items = match data["data"].take() {
        Value::Array(a) if a.len() <= limit as usize => a,
        _ => return Err(Error::Malformed),
    };
    let total = data["total"].as_u64().ok_or(Error::Malformed)?;
    let end = offset
        .checked_add(items.len() as u32)
        .ok_or(Error::Malformed)?;
    let more = total > u64::from(end);
    if total < u64::from(end) || (more && items.len() != limit as usize) {
        return Err(Error::Malformed);
    }
    Ok(Page {
        items,
        next: more.then(|| end.to_string()),
    })
}

fn key(row: &Value) -> Result<String> {
    clean(row)?;
    Ok(number(row, "id")?.to_string())
}

fn published(row: &Value) -> Result<bool> {
    match row.get("draft") {
        None => Ok(true),
        Some(v) => Ok(!v.as_bool().ok_or(Error::Malformed)?),
    }
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = list(http, None, cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| {
            Ok(Collection {
                id: key(v)?,
                name: string(v, "name")?.into(),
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
    let book = numeric(collection)?;
    let page = scan_window::Window::open("bookstack:1:", collection, cursor)?
        .read(|c| async move {
            let page = list(http, Some(collection), c.as_deref()).await?;
            record_sync::references(page, c.as_deref(), |row| {
                let id = key(&row)?;
                if number(&row, "book_id")? != book || !published(&row)? {
                    return Err(Error::Denied);
                }
                let version = string(&row, "updated_at")?.to_owned();
                timestamp(&version)?;
                Ok(PageRef { id, version, row })
            })
        })
        .await?;
    let mut items = Vec::with_capacity(page.items.len());
    for item in page.items {
        let doc = read(http, collection, &item.id).await?;
        if doc.updated_at != Some(timestamp(&item.version)?) {
            return Err(Error::Unavailable);
        }
        items.push(doc);
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

async fn page_by_id(http: &Transport, id: &str) -> Result<Value> {
    numeric(id)?;
    let row = http.fetch(http.get(&["pages", id])?).await?;
    if key(&row)? != id {
        return Err(Error::Malformed);
    }
    if !published(&row)? {
        return Err(Error::Denied);
    }
    Ok(row)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let book = numeric(collection)?;
    let row = page_by_id(http, id).await?;
    if number(&row, "book_id")? == book {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let book = numeric(collection)?;
    let row = page_by_id(http, id).await?;
    if number(&row, "book_id")? != book {
        return Err(Error::Denied);
    }
    let title = string(&row, "name")?;
    let text = if let Some(s) = row["markdown"].as_str().filter(|s| !s.trim().is_empty()) {
        s.to_owned()
    } else {
        // BookStack expands page includes in `html`, including pages in
        // books outside this selection. Only the stored source is in scope.
        html::visible(row["raw_html"].as_str().ok_or(Error::Malformed)?)?
    };
    http.check_text(&text)?;
    let updated = string(&row, "updated_at")?;
    let rev = row["revision_count"].as_u64().ok_or(Error::Malformed)?;
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[&rev.to_string(), updated, title, &text]),
        text,
        url: source_url(&row, "url"),
        updated_at: Some(timestamp(updated)?),
        access: Access::Revalidate,
    })
}
