use super::*;
use std::collections::BTreeSet;

fn flag(row: &Value, key: &str) -> Result<bool> {
    match row.get(key) {
        None => Ok(false),
        Some(v) => v.as_bool().ok_or(Error::Malformed),
    }
}

async fn space(http: &Transport) -> Result<Value> {
    let v = http.fetch(http.get(&[])?).await?;
    record_sync::clean(&v)?;
    let id = string(&v, "id")?;
    check_id(id)?;
    if !http.url(&[])?.path().ends_with(&format!("/spaces/{id}"))
        || v["object"] != "space"
        || flag(&v, "archived")?
    {
        return Err(Error::Denied);
    }
    Ok(v)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = space(http).await?;
    Ok(Page {
        items: vec![Collection {
            id: string(&data, "id")?.into(),
            name: string(&data, "title")?.into(),
        }],
        next: None,
    })
}

fn visible(row: &Value) -> Result<bool> {
    record_sync::clean(row)?;
    Ok(!flag(row, "hidden")? && row["condition"].is_null())
}

#[derive(Default)]
struct Tree {
    ids: Vec<String>,
    seen: BTreeSet<String>,
    excluded: BTreeSet<String>,
}

fn walk(pages: &Value, tree: &mut Tree, depth: u8) -> Result<()> {
    if depth > 20 {
        return Err(Error::Malformed);
    }
    for page in pages.as_array().ok_or(Error::Malformed)? {
        if !visible(page)? {
            continue;
        }
        let excluded = flag(page, "noIndex")?;
        match string(page, "type")? {
            "document" => {
                let id = string(page, "id")?;
                if check_id(id).is_err() || !tree.seen.insert(id.to_owned()) {
                    return Err(Error::Malformed);
                }
                if excluded {
                    tree.excluded.insert(id.to_owned());
                } else {
                    tree.ids.push(id.to_owned());
                }
            }
            "group" => (),
            "link" | "computed" => continue,
            _ => return Err(Error::Malformed),
        }
        if !excluded && let Some(children) = page.get("pages") {
            walk(children, tree, depth + 1)?;
        }
    }
    Ok(())
}

async fn inventory(http: &Transport, collection: &str) -> Result<(String, Tree)> {
    let current = space(http).await?;
    if current["id"] != collection {
        return Err(Error::Denied);
    }
    let data = http.fetch(http.get(&["content", "pages"])?).await?;
    record_sync::clean(&data)?;
    let mut tree = Tree::default();
    walk(&data["pages"], &mut tree, 0)?;
    Ok((string(&current, "revision")?.into(), tree))
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let (rev, tree) = inventory(http, collection).await?;
    let ids = tree.ids;
    let shape = revision(&[
        collection,
        &rev,
        &revision(&ids.iter().map(String::as_str).collect::<Vec<_>>()),
    ]);
    let start = if let Some(c) = cursor {
        let (revision, offset): (String, usize) =
            serde_json::from_str(c.strip_prefix("gitbook:1:").ok_or(Error::CursorExpired)?)
                .map_err(|_| Error::CursorExpired)?;
        if revision != shape || offset == 0 || !offset.is_multiple_of(4) {
            return Err(Error::CursorExpired);
        }
        offset
    } else {
        0
    };
    let mut items = Vec::new();
    for id in ids.get(start..).ok_or(Error::CursorExpired)?.iter().take(4) {
        items.push(document(http, collection, id, &rev).await?);
    }
    if space(http).await?["revision"] != rev {
        return Err(Error::CursorExpired);
    }
    let end = start + items.len();
    let next = if end < ids.len() {
        Some(format!(
            "gitbook:1:{}",
            serde_json::to_string(&(shape, end)).map_err(|_| Error::Malformed)?
        ))
    } else {
        None
    };
    Ok(Page { items, next })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let (rev, tree) = inventory(http, collection).await?;
    if !tree.ids.iter().any(|s| s == id) {
        return Err(Error::Denied);
    }
    let doc = document(http, collection, id, &rev).await?;
    if space(http).await?["revision"] != rev {
        return Err(Error::CursorExpired);
    }
    Ok(doc)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    // These lookups address the entire space. A masked 404 here must
    // invalidate the collection's proofs, not just the omitted page's.
    let scope_error = |e| {
        if e == Error::Missing {
            Error::Denied
        } else {
            e
        }
    };
    let (rev, tree) = inventory(http, collection).await.map_err(scope_error)?;
    if space(http).await.map_err(scope_error)?["revision"] != rev {
        return Err(Error::CursorExpired);
    }
    if tree.excluded.contains(id) {
        return Ok(());
    }
    if tree.seen.contains(id) {
        return Err(Error::CursorExpired);
    }
    Err(Error::Missing)
}

async fn document(http: &Transport, collection: &str, id: &str, rev: &str) -> Result<Document> {
    let req = http.get(&["content", "page", id])?.query(&[
        ("format", "markdown"),
        ("dereferenced", "false"),
        ("evaluated", "false"),
    ]);
    let row = http.fetch(req).await?;
    if row["id"] != id || row["type"] != "document" || !visible(&row)? || flag(&row, "noIndex")? {
        return Err(Error::Denied);
    }
    let title = string(&row, "title")?;
    let text = row["markdown"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Malformed)?;
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        text: text.into(),
        revision: revision(&[rev, title, text]),
        url: source_url(&row["urls"], "app"),
        updated_at: row["updatedAt"].as_str().map(timestamp).transpose()?,
        access: Access::Revalidate,
    })
}
