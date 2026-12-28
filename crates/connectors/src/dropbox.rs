use super::*;
use serde_json::json;

fn stable(id: &str) -> Result<&str> {
    check_id(id)?;
    if !id.starts_with("id:") || id.len() <= 3 || !id.is_ascii() {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}
async fn page(
    http: &Transport,
    path: &str,
    cursor: Option<&str>,
    limit: usize,
) -> Result<Page<Value>> {
    let req = if let Some(c) = cursor {
        http.post(&["files", "list_folder", "continue"])?
            .json(&json!({"cursor":c}))
    } else {
        http.post(&["files", "list_folder"])?
            .json(&json!({"path":path,"recursive":false,"limit":limit}))
    };
    let mut data = if cursor.is_some() {
        http.fetch_conflict(req, |data| data["error"][".tag"] == "reset")
            .await?
    } else {
        http.fetch(req).await?
    };
    object::complete(&data)?;
    let next = if data["has_more"].as_bool().ok_or(Error::Malformed)? {
        let c = string(&data, "cursor")?;
        if Some(c) == cursor {
            return Err(Error::CursorExpired);
        }
        if validate_cursor(Some(c)).is_err() {
            return Err(Error::Malformed);
        }
        Some(c.into())
    } else {
        None
    };
    let items = match data["entries"].take() {
        Value::Array(a) if a.len() <= limit => a,
        _ => return Err(Error::Malformed),
    };
    Ok(Page { items, next })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = page(http, "", cursor, 100).await?;
    let items = page
        .items
        .iter()
        .filter(|r| r[".tag"] == "folder")
        .map(|v| {
            Ok(Collection {
                id: stable(string(v, "id")?)?.into(),
                name: string(v, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: page.next,
    })
}

async fn metadata(http: &Transport, id: &str) -> Result<Value> {
    let item = http
        .fetch(
            http.post(&["files", "get_metadata"])?
                .json(&json!({"path":stable(id)?})),
        )
        .await?;
    if item["id"] != id {
        return Err(Error::Malformed);
    }
    object::complete(&item)?;
    Ok(item)
}

async fn folder(http: &Transport, id: &str) -> Result<String> {
    let row = metadata(http, id).await?;
    if row[".tag"] != "folder" {
        return Err(Error::Denied);
    }
    Ok(object::absolute(string(&row, "path_lower")?)?.into())
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let root = folder(http, collection).await?;
    let scope = revision(&[http.endpoint().as_str(), collection, &root]);
    let listing = scan_window::Window::open("dropbox:1:", &scope, cursor)?
        .read(|token| async move {
            let listing = page(http, collection, token.as_deref(), 4).await?;
            object::snapshot(listing, |row| {
                if !matches!(string(row, ".tag")?, "file" | "folder") {
                    return Err(Error::Malformed);
                }
                Ok(stable(string(row, "id")?)
                    .map_err(|_| Error::Malformed)?
                    .to_owned())
            })
        })
        .await?;
    let mut items = Vec::new();
    for item in &listing.items {
        let row = &item.row;
        if row[".tag"] == "file" && object::text_extension(string(row, "name")?) {
            items.push(document(http, collection, &root, row).await?);
        }
    }
    if root != folder(http, collection).await? {
        return Err(Error::Unavailable);
    }
    Ok(Page {
        items,
        next: listing.next,
    })
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    stable(id)?;
    let root = folder(http, collection).await?;
    let row = metadata(http, id).await?;
    let doc = document(http, collection, &root, &row).await?;
    if root != folder(http, collection).await? {
        return Err(Error::Unavailable);
    }
    Ok(doc)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let root = folder(http, collection).await?;
    let current = metadata(http, id).await?;
    let parent = parent(&current)?;
    if root != folder(http, collection).await? {
        return Err(Error::CursorExpired);
    }
    if parent != root || !object::text_extension(string(&current, "name")?) {
        return Ok(());
    }
    Err(Error::CursorExpired)
}

fn parent(row: &Value) -> Result<&str> {
    if row[".tag"] != "file" || row["is_downloadable"] != true || !row["symlink_info"].is_null() {
        return Err(Error::Denied);
    }
    let path = object::absolute(string(row, "path_lower")?)?;
    let (parent, name) = path.rsplit_once('/').ok_or(Error::Malformed)?;
    if name != string(row, "name")?.to_lowercase() {
        return Err(Error::Malformed);
    }
    Ok(parent)
}
fn check(row: &Value, root: &str) -> Result<()> {
    if parent(row)? != root {
        return Err(Error::Denied);
    }
    if !object::text_extension(string(row, "name")?) {
        return Err(Error::Unsupported);
    }
    Ok(())
}
async fn document(http: &Transport, collection: &str, root: &str, row: &Value) -> Result<Document> {
    check(row, root)?;
    let id = stable(string(row, "id")?)?;
    let rev = string(row, "rev")?;
    let title = string(row, "name")?;
    let text = http.dropbox_text(id).await?;
    let current = metadata(http, id).await?;
    check(&current, root)?;
    if current["rev"] != rev || current["name"] != title {
        return Err(Error::Unavailable);
    }
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[rev, title, &text]),
        text,
        updated_at: Some(timestamp(string(&current, "server_modified")?)?),
        url: None,
        access: Access::Revalidate,
    })
}
