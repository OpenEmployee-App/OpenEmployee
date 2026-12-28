use super::*;

fn fields(collection: &str) -> Result<&'static str> {
    match collection {
        "Account" | "Opportunity" => Ok("Id,Name,Description,LastModifiedDate"),
        "Case" => Ok("Id,CaseNumber,Subject,Description,LastModifiedDate"),
        _ => Err(Error::InvalidInput),
    }
}

fn record_id(id: &str) -> Result<&str> {
    if !matches!(id.len(), 15 | 18) || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let result = http.fetch(http.get(&["sobjects"])?).await?;
    record_sync::clean(&result)?;
    let mut items = Vec::new();
    for row in result["sobjects"].as_array().ok_or(Error::Malformed)? {
        record_sync::clean(row)?;
        let name = string(row, "name")?;
        if row["queryable"] == true && fields(name).is_ok() {
            items.push(Collection {
                id: name.into(),
                name: string(row, "label")?.into(),
            });
        }
    }
    Ok(Page { items, next: None })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    fields(collection)?;
    if let Some(token) = cursor
        && !token.starts_with("salesforce:1:")
    {
        record_id(token)?;
        return Err(Error::CursorExpired);
    }
    scan_window::Window::open("salesforce:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, c.as_deref()).await })
        .await
}

fn records(data: &Value, max: usize) -> Result<&[Value]> {
    record_sync::clean(data)?;
    match data["done"].as_bool() {
        Some(false) => return Err(Error::ResponseTooLarge),
        Some(true) => {}
        None => return Err(Error::Malformed),
    }
    let rows = data["records"]
        .as_array()
        .filter(|a| a.len() <= max)
        .ok_or(Error::Malformed)?;
    if data.get("nextRecordsUrl").is_some() || data["totalSize"].as_u64() != Some(rows.len() as u64)
    {
        return Err(Error::Malformed);
    }
    Ok(rows)
}

async fn page(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let columns = fields(collection)?;
    let mut query = format!("SELECT {columns} FROM {collection}");
    if let Some(c) = cursor {
        query.push_str(&format!(" WHERE Id > '{}'", record_id(c)?));
    }
    query.push_str(" ORDER BY Id LIMIT 51");
    let data = http
        .fetch(http.get(&["query"])?.query(&[("q", query)]))
        .await?;
    let rows = records(&data, 51)?;
    let items = rows
        .iter()
        .map(|row| document(row, collection))
        .collect::<Result<Vec<_>>>()?;
    let mut items = record_sync::unique(items, cursor)?;
    if items.iter().any(|row| Some(row.id.as_str()) == cursor) {
        return Err(Error::CursorExpired);
    }
    let next = if items.len() > 50 {
        items.pop();
        Some(items.last().ok_or(Error::Malformed)?.id.clone())
    } else {
        None
    };
    Ok(Page { items, next })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let columns = fields(collection)?;
    let req = http
        .get(&["sobjects", collection, record_id(id)?])?
        .query(&[("fields", columns)]);
    document(&http.fetch(req).await?, collection)
}

fn identity<'a>(row: &'a Value, collection: &str) -> Result<&'a str> {
    record_sync::clean(row)?;
    record_sync::clean(&row["attributes"])?;
    if row["attributes"]["type"] != collection {
        return Err(Error::Denied);
    }
    record_id(string(row, "Id")?).map_err(|_| Error::Malformed)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    fields(collection)?;
    record_id(id)?;
    // queryAll includes soft-deleted rows. Missing, purged or inaccessible
    // rows cannot distinguish deletion from lost access.
    let query = format!("SELECT Id,IsDeleted FROM {collection} WHERE Id = '{id}' LIMIT 1");
    let data = http
        .fetch(http.get(&["queryAll"])?.query(&[("q", query)]))
        .await?;
    let row = records(&data, 1)?.first().ok_or(Error::Missing)?;
    if identity(row, collection)? != id {
        return Err(Error::Malformed);
    }
    match row["IsDeleted"].as_bool() {
        Some(true) => Ok(()),
        Some(false) => Err(Error::CursorExpired),
        None => Err(Error::Malformed),
    }
}

fn document(row: &Value, collection: &str) -> Result<Document> {
    let id = identity(row, collection)?;
    if row.get("IsDeleted").is_some_and(|v| v != false) {
        return Err(Error::Denied);
    }
    let title = if collection == "Case" {
        format!(
            "{} {}",
            string(row, "CaseNumber")?,
            row["Subject"].as_str().unwrap_or("(no subject)")
        )
    } else {
        string(row, "Name")?.into()
    };
    let text = match row.get("Description") {
        Some(Value::Null) => "",
        Some(Value::String(s)) if !s.contains('\0') => s,
        None => return Err(Error::Denied),
        _ => return Err(Error::Malformed),
    };
    let updated = string(row, "LastModifiedDate")?;
    let modified = DateTime::parse_from_str(updated, "%Y-%m-%dT%H:%M:%S%.f%z")
        .map(|t| t.with_timezone(&Utc))
        .or_else(|_| timestamp(updated))?;
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        revision: revision(&[updated, &title, text]),
        title,
        text: text.into(),
        url: None,
        updated_at: Some(modified),
        access: Access::Revalidate,
    })
}
