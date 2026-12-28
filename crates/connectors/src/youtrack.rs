use super::*;
const FIELDS: &str = "id,idReadable,summary,description,updated,project(id)";

fn database_id(id: &str) -> Result<&str> {
    let Some((kind, n)) = id.split_once('-') else {
        return Err(Error::InvalidInput);
    };
    if ![kind, n]
        .into_iter()
        .all(|s| s.parse::<u64>().is_ok_and(|n| n.to_string() == s))
    {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}

fn identity(v: &Value) -> Result<&str> {
    record_sync::clean(v)?;
    database_id(string(v, "id")?).map_err(|_| Error::Malformed)
}

async fn rows(
    http: &Transport,
    path: &[&str],
    fields: &str,
    cursor: Option<&str>,
) -> Result<Page<Value>> {
    let skip = cursor
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| Error::InvalidInput)?;
    let request = http.get(path)?.query(&[
        ("fields", fields),
        ("$top", "50"),
        ("$skip", &skip.to_string()),
    ]);
    let items = match http.fetch(request).await? {
        Value::Array(a) if a.len() <= 50 => a,
        _ => return Err(Error::Malformed),
    };
    let next = if items.len() == 50 {
        Some(skip.checked_add(50).ok_or(Error::Malformed)?.to_string())
    } else {
        None
    };
    Ok(Page { items, next })
}
pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = rows(http, &["admin", "projects"], "id,name", cursor).await?;
    let items = page
        .items
        .iter()
        .map(|v| {
            Ok(Collection {
                id: identity(v)?.into(),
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
) -> Result<Page<LocatedDocument>> {
    database_id(collection)?;
    scan_window::Window::open("youtrack:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, c.as_deref()).await })
        .await
}
async fn page(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<LocatedDocument>> {
    let page = rows(
        http,
        &["admin", "projects", collection, "issues"],
        FIELDS,
        cursor,
    )
    .await?;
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
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<LocatedDocument> {
    database_id(collection)?;
    database_id(id)?;
    let row = http
        .fetch(http.get(&["issues", id])?.query(&[("fields", FIELDS)]))
        .await?;
    document(&row, collection)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    database_id(collection)?;
    let request = http
        .get(&["issues", database_id(id)?])?
        .query(&[("fields", "id,project(id)")]);
    let row = http.fetch(request).await?;
    if identity(&row)? != id {
        return Err(Error::Malformed);
    }
    if identity(&row["project"])? == collection {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(v: &Value, collection: &str) -> Result<LocatedDocument> {
    if identity(&v["project"])? != collection {
        return Err(Error::Denied);
    }
    let key = string(v, "idReadable")?;
    let title = format!("{key} {}", string(v, "summary")?);
    let text = match v.get("description") {
        Some(Value::String(s)) if !s.contains('\0') => s,
        Some(Value::Null) => "",
        _ => return Err(Error::Malformed),
    };
    let updated = v["updated"].as_i64().ok_or(Error::Malformed)?;
    record_sync::issue(
        key,
        Document {
            id: identity(v)?.into(),
            collection: collection.into(),
            revision: revision(&[&updated.to_string(), &title, text]),
            title,
            text: text.into(),
            url: None,
            updated_at: Some(DateTime::from_timestamp_millis(updated).ok_or(Error::Malformed)?),
            access: Access::Revalidate,
        },
    )
}
