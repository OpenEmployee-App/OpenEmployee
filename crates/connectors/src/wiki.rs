use super::*;
use reqwest::RequestBuilder;

fn request(http: &Transport) -> Result<RequestBuilder> {
    Ok(http.get(&["api.php"])?.query(&[
        ("action", "query"),
        ("format", "json"),
        ("formatversion", "2"),
    ]))
}

fn checked(v: Value) -> Result<Value> {
    if let Some(error) = v.get("error") {
        return Err(match error["code"].as_str() {
            Some("readapidenied" | "permissiondenied" | "badaccess-groups") => Error::Denied,
            Some("ratelimited" | "maxlag") => Error::Throttled {
                retry_after_seconds: None,
            },
            Some("badcontinue") => Error::CursorExpired,
            _ => Error::Malformed,
        });
    }
    // Warnings include ignored request parameters. Losing the namespace
    // or a requested revision field is not a successful page.
    if v.get("warnings").is_some() || v.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    if let Some(query) = v.get("query") {
        record_sync::clean(query)?;
    }
    Ok(v)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let req = request(http)?.query(&[("meta", "siteinfo"), ("siprop", "namespaces")]);
    let data = checked(http.fetch(req).await?)?;
    let namespaces = data["query"]["namespaces"]
        .as_object()
        .filter(|o| o.len() <= 1024)
        .ok_or(Error::Malformed)?;
    let mut items = Vec::new();
    for (key, row) in namespaces {
        let id = row["id"].as_i64().ok_or(Error::Malformed)?;
        if id < 0 {
            continue;
        }
        if &id.to_string() != key {
            return Err(Error::Malformed);
        }
        let name = row["name"].as_str().ok_or(Error::Malformed)?;
        items.push(Collection {
            id: key.clone(),
            name: if name.is_empty() {
                "Main".into()
            } else {
                name.into()
            },
        });
    }
    Ok(Page { items, next: None })
}

fn number(s: &str, zero: bool) -> Result<u64> {
    s.parse::<u64>()
        .ok()
        .filter(|n| (*n > 0 || zero) && n.to_string() == s)
        .ok_or(Error::InvalidInput)
}

fn revisions(req: RequestBuilder) -> RequestBuilder {
    req.query(&[
        ("prop", "info|revisions"),
        ("inprop", "url"),
        ("rvslots", "main"),
        ("rvprop", "ids|timestamp|content"),
    ])
}

pub(super) async fn list(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    number(collection, true)?;
    if query.is_some() {
        return page(http, collection, query, cursor).await;
    }
    let scope = revision(&[http.endpoint().as_str(), collection]);
    scan_window::Window::open("wiki:1:", &scope, cursor)?
        .read(|c| async move { page(http, collection, None, c.as_deref()).await })
        .await
}

