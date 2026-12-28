use super::*;
use serde_json::json;
const POST: &str = "id title content updatedAt";

async fn load(http: &Transport, query: &str, variables: Value) -> Result<Value> {
    let mut result = http
        .fetch(
            http.post(&["graphql"])?
                .json(&json!({"query":query,"variables":variables})),
        )
        .await?;
    if result.get("error").is_some() {
        return Err(Error::Malformed);
    }
    if result
        .get("errors")
        .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err(Error::Denied);
    }
    if !result["data"].is_object() {
        return Err(Error::Malformed);
    }
    record_sync::clean(&result["data"])?;
    record_sync::clean(&result["data"]["organization"])?;
    Ok(result["data"].take())
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = load(
        http,
        "query Organization { organization { id name } }",
        json!({}),
    )
    .await?;
    let org = &data["organization"];
    Ok(Page {
        items: vec![Collection {
            id: string(org, "id")?.into(),
            name: string(org, "name")?.into(),
        }],
        next: None,
    })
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
    scan_window::Window::open("slab:1:", collection, cursor)?
        .read(|c| async move { page(http, collection, None, c.as_deref()).await })
        .await
}

async fn page(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let op = format!(
        "query Posts($q: String!, $after: String) {{ organization {{ id }} search(query: $q, types: [POST], first: 25, after: $after) {{ edges {{ node {{ ... on PostSearchResult {{ post {{ {POST} }} }} }} }} pageInfo {{ endCursor hasNextPage }} }} }}"
    );
    let data = load(http, &op, json!({"q":query.unwrap_or(""),"after":cursor})).await?;
    if data["organization"]["id"] != collection {
        return Err(Error::Denied);
    }
    let rows = data["search"]["edges"]
        .as_array()
        .filter(|a| a.len() <= 25)
        .ok_or(Error::Malformed)?;
    let page = &data["search"]["pageInfo"];
    record_sync::clean(&data["search"])?;
    record_sync::clean(page)?;
    let next = if page["hasNextPage"].as_bool().ok_or(Error::Malformed)? {
        let token = string(page, "endCursor")?;
        if Some(token) == cursor {
            return Err(Error::CursorExpired);
        }
        if rows.is_empty() || validate_cursor(Some(token)).is_err() {
            return Err(Error::Malformed);
        }
        Some(token.into())
    } else {
        None
    };
    let items = rows
        .iter()
        .map(|r| {
            record_sync::clean(r)?;
            record_sync::clean(&r["node"])?;
            document(http, &r["node"]["post"], collection)
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let op = format!("query Post($id: ID!) {{ organization {{ id }} post(id: $id) {{ {POST} }} }}");
    let data = load(http, &op, json!({"id":id})).await?;
    if data["organization"]["id"] != collection {
        return Err(Error::Denied);
    }
    if data["post"].is_null() {
        return Err(Error::Missing);
    }
    document(http, &data["post"], collection)
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    // Slab search can omit a visible post. A null direct lookup does not
    // establish deletion; it could also indicate a permissions change.
    let data = load(
        http,
        "query PostScope($id: ID!) { organization { id } post(id: $id) { id } }",
        json!({"id":id}),
    )
    .await?;
    if data["organization"]["id"] != collection {
        return Err(Error::Denied);
    }
    let post = data.get("post").ok_or(Error::Malformed)?;
    if post.is_null() {
        return Err(Error::Missing);
    }
    record_sync::clean(post)?;
    if post["id"] != id {
        return Err(Error::Malformed);
    }
    Err(Error::CursorExpired)
}

fn document(http: &Transport, row: &Value, collection: &str) -> Result<Document> {
    record_sync::clean(row)?;
    check_id(string(row, "id")?).map_err(|_| Error::Malformed)?;
    let ops: Vec<Value> =
        serde_json::from_str(string(row, "content")?).map_err(|_| Error::Malformed)?;
    let text = ops
        .iter()
        .filter_map(|v| v["insert"].as_str())
        .collect::<String>();
    http.check_text(&text)?;
    let title = string(row, "title")?;
    let when = string(row, "updatedAt")?;
    Ok(Document {
        id: string(row, "id")?.into(),
        title: title.into(),
        collection: collection.into(),
        revision: revision(&[when, title, &text]),
        text,
        url: None,
        updated_at: Some(timestamp(when)?),
        access: Access::Revalidate,
    })
}
