use super::*;
use forum::{id, number};
use serde_json::json;

fn page(data: &Value, n: u32) -> Result<(&[Value], Option<String>)> {
    record_sync::clean(data)?;
    let rows = data["items"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    let total = data["totalPages"].as_u64().ok_or(Error::Malformed)?;
    if data.get("page").is_some_and(|v| v != n)
        || (total < u64::from(n) && !(n == 1 && total == 0 && rows.is_empty()))
    {
        return Err(if n > 1 {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    let more = total > n.into();
    if more && rows.is_empty() {
        return Err(Error::Malformed);
    }
    Ok((rows, more.then(|| (n + 1).to_string())))
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let n = numeric_page(cursor)?;
    let data = http
        .fetch(
            http.get(&["stacks"])?
                .query(&[("pageSize", 50), ("page", n)]),
        )
        .await?;
    let (rows, next) = page(&data, n)?;
    let items = rows
        .iter()
        .map(|row| {
            Ok(Collection {
                id: id(row, "id")?,
                name: string(row, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page { items, next })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    number(collection)?;
    scan_window::Window::open("loopio:1:", collection, cursor)?
        .read(|c| async move { entries(http, collection, c.as_deref()).await })
        .await
}
async fn entries(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let n = numeric_page(cursor)?;
    let stack = number(collection)?;
    let filter = json!({"locations":[{"stackID":stack}]}).to_string();
    let req = http.get(&["libraryEntries"])?.query(&[
        ("pageSize", "50"),
        ("page", &n.to_string()),
        ("filter", filter.as_str()),
    ]);
    let data = http.fetch(req).await?;
    let (rows, next) = page(&data, n)?;
    let items = rows
        .iter()
        .map(|v| {
            if v["location"]["stack"]["id"] != stack {
                return Err(Error::Denied);
            }
            record_sync::clean(&v["location"]["stack"])?;
            record_sync::clean(&v["answer"])?;
            let title = string(
                v["questions"]
                    .as_array()
                    .and_then(|a| a.first())
                    .ok_or(Error::Malformed)?,
                "text",
            )?;
            let text = html::visible(string(&v["answer"], "text")?)?;
            http.check_text(&text)?;
            let when = string(v, "lastUpdatedDate")?;
            Ok(Document {
                id: id(v, "id")?,
                collection: collection.into(),
                title: title.into(),
                revision: revision(&[when, title, &text]),
                text,
                url: None,
                updated_at: Some(timestamp(when)?),
                access: Access::Revalidate,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    number(id)?;
    let mut cursor = None;
    for _ in 0..10 {
        let page = entries(http, collection, cursor.as_deref()).await?;
        if let Some(row) = page.items.into_iter().find(|r| r.id == id) {
            return Ok(row);
        }
        if page.next.is_none() {
            return Err(Error::Missing);
        }
        cursor = page.next;
    }
    Err(Error::ResponseTooLarge)
}
