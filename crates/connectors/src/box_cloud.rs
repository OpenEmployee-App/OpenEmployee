use super::*;

const FIELDS: &str = "id,name,type,etag,modified_at,parent,item_status,file_version";

fn numeric(s: &str) -> Result<&str> {
    if s.parse::<u64>().is_ok_and(|n| n.to_string() == s) {
        Ok(s)
    } else {
        Err(Error::InvalidInput)
    }
}

async fn list(
    http: &Transport,
    folder: &str,
    cursor: Option<&str>,
    count: usize,
    fields: &str,
) -> Result<Page<Value>> {
    let mut request = http.get(&["folders", numeric(folder)?, "items"])?.query(&[
        ("usemarker", "true"),
        ("limit", &count.to_string()),
        ("fields", fields),
    ]);
    if let Some(c) = cursor {
        request = request.query(&[("marker", c)]);
    }
    let mut data = http.fetch(request).await?;
    object::complete(&data)?;
    let items = match data["entries"].take() {
        Value::Array(a) if a.len() <= count => a,
        _ => return Err(Error::Malformed),
    };
    let next = match data.get("next_marker") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if Some(s.as_str()) == cursor => return Err(Error::CursorExpired),
        Some(Value::String(s)) if validate_cursor(Some(s)).is_ok() => Some(s.clone()),
        _ => return Err(Error::Malformed),
    };
    Ok(Page { items, next })
}
pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = list(http, "0", cursor, 50, "id,name,type").await?;
    let mut items = Vec::new();
    if cursor.is_none() {
        items.push(Collection {
            id: "0".into(),
            name: "Root".into(),
        });
    }
    for row in page.items.iter().filter(|v| v["type"] == "folder") {
        items.push(Collection {
            id: numeric(string(row, "id")?)?.into(),
            name: string(row, "name")?.into(),
        });
    }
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
    let scope = revision(&[http.endpoint().as_str(), collection]);
    let page = scan_window::Window::open("box:1:", &scope, cursor)?
        .read(|token| async move {
            let page = list(http, collection, token.as_deref(), 4, FIELDS).await?;
            object::snapshot(page, |row| {
                let id = numeric(string(row, "id")?).map_err(|_| Error::Malformed)?;
                let kind = string(row, "type")?;
                if !matches!(kind, "file" | "folder" | "web_link") {
                    return Err(Error::Malformed);
                }
                Ok(format!("{kind}:{id}"))
            })
        })
        .await?;
    let mut items = Vec::new();
    for item in &page.items {
        let row = &item.row;
        if row["type"] == "file" && object::text_extension(string(row, "name")?) {
            items.push(document(http, collection, row).await?);
        }
    }
    Ok(Page {
        items,
        next: page.next,
    })
}
async fn metadata(http: &Transport, id: &str) -> Result<Value> {
    let row = http
        .fetch(
            http.get(&["files", numeric(id)?])?
                .query(&[("fields", FIELDS)]),
        )
        .await?;
    object::complete(&row)?;
    if row["id"] != id {
        return Err(Error::Malformed);
    }
    Ok(row)
}
pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    numeric(collection)?;
    let row = metadata(http, id).await?;
    if row["type"] != "file" {
        return Err(Error::Malformed);
    }
    match string(&row, "item_status")? {
        "trashed" | "deleted" => return Ok(()),
        "active" => {}
        _ => return Err(Error::Malformed),
    }
    let parent = numeric(string(&row["parent"], "id")?).map_err(|_| Error::Malformed)?;
    if parent != collection || !object::text_extension(string(&row, "name")?) {
        return Ok(());
    }
    Err(Error::CursorExpired)
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    numeric(collection)?;
    document(http, collection, &metadata(http, id).await?).await
}
fn check(v: &Value, collection: &str) -> Result<()> {
    if v["type"] != "file" || v["item_status"] != "active" || v["parent"]["id"] != collection {
        return Err(Error::Denied);
    }
    if !object::text_extension(string(v, "name")?) {
        return Err(Error::Unsupported);
    }
    Ok(())
}
async fn document(http: &Transport, collection: &str, row: &Value) -> Result<Document> {
    check(row, collection)?;
    let id = numeric(string(row, "id")?)?;
    let title = string(row, "name")?;
    let version = numeric(string(&row["file_version"], "id")?)?;
    let etag = string(row, "etag")?;
    let text = http.box_text(id, version).await?;
    let current = metadata(http, id).await?;
    check(&current, collection)?;
    if current["etag"] != etag
        || current["file_version"]["id"] != version
        || current["name"] != title
    {
        return Err(Error::Unavailable);
    }
    Ok(Document {
        id: id.into(),
        title: title.into(),
        collection: collection.into(),
        revision: revision(&[version, title, &text]),
        text,
        url: None,
        updated_at: Some(timestamp(string(&current, "modified_at")?)?),
        access: Access::Revalidate,
    })
}
