use super::*;

fn bundle(s: &str) -> Result<&str> {
    if s.is_empty()
        || !s
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_' || b.is_ascii_digit())
    {
        return Err(Error::InvalidInput);
    }
    Ok(s)
}
pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let index = http.fetch(http.get(&[])?).await?;
    record_sync::clean(&index)?;
    let mut items = Vec::new();
    for key in index["links"].as_object().ok_or(Error::Malformed)?.keys() {
        if let Some(name) = key.strip_prefix("node--") {
            items.push(Collection {
                id: bundle(name)?.into(),
                name: name.replace('_', " "),
            });
        }
    }
    if items.len() > 100 {
        return Err(Error::ResponseTooLarge);
    }
    Ok(Page { items, next: None })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    bundle(collection)?;
    scan_window::Window::open("drupal:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, c.as_deref()).await })
        .await
}

async fn page(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let offset = cursor
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| Error::InvalidInput)?;
    let path = ["node", bundle(collection)?];
    let fields = format!("fields[node--{collection}]");
    let request = http.get(&path)?.query(&[
        ("filter[status]", "1"),
        ("page[limit]", "25"),
        ("page[offset]", &offset.to_string()),
        (&fields, "title,body,status,changed"),
    ]);
    let data = http.fetch(request).await?;
    record_sync::clean(&data)?;
    if let Some(links) = data.get("links") {
        record_sync::clean(links)?;
    }
    let rows = data["data"]
        .as_array()
        .filter(|a| a.len() <= 25)
        .ok_or(Error::Malformed)?;
    let next = if let Some(link) = data.pointer("/links/next") {
        let url = url::Url::parse(string(link, "href")?).map_err(|_| Error::Malformed)?;
        let expected = http.url(&path)?;
        if url.origin() != expected.origin()
            || url.path() != expected.path()
            || url.fragment().is_some()
            || url.password().is_some()
            || !url.username().is_empty()
        {
            return Err(Error::Malformed);
        }
        let after = offset.checked_add(25).ok_or(Error::Malformed)?.to_string();
        let mut seen = std::collections::BTreeSet::new();
        for (k, v) in url.query_pairs() {
            let ok = match k.as_ref() {
                "page[offset]" => v == after,
                "page[limit]" => v == "25",
                "filter[status]" => v == "1",
                _ => k == fields && v == "title,body,status,changed",
            };
            if !ok || !seen.insert(k.into_owned()) {
                return Err(Error::Malformed);
            }
        }
        if !seen.contains("page[offset]") {
            return Err(Error::Malformed);
        }
        Some(after)
    } else {
        None
    };
    let items = rows
        .iter()
        .map(|v| document(http, v, collection))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let fields = format!("fields[node--{}]", bundle(collection)?);
    let req = http
        .get(&["node", collection, id])?
        .query(&[(fields, "title,body,status,changed")]);
    let data = http.fetch(req).await?;
    record_sync::clean(&data)?;
    document(http, &data["data"], collection)
}

fn published(row: &Value, collection: &str) -> Result<bool> {
    record_sync::clean(row)?;
    record_sync::clean(&row["attributes"])?;
    if row["type"] != format!("node--{collection}") {
        return Err(Error::Denied);
    }
    check_id(string(row, "id")?).map_err(|_| Error::Malformed)?;
    row["attributes"]["status"]
        .as_bool()
        .ok_or(Error::Malformed)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let field = format!("fields[node--{}]", bundle(collection)?);
    let req = http
        .get(&["node", collection, id])?
        .query(&[(field, "status,changed")]);
    let data = http.fetch(req).await?;
    record_sync::clean(&data)?;
    let row = &data["data"];
    if row["id"] != id {
        return Err(Error::Malformed);
    }
    timestamp(string(&row["attributes"], "changed")?)?;
    if published(row, collection)? {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(http: &Transport, row: &Value, collection: &str) -> Result<Document> {
    let attrs = &row["attributes"];
    if !published(row, collection)? {
        return Err(Error::Denied);
    }
    let title = string(attrs, "title")?;
    let raw = string(&attrs["body"], "processed")?;
    let text = html::visible(raw)?;
    http.check_text(&text)?;
    let updated = string(attrs, "changed")?;
    Ok(Document {
        id: string(row, "id")?.into(),
        collection: collection.into(),
        title: title.into(),
        text,
        revision: revision(&[updated, title, raw]),
        url: source_url(&row["links"]["self"], "href"),
        updated_at: Some(timestamp(updated)?),
        access: Access::Revalidate,
    })
}
