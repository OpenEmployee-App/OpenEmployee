use super::*;

fn key<'a>(value: &'a str, prefix: &str) -> Result<&'a str> {
    if !value.starts_with(prefix)
        || value.len() <= prefix.len()
        || !value.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(Error::InvalidInput);
    }
    Ok(value)
}

fn token(value: &Value) -> Result<Option<String>> {
    match value.get("offset") {
        None => Ok(None),
        Some(Value::String(s)) if validate_cursor(Some(s)).is_ok() => Ok(Some(s.clone())),
        _ => Err(Error::Malformed),
    }
}

async fn columns(http: &Transport, base: &str) -> Result<Vec<(Collection, String)>> {
    let schema = http
        .fetch(http.get(&["meta", "bases", key(base, "app")?, "tables"])?)
        .await?;
    record_sync::clean(&schema)?;
    let mut items = Vec::new();
    let mut tables = std::collections::BTreeSet::new();
    for table in schema["tables"].as_array().ok_or(Error::Malformed)? {
        record_sync::clean(table)?;
        let table_id = key(string(table, "id")?, "tbl")?;
        if !tables.insert(table_id) {
            return Err(Error::Malformed);
        }
        let mut ids = std::collections::BTreeSet::new();
        for field in table["fields"].as_array().ok_or(Error::Malformed)? {
            record_sync::clean(field)?;
            let field_id = key(string(field, "id")?, "fld")?;
            if !ids.insert(field_id) {
                return Err(Error::Malformed);
            }
            if !matches!(
                field["type"].as_str(),
                Some("singleLineText" | "multilineText" | "richText")
            ) {
                continue;
            }
            items.push((
                Collection {
                    id: format!("{base}|{table_id}|{field_id}"),
                    name: format!("{}: {}", string(table, "name")?, string(field, "name")?),
                },
                string(field, "type")?.to_owned(),
            ));
            if items.len() > 1000 {
                return Err(Error::ResponseTooLarge);
            }
        }
    }
    Ok(items)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let (offset, index): (Option<String>, usize) = match cursor {
        Some(c) => serde_json::from_str(c).map_err(|_| Error::InvalidInput)?,
        None => (None, 0),
    };
    let mut request = http.get(&["meta", "bases"])?;
    if let Some(c) = &offset {
        request = request.query(&[("offset", c)]);
    }
    let data = http.fetch(request).await?;
    record_sync::clean(&data)?;
    let rows = data["bases"]
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or(Error::Malformed)?;
    let mut items = Vec::new();
    if let Some(base) = rows.get(index) {
        items = columns(http, string(base, "id")?)
            .await?
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        for field in &mut items {
            field.name = format!("{}: {}", string(base, "name")?, field.name);
        }
    } else if index != 0 {
        return Err(Error::CursorExpired);
    }
    let state = if index + 1 < rows.len() {
        Some((offset, index + 1))
    } else {
        token(&data)?.map(|s| (Some(s), 0))
    };
    let next = state
        .map(|s| serde_json::to_string(&s))
        .transpose()
        .map_err(|_| Error::Malformed)?;
    Ok(Page { items, next })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    scan_window::Window::open("airtable:1:", collection, cursor)?
        .read(|c| async move { records(http, collection, None, c.as_deref()).await })
        .await
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let mut page = records(http, collection, Some(key(id, "rec")?), None).await?;
    if page.next.is_some() || page.items.len() > 1 {
        return Err(Error::Malformed);
    }
    page.items.pop().ok_or(Error::Missing)
}

async fn records(
    http: &Transport,
    collection: &str,
    id: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let mut parts = collection.split('|');
    let base = key(parts.next().ok_or(Error::InvalidInput)?, "app")?;
    let table = key(parts.next().ok_or(Error::InvalidInput)?, "tbl")?;
    let field = key(parts.next().ok_or(Error::InvalidInput)?, "fld")?;
    if parts.next().is_some() {
        return Err(Error::InvalidInput);
    }
    let selected = columns(http, base)
        .await?
        .into_iter()
        .find(|(c, _)| c.id == collection)
        .ok_or(Error::Denied)?;
    // The individual record endpoint returns all fields. Use the list
    // endpoint with an exact ID formula to keep the column restriction.
    let mut request = http.get(&[base, table])?.query(&[
        ("fields[]", field),
        ("returnFieldsByFieldId", "true"),
        ("pageSize", "50"),
    ]);
    if let Some(id) = id {
        request = request.query(&[("filterByFormula", format!("RECORD_ID()='{id}'"))]);
    }
    if let Some(c) = cursor {
        request = request.query(&[("offset", c)]);
    }
    let data = http.fetch(request).await?;
    record_sync::clean(&data)?;
    let next = token(&data)?;
    if next.is_some() && next.as_deref() == cursor {
        return Err(Error::CursorExpired);
    }
    let rows = data["records"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        record_sync::clean(row)?;
        let item = key(string(row, "id")?, "rec")?;
        if !seen.insert(item) || id.is_some_and(|id| id != item) {
            return Err(Error::Malformed);
        }
        let fields = row["fields"].as_object().ok_or(Error::Malformed)?;
        if fields.keys().any(|k| k != field) {
            return Err(Error::Denied);
        }
        let Some(value) = fields.get(field) else {
            continue;
        };
        let text = value
            .as_str()
            .filter(|s| !s.contains('\0'))
            .ok_or(Error::Malformed)?;
        items.push(Document {
            id: item.into(),
            collection: collection.into(),
            title: selected.0.name.clone(),
            revision: revision(&[&selected.0.name, item, text]),
            text: text.into(),
            url: None,
            updated_at: None,
            access: Access::Revalidate,
        });
    }
    let after = columns(http, base)
        .await?
        .into_iter()
        .find(|(c, _)| c.id == collection)
        .ok_or(Error::Denied)?;
    if after != selected {
        return Err(Error::CursorExpired);
    }
    Ok(Page { items, next })
}
