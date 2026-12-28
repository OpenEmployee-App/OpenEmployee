use super::*;
use serde_json::json;
use std::collections::BTreeSet;

fn scope(value: &str) -> Result<(&str, &str)> {
    let (instance, language) = value.split_once('|').ok_or(Error::InvalidInput)?;
    if instance.is_empty()
        || language.is_empty()
        || language.len() > 32
        || !language
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::InvalidInput);
    }
    Ok((instance, language))
}

fn instance(v: &Value) -> Result<&str> {
    record_sync::clean(v)?;
    let id = if v["instance"].is_object() {
        record_sync::clean(&v["instance"])?;
        string(&v["instance"], "id")
    } else {
        string(v, "instance")
    }?;
    if id.contains('|') || check_id(id).is_err() {
        return Err(Error::Malformed);
    }
    Ok(id)
}

async fn list(
    http: &Transport,
    selection: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Value>> {
    let mut body = json!({"status":["LIVE"],"maxResults":25,"sortOrder":["-updatedAt"],"fields":"items(uid,instance,status,title),cursor,more"});
    if let Some(col) = selection {
        let (instance, lang) = scope(col)?;
        body["instanceId"] = json!([instance]);
        body["lang"] = json!([lang]);
        body["fields"] =
            "items(uid,instance,status,title,template,properties,updatedAt,link),cursor,more"
                .into();
    }
    if let Some(token) = cursor {
        body["cursor"] = token.into();
    }
    let mut data = http
        .fetch(http.post(&["content", "list"])?.json(&body))
        .await?;
    record_sync::clean(&data)?;
    let next = if data["more"].as_bool().ok_or(Error::Malformed)? {
        let token = string(&data, "cursor")?;
        if Some(token) == cursor {
            return Err(Error::CursorExpired);
        }
        if validate_cursor(Some(token)).is_err() {
            return Err(Error::Malformed);
        }
        Some(token.into())
    } else {
        None
    };
    let items = match data["items"].take() {
        Value::Array(a) if a.len() <= 25 => a,
        _ => return Err(Error::Malformed),
    };
    if items.is_empty() && next.is_some() {
        return Err(Error::Malformed);
    }
    Ok(Page { items, next })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = list(http, None, cursor).await?;
    let mut pairs = BTreeSet::new();
    for row in page.items.iter().filter(|r| r["status"] == "LIVE") {
        let id = instance(row)?;
        if let Some(titles) = row["title"].as_object() {
            for language in titles.keys() {
                let key = format!("{id}|{language}");
                if scope(&key).is_ok() {
                    pairs.insert(key);
                }
            }
        } else if row["title"].is_string() {
            pairs.insert(format!("{id}|en"));
        }
        if pairs.len() > 1000 {
            return Err(Error::ResponseTooLarge);
        }
    }
    Ok(Page {
        items: pairs
            .into_iter()
            .map(|id| Collection {
                name: id.replace('|', " / "),
                id,
            })
            .collect(),
        next: page.next,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    scope(collection)?;
    scan_window::Window::open("lumapps:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, c.as_deref()).await })
        .await
}

async fn page(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let page = list(http, Some(collection), cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| document(http, v, collection))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next: page.next,
    })
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let (_, lang) = scope(collection)?;
    document(http, &content(http, id, lang).await?, collection)
}

async fn content(http: &Transport, id: &str, lang: &str) -> Result<Value> {
    let req = http
        .get(&["content", "get"])?
        .query(&[("uid", id), ("lang", lang)]);
    let row = http.fetch(req).await?;
    if row["uid"] != id {
        return Err(Error::Malformed);
    }
    Ok(row)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let (selected, lang) = scope(collection)?;
    let row = content(http, id, lang).await?;
    let actual = instance(&row)?;
    if row.get("lang").is_some_and(|l| l != lang)
        || localized(&row["title"], lang, row["lang"] == lang).is_none()
    {
        return Err(Error::Missing);
    }
    match row["status"].as_str() {
        Some("LIVE") if actual == selected => Err(Error::CursorExpired),
        Some("LIVE" | "ARCHIVED" | "DELETED") => Ok(()),
        _ => Err(Error::Denied),
    }
}

fn localized<'a>(v: &'a Value, lang: &str, explicit: bool) -> Option<&'a str> {
    v.as_str()
        .filter(|_| explicit || lang == "en")
        .or_else(|| v.get(lang)?.as_str())
        .filter(|s| !s.is_empty() && !s.contains('\0'))
}

// Traverse only body-bearing widgets; never flatten author profiles, settings,
// alternate locales or URLs into a document.
fn widgets(v: &Value, lang: &str, explicit: bool, out: &mut Vec<String>, depth: u8) -> Result<()> {
    if depth > 24 {
        return Err(Error::Malformed);
    }
    if let Some(items) = v.as_array() {
        for child in items {
            widgets(child, lang, explicit, out, depth + 1)?;
        }
    }
    if let Some(node) = v.as_object() {
        if let Some(flag) = node.get("hidden")
            && flag.as_bool().ok_or(Error::Malformed)?
        {
            return Ok(());
        }
        for (key, value) in node {
            match key.as_str() {
                "html" | "body" | "content" | "longText" | "text" | "value" => {
                    if let Some(s) = localized(value, lang, explicit) {
                        let text = html::visible(s)?;
                        if !text.trim().is_empty() {
                            out.push(text);
                        }
                    }
                }
                "components" | "cells" | "widgets" | "properties" | "rows" | "columns"
                | "children" | "template" => widgets(value, lang, explicit, out, depth + 1)?,
                _ => (),
            }
        }
    }
    Ok(())
}

fn document(http: &Transport, row: &Value, collection: &str) -> Result<Document> {
    let (selected, lang) = scope(collection)?;
    if row["status"] != "LIVE"
        || instance(row)? != selected
        || row.get("lang").is_some_and(|l| l != lang)
    {
        return Err(Error::Denied);
    }
    check_id(string(row, "uid")?).map_err(|_| Error::Malformed)?;
    let explicit = row["lang"] == lang;
    let title = localized(&row["title"], lang, explicit).ok_or(Error::Missing)?;
    let mut lines = Vec::new();
    widgets(&row["template"], lang, explicit, &mut lines, 0)?;
    if lines.is_empty() {
        widgets(&row["properties"], lang, explicit, &mut lines, 0)?;
    }
    if lines.is_empty() {
        return Err(Error::Unsupported);
    }
    let text = lines.join("\n");
    http.check_text(&text)?;
    let when = row["updatedAt"].to_string();
    let updated_at = match &row["updatedAt"] {
        Value::String(s) => timestamp(s).ok(),
        v => v.as_i64().and_then(|ts| {
            if ts > 100_000_000_000 {
                DateTime::from_timestamp_millis(ts)
            } else {
                DateTime::from_timestamp(ts, 0)
            }
        }),
    };
    Ok(Document {
        id: string(row, "uid")?.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[&when, title, &text]),
        text,
        url: source_url(row, "link"),
        updated_at: Some(updated_at.ok_or(Error::Malformed)?),
        access: Access::Revalidate,
    })
}
