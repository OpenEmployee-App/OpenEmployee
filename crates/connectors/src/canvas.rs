use super::*;

fn id(v: &Value) -> Result<String> {
    Ok(v.as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?
        .to_string())
}

async fn page<T>(
    http: &Transport,
    req: reqwest::RequestBuilder,
    cursor: Option<&str>,
    parse: impl Fn(&Value) -> Result<T>,
) -> Result<Page<T>> {
    let n = numeric_page(cursor)?;
    let data = http
        .fetch(req.query(&[("per_page", 25), ("page", n)]))
        .await?;
    let rows = data
        .as_array()
        .filter(|a| a.len() <= 25)
        .ok_or(Error::Malformed)?;
    let items = rows.iter().map(parse).collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: (rows.len() == 25).then(|| (n + 1).to_string()),
    })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let req = http
        .get(&["courses"])?
        .query(&[("enrollment_state", "active")]);
    page(http, req, cursor, |v| {
        record_sync::clean(v)?;
        Ok(Collection {
            id: id(&v["id"])?,
            name: string(v, "name")?.into(),
        })
    })
    .await
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    record_sync::numeric(collection)?;
    scan_window::Window::open("canvas:1:", collection, cursor)?
        .read(|c| async move { pages(http, collection, c.as_deref()).await })
        .await
}

async fn pages(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let req = http
        .get(&["courses", collection, "pages"])?
        .query(&[("published", "true"), ("include[]", "body")]);
    let mut page = page(http, req, cursor, |v| document(http, v, collection)).await?;
    page.items = record_sync::unique(page.items, cursor)?;
    Ok(page)
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let row = page_by_id(http, collection, id).await?;
    document(http, &row, collection)
}

async fn page_by_id(http: &Transport, collection: &str, id: &str) -> Result<Value> {
    record_sync::numeric(collection)?;
    let expected = record_sync::numeric(id)?;
    let row = http
        .fetch(http.get(&["courses", collection, "pages", &format!("page_id:{id}")])?)
        .await?;
    if record_sync::number(&row, "page_id")? != expected {
        return Err(Error::Malformed);
    }
    Ok(row)
}

fn publication(v: &Value, collection: &str) -> Result<(bool, String)> {
    record_sync::clean(v)?;
    for key in ["locked_for_user", "hide_from_students"] {
        if let Some(flag) = v.get(key)
            && flag.as_bool().ok_or(Error::Malformed)?
        {
            return Err(Error::Denied);
        }
    }
    let link = source_url(v, "html_url").ok_or(Error::Malformed)?;
    let parsed = url::Url::parse(&link).map_err(|_| Error::Malformed)?;
    let prefix = format!("/courses/{collection}/pages/");
    if parsed
        .path()
        .strip_prefix(&prefix)
        .is_none_or(|slug| slug.is_empty() || slug.contains('/'))
    {
        return Err(Error::Denied);
    }
    Ok((v["published"].as_bool().ok_or(Error::Malformed)?, link))
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let row = page_by_id(http, collection, id).await?;
    if publication(&row, collection)?.0 {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(http: &Transport, v: &Value, collection: &str) -> Result<Document> {
    let (published, link) = publication(v, collection)?;
    if !published {
        return Err(Error::Denied);
    }
    let title = string(v, "title")?;
    let body = v["body"].as_str().ok_or(Error::Unsupported)?;
    let text = html::visible(body)?;
    http.check_text(&text)?;
    let updated = string(v, "updated_at")?;
    Ok(Document {
        id: id(&v["page_id"])?,
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[updated, title, body]),
        text,
        updated_at: Some(timestamp(updated)?),
        url: Some(link),
        access: Access::Revalidate,
    })
}
