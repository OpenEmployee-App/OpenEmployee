//! Optional federation to an existing Onyx index. Sets are selected by
//! an administrator by name. Onyx's raw endpoint returns at most ten sections.
use super::*;

pub(super) async fn search(
    http: &Transport,
    collection: &str,
    query: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let request = http.post(&["search", "raw"])?.json(&serde_json::json!({
        "query": query,
        "document_sets": [collection],
        "context_chunks": 0,
    }));
    let data = http.fetch(request).await?;
    let rows = data["results"]
        .as_array()
        .filter(|a| a.len() <= 10)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|row| {
            let text = string(row, "content")?;
            let title = string(row, "title")?;
            let source = string(row, "source_type")?;
            let url = source_url(row, "link");
            let updated_at = match row.get("updated_at") {
                Some(Value::Null) => None,
                Some(Value::String(s)) => Some(timestamp(s)?),
                _ => return Err(Error::Malformed),
            };
            // Onyx's citation ordinal is local to a query, and multiple sections
            // can share one ordinal. Preserve each distinct returned section.
            Ok(Document {
                id: revision(&[source, url.as_deref().unwrap_or(""), title, text]),
                revision: revision(&[title, text]),
                title: title.into(),
                text: text.into(),
                collection: collection.into(),
                url,
                updated_at,
                access: Access::Transient,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page { items, next: None })
}
