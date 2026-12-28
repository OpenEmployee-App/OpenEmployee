use super::*;
const FIELDS: &str = "gid,name,notes,modified_at,permalink_url,projects.gid,completed";

fn gid(row: &Value) -> Result<&str> {
    record_sync::clean(row)?;
    let id = string(row, "gid")?;
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        || check_id(id).is_err()
    {
        return Err(Error::Malformed);
    }
    Ok(id)
}

fn member(row: &Value, collection: &str) -> Result<bool> {
    let projects = row["projects"].as_array().ok_or(Error::Malformed)?;
    let mut seen = std::collections::BTreeSet::new();
    for project in projects {
        if !seen.insert(gid(project)?) {
            return Err(Error::Malformed);
        }
    }
    Ok(seen.contains(collection))
}

async fn rows(
    http: &Transport,
    req: reqwest::RequestBuilder,
    cursor: Option<&str>,
) -> Result<Page<Value>> {
    let mut req = req.query(&[("limit", "50")]);
    if let Some(c) = cursor {
        req = req.query(&[("offset", c)]);
    }
    let mut data = http.fetch(req).await?;
    record_sync::clean(&data)?;
    let items = match data["data"].take() {
        Value::Array(a) if a.len() <= 50 => a,
        _ => return Err(Error::Malformed),
    };
    let next = match data.get("next_page") {
        Some(Value::Null) => None,
        Some(v) => {
            record_sync::clean(v)?;
            let token = string(v, "offset")?;
            if Some(token) == cursor {
                return Err(Error::CursorExpired);
            }
            if items.is_empty() || validate_cursor(Some(token)).is_err() {
                return Err(Error::Malformed);
            }
            Some(token.into())
        }
        None => return Err(Error::Malformed),
    };
    Ok(Page { items, next })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let req = http
        .get(&["projects"])?
        .query(&[("archived", "false"), ("opt_fields", "gid,name")]);
    let page = rows(http, req, cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| {
            Ok(Collection {
                id: gid(v)?.into(),
                name: string(v, "name")?.into(),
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
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    scan_window::Window::open("asana:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, c.as_deref()).await })
        .await
}

async fn page(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let req = http
        .get(&["projects", collection, "tasks"])?
        .query(&[("opt_fields", FIELDS)]);
    let page = rows(http, req, cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| document(v, collection))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next: page.next,
    })
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let result = http
        .fetch(http.get(&["tasks", id])?.query(&[("opt_fields", FIELDS)]))
        .await?;
    record_sync::clean(&result)?;
    document(&result["data"], collection)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let result = http
        .fetch(
            http.get(&["tasks", id])?
                .query(&[("opt_fields", "gid,projects.gid")]),
        )
        .await?;
    record_sync::clean(&result)?;
    let task = &result["data"];
    if gid(task)? != id {
        return Err(Error::Malformed);
    }
    if member(task, collection)? {
        return Err(Error::CursorExpired);
    }
    // A task may remain visible through another project after the
    // indexer loses the selected one. Confirm the source is still open.
    let project = http
        .fetch(
            http.get(&["projects", collection])?
                .query(&[("opt_fields", "gid,archived")]),
        )
        .await
        .map_err(|e| {
            if e == Error::Missing {
                Error::Denied
            } else {
                e
            }
        })?;
    record_sync::clean(&project)?;
    if gid(&project["data"])? != collection || project["data"]["archived"] != false {
        return Err(Error::Denied);
    }
    Ok(())
}

fn document(row: &Value, collection: &str) -> Result<Document> {
    if !member(row, collection)? {
        return Err(Error::Denied);
    }
    let title = string(row, "name")?;
    let notes = row["notes"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Malformed)?;
    let text = format!(
        "Completed: {}\n{notes}",
        row["completed"].as_bool().ok_or(Error::Malformed)?
    );
    let when = string(row, "modified_at")?;
    Ok(Document {
        id: gid(row)?.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[when, title, &text]),
        text,
        url: source_url(row, "permalink_url"),
        updated_at: Some(timestamp(when)?),
        access: Access::Revalidate,
    })
}
