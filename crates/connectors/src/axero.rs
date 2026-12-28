use super::*;
use std::collections::BTreeMap;

fn checked(data: &Value) -> Result<()> {
    record_sync::clean(data)?;
    if let Some(flag) = data.get("IsError")
        && flag.as_bool().ok_or(Error::Malformed)?
    {
        return Err(Error::Denied);
    }
    Ok(())
}

async fn listing(
    http: &Transport,
    space: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Value>> {
    let n = numeric_page(cursor)?;
    let mut req = http.get(&["content", "list"])?.query(&[
        ("EntityType", "9"),
        ("SortColumn", "DateUpdated"),
        ("SortOrder", "1"),
        ("StartPage", &n.to_string()),
        ("PageLength", "25"),
        ("WithComments", "false"),
        ("LogView", "false"),
    ]);
    if let Some(id) = space {
        forum::number(id)?;
        req = req.query(&[("SpaceID", id)]);
    }
    let mut data = http.fetch(req).await?;
    checked(&data)?;
    let total = data["TotalRecords"].as_u64().ok_or(Error::Malformed)?;
    let items = match data["ResponseData"].take() {
        Value::Array(a) if a.len() <= 25 => a,
        _ => return Err(Error::Malformed),
    };
    let more = total > u64::from(n) * 25;
    let start = u64::from(n - 1) * 25;
    if total < start || items.len() as u64 != (total - start).min(25) {
        return Err(if cursor.is_some() {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    Ok(Page {
        items,
        next: more.then(|| (n + 1).to_string()),
    })
}

fn published(row: &Value) -> Result<bool> {
    record_sync::clean(row)?;
    let mut active = row["EntityType"] == 9 && row["StatusID"] == 1;
    for key in ["IsDeleted", "IsDraft"] {
        if let Some(field) = row.get(key) {
            active &= !field.as_bool().ok_or(Error::Malformed)?;
        }
    }
    Ok(active)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = listing(http, None, cursor).await?;
    let mut spaces = BTreeMap::new();
    for row in &page.items {
        if !published(row)? {
            continue;
        }
        let id = forum::id(row, "SpaceID")?;
        spaces.insert(id, string(row, "SpaceName")?.to_owned());
    }
    let items = spaces
        .into_iter()
        .map(|(id, name)| Collection { id, name })
        .collect();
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
    forum::number(collection)?;
    scan_window::Window::open("axero:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, c.as_deref()).await })
        .await
}

async fn page(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let page = listing(http, Some(collection), cursor).await?;
    let items = page
        .items
        .iter()
        .map(|r| document(http, r, collection))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next: page.next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    forum::number(collection)?;
    document(http, &content(http, id).await?, collection)
}

async fn content(http: &Transport, id: &str) -> Result<Value> {
    forum::number(id)?;
    let mut data = http
        .fetch(http.get(&["content", id])?.query(&[("LogView", "false")]))
        .await?;
    checked(&data)?;
    let row = data["ResponseData"].take();
    if forum::id(&row, "ContentID")? != id {
        return Err(Error::Malformed);
    }
    Ok(row)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    forum::number(collection)?;
    let row = content(http, id).await?;
    let active = published(&row)?;
    let space = forum::id(&row, "SpaceID")?;
    if row["EntityType"] != 9 || row["IsDraft"] == true {
        return Err(Error::Denied);
    }
    if row["IsDeleted"] == true {
        return Ok(());
    }
    if !active {
        return Err(Error::Denied);
    }
    if space == collection {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(http: &Transport, v: &Value, collection: &str) -> Result<Document> {
    if !published(v)? || forum::id(v, "SpaceID")? != collection {
        return Err(Error::Denied);
    }
    let title = string(v, "ContentTitle")?;
    let raw = string(v, "ContentBody")?;
    let text = html::visible(raw)?;
    http.check_text(&text)?;
    let updated = string(v, "DateUpdated")?;
    Ok(Document {
        id: forum::id(v, "ContentID")?,
        title: title.into(),
        collection: collection.into(),
        revision: revision(&[updated, title, raw]),
        text,
        url: source_url(v, "ContentURL"),
        updated_at: timestamp(updated).ok(),
        access: Access::Revalidate,
    })
}
