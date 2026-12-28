use super::*;

use record_sync::{clean, number, numeric};

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let n = numeric_page(cursor)?;
    let data = http
        .fetch(
            http.get(&["groups"])?
                .query(&[("per_page", 100), ("page", n)]),
        )
        .await?;
    let rows = data
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|row| {
            clean(row)?;
            Ok(Collection {
                id: number(row, "id")?.to_string(),
                name: string(row, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: (rows.len() == 100).then(|| (n + 1).to_string()),
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    numeric(collection)?;
    scan_window::Window::open("freshdesk:1:", collection, cursor)?
        .read(|c| async move { tickets(http, collection, c.as_deref()).await })
        .await
}

async fn tickets(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let (n, expected) = if let Some(token) = cursor {
        let (page, count) = token.split_once(':').ok_or(Error::CursorExpired)?;
        let n = numeric_page(Some(page)).map_err(|_| Error::CursorExpired)?;
        let count = count.parse::<u64>().map_err(|_| Error::CursorExpired)?;
        if !(2..=10).contains(&n) || count > 300 || count <= u64::from(n - 1) * 30 {
            return Err(Error::CursorExpired);
        }
        (n, Some(count))
    } else {
        (1, None)
    };
    let group = numeric(collection)?;
    let query = format!("\"group_id:{group}\"");
    let data = http
        .fetch(
            http.get(&["search", "tickets"])?
                .query(&[("query", query), ("page", n.to_string())]),
        )
        .await?;
    clean(&data)?;
    let total = data["total"].as_u64().ok_or(Error::Malformed)?;
    if total > 300 {
        return Err(Error::ResponseTooLarge);
    }
    if expected.is_some_and(|t| t != total) {
        return Err(Error::CursorExpired);
    }
    let rows = data["results"]
        .as_array()
        .filter(|a| a.len() <= 30)
        .ok_or(Error::Malformed)?;
    let more = total > u64::from(n) * 30;
    if rows.len() as u64 != (total - u64::from(n - 1) * 30).min(30) {
        return Err(Error::Malformed);
    }
    let items = rows
        .iter()
        .map(|v| document(http, collection, v))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next: more.then(|| format!("{}:{total}", n + 1)),
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    numeric(id)?;
    numeric(collection)?;
    document(
        http,
        collection,
        &http.fetch(http.get(&["tickets", id])?).await?,
    )
}

fn active(v: &Value, group: u64) -> Result<bool> {
    clean(v)?;
    let current = number(v, "group_id")?;
    let mut excluded = false;
    for key in ["deleted", "spam"] {
        if let Some(value) = v.get(key) {
            excluded |= value.as_bool().ok_or(Error::Malformed)?;
        }
    }
    Ok(current == group && !excluded)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let group = numeric(collection)?;
    let expected = numeric(id)?;
    let ticket = http.fetch(http.get(&["tickets", id])?).await?;
    if number(&ticket, "id")? != expected {
        return Err(Error::Malformed);
    }
    if active(&ticket, group)? {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(http: &Transport, collection: &str, v: &Value) -> Result<Document> {
    if !active(v, numeric(collection)?)? {
        return Err(Error::Denied);
    }
    let title = string(v, "subject")?;
    let text = match v["description_text"].as_str() {
        Some(t) => t.to_owned(),
        None => html::visible(string(v, "description")?)?,
    };
    http.check_text(&text)?;
    let when = string(v, "updated_at")?;
    Ok(Document {
        id: number(v, "id")?.to_string(),
        collection: collection.into(),
        revision: revision(&[when, title, &text]),
        title: title.into(),
        text,
        url: None,
        updated_at: Some(timestamp(when)?),
        access: Access::Revalidate,
    })
}
