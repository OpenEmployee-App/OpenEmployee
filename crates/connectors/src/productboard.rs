use super::*;

const TYPES: [&str; 2] = ["feature", "initiative"];
const FIELDS: [(&str, &str); 3] = [
    ("fields[]", "name"),
    ("fields[]", "description"),
    ("fields[]", "archived"),
];

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let mut items = Vec::new();
    for kind in TYPES {
        let req = http.get(&["entities"])?.query(&[
            ("type[]", kind),
            ("archived", "false"),
            ("fields[]", "name"),
        ]);
        match http.fetch(req).await {
            Ok(data) if record_sync::clean(&data).is_ok() && data["data"].is_array() => {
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

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    if !TYPES.contains(&collection) {
        return Err(Error::InvalidInput);
    }
    scan_window::Window::open("productboard:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, c.as_deref()).await })
        .await
}

async fn page(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let mut req = http
        .get(&["entities"])?
        .query(&[("type[]", collection), ("archived", "false")])
        .query(&FIELDS);
    if let Some(c) = cursor {
        req = req.query(&[("pageCursor", c)]);
    }
    let data = http.fetch(req).await?;
    record_sync::clean(&data)?;
    record_sync::clean(&data["links"])?;
    let rows = data["data"]
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or(Error::Malformed)?;
    let next = match data.pointer("/links/next") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let endpoint = http.url(&["entities"])?;
            let link = endpoint.join(s).map_err(|_| Error::Malformed)?;
            if link.origin() != endpoint.origin()
                || link.path() != endpoint.path()
                || link.password().is_some()
                || !link.username().is_empty()
                || link.fragment().is_some()
            {
                return Err(Error::Malformed);
            }
            let mut token = None;
            let mut seen = std::collections::BTreeSet::new();
            for (name, value) in link.query_pairs() {
                if !seen.insert((name.clone(), value.clone())) {
                    return Err(Error::Malformed);
                }
                match name.as_ref() {
                    "pageCursor" if Some(value.as_ref()) == cursor => {
                        return Err(Error::CursorExpired);
                    }
                    "pageCursor"
                        if token.is_none()
                            && Some(value.as_ref()) != cursor
                            && validate_cursor(Some(&value)).is_ok() =>
                    {
                        token = Some(value.into_owned())
                    }
                    "type[]" if value == collection => (),
                    "fields[]" if FIELDS.contains(&("fields[]", value.as_ref())) => (),
                    "archived" if value == "false" => (),
                    _ => return Err(Error::Malformed),
                }
            }
            Some(token.ok_or(Error::Malformed)?)
        }
        _ => return Err(Error::Malformed),
    };
    let items = rows
        .iter()
        .map(|v| document(http, v, collection))
        .collect::<Result<_>>()?;
    if rows.is_empty() && next.is_some() {
        return Err(Error::Malformed);
    }
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    if !TYPES.contains(&collection) {
        return Err(Error::InvalidInput);
    }
    let result = http
        .fetch(http.get(&["entities", id])?.query(&FIELDS))
        .await?;
    record_sync::clean(&result)?;
    document(http, &result["data"], collection)
}

fn identity<'a>(row: &'a Value, collection: &str) -> Result<(&'a str, bool)> {
    record_sync::clean(row)?;
    record_sync::clean(&row["fields"])?;
    if row["type"] != collection {
        return Err(Error::Denied);
    }
    let id = string(row, "id")?;
    check_id(id).map_err(|_| Error::Malformed)?;
    Ok((
        id,
        row["fields"]["archived"]
            .as_bool()
            .ok_or(Error::Malformed)?,
    ))
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    if !TYPES.contains(&collection) {
        return Err(Error::InvalidInput);
    }
    let data = http
        .fetch(
            http.get(&["entities", id])?
                .query(&[("fields[]", "archived")]),
        )
        .await?;
    record_sync::clean(&data)?;
    let (actual, archived) = identity(&data["data"], collection)?;
    if actual != id {
        return Err(Error::Malformed);
    }
    if !archived {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(http: &Transport, row: &Value, collection: &str) -> Result<Document> {
    let (id, archived) = identity(row, collection)?;
    if archived {
        return Err(Error::Denied);
    }
    let fields = &row["fields"];
    let title = string(fields, "name")?;
    let body = match fields.get("description") {
        Some(Value::String(s)) => s,
        Some(Value::Null) => "",
        _ => return Err(Error::Malformed),
    };
    let text = html::visible(body)?;
    http.check_text(&text)?;
    let updated = string(row, "updatedAt")?;
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        revision: revision(&[updated, title, body]),
        title: title.into(),
        text,
        url: source_url(&row["links"], "html"),
        updated_at: Some(timestamp(updated)?),
        access: Access::Revalidate,
    })
}
