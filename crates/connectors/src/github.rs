use super::*;

const PAGE: usize = 50;
const FILTERS: &[(&str, &str)] = &[
    ("state", "all"),
    ("sort", "created"),
    ("direction", "asc"),
    ("per_page", "50"),
];

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let repo = http.fetch(http.get(&[])?).await?;
    record_sync::clean(&repo)?;
    let full_name = string(&repo, "full_name")?;
    let path = http.url(&[])?;
    if !path
        .path()
        .to_ascii_lowercase()
        .ends_with(&format!("/repos/{}", full_name.to_ascii_lowercase()))
    {
        return Err(Error::Malformed);
    }
    Ok(Page {
        items: vec![Collection {
            id: "issues".into(),
            name: format!("{full_name} issues"),
        }],
        next: None,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    if collection != "issues" {
        return Err(Error::InvalidInput);
    }
    repository::numbered("github:1:", http.endpoint().as_str(), cursor)?
        .read(|token| async move { issues(http, token.as_deref()).await })
        .await
}

async fn issues(http: &Transport, cursor: Option<&str>) -> Result<Page<Document>> {
    let page = numeric_page(cursor)?;
    let request = http
        .get(&["issues"])?
        .query(FILTERS)
        .query(&[("page", page)]);
    let (data, links) = http.fetch_headers(request, "link").await?;
    let rows = data
        .as_array()
        .filter(|rows| rows.len() <= PAGE)
        .ok_or(Error::Malformed)?;
    let next = if let Some(target) = repository::next_link(&links)? {
        let mut expected = http.url(&["issues"])?;
        let link = expected.join(target).map_err(|_| Error::Malformed)?;
        if link.origin() == expected.origin() && link.path() != expected.path() {
            // GitHub also emits /repositories/ID/issues links. Resolve that
            // numeric alias from the configured repository, not the link.
            let (root, name) = http
                .endpoint()
                .path()
                .trim_end_matches('/')
                .rsplit_once("/repos/")
                .ok_or(Error::Malformed)?;
            if !link.path().starts_with(&format!("{root}/repositories/")) {
                return Err(Error::Malformed);
            }
            let repo = http.fetch(http.get(&[])?).await?;
            let id = repo["id"]
                .as_u64()
                .filter(|v| *v != 0)
                .ok_or(Error::Malformed)?;
            if !string(&repo, "full_name")?.eq_ignore_ascii_case(name)
                || repo.get("error").is_some()
                || repo.get("errors").is_some()
            {
                return Err(Error::Denied);
            }
            expected.set_path(&format!("{root}/repositories/{id}/issues"));
        }
        Some(repository::next_url(&expected, target, page, FILTERS)?)
    } else {
        (links.is_empty() && rows.len() == PAGE).then(|| (page + 1).to_string())
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let doc = document(http, row)?;
        if !seen.insert(doc.id.clone()) {
            return Err(if cursor.is_some() {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
        items.push(doc);
    }
    Ok(Page { items, next })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    if collection != "issues"
        || !id
            .parse::<u64>()
            .is_ok_and(|n| n > 0 && n.to_string() == id)
    {
        return Err(Error::InvalidInput);
    }
    document(http, &http.fetch(http.get(&["issues", id])?).await?)
}

fn document(http: &Transport, v: &Value) -> Result<Document> {
    if v.get("error").is_some() || v.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    let repo = string(v, "repository_url")?;
    if !repo.eq_ignore_ascii_case(http.url(&[])?.as_str()) {
        return Err(Error::Denied);
    }
    let global = v["id"]
        .as_u64()
        .filter(|id| *id != 0)
        .ok_or(Error::Malformed)?
        .to_string();
    let number = v["number"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?
        .to_string();
    let title = string(v, "title")?;
    let body = match v.get("body") {
        Some(Value::Null) => "",
        Some(Value::String(s)) if !s.contains('\0') => s,
        _ => return Err(Error::Malformed),
    };
    let updated = string(v, "updated_at")?;
    let state = match string(v, "state")? {
        s @ ("open" | "closed") => s,
        _ => return Err(Error::Malformed),
    };
    // The Issues API also lists pull requests. Both the issue and the
    // nested PR resource must identify this repository and number.
    if v.get("url").is_some()
        && !string(v, "url")?.eq_ignore_ascii_case(http.url(&["issues", &number])?.as_str())
    {
        return Err(Error::Denied);
    }
    let (kind, section) = if let Some(pr) = v.get("pull_request") {
        record_sync::clean(pr)?;
        if !string(pr, "url")?.eq_ignore_ascii_case(http.url(&["pulls", &number])?.as_str()) {
            return Err(Error::Denied);
        }
        ("pull request", "pull")
    } else {
        ("issue", "issues")
    };
    let url = browser_link(http, v, section, &number)?;
    Ok(Document {
        id: number.clone(),
        revision: revision(&[&global, updated, title, body, state, kind]),
        collection: "issues".into(),
        title: format!("#{number} {title}"),
        text: format!("{kind} #{number} ({state})\n{body}"),
        url,
        updated_at: Some(timestamp(updated)?),
        access: Access::Revalidate,
    })
}

fn browser_link(
    http: &Transport,
    row: &Value,
    section: &str,
    number: &str,
) -> Result<Option<String>> {
    let Some(link) = source_url(row, "html_url") else {
        return Ok(None);
    };
    let api = http.url(&[])?;
    let (root, name) = api.path().rsplit_once("/repos/").ok_or(Error::Malformed)?;
    let page = url::Url::parse(&link).map_err(|_| Error::Malformed)?;
    // GitHub Enterprise Server serves the UI above /api/v3. Cloud uses
    // a separate api. host. A loopback fixture can link to GitHub.com.
    let cloud = page.port().is_none()
        && page.domain().is_some_and(|site| {
            (site == "github.com" && api.scheme() == "http")
                || ((site == "github.com" || site.ends_with(".ghe.com"))
                    && api.domain().and_then(|h| h.strip_prefix("api.")) == Some(site))
        });
    let prefix = root.strip_suffix("/api/v3").unwrap_or(root);
    if (!cloud && page.origin() != api.origin())
        || !page
            .path()
            .eq_ignore_ascii_case(&format!("{prefix}/{name}/{section}/{number}"))
        || page.query().is_some()
        || page.fragment().is_some()
    {
        return Err(Error::Denied);
    }
    Ok(Some(link))
}
