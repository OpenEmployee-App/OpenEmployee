use super::*;
use serde_json::json;

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let mut req = http.get(&["dataset"])?.query(&[("limit", "50")]);
    if let Some(c) = cursor {
        req = req.query(&[("starting_after", c)]);
    }
    let data = http.fetch(req).await?;
    record_sync::clean(&data)?;
    let rows = data["objects"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|row| {
            Ok(Collection {
                id: string(row, "id")?.into(),
                name: string(row, "name")?.into(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let next = if items.len() == 50 {
        Some(items.last().ok_or(Error::Malformed)?.id.clone())
    } else {
        None
    };
    Ok(Page { items, next })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    scan_window::Window::open("braintrust:1:", collection, cursor)?
        .read(|c| async move { events(http, collection, c.as_deref()).await })
        .await
}

async fn events(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let mut body = json!({"limit":50});
    if let Some(c) = cursor {
        body["cursor"] = c.into();
    }
    let data = http
        .fetch(http.post(&["dataset", collection, "fetch"])?.json(&body))
        .await?;
    record_sync::clean(&data)?;
    let rows = data["events"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    let next = match data.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if Some(s.as_str()) == cursor => return Err(Error::CursorExpired),
        Some(Value::String(s))
            if validate_cursor(Some(s)).is_ok() && Some(s.as_str()) != cursor =>
        {
            Some(s.clone())
        }
        _ => return Err(Error::Malformed),
    };
    let items = rows
        .iter()
        .map(|r| {
            record_sync::clean(r)?;
            if r["dataset_id"] != collection || r.get("_deleted").is_some_and(|d| d != false) {
                return Err(Error::Denied);
            }
            let id = string(r, "id")?;
            check_id(id).map_err(|_| Error::Malformed)?;
            let title = format!("Dataset row {id}");
            let input = r.get("input").ok_or(Error::Malformed)?;
            let text = json!({"input":input,"expected":r["expected"]}).to_string();
            Ok(Document {
                id: id.into(),
                collection: collection.into(),
                title,
                revision: revision(&[string(r, "_xact_id")?, &text]),
                text,
                url: None,
                updated_at: Some(timestamp(string(r, "created")?)?),
                access: Access::Revalidate,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let mut cursor = None;
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..10 {
        let page = events(http, collection, cursor.as_deref()).await?;
        if page.next.as_ref().is_some_and(|v| !seen.insert(v.clone())) {
            return Err(Error::CursorExpired);
        }
        if let Some(row) = page.items.into_iter().find(|r| r.id == id) {
            return Ok(row);
        }
        if page.next.is_none() {
            return Err(Error::Missing);
        }
        cursor = page.next;
    }
    Err(Error::ResponseTooLarge)
}
