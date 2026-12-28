use super::*;

async fn list(
    http: &Transport,
    path: &[&str],
    cursor: Option<&str>,
    cards: bool,
) -> Result<Page<Value>> {
    let mut req = http.get(path)?;
    if cards {
        req = req.query(&[("cardDetail", "FULL")]);
    }
    if let Some(token) = cursor {
        req = req.query(&[("token", token)]);
    }
    let (data, header) = http.fetch_header(req, "link").await?;
    let items = match data {
        Value::Array(a) if a.len() <= if cards { 50 } else { 110 } => a,
        _ => return Err(Error::Malformed),
    };
    let next = if let Some(raw) = header {
        let (target, rel) = raw.split_once('>').ok_or(Error::Malformed)?;
        if !matches!(rel.trim(), "; rel=\"next-page\"" | "; rel=\"next\"") {
            return Err(Error::Malformed);
        }
        let target = target
            .trim()
            .strip_prefix('<')
            .ok_or(Error::Malformed)?
            .trim();
        let url = url::Url::parse(target).map_err(|_| Error::Malformed)?;
        let expected = http.url(path)?;
        if url.origin() != expected.origin()
            || url.path() != expected.path()
            || url.password().is_some()
            || !url.username().is_empty()
            || url.fragment().is_some()
        {
            return Err(Error::Malformed);
        }
        let mut token = None;
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "token" if Some(v.as_ref()) == cursor => return Err(Error::CursorExpired),
                "token"
                    if token.is_none()
                        && Some(v.as_ref()) != cursor
                        && validate_cursor(Some(&v)).is_ok() =>
                {
                    token = Some(v.into_owned())
                }
                "cardDetail" if cards && v == "FULL" => (),
                _ => return Err(Error::Malformed),
            }
        }
        Some(token.ok_or(Error::Malformed)?)
    } else {
        None
    };
    Ok(Page { items, next })
}
pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = list(http, &["folders"], cursor, false).await?;
    let items = page
        .items
        .iter()
        .map(|r| {
            Ok(Collection {
                id: string(r, "id")?.into(),
                name: string(r, "title")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: page.next,
    })
}
pub(super) async fn scan(
    http: &Transport,
    folder: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    scan_window::Window::open("guru:1:", folder, cursor)?
        .read(|c| async move { cards(http, folder, c.as_deref()).await })
        .await
}

async fn cards(http: &Transport, folder: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let page = list(http, &["folders", folder, "items"], cursor, true).await?;
    let mut items = Vec::new();
    for row in &page.items {
        record_sync::clean(row)?;
        match string(row, "type")? {
            "folder" => continue,
            "card" => (),
            _ => return Err(Error::Malformed),
        }
        let archived = row["archived"].as_bool().ok_or(Error::Malformed)?;
        if !archived && row["shareStatus"] != "PRIVATE" {
            items.push(document(http, row, folder)?);
        }
    }
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next: page.next,
    })
}
pub(super) async fn read(http: &Transport, folder: &str, id: &str) -> Result<Document> {
    let row = http.fetch(http.get(&["cards", id])?).await?;
    document(http, &row, folder)
}
fn membership(row: &Value, folder: &str) -> Result<bool> {
    record_sync::clean(row)?;
    check_id(string(row, "id")?).map_err(|_| Error::Malformed)?;
    if row.get("type").is_some_and(|s| s != "card")
        || !matches!(row["shareStatus"].as_str(), Some("TEAM" | "PUBLIC"))
    {
        return Err(Error::Denied);
    }
    let archived = row["archived"].as_bool().ok_or(Error::Malformed)?;
    let mut boards = std::collections::BTreeSet::new();
    for board in row["boards"].as_array().ok_or(Error::Malformed)? {
        record_sync::clean(board)?;
        let id = string(board, "id")?;
        if check_id(id).is_err() || !boards.insert(id) {
            return Err(Error::Malformed);
        }
    }
    if boards.is_empty() && !archived {
        return Err(Error::Denied);
    }
    Ok(!archived && boards.contains(folder))
}

pub(super) async fn departure(http: &Transport, folder: &str, id: &str) -> Result<()> {
    let card = http.fetch(http.get(&["cards", id])?).await?;
    if card["id"] != id {
        return Err(Error::Malformed);
    }
    if membership(&card, folder)? {
        return Err(Error::CursorExpired);
    }
    if card["archived"] == false {
        // A shared card can remain readable through a second folder.
        // A missing board alone may mean the original folder was revoked.
        let source = match http.fetch(http.get(&["folders", folder])?).await {
            Err(Error::Missing) => return Err(Error::Denied),
            other => other?,
        };
        record_sync::clean(&source)?;
        if source["id"] != folder || source.get("archived").is_some_and(|v| v != false) {
            return Err(Error::Denied);
        }
    }
    Ok(())
}

fn document(http: &Transport, row: &Value, folder: &str) -> Result<Document> {
    if !membership(row, folder)? {
        return Err(Error::Denied);
    }
    let title = string(row, "preferredPhrase")?;
    let content = string(row, "content")?;
    let text = html::visible(content)?;
    http.check_text(&text)?;
    let updated = string(row, "lastModified")?;
    Ok(Document {
        id: string(row, "id")?.into(),
        collection: folder.into(),
        title: title.into(),
        revision: revision(&[updated, title, content]),
        text,
        url: None,
        updated_at: Some(timestamp(updated)?),
        access: Access::Revalidate,
    })
}
