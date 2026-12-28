use super::*;
use base64::{
    Engine,
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
};

fn complete(data: &Value) -> Result<()> {
    if data.get("error").is_some() || data.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    Ok(())
}

fn label_id(value: &str) -> Result<()> {
    check_id(value)?;
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

fn membership(data: &Value, id: &str, label: &str) -> Result<bool> {
    complete(data)?;
    if string(data, "id")? != id {
        return Err(Error::Malformed);
    }
    let labels = data["labelIds"]
        .as_array()
        .filter(|v| v.len() <= 10_000)
        .ok_or(Error::Malformed)?;
    let mut seen = std::collections::BTreeSet::new();
    for value in labels {
        let name = value.as_str().ok_or(Error::Malformed)?;
        label_id(name).map_err(|_| Error::Malformed)?;
        if !seen.insert(name) {
            return Err(Error::Malformed);
        }
    }
    // Gmail normally excludes Spam and Trash, even if another label
    // remains. Direct reads must stay inside the selected listing.
    Ok(seen.contains(label)
        && (matches!(label, "SPAM" | "TRASH")
            || (!seen.contains("SPAM") && !seen.contains("TRASH"))))
}

impl Client {
    /// Only an exact message with explicit, current labels can confirm
    /// departure. A missing message can also mean lost mailbox access.
    pub async fn verify_gmail_departure(&self, label: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "google.gmail" {
            return Err(Error::Unsupported);
        }
        label_id(label)?;
        check_id(id)?;
        let request = client
            .http
            .get(&["users", "me", "messages", id])?
            .query(&[("format", "minimal"), ("fields", "id,labelIds")]);
        let row = client.http.fetch(request).await?;
        if membership(&row, id, label)? {
            return Err(Error::CursorExpired);
        }
        Ok(())
    }
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = http.fetch(http.get(&["users", "me", "labels"])?).await?;
    complete(&data)?;
    let rows = data["labels"]
        .as_array()
        .filter(|a| a.len() <= 10000)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|r| {
            complete(r)?;
            let id = string(r, "id")?;
            label_id(id).map_err(|_| Error::Malformed)?;
            Ok(Collection {
                id: id.into(),
                name: string(r, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page { items, next: None })
}

pub(super) async fn list(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    label_id(collection)?;
    let mut request = http
        .get(&["users", "me", "messages"])?
        .query(&[("labelIds", collection), ("maxResults", "8")]);
    if matches!(collection, "SPAM" | "TRASH") {
        request = request.query(&[("includeSpamTrash", "true")]);
    }
    if let Some(query) = query {
        if query.contains(['"', '\\']) {
            return Err(Error::InvalidInput);
        }
        request = request.query(&[("q", format!("\"{query}\""))]);
    }
    let data = if let Some(cursor) = cursor {
        request = request.query(&[("pageToken", cursor)]);
        http.fetch_continuation(request, drive::rejected_page_token)
            .await?
    } else {
        http.fetch(request).await?
    };
    complete(&data)?;
    let next = match data.get("nextPageToken") {
        None => None,
        Some(Value::String(c)) if Some(c.as_str()) == cursor => return Err(Error::CursorExpired),
        Some(Value::String(c)) if validate_cursor(Some(c)).is_ok() => Some(c.clone()),
        _ => return Err(Error::Malformed),
    };
    let rows = match data.get("messages") {
        None if data["resultSizeEstimate"] == 0 && next.is_none() => {
            return Ok(Page {
                items: vec![],
                next: None,
            });
        }
        Some(Value::Array(a)) if a.len() <= 8 => a,
        _ => return Err(Error::Malformed),
    };
    // Validate the whole page before fetching even the first message.
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        complete(row)?;
        let id = string(row, "id")?;
        check_id(id).map_err(|_| Error::Malformed)?;
        if !seen.insert(id) {
            return Err(if cursor.is_some() {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
    }
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(read(http, collection, string(row, "id")?).await?);
    }
    Ok(Page { items, next })
}

fn header<'a>(v: &'a Value, name: &str) -> Option<&'a str> {
    v["headers"].as_array()?.iter().find(|h| {
        h["name"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case(name))
    })?["value"]
        .as_str()
}

fn content(v: &Value, depth: u8) -> Result<String> {
    if depth > 16 {
        return Err(Error::Malformed);
    }
    if v["filename"].as_str().is_some_and(|s| !s.is_empty())
        || header(v, "Content-Disposition")
            .is_some_and(|h| h.trim().to_ascii_lowercase().starts_with("attachment"))
        || v["body"].get("attachmentId").is_some()
    {
        return Ok(String::new());
    }
    let mime = string(v, "mimeType")?.to_ascii_lowercase();
    if mime.starts_with("multipart/") {
        let parts = v["parts"].as_array().ok_or(Error::Malformed)?;
        let mut text = Vec::new();
        for part in parts {
            let body = content(part, depth + 1)?;
            if !body.is_empty() {
                if mime == "multipart/alternative" && part["mimeType"] == "text/plain" {
                    return Ok(body);
                }
                text.push(body);
            }
        }
        return Ok(if mime == "multipart/alternative" {
            text.pop().unwrap_or_default()
        } else {
            text.join("\n")
        });
    }
    if !matches!(mime.as_str(), "text/plain" | "text/html") {
        return Ok(String::new());
    }
    if v["body"]["size"] == 0 {
        return Ok(String::new());
    }
    let data = string(&v["body"], "data")?;
    let bytes = URL_SAFE_NO_PAD
        .decode(data)
        .or_else(|_| URL_SAFE.decode(data))
        .map_err(|_| Error::Malformed)?;
    if v["body"]["size"].as_u64() != Some(bytes.len() as u64) {
        return Err(Error::Malformed);
    }
    let text = String::from_utf8(bytes).map_err(|_| Error::Malformed)?;
    if mime == "text/html" {
        html::visible(&text)
    } else {
        Ok(text)
    }
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    label_id(collection)?;
    let request = http
        .get(&["users", "me", "messages", id])?
        .query(&[("format", "full")]);
    let row = http.fetch(request).await?;
    if !membership(&row, id, collection)? {
        return Err(Error::Denied);
    }
    let payload = &row["payload"];
    let title = header(payload, "Subject")
        .filter(|s| !s.is_empty())
        .unwrap_or("(no subject)");
    let text = content(payload, 0)?;
    http.check_text(&text)?;
    let when = string(&row, "internalDate")?
        .parse()
        .map_err(|_| Error::Malformed)?;
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[string(&row, "historyId")?, title, &text]),
        text,
        updated_at: Some(DateTime::from_timestamp_millis(when).ok_or(Error::Malformed)?),
        url: None,
        access: Access::Revalidate,
    })
}
