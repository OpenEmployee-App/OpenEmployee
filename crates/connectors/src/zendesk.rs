use super::*;

use record_sync::{clean, number, numeric};

async fn page(http: &Transport, path: &[&str], cursor: Option<&str>) -> Result<Page<Value>> {
    let mut req = http.get(path)?.query(&[("page[size]", "50")]);
    if let Some(c) = cursor {
        req = req.query(&[("page[after]", c)]);
    }
    let mut data = if cursor.is_some() {
        http.fetch_continuation(req, |v| {
            v["error"] == "InvalidCursor" && v.get("errors").is_none()
        })
        .await?
    } else {
        http.fetch(req).await?
    };
    clean(&data)?;
    clean(&data["meta"])?;
    let next = if data["meta"]["has_more"].as_bool().ok_or(Error::Malformed)? {
        let c = string(&data["meta"], "after_cursor")?;
        if Some(c) == cursor {
            return Err(Error::CursorExpired);
        }
        if validate_cursor(Some(c)).is_err() {
            return Err(Error::Malformed);
        }
        Some(c.into())
    } else {
        None
    };
    let key = path.last().ok_or(Error::InvalidInput)?;
    let items = match data[*key].take() {
        Value::Array(a) if a.len() <= 50 => a,
        _ => return Err(Error::Malformed),
    };
    if items.is_empty() && next.is_some() {
        return Err(Error::Malformed);
    }
    Ok(Page { items, next })
}

fn id(v: &Value) -> Result<String> {
    clean(v)?;
    Ok(number(v, "id")?.to_string())
}
pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = page(http, &["organizations"], cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| {
            Ok(Collection {
                id: id(v)?,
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
    numeric(collection)?;
    scan_window::Window::open("zendesk:1:", collection, cursor)?
        .read(|c| async move { tickets(http, collection, c.as_deref()).await })
        .await
}

async fn tickets(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let page = page(http, &["organizations", collection, "tickets"], cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| document(v, collection))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next: page.next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    numeric(id)?;
    numeric(collection)?;
    let data = http.fetch(http.get(&["tickets", id])?).await?;
    clean(&data)?;
    document(&data["ticket"], collection)
}

fn active(v: &Value, organization: u64) -> Result<bool> {
    clean(v)?;
    let current = number(v, "organization_id")?;
    match string(v, "status")? {
        "deleted" => Ok(false),
        "new" | "open" | "pending" | "hold" | "solved" | "closed" => Ok(current == organization),
        _ => Err(Error::Malformed),
    }
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let org = numeric(collection)?;
    let expected = numeric(id)?;
    let data = http.fetch(http.get(&["tickets", id])?).await?;
    clean(&data)?;
    let ticket = &data["ticket"];
    if number(ticket, "id")? != expected {
        return Err(Error::Malformed);
    }
    if active(ticket, org)? {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(v: &Value, collection: &str) -> Result<Document> {
    if !active(v, numeric(collection)?)? {
        return Err(Error::Denied);
    }
    let id = id(v)?;
    let title = format!("#{id} {}", v["subject"].as_str().unwrap_or("(no subject)"));
    let text = v["description"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Malformed)?;
    let updated = string(v, "updated_at")?;
    Ok(Document {
        id,
        collection: collection.into(),
        revision: revision(&[updated, &title, text]),
        title,
        text: text.into(),
        updated_at: Some(timestamp(updated)?),
        url: source_url(v, "url"),
        access: Access::Revalidate,
    })
}
