use super::*;
use serde_json::json;

const TYPES: [&str; 2] = ["companies", "deals"];

fn clean(v: &Value) -> Result<()> {
    record_sync::clean(v)?;
    if v.get("status").is_some_and(|status| status != "COMPLETE") || v.get("category").is_some() {
        return Err(Error::Malformed);
    }
    Ok(())
}

fn title_key(collection: &str) -> Result<&'static str> {
    match collection {
        "companies" => Ok("name"),
        "deals" => Ok("dealname"),
        _ => Err(Error::InvalidInput),
    }
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let mut items = Vec::new();
    for kind in TYPES {
        let req = http.get(&["objects", kind])?.query(&[
            ("limit", "1"),
            ("properties", title_key(kind)?),
            ("archived", "false"),
        ]);
        match http.fetch(req).await {
            Ok(data)
                if clean(&data).is_ok()
                    && data["results"].as_array().is_some_and(|r| r.len() <= 1) =>
            {
                items.push(Collection {
                    id: kind.into(),
                    name: kind.into(),
                })
            }
            Ok(_) => return Err(Error::Malformed),
            Err(Error::Denied) => continue,
            Err(e) => return Err(e),
        }
    }
    if items.is_empty() {
        return Err(Error::Denied);
    }
    Ok(Page { items, next: None })
}

pub(super) async fn list(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    if query.is_some() {
        return page(http, collection, query, cursor).await;
    }
    title_key(collection)?;
    scan_window::Window::open("hubspot:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, None, c.as_deref()).await })
        .await
}

async fn page(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let name = title_key(collection)?;
    let req = if let Some(q) = query {
        let mut body = json!({"query":q,"properties":[name,"description"],"limit":50});
        if let Some(c) = cursor {
            body["after"] = c.parse::<u32>().map_err(|_| Error::InvalidInput)?.into();
        }
        http.post(&["objects", collection, "search"])?.json(&body)
    } else {
        let mut req = http.get(&["objects", collection])?.query(&[
            ("limit", "50"),
            ("properties", &format!("{name},description")),
            ("archived", "false"),
        ]);
        if let Some(c) = cursor {
            req = req.query(&[("after", c)]);
        }
        req
    };
    let data = http.fetch(req).await?;
    clean(&data)?;
    if query.is_some() && data["total"].as_u64().is_some_and(|n| n > 10_000) {
        return Err(Error::ResponseTooLarge);
    }
    let rows = data["results"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    let next = match data.get("paging") {
        None => None,
        Some(paging) => {
            clean(paging)?;
            let p = paging.get("next").ok_or(Error::Malformed)?;
            clean(p)?;
            let token = string(p, "after")?;
            if Some(token) == cursor {
                return Err(Error::CursorExpired);
            }
            if rows.is_empty() || validate_cursor(Some(token)).is_err() {
                return Err(Error::Malformed);
            }
            Some(token.into())
        }
    };
    let items = rows
        .iter()
        .map(|r| document(r, collection))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let name = title_key(collection)?;
    record_sync::numeric(id)?;
    let fields = format!("{name},description");
    let req = http
        .get(&["objects", collection, id])?
        .query(&[("properties", fields.as_str()), ("archived", "false")]);
    document(&http.fetch(req).await?, collection)
}

fn identity(v: &Value) -> Result<&str> {
    clean(v)?;
    let id = string(v, "id")?;
    record_sync::numeric(id).map_err(|_| Error::Malformed)?;
    if v["properties"]
        .get("hs_object_id")
        .is_some_and(|other| other != id)
    {
        return Err(Error::Malformed);
    }
    Ok(id)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    title_key(collection)?;
    record_sync::numeric(id)?;
    // Unlike a permanent deletion, an archived CRM object can still
    // return its exact identity and the time it entered the archive.
    for archived in [false, true] {
        let req = http.get(&["objects", collection, id])?.query(&[
            ("properties", "hs_object_id"),
            ("archived", if archived { "true" } else { "false" }),
        ]);
        let data = match http.fetch(req).await {
            Err(Error::Missing) if !archived => continue,
            other => other?,
        };
        if identity(&data)? != id
            || data["properties"]["hs_object_id"] != id
            || data["archived"] != archived
        {
            return Err(Error::Malformed);
        }
        if !archived {
            return Err(Error::CursorExpired);
        }
        timestamp(string(&data, "archivedAt")?)?;
        return Ok(());
    }
    Err(Error::Missing)
}

fn document(v: &Value, collection: &str) -> Result<Document> {
    let id = identity(v)?;
    if v["archived"] != false {
        return Err(Error::Denied);
    }
    let props = &v["properties"];
    let title = string(props, title_key(collection)?)?;
    let text = match props.get("description") {
        Some(Value::String(t)) if !t.contains('\0') => t,
        Some(Value::Null) => "",
        _ => return Err(Error::Denied),
    };
    let when = string(v, "updatedAt")?;
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        revision: revision(&[when, title, text]),
        title: title.into(),
        text: text.into(),
        updated_at: Some(timestamp(when)?),
        url: None,
        access: Access::Revalidate,
    })
}
