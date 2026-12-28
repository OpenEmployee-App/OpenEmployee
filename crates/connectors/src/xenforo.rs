use super::*;
use forum::{Cursor, id, number};

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let result = http.fetch(http.get(&["forums"])?).await?;
    record_sync::clean(&result)?;
    let rows = result["forums"]
        .as_array()
        .filter(|a| a.len() <= 1000)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|r| {
            Ok(Collection {
                id: id(r, "node_id")?,
                name: string(r, "title")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page { items, next: None })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    number(collection)?;
    let batch = scan_window::Window::open("xenforo:1:", collection, cursor)?
        .read(|c| async move { threads(http, collection, c.as_deref()).await })
        .await?;
    let mut items = Vec::new();
    for topic in batch.items {
        items.push(read(http, collection, &topic.id).await?);
    }
    Ok(Page {
        items,
        next: batch.next,
    })
}

async fn threads(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<forum::Topic>> {
    let c = Cursor::parse(cursor, 1)?;
    let req = http
        .get(&["forums", collection, "threads"])?
        .query(&[("page", c.page)]);
    let data = http.fetch(req).await?;
    record_sync::clean(&data)?;
    record_sync::clean(&data["pagination"])?;
    let rows = data["threads"].as_array().ok_or(Error::Malformed)?;
    let last = data["pagination"]["last_page"]
        .as_u64()
        .ok_or(Error::Malformed)?;
    if last < u64::from(c.page)
        || data["pagination"]
            .get("current_page")
            .is_some_and(|p| p != c.page)
    {
        return Err(if cursor.is_some() {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    let more = last > u64::from(c.page);
    c.batch(rows, "thread_id", more)
}

fn node(data: &Value, topic: &str) -> Result<String> {
    record_sync::clean(data)?;
    let thread = &data["thread"];
    if id(thread, "thread_id")? != topic {
        return Err(Error::Malformed);
    }
    if thread["discussion_state"] != "visible" || thread["discussion_type"] == "redirect" {
        return Err(Error::Denied);
    }
    id(thread, "node_id")
}

pub(super) async fn departure(http: &Transport, collection: &str, topic: &str) -> Result<()> {
    number(collection)?;
    number(topic)?;
    let data = http.fetch(http.get(&["threads", topic])?).await?;
    if node(&data, topic)? == collection {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

pub(super) async fn read(http: &Transport, collection: &str, topic: &str) -> Result<Document> {
    number(collection)?;
    number(topic)?;
    let data = http
        .fetch(
            http.get(&["threads", topic])?
                .query(&[("with_first_post", "1")]),
        )
        .await?;
    let thread = &data["thread"];
    if node(&data, topic)? != collection {
        return Err(Error::Denied);
    }
    let post = &data["first_post"];
    if post["message_state"] != "visible"
        || id(post, "thread_id")? != topic
        || id(post, "post_id")? != id(thread, "first_post_id")?
    {
        return Err(Error::Denied);
    }
    let title = string(thread, "title")?;
    let text = string(post, "message")?;
    let when = post["last_edit_date"]
        .as_i64()
        .filter(|n| *n > 0)
        .or_else(|| post["post_date"].as_i64())
        .ok_or(Error::Malformed)?;
    Ok(Document {
        id: topic.into(),
        collection: collection.into(),
        revision: revision(&[&when.to_string(), title, text]),
        title: title.into(),
        text: text.into(),
        url: source_url(thread, "view_url"),
        updated_at: Some(DateTime::from_timestamp(when, 0).ok_or(Error::Malformed)?),
        access: Access::Revalidate,
    })
}
