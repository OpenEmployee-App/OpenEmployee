use super::*;

fn result(data: &Value) -> Result<&Value> {
    if data.get("error").is_some_and(|e| !e.is_null())
        || data
            .get("errors")
            .is_some_and(|e| !e.is_null() && e.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err(Error::Malformed);
    }
    if data["success"] != true {
        return Err(Error::Denied);
    }
    data.get("data").ok_or(Error::Malformed)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let data = http.fetch(http.get(&["ProjectVersions"])?).await?;
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for v in result(&data)?.as_array().ok_or(Error::Malformed)? {
        record_sync::clean(v)?;
        if v["is_public"] != true || v["is_deprecated"] != false {
            continue;
        }
        for language in v["language_versions"].as_array().ok_or(Error::Malformed)? {
            record_sync::clean(language)?;
            if language["hidden"] != false || language["site_protection_level"] != 0 {
                continue;
            }
            let code = string(language, "code")?;
            if code.contains('|') || string(v, "id")?.contains('|') {
                return Err(Error::Malformed);
            }
            let id = format!("{}|{code}", string(v, "id")?);
            if !seen.insert(id.clone()) {
                return Err(Error::Malformed);
            }
            check_id(&id).map_err(|_| Error::Malformed)?;
            items.push(Collection {
                id,
                name: format!("{} ({code})", string(v, "version_code_name")?),
            });
            if items.len() > 1000 {
                return Err(Error::ResponseTooLarge);
            }
        }
    }
    Ok(Page { items, next: None })
}

async fn scope<'a>(http: &Transport, col: &'a str) -> Result<(&'a str, &'a str)> {
    let (workspace, lang) = col.split_once('|').ok_or(Error::InvalidInput)?;
    let available = match discover(http, None).await {
        Err(Error::Missing) => return Err(Error::Denied),
        other => other?,
    };
    if lang.contains('|') || !available.items.iter().any(|v| v.id == col) {
        return Err(Error::Denied);
    }
    Ok((workspace, lang))
}

pub(super) async fn scan(
    http: &Transport,
    col: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let (workspace, lang) = scope(http, col).await?;
    let page = scan_window::Window::open("document360:1:", col, cursor)?
        .read(|c| async move { listing(http, workspace, lang, c.as_deref()).await })
        .await?;
    let mut items = vec![];
    for item in page.items {
        if item.row["hidden"] == false
            && item.row["exclude_from_external_search"] != true
            && item.row["public_version"] != 0
        {
            let row = fetch(http, workspace, lang, &item.id).await?;
            if row["public_version"] != item.row["public_version"] {
                return Err(Error::Unavailable);
            }
            items.push(article(http, col, &row)?);
        }
    }
    scope(http, col).await?;
    Ok(Page {
        items,
        next: page.next,
    })
}

async fn listing(
    http: &Transport,
    workspace: &str,
    lang: &str,
    cursor: Option<&str>,
) -> Result<Page<record_sync::PageRef>> {
    let n = cursor
        .unwrap_or("0")
        .parse::<u32>()
        .map_err(|_| Error::InvalidInput)?;
    let req = http
        .get(&["ProjectVersions", workspace, "articles"])?
        .query(&[
            ("lang_code", lang),
            ("page", &n.to_string()),
            ("hits_per_page", "4"),
            ("security_visibility", "0"),
        ]);
    let data = http.fetch(req).await?;
    let rows = result(&data)?
        .as_array()
        .filter(|a| a.len() <= 4)
        .ok_or(Error::Malformed)?;
    let more = match data.get("pagination") {
        Some(v) if v.is_object() && v["page"] == n => {
            v["has_more"].as_bool().ok_or(Error::Malformed)?
        }
        Some(Value::Null) if rows.len() < 4 => false,
        _ => return Err(Error::Malformed),
    };
    let next = if more {
        Some(n.checked_add(1).ok_or(Error::Malformed)?.to_string())
    } else {
        None
    };
    if more && rows.is_empty() {
        return Err(Error::Malformed);
    }
    record_sync::references(
        Page {
            items: rows.clone(),
            next,
        },
        cursor,
        |row| {
            record_sync::clean(&row)?;
            let id = string(&row, "id")?.to_owned();
            check_id(&id).map_err(|_| Error::Malformed)?;
            let public = row["public_version"].as_u64().ok_or(Error::Malformed)?;
            let hidden = row["hidden"].as_bool().ok_or(Error::Malformed)?;
            let exclude = excluded(&row)?;
            if row.get("lang_code").is_some_and(|c| c != lang)
                || row
                    .get("project_version_id")
                    .is_some_and(|v| v != workspace)
            {
                return Err(Error::Denied);
            }
            Ok(record_sync::PageRef {
                id,
                version: format!("{public}:{hidden}:{exclude}"),
                row,
            })
        },
    )
}

fn excluded(row: &Value) -> Result<bool> {
    match row.get("exclude_from_external_search") {
        None => Ok(false),
        Some(v) => v.as_bool().ok_or(Error::Malformed),
    }
}

pub(super) async fn read(http: &Transport, col: &str, id: &str) -> Result<Document> {
    let (workspace, lang) = scope(http, col).await?;
    let row = fetch(http, workspace, lang, id).await?;
    let doc = article(http, col, &row)?;
    scope(http, col).await?;
    Ok(doc)
}

pub(super) async fn departure(http: &Transport, col: &str, id: &str) -> Result<()> {
    let (workspace, lang) = scope(http, col).await?;
    let row = fetch(http, workspace, lang, id).await?;
    scope(http, col).await?;
    if !excluded(&row)? {
        return Err(Error::CursorExpired);
    }
    Ok(())
}

async fn fetch(http: &Transport, workspace: &str, lang: &str, id: &str) -> Result<Value> {
    let req = http.get(&["Articles", id, lang])?.query(&[
        ("is_published", "true"),
        ("is_for_display", "false"),
        ("append_sas_token", "false"),
    ]);
    let data = http.fetch(req).await?;
    let row = result(&data)?;
    record_sync::clean(row)?;
    if row["id"] != id
        || row.get("lang_code").is_some_and(|v| v != lang)
        || row["project_version_id"] != workspace
        || row["hidden"] != false
        || row["is_fall_back_content"] != false
        || row["security_visibility"] != 0
        || row["public_version"] != row["version_number"]
        || row["public_version"].as_u64().unwrap_or(0) == 0
    {
        return Err(Error::Denied);
    }
    Ok(row.clone())
}

fn article(http: &Transport, col: &str, row: &Value) -> Result<Document> {
    if excluded(row)? {
        return Err(Error::Denied);
    }
    let id = string(row, "id")?;
    let title = string(row, "title")?;
    let text = if let Some(markup) = row["html_content"].as_str().filter(|s| !s.is_empty()) {
        html::visible(markup)?
    } else {
        string(row, "content")?.to_owned()
    };
    http.check_text(&text)?;
    let version = row["public_version"].to_string();
    Ok(Document {
        id: id.into(),
        collection: col.into(),
        title: title.into(),
        revision: revision(&[&version, title, &text]),
        text,
        url: source_url(row, "url"),
        updated_at: row["modified_at"].as_str().and_then(|s| timestamp(s).ok()),
        access: Access::Revalidate,
    })
}
