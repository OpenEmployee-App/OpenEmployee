use super::*;

fn number(id: &str) -> Result<&str> {
    if !id
        .parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == id)
    {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}

async fn list(
    http: &Transport,
    path: &[&str],
    cursor: Option<&str>,
    pages: bool,
) -> Result<Page<Value>> {
    let mut request = http
        .get(path)?
        .query(&[("status", "current"), ("limit", "25")]);
    if pages {
        request = request.query(&[("body-format", "storage")]);
    }
    if let Some(cursor) = cursor {
        request = request.query(&[("cursor", cursor)]);
    }
    let (mut data, links) = http.fetch_headers(request, "link").await?;
    if data.get("error").is_some()
        || data.get("errors").is_some()
        || data.get("_links").is_some_and(|v| !v.is_object())
    {
        return Err(Error::Malformed);
    }
    // Cloud v2 may expose the continuation in Link, _links, or both.
    // Only reuse the opaque cursor; always reconstruct the scoped request.
    let endpoint = http.url(path)?;
    let body = match data.pointer("/_links/next") {
        None | Some(Value::Null) => None,
        Some(Value::String(link)) => Some(token(&endpoint, link, pages)?),
        _ => return Err(Error::Malformed),
    };
    let mut header = None;
    for link in &links {
        if let Some(url) = next_link(link)?
            && header.replace(token(&endpoint, url, pages)?).is_some()
        {
            return Err(Error::Malformed);
        }
    }
    if matches!((&body, &header), (Some(a), Some(b)) if a != b) {
        return Err(Error::Malformed);
    }
    let next = body.or(header);
    if next.is_some() && next.as_deref() == cursor {
        return Err(Error::CursorExpired);
    }
    let items = match data["results"].take() {
        Value::Array(a) if a.len() <= 25 => a,
        _ => return Err(Error::Malformed),
    };
    Ok(Page { items, next })
}

fn next_link(mut header: &str) -> Result<Option<&str>> {
    let mut next = None;
    loop {
        let (url, tail) = header
            .trim()
            .strip_prefix('<')
            .and_then(|value| value.split_once('>'))
            .ok_or(Error::Malformed)?;
        let (attributes, rest) = tail.split_once(',').unwrap_or((tail, ""));
        let relation = attributes
            .trim()
            .strip_prefix(';')
            .map(str::trim)
            .and_then(|s| s.strip_prefix("rel="))
            .ok_or(Error::Malformed)?;
        match relation {
            "next" | "\"next\"" if next.is_none() => next = Some(url),
            "prev" | "\"prev\"" | "previous" | "\"previous\"" => (),
            _ => return Err(Error::Malformed),
        }
        if rest.trim().is_empty() {
            return Ok(next);
        }
        header = rest;
    }
}

fn token(endpoint: &url::Url, raw: &str, pages: bool) -> Result<String> {
    let link = endpoint.join(raw).map_err(|_| Error::Malformed)?;
    if link.origin() != endpoint.origin()
        || link.path() != endpoint.path()
        || !link.username().is_empty()
        || link.password().is_some()
        || link.fragment().is_some()
    {
        return Err(Error::Malformed);
    }
    let mut cursor = None;
    for (k, v) in link.query_pairs() {
        match k.as_ref() {
            "cursor" if cursor.is_none() && validate_cursor(Some(&v)).is_ok() => {
                cursor = Some(v.into_owned())
            }
            "status" if v == "current" => (),
            "limit" if v == "25" => (),
            "body-format" if pages && v == "storage" => (),
            _ => return Err(Error::Malformed),
        }
    }
    cursor.ok_or(Error::Malformed)
}

impl Client {
    /// A missing page may be private. Confirm the exact ID and space
    /// without requesting storage markup from its new location.
    pub async fn verify_confluence_departure(&self, space: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "confluence" {
            return Err(Error::Unsupported);
        }
        number(space)?;
        let row = client
            .http
            .fetch(client.http.get(&["pages", number(id)?])?)
            .await?;
        if row["id"] != id || row.get("error").is_some() || row.get("errors").is_some() {
            return Err(Error::Malformed);
        }
        let current = number(string(&row, "spaceId")?).map_err(|_| Error::Malformed)?;
        match string(&row, "status")? {
            "current" if current == space => Err(Error::CursorExpired),
            "current" | "archived" | "trashed" | "deleted" => Ok(()),
            _ => Err(Error::Malformed),
        }
    }
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let page = list(http, &["spaces"], cursor, false).await?;
    let items = page
        .items
        .iter()
        .map(|row| {
            if row["status"] != "current" {
                return Err(Error::Denied);
            }
            Ok(Collection {
                id: number(string(row, "id")?)
                    .map_err(|_| Error::Malformed)?
                    .into(),
                name: string(row, "name")?.into(),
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
    let page = list(
        http,
        &["spaces", number(collection)?, "pages"],
        cursor,
        true,
    )
    .await?;
    let mut seen = std::collections::BTreeSet::new();
    let items = page
        .items
        .iter()
        .map(|r| {
            if !seen.insert(string(r, "id")?) {
                return Err(Error::Malformed);
            }
            document(http, r, collection)
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: page.next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    number(collection)?;
    let row = http
        .fetch(
            http.get(&["pages", number(id)?])?
                .query(&[("body-format", "storage")]),
        )
        .await?;
    document(http, &row, collection)
}

fn document(http: &Transport, row: &Value, collection: &str) -> Result<Document> {
    if row["spaceId"] != collection || row["status"] != "current" {
        return Err(Error::Denied);
    }
    let title = string(row, "title")?;
    let id = number(string(row, "id")?).map_err(|_| Error::Malformed)?;
    let version = &row["version"];
    let number = version["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?;
    let markup = row
        .pointer("/body/storage/value")
        .and_then(Value::as_str)
        .ok_or(Error::Malformed)?;
    let text = html::visible(markup)?;
    http.check_text(&text)?;
    let endpoint = http.url(&["pages", id])?;
    let url = if endpoint.scheme() == "https" {
        Some(endpoint.to_string())
    } else {
        None
    };
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[&number.to_string(), title, markup]),
        text,
        url,
        updated_at: Some(timestamp(string(version, "createdAt")?)?),
        access: Access::Revalidate,
    })
}
