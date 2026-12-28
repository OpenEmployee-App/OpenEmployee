use super::*;

fn offset(cursor: Option<&str>) -> Result<u32> {
    cursor
        .unwrap_or("0")
        .parse()
        .map_err(|_| Error::InvalidInput)
}

async fn folder(http: &Transport, id: Option<&str>, paging: Option<(u32, u32)>) -> Result<Value> {
    let mut req = match id {
        None => http.get(&["fs", "Shared"])?,
        Some(f) => http.get(&["fs", "ids", "folder", f])?,
    };
    req = match paging {
        None => req.query(&[("list_content", "false")]),
        Some((start, count)) => req
            .query(&[("list_content", "true")])
            .query(&[("count", count), ("offset", start)]),
    };
    let row = http.fetch(req).await?;
    object::complete(&row)?;
    let path = object::absolute(string(&row, "path")?)?;
    if path != "/Shared" && !path.starts_with("/Shared/") {
        return Err(Error::Denied);
    }
    if id.is_some_and(|i| row["folder_id"] != i) || row["is_folder"] != true {
        return Err(Error::Denied);
    }
    Ok(row)
}

fn next(row: &Value, start: u32, count: u32) -> Result<Option<String>> {
    let total = ["folders", "files"].iter().try_fold(0usize, |n, k| {
        let a = row[*k].as_array().ok_or(Error::Malformed)?;
        Ok::<_, Error>(n + a.len())
    })?;
    if total > count as usize {
        return Err(Error::Malformed);
    }
    Ok(if total == count as usize {
        Some(
            start
                .checked_add(count)
                .ok_or(Error::Malformed)?
                .to_string(),
        )
    } else {
        None
    })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let start = offset(cursor)?;
    let row = folder(http, None, Some((start, 100))).await?;
    if row["path"] != "/Shared" {
        return Err(Error::Denied);
    }
    let next = next(&row, start, 100)?;
    let mut items = Vec::new();
    if start == 0 {
        items.push(Collection {
            id: string(&row, "folder_id")?.into(),
            name: "Shared".into(),
        });
    }
    for dir in row["folders"].as_array().ok_or(Error::Malformed)? {
        items.push(Collection {
            id: string(dir, "folder_id")?.into(),
            name: string(dir, "name")?.into(),
        });
    }
    Ok(Page { items, next })
}
async fn metadata(http: &Transport, id: &str) -> Result<Value> {
    let row = http.fetch(http.get(&["fs", "ids", "file", id])?).await?;
    object::complete(&row)?;
    if row["group_id"] != id {
        return Err(Error::Malformed);
    }
    Ok(row)
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let selected = folder(http, Some(collection), None).await?;
    let path = string(&selected, "path")?;
    let scope = revision(&[http.endpoint().as_str(), collection, path]);
    let page = scan_window::Window::open("egnyte:1:", &scope, cursor)?
        .read(|token| async move {
            let start = offset(token.as_deref())?;
            let row = folder(http, Some(collection), Some((start, 4))).await?;
            if row["path"] != path {
                return Err(Error::CursorExpired);
            }
            let next = next(&row, start, 4)?;
            let mut items = Vec::new();
            for (kind, key) in [("folders", "folder_id"), ("files", "group_id")] {
                for entry in row[kind].as_array().ok_or(Error::Malformed)? {
                    if entry
                        .get(if key == "folder_id" {
                            "group_id"
                        } else {
                            "folder_id"
                        })
                        .is_some()
                    {
                        return Err(Error::Malformed);
                    }
                    string(entry, key)?;
                    items.push(entry.clone());
                }
            }
            object::snapshot(Page { items, next }, |row| {
                let kind = if row.get("folder_id").is_some() {
                    "folder_id"
                } else {
                    "group_id"
                };
                let id = string(row, kind)?;
                check_id(id).map_err(|_| Error::Malformed)?;
                Ok(format!("{kind}:{id}"))
            })
        })
        .await?;
    let mut items = Vec::new();
    for item in &page.items {
        let f = &item.row;
        if f.get("group_id").is_some() && object::text_extension(string(f, "name")?) {
            items.push(document(http, collection, path, f).await?);
        }
    }
    if folder(http, Some(collection), None).await?["path"] != path {
        return Err(Error::Unavailable);
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let root = folder(http, Some(collection), None).await?;
    let path = string(&root, "path")?;
    let row = metadata(http, id).await?;
    let file = object::absolute(string(&row, "path")?)?;
    let (parent, name) = file.rsplit_once('/').ok_or(Error::Malformed)?;
    if name != string(&row, "name")? || row["is_folder"] == true {
        return Err(Error::Malformed);
    }
    string(&row, "entry_id")?;
    if folder(http, Some(collection), None).await?["path"] != path {
        return Err(Error::CursorExpired);
    }
    if parent != path || !object::text_extension(name) {
        return Ok(());
    }
    Err(Error::CursorExpired)
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let root = folder(http, Some(collection), None).await?;
    let path = string(&root, "path")?;
    let doc = document(http, collection, path, &metadata(http, id).await?).await?;
    if folder(http, Some(collection), None).await?["path"] != path {
        return Err(Error::Unavailable);
    }
    Ok(doc)
}

async fn document(http: &Transport, collection: &str, root: &str, row: &Value) -> Result<Document> {
    let id = string(row, "group_id")?;
    let version = string(row, "entry_id")?;
    let title = string(row, "name")?;
    if !object::text_extension(title) {
        return Err(Error::Unsupported);
    }
    if title.contains('/') || row["path"] != format!("{root}/{title}") {
        return Err(Error::Denied);
    }
    let text = http
        .text(http.get(&["fs-content", "ids", "file", id])?)
        .await?;
    let current = metadata(http, id).await?;
    if current["path"] != row["path"] || current["entry_id"] != version || current["name"] != title
    {
        return Err(Error::Unavailable);
    }
    let updated = DateTime::parse_from_rfc2822(string(&current, "last_modified")?)
        .map_err(|_| Error::Malformed)?;
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[version, title, &text]),
        text,
        url: None,
        updated_at: Some(updated.with_timezone(&Utc)),
        access: Access::Revalidate,
    })
}
