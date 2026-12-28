use super::*;

const FILTERS: &[(&str, &str)] = &[
    ("state", "OPEN"),
    ("state", "MERGED"),
    ("state", "DECLINED"),
    ("state", "SUPERSEDED"),
    ("pagelen", "25"),
];

fn repo_id(raw: &str) -> Result<()> {
    if !uuid::Uuid::try_parse(raw).is_ok_and(|v| !v.is_nil() && v.braced().to_string() == raw) {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

fn complete(data: &Value) -> Result<()> {
    if data.get("error").is_some() || data.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    Ok(())
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let repo = http.fetch(http.get(&[])?).await?;
    complete(&repo)?;
    let name = string(&repo, "full_name")?;
    let id = string(&repo, "uuid")?;
    repo_id(id).map_err(|_| Error::Malformed)?;
    let url = http.url(&[])?;
    if !url
        .path()
        .to_ascii_lowercase()
        .ends_with(&format!("/repositories/{}", name.to_ascii_lowercase()))
    {
        return Err(Error::Malformed);
    }
    Ok(Page {
        items: vec![Collection {
            id: id.into(),
            name: name.into(),
        }],
        next: None,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    repo_id(collection)?;
    let scope = revision(&[http.endpoint().as_str(), collection]);
    repository::numbered("bitbucket:1:", &scope, cursor)?
        .read(|token| async move { page(http, collection, token.as_deref()).await })
        .await
}

async fn page(http: &Transport, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
    let n = numeric_page(cursor)?;
    let path = ["pullrequests"];
    let req = http.get(&path)?.query(FILTERS).query(&[("page", n)]);
    let data = http.fetch(req).await?;
    complete(&data)?;
    let next = if let Some(link) = data.get("next") {
        Some(repository::next_url(
            &http.url(&path)?,
            link.as_str().ok_or(Error::Malformed)?,
            n,
            FILTERS,
        )?)
    } else {
        None
    };
    let rows = data["values"]
        .as_array()
        .filter(|a| a.len() <= 25)
        .ok_or(Error::Malformed)?;
    if data.get("page").is_some_and(|value| value != n)
        || data.get("pagelen").is_some_and(|value| value != 25)
    {
        return Err(Error::Malformed);
    }
    if let Some(size) = data.get("size") {
        let total = size.as_u64().ok_or(Error::Malformed)?;
        let end = u64::from(n - 1) * 25 + rows.len() as u64;
        if end > total || (end < total) != next.is_some() {
            return Err(Error::Malformed);
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        if !seen.insert(row["id"].as_u64().ok_or(Error::Malformed)?) {
            return Err(if n > 1 {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
    }
    let items = rows
        .iter()
        .map(|row| document(row, collection))
        .collect::<Result<_>>()?;
    Ok(Page { items, next })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    repo_id(collection)?;
    if !id
        .parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == id)
    {
        return Err(Error::InvalidInput);
    }
    document(
        &http.fetch(http.get(&["pullrequests", id])?).await?,
        collection,
    )
}

fn document(v: &Value, collection: &str) -> Result<Document> {
    complete(v)?;
    if v["destination"]["repository"]["uuid"] != collection {
        return Err(Error::Denied);
    }
    let id = v["id"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?
        .to_string();
    let title = format!("PR #{id} {}", string(v, "title")?);
    let desc = v["description"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Malformed)?;
    let state = string(v, "state")?;
    if !FILTERS.contains(&("state", state)) {
        return Err(Error::Malformed);
    }
    let text = format!("{state}\n{desc}");
    let updated = string(v, "updated_on")?;
    Ok(Document {
        id,
        collection: collection.into(),
        revision: revision(&[updated, &title, &text]),
        title,
        text,
        updated_at: Some(timestamp(updated)?),
        url: source_url(&v["links"]["html"], "href"),
        access: Access::Revalidate,
    })
}