async fn page(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let (mut req, token) = match query {
        Some(q) => (
            request(http)?.query(&[
                ("generator", "search"),
                ("gsrnamespace", collection),
                ("gsrsearch", q),
                ("gsrlimit", "10"),
            ]),
            "gsroffset",
        ),
        None => (
            request(http)?.query(&[
                ("generator", "allpages"),
                ("gapnamespace", collection),
                ("gaplimit", "10"),
                ("gapfilterredir", "nonredirects"),
            ]),
            "gapcontinue",
        ),
    };
    if let Some(c) = cursor {
        let (general, value): (String, String) =
            serde_json::from_str(c).map_err(|_| Error::InvalidInput)?;
        if general.is_empty() || value.is_empty() {
            return Err(Error::InvalidInput);
        }
        req = req.query(&[("continue", general.as_str()), (token, value.as_str())]);
    }
    let data = checked(http.fetch(revisions(req)).await?)?;
    let next = if let Some(controls) = data.get("continue") {
        if controls.as_object().is_none_or(|o| o.len() != 2) {
            return Err(Error::Malformed);
        }
        let general = string(controls, "continue")?;
        let value = if query.is_some() {
            controls[token]
                .as_u64()
                .ok_or(Error::Malformed)?
                .to_string()
        } else {
            string(controls, token)?.to_owned()
        };
        let encoded = serde_json::to_string(&(general, value)).map_err(|_| Error::Malformed)?;
        if Some(encoded.as_str()) == cursor {
            return Err(Error::CursorExpired);
        }
        if validate_cursor(Some(&encoded)).is_err() {
            return Err(Error::Malformed);
        }
        Some(encoded)
    } else {
        None
    };
    let Some(pages) = data.pointer("/query/pages") else {
        if data["batchcomplete"] == true && data.get("query").is_none() {
            return Ok(Page {
                items: vec![],
                next,
            });
        }
        return Err(Error::Malformed);
    };
    let rows = pages
        .as_array()
        .filter(|a| a.len() <= 10)
        .ok_or(Error::Malformed)?;
    let items = rows
        .iter()
        .map(|v| document(collection, v))
        .collect::<Result<_>>()?;
    Ok(Page {
        items: record_sync::unique(items, cursor)?,
        next,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    number(collection, true)?;
    number(id, false)?;
    let req = revisions(request(http)?.query(&[("pageids", id)]));
    let data = checked(http.fetch(req).await?)?;
    let pages = data["query"]["pages"].as_array().ok_or(Error::Malformed)?;
    let [page] = pages.as_slice() else {
        return Err(Error::Malformed);
    };
    document(collection, page)
}

fn location(page: &Value) -> Result<(u64, u64, bool)> {
    record_sync::clean(page)?;
    for key in ["missing", "invalid"] {
        if let Some(v) = page.get(key)
            && v.as_bool().ok_or(Error::Malformed)?
        {
            return Err(Error::Missing);
        }
    }
    for key in ["suppressed", "texthidden", "contenthidden"] {
        if page.get(key).is_some() {
            return Err(Error::Denied);
        }
    }
    let redirect = match page.get("redirect") {
        None => false,
        Some(v) => v.as_bool().ok_or(Error::Malformed)?,
    };
    let id = record_sync::number(page, "pageid")?;
    let ns = page["ns"]
        .as_u64()
        .filter(|n| *n <= i32::MAX as u64)
        .ok_or(Error::Malformed)?;
    Ok((id, ns, redirect))
}

pub(super) async fn departure(http: &Transport, collection: &str, id: &str) -> Result<()> {
    let namespace = number(collection, true)?;
    let expected = number(id, false)?;
    let req = request(http)?.query(&[("pageids", id), ("prop", "info")]);
    let data = checked(http.fetch(req).await?)?;
    if data["batchcomplete"] != true || data.get("continue").is_some() {
        return Err(Error::Malformed);
    }
    let pages = data["query"]["pages"].as_array().ok_or(Error::Malformed)?;
    let [page] = pages.as_slice() else {
        return Err(Error::Malformed);
    };
    let (actual, ns, redirect) = location(page)?;
    if actual != expected || page.get("revisions").is_some() {
        return Err(Error::Malformed);
    }
    record_sync::number(page, "lastrevid")?;
    if ns == namespace && !redirect {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

fn document(collection: &str, page: &Value) -> Result<Document> {
    let (id, namespace, redirect) = location(page)?;
    if namespace != number(collection, true)? || redirect {
        return Err(Error::Denied);
    }
    let revisions = page["revisions"].as_array().ok_or(Error::Denied)?;
    let [rev] = revisions.as_slice() else {
        return Err(Error::Malformed);
    };
    let main = &rev["slots"]["main"];
    record_sync::clean(rev)?;
    if rev.get("texthidden").is_some()
        || main.get("texthidden").is_some()
        || rev.get("suppressed").is_some()
        || main.get("suppressed").is_some()
        || rev.get("contenthidden").is_some()
        || main.get("contenthidden").is_some()
    {
        return Err(Error::Denied);
    }
    record_sync::clean(main)?;
    let text = main["content"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(Error::Malformed)?;
    let title = string(page, "title")?;
    let revid = rev["revid"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)?;
    if page["lastrevid"].as_u64() != Some(revid) {
        return Err(Error::Unavailable);
    }
    Ok(Document {
        id: id.to_string(),
        collection: collection.into(),
        title: title.into(),
        text: text.into(),
        revision: revision(&[&revid.to_string(), title, text]),
        updated_at: Some(timestamp(string(rev, "timestamp")?)?),
        url: source_url(page, "fullurl"),
        access: Access::Revalidate,
    })
}
