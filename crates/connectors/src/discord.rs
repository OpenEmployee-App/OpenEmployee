use super::*;

fn snowflake(id: &str) -> Result<u64> {
    id.parse()
        .ok()
        .filter(|n: &u64| *n > 0 && n.to_string() == id)
        .ok_or(Error::InvalidInput)
}
fn scope(http: &Transport, id: &str) -> Result<()> {
    snowflake(id)?;
    if !http.url(&[])?.path().ends_with(&format!("/channels/{id}")) {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let (collection, _) = channel(http).await?;
    Ok(Page {
        items: vec![collection],
        next: None,
    })
}

async fn channel(http: &Transport) -> Result<(Collection, String)> {
    let data = match http.fetch(http.get(&[])?).await {
        Err(Error::Missing) => return Err(Error::Denied),
        result => result?,
    };
    record_sync::clean(&data)?;
    let id = string(&data, "id")?;
    scope(http, id)?;
    if !matches!(data["type"].as_u64(), Some(0 | 5)) || !data["guild_id"].is_string() {
        return Err(Error::Denied);
    }
    let guild = string(&data, "guild_id")?;
    snowflake(guild).map_err(|_| Error::Malformed)?;
    Ok((
        Collection {
            id: id.into(),
            name: string(&data, "name")?.into(),
        },
        guild.into(),
    ))
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    scope(http, collection)?;
    let (_, guild) = channel(http).await?;
    let binding = revision(&[collection, &guild]);
    let expected = guild.as_str();
    let page = scan_window::Window::open("discord:1:", &binding, cursor)?
        .read(|c| async move { messages(http, collection, expected, c.as_deref()).await })
        .await?;
    if channel(http).await?.1 != guild {
        return Err(Error::Denied);
    }
    Ok(page)
}

async fn messages(
    http: &Transport,
    collection: &str,
    guild: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let mut req = http.get(&["messages"])?.query(&[("limit", "50")]);
    let mut before = u64::MAX;
    if let Some(c) = cursor {
        before = snowflake(c)?;
        req = req.query(&[("before", c)]);
    }
    let data = http.fetch(req).await?;
    let messages = data
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    let mut items = Vec::new();
    for v in messages {
        if v.get("guild_id").is_some_and(|id| id != guild) {
            return Err(Error::Denied);
        }
        let n = snowflake(string(v, "id")?).map_err(|_| Error::Malformed)?;
        if n >= before {
            return Err(if cursor.is_some() {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
        before = n;
        if let Some(doc) = message(v, collection)? {
            items.push(doc);
        }
    }
    Ok(Page {
        items,
        next: (messages.len() == 50).then(|| before.to_string()),
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let row = checked_message(http, collection, id).await?;
    message(&row, collection)?.ok_or(Error::Missing)
}

async fn checked_message(http: &Transport, collection: &str, id: &str) -> Result<Value> {
    scope(http, collection)?;
    snowflake(id)?;
    let (_, guild) = channel(http).await?;
    let data = http.fetch(http.get(&["messages", id])?).await?;
    if channel(http).await?.1 != guild {
        return Err(Error::Denied);
    }
    if data.get("guild_id").is_some_and(|g| g != guild.as_str()) {
        return Err(Error::Denied);
    }
    if data["id"] != id {
        return Err(Error::Malformed);
    }
    Ok(data)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let row = checked_message(http, collection, id).await?;
    if message(&row, collection)?.is_some() {
        return Err(Error::CursorExpired);
    }
    // A bare empty string can also be withheld message content. Require
    // positive attachment and edit evidence, not just a missing text body.
    if row["edited_timestamp"].is_null()
        || row["attachments"].as_array().is_none_or(|a| a.is_empty())
    {
        return Err(Error::Denied);
    }
    Ok(())
}

fn message(v: &Value, collection: &str) -> Result<Option<Document>> {
    record_sync::clean(v)?;
    if v["channel_id"] != collection {
        return Err(Error::Denied);
    }
    let id = string(v, "id")?;
    let created = string(v, "timestamp")?;
    let modified = match v.get("edited_timestamp") {
        None | Some(Value::Null) => created,
        Some(Value::String(t)) => t,
        _ => return Err(Error::Malformed),
    };
    if timestamp(modified)? < timestamp(created)? {
        return Err(Error::Malformed);
    }
    let content = v["content"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Malformed)?;
    if content.is_empty() {
        let mut present = false;
        for field in ["attachments", "embeds"] {
            if let Some(rows) = v.get(field) {
                for item in rows.as_array().ok_or(Error::Malformed)? {
                    record_sync::clean(item)?;
                    if field == "attachments" {
                        snowflake(string(item, "id")?).map_err(|_| Error::Malformed)?;
                    }
                    present = true;
                }
            }
        }
        if present {
            return Ok(None);
        }
        return Err(Error::Denied);
    }
    Ok(Some(Document {
        id: id.into(),
        collection: collection.into(),
        title: format!("Discord message {id}"),
        revision: revision(&[modified, content]),
        text: content.into(),
        updated_at: Some(timestamp(modified)?),
        url: None,
        access: Access::Revalidate,
    }))
}
