//! User-token search only. Never permit a workspace-wide query to substitute
//! for a missing, renamed or inaccessible selected channel.
use super::*;

fn checked(value: Value) -> Result<Value> {
    if value["ok"] == true {
        if value.get("error").is_some() || value.get("errors").is_some() {
            return Err(Error::Malformed);
        }
        return Ok(value);
    }
    Err(match value["error"].as_str() {
        Some(
            "invalid_auth" | "token_revoked" | "missing_scope" | "not_in_channel"
            | "account_inactive" | "token_expired" | "not_authed",
        ) => Error::Denied,
        Some("channel_not_found" | "message_not_found") => Error::Missing,
        Some("invalid_cursor") => Error::CursorExpired,
        Some("ratelimited") => Error::Throttled {
            retry_after_seconds: None,
        },
        Some("internal_error" | "service_unavailable") => Error::Unavailable,
        _ => Error::Malformed,
    })
}

fn channel_id(id: &str) -> Result<()> {
    if !id.starts_with(['C', 'G'])
        || id.len() < 2
        || !id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

fn message_time(ts: &str) -> Result<DateTime<Utc>> {
    let (seconds, fraction) = ts.split_once('.').ok_or(Error::Malformed)?;
    if fraction.len() != 6 || !ts.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err(Error::Malformed);
    }
    let seconds = seconds.parse().map_err(|_| Error::Malformed)?;
    let micros = fraction.parse::<u32>().map_err(|_| Error::Malformed)?;
    DateTime::from_timestamp(seconds, micros * 1000).ok_or(Error::Malformed)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let mut request = http.get(&["users.conversations"])?.query(&[
        ("types", "public_channel,private_channel"),
        ("exclude_archived", "true"),
        ("limit", "100"),
    ]);
    if let Some(c) = cursor {
        request = request.query(&[("cursor", c)]);
    }
    let data = checked(http.fetch(request).await?)?;
    let channels = data["channels"]
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or(Error::Malformed)?;
    let items = channels
        .iter()
        .map(|row| {
            let id = string(row, "id")?;
            channel_id(id).map_err(|_| Error::Malformed)?;
            Ok(Collection {
                id: id.to_owned(),
                name: string(row, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    let next = match data.pointer("/response_metadata/next_cursor") {
        Some(Value::String(c)) if Some(c.as_str()) == cursor => return Err(Error::CursorExpired),
        Some(Value::String(c)) if validate_cursor(Some(c)).is_ok() => Some(c.clone()),
        Some(Value::String(c)) if c.is_empty() => None,
        None => None,
        _ => return Err(Error::Malformed),
    };
    Ok(Page { items, next })
}

async fn member_channel(http: &Transport, collection: &str) -> Result<String> {
    let info = checked(
        http.fetch(
            http.get(&["conversations.info"])?
                .query(&[("channel", collection)]),
        )
        .await?,
    )?;
    let channel = &info["channel"];
    if string(channel, "id")? != collection
        || channel["is_member"] != true
        || channel["is_archived"] != false
    {
        return Err(Error::Denied);
    }
    let name = string(channel, "name")?;
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(Error::Malformed);
    }
    Ok(name.to_owned())
}

pub(super) async fn search(
    http: &Transport,
    collection: &str,
    query: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    channel_id(collection)?;
    let page = numeric_page(cursor)?;
    if query.contains(['"', '\\']) {
        return Err(Error::InvalidInput);
    }
    let name = member_channel(http, collection).await?;
    let scoped = format!("in:{name} \"{query}\"");
    let request = http.get(&["search.messages"])?.query(&[
        ("query", scoped.as_str()),
        ("count", "20"),
        ("page", &page.to_string()),
    ]);
    let data = checked(http.fetch(request).await?)?;
    let messages = &data["messages"];
    let paging = &messages["paging"];
    if paging["page"].as_u64() != Some(page.into()) {
        return Err(Error::Malformed);
    }
    let pages = paging["pages"].as_u64().ok_or(Error::Malformed)?;
    let matches = messages["matches"]
        .as_array()
        .filter(|a| a.len() <= 20)
        .ok_or(Error::Malformed)?;
    if pages < u64::from(page) && !(page == 1 && pages == 0 && matches.is_empty()) {
        return Err(if cursor.is_some() {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for row in matches {
        if string(&row["channel"], "id")? != collection {
            return Err(Error::Denied);
        }
        if !root(row)? {
            continue;
        }
        if !seen.insert(string(row, "ts")?) {
            return Err(Error::Malformed);
        }
        items.push(document(collection, row)?);
    }
    if member_channel(http, collection).await? != name {
        return Err(Error::Denied);
    }
    Ok(Page {
        items,
        next: (pages > page as u64).then(|| (page + 1).to_string()),
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    channel_id(collection)?;
    message_time(id).map_err(|_| Error::InvalidInput)?;
    let name = member_channel(http, collection).await?;
    let req = http.get(&["conversations.history"])?.query(&[
        ("channel", collection),
        ("latest", id),
        ("oldest", id),
        ("inclusive", "true"),
        ("limit", "1"),
    ]);
    let data = checked(http.fetch(req).await?)?;
    let rows = data["messages"].as_array().ok_or(Error::Malformed)?;
    match rows.as_slice() {
        [] => Err(Error::Missing),
        [message] => {
            if message["ts"] != id {
                return Err(Error::Malformed);
            }
            if let Some(source) = message.get("channel")
                && source != collection
                && source["id"] != collection
            {
                return Err(Error::Denied);
            }
            if !root(message)? {
                return Err(Error::Missing);
            }
            if member_channel(http, collection).await? != name {
                return Err(Error::Denied);
            }
            document(collection, message)
        }
        _ => Err(Error::Malformed),
    }
}

fn root(row: &Value) -> Result<bool> {
    if row.get("error").is_some() || row.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    if row.get("type").is_some_and(|v| v != "message")
        || row.get("hidden").is_some_and(|v| v != false)
        || row.get("deleted_ts").is_some()
        || row.get("subtype").is_some_and(|v| {
            !matches!(
                v.as_str(),
                Some("bot_message" | "file_share" | "me_message")
            )
        })
    {
        return Ok(false);
    }
    let ts = string(row, "ts")?;
    message_time(ts)?;
    Ok(row.get("thread_ts").is_none_or(|thread| thread == ts))
}

fn document(collection: &str, row: &Value) -> Result<Document> {
    let id = string(row, "ts")?;
    let text = string(row, "text")?;
    let edited = row
        .pointer("/edited/ts")
        .and_then(Value::as_str)
        .unwrap_or(id);
    Ok(Document {
        id: id.to_owned(),
        revision: revision(&[id, edited, text]),
        title: format!("Slack message {id}"),
        collection: collection.into(),
        text: text.to_owned(),
        url: source_url(row, "permalink"),
        updated_at: Some(message_time(edited)?),
        access: Access::Transient,
    })
}
