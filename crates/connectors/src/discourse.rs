use super::*;
use forum::{Cursor, id, number};

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let result = http.fetch(http.get(&["categories.json"])?).await?;
    record_sync::clean(&result)?;
    record_sync::clean(&result["category_list"])?;
    let rows = result["category_list"]["categories"]
        .as_array()
        .filter(|a| a.len() <= 1000)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|r| {
            Ok(Collection {
                id: id(r, "id")?,
                name: string(r, "name")?.into(),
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
    let batch = scan_window::Window::open("discourse:1:", collection, cursor)?
        .read(|c| async move { topics(http, collection, c.as_deref()).await })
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

async fn topics(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<forum::Topic>> {
    let c = Cursor::parse(cursor, 0)?;
    let info = http
        .fetch(http.get(&["c", collection, "show.json"])?)
        .await?;
    record_sync::clean(&info)?;
    if id(&info["category"], "id")? != collection {
        return Err(Error::Denied);
    }
    let slug = string(&info["category"], "slug")?;
    let req = http
        .get(&["c", slug, &format!("{collection}.json")])?
        .query(&[("page", c.page)]);
    let result = http.fetch(req).await?;
    record_sync::clean(&result)?;
    let list = &result["topic_list"];
    record_sync::clean(list)?;
    let rows = list["topics"].as_array().ok_or(Error::Malformed)?;
    let more = match list.get("more_topics_url") {
        None | Some(Value::Null) => false,
        Some(Value::String(url)) if !url.trim().is_empty() => true,
        _ => return Err(Error::Malformed),
    };
    c.batch(rows, "id", more)
}

async fn visible_topic(http: &Transport, topic: &str) -> Result<Value> {
    number(topic)?;
    let row = http
        .fetch(http.get(&["t", &format!("{topic}.json")])?)
        .await?;
    if id(&row, "id")? != topic {
        return Err(Error::Malformed);
    }
    if row["archetype"] != "regular" || row["visible"] != true || !row["deleted_at"].is_null() {
        return Err(Error::Denied);
    }
    Ok(row)
}

pub(super) async fn departure(http: &Transport, collection: &str, topic: &str) -> Result<()> {
    number(collection)?;
    let row = visible_topic(http, topic).await?;
    if id(&row, "category_id")? == collection {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

pub(super) async fn read(http: &Transport, collection: &str, topic: &str) -> Result<Document> {
    number(collection)?;
    let row = visible_topic(http, topic).await?;
    if id(&row, "category_id")? != collection {
        return Err(Error::Denied);
    }
    record_sync::clean(&row["post_stream"])?;
    let post = row["post_stream"]["posts"]
        .as_array()
        .and_then(|a| a.first())
        .ok_or(Error::Missing)?;
    record_sync::clean(post)?;
    if post["post_number"] != 1
        || post.get("hidden").is_some_and(|flag| flag != false)
        || (post.get("topic_id").is_some() && id(post, "topic_id")? != topic)
        || !post["deleted_at"].is_null()
        || post["post_type"] != 1
    {
        return Err(Error::Denied);
    }
    let title = string(&row, "title")?;
    let text = html::visible(string(post, "cooked")?)?;
    http.check_text(&text)?;
    let updated = string(post, "updated_at")?;
    Ok(Document {
        id: topic.into(),
        collection: collection.into(),
        revision: revision(&[updated, title, &text]),
        title: title.into(),
        text,
        url: None,
        updated_at: Some(timestamp(updated)?),
        access: Access::Revalidate,
    })
}
