use super::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::fmt::Write;

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = http.fetch(http.get(&["calls"])?).await?;
    record_sync::clean(&data)?;
    if !data["calls"].is_array() {
        return Err(Error::Malformed);
    }
    Ok(Page {
        items: vec![Collection {
            id: "calls".into(),
            name: "Visible Gong calls".into(),
        }],
        next: None,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    if collection != "calls" {
        return Err(Error::InvalidInput);
    }
    let page = scan_window::Window::open("gong:1:", collection, cursor)?
        .read(|c| async move { listing(http, c.as_deref()).await })
        .await?;
    let calls = page
        .items
        .into_iter()
        .map(|item| item.row)
        .collect::<Vec<_>>();
    Ok(Page {
        items: transcripts(http, &calls).await?,
        next: page.next,
    })
}

fn records(data: &Value) -> Result<Option<&str>> {
    record_sync::clean(data)?;
    if let Some(records) = data.get("records") {
        record_sync::clean(records)?;
    }
    match data.pointer("/records/cursor") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if validate_cursor(Some(s)).is_ok() => Ok(Some(s)),
        _ => Err(Error::Malformed),
    }
}

async fn listing(http: &Transport, cursor: Option<&str>) -> Result<Page<record_sync::PageRef>> {
    let mut req = http.get(&["calls"])?;
    if let Some(c) = cursor {
        req = req.query(&[("cursor", c)]);
    }
    let mut data = http.fetch(req).await?;
    let next = records(&data)?.map(str::to_owned);
    if next.is_some() && next.as_deref() == cursor {
        return Err(Error::CursorExpired);
    }
    let items = match data["calls"].take() {
        Value::Array(a) if a.len() <= 100 => a,
        _ => return Err(Error::Malformed),
    };
    record_sync::references(Page { items, next }, cursor, |v| {
        record_sync::clean(&v)?;
        let id = string(&v, "id")?.to_owned();
        check_id(&id).map_err(|_| Error::Malformed)?;
        let started = string(&v, "started")?;
        timestamp(started)?;
        Ok(record_sync::PageRef {
            id,
            version: revision(&[started, string(&v, "title")?]),
            row: v,
        })
    })
}

async fn metadata(http: &Transport, collection: &str, id: &str) -> Result<Value> {
    if collection != "calls" {
        return Err(Error::InvalidInput);
    }
    let mut data = http.fetch(http.get(&["calls", id])?).await?;
    record_sync::clean(&data)?;
    if data.get("call") == Some(&Value::Null) {
        return Err(Error::Missing);
    }
    record_sync::clean(&data["call"])?;
    if data["call"]["id"] != id {
        return Err(Error::Denied);
    }
    Ok(data["call"].take())
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    // Call visibility cannot establish transcript availability or deletion.
    metadata(http, collection, id).await?;
    Err(Error::CursorExpired)
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let call = metadata(http, collection, id).await?;
    transcripts(http, std::slice::from_ref(&call))
        .await?
        .pop()
        .ok_or(Error::Missing)
}

async fn transcripts(http: &Transport, calls: &[Value]) -> Result<Vec<Document>> {
    if calls.is_empty() {
        return Ok(Vec::new());
    }
    let mut references = BTreeMap::new();
    for call in calls {
        let id = string(call, "id")?;
        check_id(id).map_err(|_| Error::Malformed)?;
        if references.insert(id, call).is_some() {
            return Err(Error::Malformed);
        }
    }
    let ids = references.keys().copied().collect::<Vec<_>>();
    let req = http
        .post(&["calls", "transcript"])?
        .json(&json!({"filter":{"callIds":ids}}));
    let data = http.fetch(req).await?;
    if records(&data)?.is_some() {
        return Err(Error::ResponseTooLarge);
    }
    let rows = data["callTranscripts"]
        .as_array()
        .filter(|a| a.len() <= calls.len())
        .ok_or(Error::Malformed)?;
    let mut items = Vec::new();
    for row in rows {
        record_sync::clean(row)?;
        let id = string(row, "callId")?;
        let call = references.remove(id).ok_or(Error::Denied)?;
        let title = string(call, "title")?;
        let started = string(call, "started")?;
        let mut text = String::new();
        for segment in row["transcript"].as_array().ok_or(Error::Malformed)? {
            record_sync::clean(segment)?;
            for s in segment["sentences"].as_array().ok_or(Error::Malformed)? {
                record_sync::clean(s)?;
                let start = s["start"].as_u64().ok_or(Error::Malformed)?;
                let end = s["end"]
                    .as_u64()
                    .filter(|n| *n >= start)
                    .ok_or(Error::Malformed)?;
                writeln!(&mut text, "[{start}-{end} ms] {}", string(s, "text")?)
                    .map_err(|_| Error::Malformed)?;
            }
        }
        if text.is_empty() {
            return Err(Error::Unavailable);
        }
        items.push(Document {
            id: id.into(),
            collection: "calls".into(),
            title: title.into(),
            revision: revision(&[started, title, &text]),
            text,
            url: None,
            updated_at: Some(timestamp(started)?),
            access: Access::Revalidate,
        });
    }
    Ok(items)
}
