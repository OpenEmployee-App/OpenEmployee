use super::*;
use serde_json::json;

fn accepted(v: &Value) -> Result<()> {
    record_sync::clean(v)?;
    if v["result"] != "success" {
        return Err(Error::Denied);
    }
    Ok(())
}
fn number(s: &str) -> Result<u64> {
    s.parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == s)
        .ok_or(Error::InvalidInput)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = http
        .fetch(http.get(&["users", "me", "subscriptions"])?)
        .await?;
    accepted(&data)?;
    let rows = data["subscriptions"]
        .as_array()
        .filter(|rows| rows.len() <= 1000)
        .ok_or(Error::Malformed)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut items = vec![];
    for row in rows {
        record_sync::clean(row)?;
        let id = record_sync::number(row, "stream_id")?;
        if !seen.insert(id) {
            return Err(Error::Malformed);
        }
        if let Some(flag) = row.get("is_archived")
            && flag.as_bool().ok_or(Error::Malformed)?
        {
            continue;
        }
        items.push(Collection {
            id: id.to_string(),
            name: string(row, "name")?.into(),
        });
    }
    Ok(Page { items, next: None })
}

async fn joined(http: &Transport, collection: &str) -> Result<Vec<Collection>> {
    let page = match discover(http, None).await {
        Err(Error::Missing) => return Err(Error::Denied),
        result => result?,
    };
    if !page.items.iter().any(|item| item.id == collection) {
        return Err(Error::Denied);
    }
    Ok(page.items)
}

pub(super) async fn list(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    number(collection)?;
    let window = if query.is_some() {
        None
    } else {
        Some(scan_window::Window::open("zulip:1:", collection, cursor)?)
    };
    joined(http, collection).await?;
    let page = if let Some(w) = window {
        w.read(|c| async move { messages(http, collection, None, c.as_deref()).await })
            .await?
    } else {
        messages(http, collection, query, cursor).await?
    };
    joined(http, collection).await?;
    Ok(page)
}

async fn messages(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let channel = number(collection)?;
    let mut narrow = vec![json!({"operator":"channel","operand":channel})];
    if let Some(q) = query {
        narrow.push(json!({"operator":"search","operand":q}));
    }
    if let Some(c) = cursor {
        number(c)?;
    }
    let narrow = serde_json::to_string(&narrow).map_err(|_| Error::InvalidInput)?;
    let req = http.get(&["messages"])?.query(&[
        ("narrow", narrow.as_str()),
        ("anchor", cursor.unwrap_or("newest")),
        ("num_before", "50"),
        ("num_after", "0"),
        ("include_anchor", "false"),
        ("apply_markdown", "false"),
    ]);
    let data = http.fetch(req).await?;
    accepted(&data)?;
    let rows = data["messages"]
        .as_array()
        .filter(|rows| rows.len() <= 50)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|row| document(row, collection))
        .collect::<Result<Vec<_>>>()?;
    let mut prior = 0;
    let bound = cursor.map(number).transpose()?.unwrap_or(u64::MAX);
    for item in &items {
        let id = number(&item.id)?;
        if id <= prior || id >= bound {
            return Err(if cursor.is_some() {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
        prior = id;
    }
    let next = if data["found_oldest"].as_bool().ok_or(Error::Malformed)? {
        None
    } else {
        let oldest = items.first().ok_or(Error::Malformed)?;
        Some(oldest.id.clone())
    };
    Ok(Page { items, next })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let (message, _) = checked_message(http, collection, id).await?;
    document(&message, collection)
}

async fn checked_message(
    http: &Transport,
    collection: &str,
    id: &str,
) -> Result<(Value, Vec<Collection>)> {
    number(collection)?;
    let expected = number(id)?;
    joined(http, collection).await?;
    let mut data = http
        .fetch(
            http.get(&["messages", id])?
                .query(&[("apply_markdown", "false")]),
        )
        .await?;
    accepted(&data)?;
    let memberships = joined(http, collection).await?;
    let message = data["message"].take();
    if record_sync::number(&message, "id")? != expected {
        return Err(Error::Malformed);
    }
    Ok((message, memberships))
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let (row, subscriptions) = checked_message(http, collection, id).await?;
    let current = channel(&row)?;
    if current == number(collection)? {
        return Err(Error::CursorExpired);
    }
    let destination = current.to_string();
    if !subscriptions.iter().any(|s| s.id == destination) {
        return Err(Error::Denied);
    }
    Ok(())
}

fn channel(v: &Value) -> Result<u64> {
    record_sync::clean(v)?;
    if v["type"] != "stream" {
        return Err(Error::Denied);
    }
    record_sync::number(v, "stream_id")
}

fn document(v: &Value, collection: &str) -> Result<Document> {
    if channel(v)? != number(collection)? {
        return Err(Error::Denied);
    }
    let id = v["id"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?
        .to_string();
    let title = v["subject"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or("Zulip message");
    let text = string(v, "content")?;
    let created = v["timestamp"]
        .as_i64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?;
    let updated = match v.get("last_edit_timestamp") {
        None | Some(Value::Null) => created,
        Some(t) => t
            .as_i64()
            .filter(|n| *n >= created)
            .ok_or(Error::Malformed)?,
    };
    Ok(Document {
        id,
        collection: collection.into(),
        title: title.into(),
        text: text.into(),
        revision: revision(&[&updated.to_string(), title, text]),
        updated_at: Some(DateTime::from_timestamp(updated, 0).ok_or(Error::Malformed)?),
        url: None,
        access: Access::Revalidate,
    })
}
