use super::*;

const FIELDS: &str = "bucket,name,generation,updated,contentType";

fn scope(http: &Transport, bucket: &str) -> Result<()> {
    check_id(bucket)?;
    if !http.url(&[])?.path().ends_with(&format!("/b/{bucket}")) {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = http
        .fetch(http.get(&[])?.query(&[("fields", "name")]))
        .await?;
    object::complete(&data)?;
    let bucket = string(&data, "name")?;
    scope(http, bucket)?;
    Ok(Page {
        items: vec![Collection {
            id: bucket.into(),
            name: bucket.into(),
        }],
        next: None,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    scope(http, collection)?;
    let binding = revision(&[http.endpoint().as_str(), collection]);
    let page = scan_window::Window::open("gcs:1:", &binding, cursor)?
        .read(|token| async move { metadata_page(http, collection, token.as_deref()).await })
        .await?;
    let mut items = Vec::new();
    for entry in &page.items {
        if object::textual(string(&entry.row, "contentType")?) {
            items.push(load(http, collection, &entry.row).await?);
        }
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

async fn metadata_page(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<object::Metadata>> {
    let fields = format!("nextPageToken,items({FIELDS})");
    let mut req = http
        .get(&["o"])?
        .query(&[("maxResults", "4"), ("fields", &fields)]);
    let mut data = if let Some(c) = cursor {
        req = req.query(&[("pageToken", c)]);
        http.fetch_continuation(req, drive::rejected_page_token)
            .await?
    } else {
        http.fetch(req).await?
    };
    object::complete(&data)?;
    if data.get("prefixes").is_some() {
        return Err(Error::Malformed);
    }
    let next = match data.get("nextPageToken") {
        None => None,
        Some(Value::String(s)) if Some(s.as_str()) == cursor => return Err(Error::CursorExpired),
        Some(Value::String(s)) if validate_cursor(Some(s)).is_ok() => Some(s.clone()),
        _ => return Err(Error::Malformed),
    };
    let items = match data.as_object_mut().and_then(|map| map.remove("items")) {
        Some(Value::Array(a)) if a.len() <= 4 => a,
        None => vec![],
        _ => return Err(Error::Malformed),
    };
    object::snapshot(Page { items, next }, |row| validate(row, collection))
}

fn validate(row: &Value, collection: &str) -> Result<String> {
    object::complete(row)?;
    if row["bucket"] != collection {
        return Err(Error::Denied);
    }
    let generation = string(row, "generation")?;
    if !generation
        .parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == generation)
    {
        return Err(Error::Malformed);
    }
    let mime = string(row, "contentType")?
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    let Some((kind, format)) = mime.split_once('/') else {
        return Err(Error::Malformed);
    };
    if kind.is_empty()
        || format.is_empty()
        || format.contains('/')
        || mime.chars().any(char::is_whitespace)
    {
        return Err(Error::Malformed);
    }
    timestamp(string(row, "updated")?)?;
    object::id(string(row, "name")?).map_err(|_| Error::Malformed)
}

async fn metadata(http: &Transport, collection: &str, id: &str) -> Result<Value> {
    scope(http, collection)?;
    let key = object::key(id)?;
    let row = http
        .fetch(http.gcs_object(&key)?.query(&[("fields", FIELDS)]))
        .await?;
    if validate(&row, collection)? != id {
        return Err(Error::Malformed);
    }
    Ok(row)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let row = metadata(http, collection, id).await?;
    if object::textual(string(&row, "contentType")?) {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    load(http, collection, &metadata(http, collection, id).await?).await
}

async fn load(http: &Transport, collection: &str, row: &Value) -> Result<Document> {
    if !object::textual(string(row, "contentType")?) {
        return Err(Error::Unsupported);
    }
    let key = string(row, "name")?;
    let id = object::id(key)?;
    let generation = string(row, "generation")?;
    let req = http
        .gcs_object(key)?
        .query(&[("alt", "media"), ("ifGenerationMatch", generation)]);
    let text = http.generation_text(req, generation).await?;
    Ok(Document {
        id,
        collection: collection.into(),
        title: key.into(),
        revision: revision(&[generation, &text]),
        text,
        updated_at: Some(timestamp(string(row, "updated")?)?),
        url: None,
        access: Access::Revalidate,
    })
}
