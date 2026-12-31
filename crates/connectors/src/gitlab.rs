use super::*;

fn number(id: &str) -> Result<&str> {
    if !id
        .parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == id)
    {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}

async fn page<T>(
    http: &Transport,
    path: &[&str],
    route: PageRoute<'_>,
    params: &[(&str, &str)],
    current: u32,
    decode: impl Fn(&Value) -> Result<Option<T>>,
) -> Result<Page<T>> {
    let req = http.get(path)?.query(params).query(&[("page", current)]);
    let (data, [links, hints]) = http.fetch_named(req, ["link", "x-next-page"]).await?;
    let link = repository::next_link(&links)?
        .map(|url| {
            // GitLab v4 echoes the route ID and default filters in Link.
            // Validate them here; only the page number enters our next request.
            let mut allowed = params.to_vec();
            match route {
                PageRoute::ProjectIssues(project) => {
                    number(project)?;
                    allowed.extend([
                        ("id", project),
                        ("state", "all"),
                        ("with_labels_details", "false"),
                    ])
                }
                PageRoute::Projects => allowed.extend([
                    ("imported", "false"),
                    ("owned", "false"),
                    ("starred", "false"),
                    ("statistics", "false"),
                    ("with_custom_attributes", "false"),
                    ("with_issues_enabled", "false"),
                    ("with_merge_requests_enabled", "false"),
                ]),
            }
            repository::next_url(&http.url(path)?, url, current, &allowed)
        })
        .transpose()?;
    let header = match hints.as_slice() {
        [] => None,
        [v] if v.is_empty() => Some(None),
        [v] if *v == (current + 1).to_string() && numeric_page(Some(v)).is_ok() => {
            Some(Some(v.clone()))
        }
        _ => return Err(Error::Malformed),
    };
    if !links.is_empty() && header.as_ref().is_some_and(|v| v != &link) {
        return Err(Error::Malformed);
    }
    let rows = data
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    // A move stub and an active row must not share the same position.
    let mut ids = std::collections::BTreeSet::new();
    let mut locals = std::collections::BTreeSet::new();
    for row in rows {
        if row.get("error").is_some() || row.get("errors").is_some() {
            return Err(Error::Malformed);
        }
        let global = row["id"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or(Error::Malformed)?;
        if !ids.insert(global) || row["iid"].as_u64().is_some_and(|id| !locals.insert(id)) {
            return Err(if current > 1 {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
    }
    Ok(Page {
        items: rows
            .iter()
            .map(decode)
            .filter_map(Result::transpose)
            .collect::<Result<_>>()?,
        next: header.unwrap_or_else(|| {
            if links.is_empty() {
                (rows.len() == 50).then(|| (current + 1).to_string())
            } else {
                link
            }
        }),
    })
}

enum PageRoute<'a> {
    Projects,
    ProjectIssues(&'a str),
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let n = numeric_page(cursor)?;
    page(
        http,
        &["projects"],
        PageRoute::Projects,
        &[
            ("membership", "true"),
            ("simple", "true"),
            ("order_by", "id"),
            ("sort", "asc"),
            ("per_page", "50"),
        ],
        n,
        |row| {
            Ok(Some(Collection {
                id: row["id"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or(Error::Malformed)?
                    .to_string(),
                name: string(row, "name_with_namespace")?.into(),
            }))
        },
    )
    .await
}

pub(super) async fn list(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    number(collection)?;
    if query.is_some() {
        return issues(http, collection, query, cursor).await;
    }
    let scope = revision(&[http.endpoint().as_str(), collection]);
    repository::numbered("gitlab:1:", &scope, cursor)?
        .read(|token| async move { issues(http, collection, None, token.as_deref()).await })
        .await
}

async fn issues(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let n = numeric_page(cursor)?;
    let mut params = vec![
        ("scope", "all"),
        ("order_by", "created_at"),
        ("sort", "asc"),
        ("per_page", "50"),
    ];
    if let Some(q) = query {
        params.extend([("search", q), ("in", "title,description")]);
    }
    page(
        http,
        &["projects", collection, "issues"],
        PageRoute::ProjectIssues(collection),
        &params,
        n,
        |r| document(r, collection),
    )
    .await
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let req = http.get(&["projects", number(collection)?, "issues", number(id)?])?;
    document(&http.fetch(req).await?, collection)?.ok_or(Error::Missing)
}

fn identity(v: &Value, collection: &str) -> Result<(String, String, bool)> {
    if v.get("error").is_some() || v.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    if v["project_id"]
        .as_u64()
        .is_none_or(|n| n.to_string() != collection)
    {
        return Err(Error::Denied);
    }
    let id = v["iid"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?
        .to_string();
    let global = v["id"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?;
    let moved = match v.get("moved_to_id") {
        None | Some(Value::Null) => false,
        Some(value) if value.as_u64().is_some_and(|n| n > 0 && n != global) => true,
        _ => return Err(Error::Malformed),
    };
    Ok((id, global.to_string(), moved))
}

impl Client {
    pub async fn verify_gitlab_departure(
        &self,
        collection: &str,
        id: &str,
        source_revision: &str,
    ) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "gitlab" {
            return Err(Error::Unsupported);
        }
        let http = &client.http;
        let req = http.get(&["projects", number(collection)?, "issues", number(id)?])?;
        let (iid, global, moved) = identity(&http.fetch(req).await?, collection)?;
        if iid != id {
            return Err(Error::Malformed);
        }
        if !moved {
            return Err(Error::CursorExpired);
        }
        // An IID is only project-local. Never apply another issue's move
        // to this record, including a record from an older unbound scan.
        if !source_revision.starts_with(&format!("{}:", revision(&[collection, id, &global]))) {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

fn document(v: &Value, collection: &str) -> Result<Option<Document>> {
    let (id, global, moved) = identity(v, collection)?;
    if moved {
        return Ok(None);
    }
    let title = format!("#{id} {}", string(v, "title")?);
    let desc = match v.get("description") {
        Some(Value::Null) => "",
        Some(Value::String(s)) if !s.contains('\0') => s,
        _ => return Err(Error::Malformed),
    };
    let updated = string(v, "updated_at")?;
    let text = format!("{}\n{desc}", string(v, "state")?);
    let source_revision = format!(
        "{}:{}",
        revision(&[collection, &id, &global]),
        revision(&[updated, &title, &text])
    );
    Ok(Some(Document {
        id,
        collection: collection.into(),
        revision: source_revision,
        title,
        text,
        updated_at: Some(timestamp(updated)?),
        url: source_url(v, "web_url"),
        access: Access::Revalidate,
    }))
}
