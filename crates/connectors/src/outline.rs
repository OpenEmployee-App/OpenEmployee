use super::*;
use serde_json::json;

fn checked(v: &Value) -> Result<()> {
    if v["ok"] == false {
        return Err(Error::Denied);
    }
    if v.get("ok").is_some_and(|ok| ok != true) {
        return Err(Error::Malformed);
    }
    record_sync::clean(v)
}

async fn page(
    http: &Transport,
    op: &str,
    mut body: Value,
    cursor: Option<&str>,
) -> Result<Page<Value>> {
    let start = cursor
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| Error::InvalidInput)?;
    body["offset"] = start.into();
    body["limit"] = 25.into();
    let mut response = http.fetch(http.post(&[op])?.json(&body)).await?;
    checked(&response)?;
    let Value::Array(items) = response["data"].take() else {
        return Err(Error::Malformed);
    };
    let pagination = &response["pagination"];
    record_sync::clean(pagination)?;
    if pagination.get("limit").is_some_and(|limit| limit != 25) {
        return Err(Error::Malformed);
    }
    if items.len() > 25 || pagination["offset"].as_u64() != Some(start.into()) {
        return Err(Error::Malformed);
    }
    let end = start
        .checked_add(items.len() as u32)
        .ok_or(Error::Malformed)?;
    let more = match pagination.get("total") {
        Some(v) => {
            let total = v.as_u64().ok_or(Error::Malformed)?;
            // Outline computes nextPath from offset + limit before counting
            // results. It is present even on empty and final pages.
            if total < u64::from(end) {
                return Err(Error::Malformed);
            }
            total > u64::from(end)
        }
        None => items.len() == 25 || pagination["nextPath"].is_string(),
    };
    if more && items.is_empty() {
        return Err(Error::Malformed);
    }
    Ok(Page {
        items,
        next: more.then(|| end.to_string()),
    })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = page(http, "collections.list", json!({}), cursor).await?;
    let items = page
        .items
        .iter()
        .filter(|r| r["archivedAt"].is_null() && r["deletedAt"].is_null())
        .map(|r| {
            let id = string(r, "id")?;
            check_id(id).map_err(|_| Error::Malformed)?;
            Ok(Collection {
                id: id.into(),
                name: string(r, "name")?.into(),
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
    if query.is_some() {
        return documents(http, collection, query, cursor).await;
    }
    scan_window::Window::open("outline:1:", collection, cursor)?
        .read(|c| async move { documents(http, collection, None, c.as_deref()).await })
        .await
}

async fn documents(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let mut body = json!({"collectionId":collection,"statusFilter":["published"]});
    let op = if let Some(q) = query {
        body["query"] = q.into();
        "documents.search"
    } else {
        "documents.list"
    };
    let page = page(http, op, body, cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| {
            record_sync::clean(v)?;
            document(
                http,
                collection,
                if query.is_some() { &v["document"] } else { v },
            )
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next: page.next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    document(http, collection, &info(http, id).await?)
}

async fn info(http: &Transport, id: &str) -> Result<Value> {
    let mut result = http
        .fetch(http.post(&["documents.info"])?.json(&json!({"id":id})))
        .await?;
    checked(&result)?;
    if result["data"]["id"] != id {
        return Err(Error::Malformed);
    }
    Ok(result["data"].take())
}

fn in_scope(v: &Value, collection: &str) -> Result<bool> {
    record_sync::clean(v)?;
    let current = string(v, "collectionId")?;
    check_id(current).map_err(|_| Error::Malformed)?;
    let mut archived = false;
    for name in ["archivedAt", "deletedAt"] {
        if let Some(value) = v.get(name).filter(|v| !v.is_null()) {
            timestamp(value.as_str().ok_or(Error::Malformed)?)?;
            archived = true;
        }
    }
    if archived {
        return Ok(false);
    }
    timestamp(v["publishedAt"].as_str().ok_or(Error::Denied)?)?;
    Ok(current == collection)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    if in_scope(&info(http, id).await?, collection)? {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(http: &Transport, collection: &str, v: &Value) -> Result<Document> {
    if !in_scope(v, collection)? {
        return Err(Error::Denied);
    }
    let id = string(v, "id")?;
    check_id(id).map_err(|_| Error::Malformed)?;
    let title = string(v, "title")?;
    let text = v["text"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Malformed)?;
    let rev = v["revision"].as_u64().ok_or(Error::Malformed)?;
    let origin = http.url(&[])?;
    let url = v["path"]
        .as_str()
        .or_else(|| v["url"].as_str())
        .and_then(|s| origin.join(s).ok())
        .filter(|url| {
            url.origin() == origin.origin()
                && url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
        })
        .map(Into::into);
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        text: text.into(),
        revision: revision(&[&rev.to_string(), title, text]),
        updated_at: Some(timestamp(string(v, "updatedAt")?)?),
        url,
        access: Access::Revalidate,
    })
}
