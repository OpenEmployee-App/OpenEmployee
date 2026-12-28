use super::*;
use reqwest::RequestBuilder;

fn request(http: &Transport, parts: &[&str]) -> Result<RequestBuilder> {
    Ok(headers(http.get(parts)?))
}
fn headers(request: RequestBuilder) -> RequestBuilder {
    request.header("x-ms-version", "2023-11-03").header(
        "x-ms-date",
        Utc::now().format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
    )
}

fn filesystem(http: &Transport) -> Result<&str> {
    let fs = http.endpoint().path().trim_matches('/');
    check_id(fs)?;
    Ok(fs)
}
async fn list(
    http: &Transport,
    cursor: Option<&str>,
    limit: usize,
) -> Result<(Value, Option<String>)> {
    let mut req = request(http, &[])?.query(&[
        ("resource", "filesystem"),
        ("recursive", "true"),
        ("maxResults", &limit.to_string()),
    ]);
    if let Some(c) = cursor {
        req = req.query(&[("continuation", c)]);
    }
    let (data, next) = http.fetch_header(req, "x-ms-continuation").await?;
    object::complete(&data)?;
    if next.is_some() && next.as_deref() == cursor {
        return Err(Error::CursorExpired);
    }
    if validate_cursor(next.as_deref()).is_err() {
        return Err(Error::Malformed);
    }
    if data["paths"].as_array().is_none_or(|a| a.len() > limit) {
        return Err(Error::Malformed);
    }
    Ok((data, next))
}
pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let fs = filesystem(http)?;
    list(http, None, 1).await?;
    Ok(Page {
        items: vec![Collection {
            id: fs.into(),
            name: fs.into(),
        }],
        next: None,
    })
}
pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    if collection != filesystem(http)? {
        return Err(Error::Denied);
    }
    let binding = revision(&[http.endpoint().as_str(), collection]);
    let page = scan_window::Window::open("azure-dfs:1:", &binding, cursor)?
        .read(|token| async move {
            let (mut data, next) = list(http, token.as_deref(), 4).await?;
            let Value::Array(items) = data["paths"].take() else {
                return Err(Error::Malformed);
            };
            object::snapshot(Page { items, next }, |row| {
                let key = string(row, "name")?;
                if !directory(row)? && object::text_extension(key) {
                    checked_tag(string(row, "etag")?)?;
                    for part in key.split('/') {
                        check_id(part).map_err(|_| Error::Malformed)?;
                    }
                }
                object::id(key).map_err(|_| Error::Malformed)
            })
        })
        .await?;
    let mut items = Vec::new();
    for item in &page.items {
        let row = &item.row;
        let key = string(row, "name")?;
        if directory(row)? || !object::text_extension(key) {
            continue;
        }
        let etag = string(row, "etag")?;
        items.push(content(http, collection, key, Some(etag)).await?);
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

fn directory(row: &Value) -> Result<bool> {
    match row.get("isDirectory") {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(value) if value == "true" => Ok(true),
        Some(value) if value == "false" => Ok(false),
        _ => Err(Error::Malformed),
    }
}

fn checked_tag(value: &str) -> Result<&str> {
    let raw = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value);
    if raw.is_empty()
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::Malformed);
    }
    Ok(raw)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    if collection != filesystem(http)? {
        return Err(Error::Denied);
    }
    let key = object::key(id)?;
    if !object::text_extension(&key) {
        return Err(Error::Unsupported);
    }
    let path = key.split('/').collect::<Vec<_>>();
    let req = headers(http.head(&path)?).query(&[("action", "getStatus")]);
    match http.azure_kind(req).await?.as_str() {
        "directory" => Ok(()),
        "file" => Err(Error::CursorExpired),
        _ => Err(Error::Malformed),
    }
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    if collection != filesystem(http)? {
        return Err(Error::Denied);
    }
    content(http, collection, &object::key(id)?, None).await
}

async fn content(
    http: &Transport,
    collection: &str,
    key: &str,
    etag: Option<&str>,
) -> Result<Document> {
    if !object::text_extension(key) {
        return Err(Error::Unsupported);
    }
    let id = object::id(key)?;
    let parts = key.split('/').collect::<Vec<_>>();
    let mut req = request(http, &parts)?;
    if let Some(tag) = etag {
        let raw = checked_tag(tag)?;
        req = req.header("if-match", format!("\"{raw}\""));
    }
    let (text, current, updated_at) = http.versioned_text(req).await?;
    let actual = checked_tag(&current)?;
    if let Some(expected) = etag
        && checked_tag(expected)? != actual
    {
        return Err(Error::Unavailable);
    }
    Ok(Document {
        id,
        collection: collection.into(),
        title: key.into(),
        revision: revision(&[&current, &text]),
        text,
        url: None,
        updated_at,
        access: Access::Revalidate,
    })
}
