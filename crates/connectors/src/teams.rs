use super::*;

fn complete(data: &Value) -> Result<()> {
    if data.get("error").is_some()
        || data.get("errors").is_some()
        || data.get("@odata.deltaLink").is_some()
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

fn rows(data: &Value) -> Result<&[Value]> {
    complete(data)?;
    if data.get("@odata.nextLink").is_some() {
        return Err(Error::ResponseTooLarge);
    }
    let rows = data["value"]
        .as_array()
        .filter(|a| a.len() <= 1000)
        .ok_or(Error::Malformed)?;
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        complete(row)?;
        let id = string(row, "id")?;
        check_id(id).map_err(|_| Error::Malformed)?;
        if id.contains('|') || !seen.insert(id) {
            return Err(Error::Malformed);
        }
    }
    Ok(rows)
}

fn ids(collection: &str) -> Result<(&str, &str)> {
    let (team, channel) = collection.split_once('|').ok_or(Error::InvalidInput)?;
    if channel.contains('|') {
        return Err(Error::InvalidInput);
    }
    check_id(team)?;
    check_id(channel)?;
    Ok((team, channel))
}

async fn channels(http: &Transport, team: &str) -> Result<Value> {
    http.fetch(
        http.get(&["teams", team, "channels"])?
            .query(&[("$select", "id,displayName")]),
    )
    .await
}

