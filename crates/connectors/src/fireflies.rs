use super::*;
use serde_json::json;
use std::fmt::Write;

const FIELDS: &str = "id title dateString sentences { start_time end_time text }";

async fn load(http: &Transport, query: &str, variables: Value) -> Result<Value> {
    let mut result = http
        .fetch(
            http.post(&["graphql"])?
                .json(&json!({"query":query,"variables":variables})),
        )
        .await?;
    if result
        .get("errors")
        .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err(Error::Denied);
    }
    if let Some(obj) = result.as_object_mut() {
        obj.remove("errors");
    }
    record_sync::clean(&result)?;
    record_sync::clean(&result["data"])?;
    record_sync::clean(&result["data"]["user"])?;
    Ok(result["data"].take())
}

fn identity(value: &Value, collection: &str) -> Result<()> {
    if value["user"]["user_id"] != collection {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = load(http, "query Owner { user { user_id } }", json!({})).await?;
    Ok(Page {
        items: vec![Collection {
            id: string(&data["user"], "user_id")?.into(),
            name: "Visible Fireflies transcripts".into(),
        }],
        next: None,
    })
}

pub(super) async fn list(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    if query.is_none() {
        return scan_window::Window::open("fireflies:1:", collection, cursor)?
            .read(|c| async move { page(http, collection, None, c.as_deref()).await })
            .await;
    }
    page(http, collection, query, cursor).await
}

async fn page(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let skip = cursor
        .unwrap_or("0")
        .parse::<i32>()
        .ok()
        .filter(|n| *n >= 0)
        .ok_or(Error::InvalidInput)?;
    let (params, filter, vars) = if let Some(q) = query {
        if q.chars().count() > 255 {
            return Err(Error::InvalidInput);
        }
        (
            ", $keyword: String!",
            ", keyword: $keyword, scope: \"all\"",
            json!({"skip":skip,"keyword":q}),
        )
    } else {
        ("", "", json!({"skip":skip}))
    };
    let op = format!(
        "query Meetings($skip: Int!{params}) {{ user {{ user_id }} transcripts(limit: 4, skip: $skip{filter}) {{ {FIELDS} }} }}"
    );
    let data = load(http, &op, vars).await?;
    identity(&data, collection)?;
    let rows = data["transcripts"]
        .as_array()
        .filter(|a| a.len() <= 4)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|v| document(v, collection))
        .collect::<Result<_>>()?;
    let next = if rows.len() == 4 {
        Some(skip.checked_add(4).ok_or(Error::Malformed)?.to_string())
    } else {
        None
    };
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let data = load(
        http,
        "query MeetingScope($id: String!) { user { user_id } transcript(id: $id) { id } }",
        json!({"id":id}),
    )
    .await?;
    identity(&data, collection)?;
    match data.get("transcript") {
        Some(Value::Null) => Err(Error::Missing),
        Some(v) => {
            record_sync::clean(v)?;
            if string(v, "id")? != id {
                return Err(Error::Malformed);
            }
            Err(Error::CursorExpired)
        }
        None => Err(Error::Malformed),
    }
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let op = format!(
        "query Meeting($id: String!) {{ user {{ user_id }} transcript(id: $id) {{ {FIELDS} }} }}"
    );
    let data = load(http, &op, json!({"id":id})).await?;
    identity(&data, collection)?;
    if data["transcript"].is_null() {
        return Err(Error::Missing);
    }
    document(&data["transcript"], collection)
}

fn document(v: &Value, collection: &str) -> Result<Document> {
    record_sync::clean(v)?;
    check_id(string(v, "id")?).map_err(|_| Error::Malformed)?;
    let title = string(v, "title")?;
    let mut text = String::new();
    for sentence in v["sentences"].as_array().ok_or(Error::Malformed)? {
        record_sync::clean(sentence)?;
        let start = sentence["start_time"]
            .as_f64()
            .filter(|n| *n >= 0.)
            .ok_or(Error::Malformed)?;
        let end = sentence["end_time"]
            .as_f64()
            .filter(|n| *n >= start)
            .ok_or(Error::Malformed)?;
        writeln!(text, "[{start:.3}-{end:.3}] {}", string(sentence, "text")?)
            .map_err(|_| Error::Malformed)?;
    }
    if text.is_empty() {
        return Err(Error::Unavailable);
    }
    let date = string(v, "dateString")?;
    Ok(Document {
        id: string(v, "id")?.into(),
        collection: collection.into(),
        revision: revision(&[date, title, &text]),
        title: title.into(),
        text,
        url: None,
        updated_at: Some(timestamp(date)?),
        access: Access::Revalidate,
    })
}
