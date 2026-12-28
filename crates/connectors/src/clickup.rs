use super::*;

fn workspace(id: &str) -> Result<&str> {
    if !id
        .parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == id)
    {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}

fn task_id(id: &str) -> Result<&str> {
    if id.is_empty() || id.len() > 1536 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}

fn location(row: &Value) -> Result<(&str, &str, bool)> {
    record_sync::clean(row)?;
    let id = task_id(string(row, "id")?).map_err(|_| Error::Malformed)?;
    let team = workspace(string(row, "team_id")?).map_err(|_| Error::Malformed)?;
    let archived = row["archived"].as_bool().ok_or(Error::Malformed)?;
    Ok((id, team, archived))
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = http.fetch(http.get(&["team"])?).await?;
    record_sync::clean(&data)?;
    let rows = data["teams"]
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|v| {
            record_sync::clean(v)?;
            Ok(Collection {
                id: workspace(string(v, "id")?)
                    .map_err(|_| Error::Malformed)?
                    .into(),
                name: string(v, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page { items, next: None })
}
pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    workspace(collection)?;
    scan_window::Window::open("clickup:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, c.as_deref()).await })
        .await
}
async fn page(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let page = cursor
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| Error::InvalidInput)?;
    let req = http
        .get(&["team", collection, "task"])?
        .query(&[("include_closed", "true"), ("page", &page.to_string())]);
    let data = http.fetch(req).await?;
    record_sync::clean(&data)?;
    let rows = data["tasks"]
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or(Error::Malformed)?;
    let more = match data.get("last_page") {
        Some(Value::Bool(v)) => !*v,
        None => rows.len() == 100,
        _ => return Err(Error::Malformed),
    };
    let next = if more {
        if rows.is_empty() {
            return Err(Error::Malformed);
        }
        Some(page.checked_add(1).ok_or(Error::Malformed)?.to_string())
    } else {
        None
    };
    let items = rows
        .iter()
        .map(|r| document(r, collection))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    workspace(collection)?;
    document(
        &http.fetch(http.get(&["task", task_id(id)?])?).await?,
        collection,
    )
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    workspace(collection)?;
    // This endpoint has no field selector. Only inspect identity and scope.
    let row = http.fetch(http.get(&["task", task_id(id)?])?).await?;
    let (actual, team, archived) = location(&row)?;
    if actual != id {
        return Err(Error::Malformed);
    }
    if team == collection && !archived {
        return Err(Error::CursorExpired);
    }
    Ok(())
}
fn document(v: &Value, collection: &str) -> Result<Document> {
    let (id, team, archived) = location(v)?;
    if team != collection || archived {
        return Err(Error::Denied);
    }
    let title = string(v, "name")?;
    let desc = v["description"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Malformed)?;
    let text = format!("{}\n{desc}", string(&v["status"], "status")?);
    let updated = string(v, "date_updated")?;
    let millis = updated.parse().map_err(|_| Error::Malformed)?;
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        revision: revision(&[updated, title, &text]),
        title: title.into(),
        text,
        url: source_url(v, "url"),
        updated_at: Some(DateTime::from_timestamp_millis(millis).ok_or(Error::Malformed)?),
        access: Access::Revalidate,
    })
}