// A delegated token can outlast membership. Discovery at setup does not
// establish current access, and a partial membership list proves nothing.
async fn joined(http: &Transport, collection: &str) -> Result<()> {
    let (team, channel) = ids(collection)?;
    let teams = http.fetch(http.get(&["me", "joinedTeams"])?).await?;
    if !rows(&teams)?.iter().any(|v| v["id"] == team) {
        return Err(Error::Denied);
    }
    let selected = channels(http, team).await?;
    if !rows(&selected)?.iter().any(|v| v["id"] == channel) {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let data = http.fetch(http.get(&["me", "joinedTeams"])?).await?;
    let mut teams = rows(&data)?
        .iter()
        .map(|t| Ok((string(t, "id")?, string(t, "displayName")?)))
        .collect::<Result<Vec<_>>>()?;
    teams.sort_unstable();
    let mut pending = teams
        .iter()
        .filter(|(id, _)| cursor.is_none_or(|c| *id > c));
    let Some(&(team, name)) = pending.next() else {
        return Ok(Page {
            items: vec![],
            next: None,
        });
    };
    let channels = channels(http, team).await?;
    let items = rows(&channels)?
        .iter()
        .map(|ch| {
            let id = format!("{team}|{}", string(ch, "id")?);
            check_id(&id)
                .and_then(|_| ids(&id))
                .map_err(|_| Error::Malformed)?;
            Ok(Collection {
                id,
                name: format!("{name}: {}", string(ch, "displayName")?),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: pending.next().map(|_| team.into()),
    })
}

fn next_token(data: &Value, expected: &url::Url, cursor: Option<&str>) -> Result<Option<String>> {
    let Some(link) = data.get("@odata.nextLink") else {
        return Ok(None);
    };
    let link =
        url::Url::parse(link.as_str().ok_or(Error::Malformed)?).map_err(|_| Error::Malformed)?;
    if link.origin() != expected.origin()
        || link.path() != expected.path()
        || link.fragment().is_some()
        || !link.username().is_empty()
        || link.password().is_some()
    {
        return Err(Error::Malformed);
    }
    let mut next = None;
    let mut top = false;
    for (k, v) in link.query_pairs() {
        match k.as_ref() {
            "$skiptoken" if next.is_none() && validate_cursor(Some(&v)).is_ok() => {
                if Some(v.as_ref()) == cursor {
                    return Err(Error::CursorExpired);
                }
                next = Some(v.into_owned())
            }
            "$top" if !top && v == "25" => top = true,
            _ => return Err(Error::Malformed),
        }
    }
    next.map(Some).ok_or(Error::Malformed)
}

const PREFIX: &str = "teams:1:";

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let window = scan_window::Window::open(PREFIX, collection, cursor)?;
    joined(http, collection).await?;
    let page = window
        .read(|token| async move { messages(http, collection, token.as_deref()).await })
        .await?;
    joined(http, collection).await?;
    Ok(page)
}

async fn messages(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let (team, channel) = ids(collection)?;
    let path = ["teams", team, "channels", channel, "messages"];
    let mut request = http.get(&path)?.query(&[("$top", "25")]);
    if let Some(token) = cursor {
        request = request.query(&[("$skiptoken", token)]);
    }
    let data = if cursor.is_some() {
        http.fetch_continuation(request, |v| {
            matches!(
                v["error"]["code"].as_str(),
                Some(
                    "InvalidSkipToken" | "InvalidPageToken" | "DirectoryPageTokenNotFoundException"
                )
            )
        })
        .await?
    } else {
        http.fetch(request).await?
    };
    complete(&data)?;
    let next = next_token(&data, &http.url(&path)?, cursor)?;
    let rows = data["value"]
        .as_array()
        .filter(|a| a.len() <= 25)
        .ok_or(Error::Malformed)?;
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        if !seen.insert(string(row, "id")?) {
            return Err(if cursor.is_some() {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
        if let Some(message) = message(http, collection, row)? {
            items.push(message);
        }
    }
    Ok(Page { items, next })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let (team, channel) = ids(collection)?;
    joined(http, collection).await?;
    let row = http
        .fetch(http.get(&["teams", team, "channels", channel, "messages", id])?)
        .await?;
    joined(http, collection).await?;
    if row["id"] != id {
        return Err(Error::Malformed);
    }
    message(http, collection, &row)?.ok_or(Error::Missing)
}

fn coordinates(collection: &str, row: &Value) -> Result<()> {
    complete(row)?;
    let (team, channel) = ids(collection)?;
    if row["channelIdentity"]["teamId"] != team || row["channelIdentity"]["channelId"] != channel {
        return Err(Error::Denied);
    }
    check_id(string(row, "id")?).map_err(|_| Error::Malformed)?;
    if !row["deletedDateTime"].is_null() {
        timestamp(string(row, "deletedDateTime")?)?;
    }
    if !row["replyToId"].is_null() {
        check_id(string(row, "replyToId")?).map_err(|_| Error::Malformed)?;
    }
    string(row, "messageType")?;
    Ok(())
}

impl Client {
    /// A different channel, reply or 404 cannot prove that this root
    /// was deleted. Ask only for the identity and deletion fields.
    pub async fn verify_teams_departure(&self, collection: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "teams" {
            return Err(Error::Unsupported);
        }
        let (team, channel) = ids(collection)?;
        check_id(id)?;
        let http = &client.http;
        joined(http, collection).await?;
        let row = http
            .fetch(
                http.get(&["teams", team, "channels", channel, "messages", id])?
                    .query(&[(
                        "$select",
                        "id,channelIdentity,messageType,replyToId,deletedDateTime",
                    )]),
            )
            .await?;
        joined(http, collection).await?;
        coordinates(collection, &row)?;
        if row["id"] != id
            || row["messageType"] != "message"
            || row.get("replyToId") != Some(&Value::Null)
            || row.get("deletedDateTime").is_none()
        {
            return Err(Error::Malformed);
        }
        if row["deletedDateTime"].is_null() {
            return Err(Error::CursorExpired);
        }
        Ok(())
    }
}

fn message(http: &Transport, collection: &str, row: &Value) -> Result<Option<Document>> {
    coordinates(collection, row)?;
    if !row["deletedDateTime"].is_null()
        || row["messageType"] != "message"
        || !row["replyToId"].is_null()
    {
        return Ok(None);
    }
    let id = string(row, "id")?;
    let content = row["body"]["content"].as_str().ok_or(Error::Malformed)?;
    let text = match string(&row["body"], "contentType")? {
        "html" => html::visible(content)?,
        "text" => content.to_owned(),
        _ => return Err(Error::Malformed),
    };
    http.check_text(&text)?;
    let title = row["subject"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Teams message");
    let updated = string(row, "lastModifiedDateTime")?;
    Ok(Some(Document {
        id: id.into(),
        revision: revision(&[updated, title, &text]),
        title: title.into(),
        collection: collection.into(),
        text,
        url: source_url(row, "webUrl"),
        updated_at: Some(timestamp(updated)?),
        access: Access::Revalidate,
    }))
}
