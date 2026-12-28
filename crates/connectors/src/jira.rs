//! Jira Cloud and Data Center share an issue schema, but not a search API.
use super::*;
use serde_json::json;

const FIELDS: [&str; 4] = ["summary", "description", "updated", "project"];

fn number(id: &str) -> Result<&str> {
    if !id
        .parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == id)
    {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}

fn offset(cursor: Option<&str>) -> Result<u32> {
    let raw = cursor.unwrap_or("0");
    let n: u32 = raw.parse().map_err(|_| Error::InvalidInput)?;
    if n.to_string() != raw {
        return Err(Error::InvalidInput);
    }
    Ok(n)
}

// Jira can return a successful status and only part of the requested data.
fn complete(data: &Value) -> Result<()> {
    if data.get("error").is_some()
        || data
            .get("errors")
            .is_some_and(|v| !v.as_object().is_some_and(|m| m.is_empty()))
        || ["errorMessages", "warningMessages"].iter().any(|key| {
            data.get(key)
                .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
        })
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

fn page_offset(v: &Value, start: u32, len: usize) -> Result<Option<String>> {
    let total = v["total"].as_u64().ok_or(Error::Malformed)?;
    if v["startAt"].as_u64() != Some(start.into())
        || len > 50
        || v.get("maxResults")
            .is_some_and(|n| !n.as_u64().is_some_and(|n| n >= len as u64 && n > 0))
    {
        return Err(Error::Malformed);
    }
    let end = u64::from(start) + len as u64;
    if end > total {
        return Err(if len == 0 && start > 0 {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    if end == total {
        return Ok(None);
    }
    if len == 0 || end > u32::MAX as u64 {
        return Err(Error::Malformed);
    }
    Ok(Some(end.to_string()))
}

pub(super) async fn discover(
    http: &Transport,
    provider: &str,
    cursor: Option<&str>,
) -> Result<Page<Collection>> {
    let (rows, next) = if provider == "jira.cloud" {
        let start = offset(cursor)?;
        let request = http
            .get(&["rest", "api", "3", "project", "search"])?
            .query(&[("startAt", start), ("maxResults", 50)]);
        let mut data = http.fetch(request).await?;
        complete(&data)?;
        let Value::Array(rows) = data["values"].take() else {
            return Err(Error::Malformed);
        };
        let next = page_offset(&data, start, rows.len())?;
        (rows, next)
    } else {
        if cursor.is_some() {
            return Err(Error::InvalidInput);
        }
        let Value::Array(rows) = http
            .fetch(http.get(&["rest", "api", "2", "project"])?)
            .await?
        else {
            return Err(Error::Malformed);
        };
        if rows.len() > 1000 {
            return Err(Error::ResponseTooLarge);
        }
        (rows, None)
    };
    let items = rows
        .iter()
        .map(|row| {
            let id = number(string(row, "id")?).map_err(|_| Error::Malformed)?;
            Ok(Collection {
                id: id.into(),
                name: string(row, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page { items, next })
}

pub(super) async fn list(
    http: &Transport,
    provider: &str,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<LocatedDocument>> {
    number(collection)?;
    let mut jql = format!("project = {collection}");
    if let Some(q) = query {
        if q.contains(['"', '\\']) {
            return Err(Error::InvalidInput);
        }
        jql.push_str(&format!(
            " AND (summary ~ \"{q}\" OR description ~ \"{q}\")"
        ));
    }
    jql.push_str(" ORDER BY id ASC");
    let mut body = json!({"fields":FIELDS, "maxResults":50,"jql":jql});
    let cloud = provider == "jira.cloud";
    let request = if cloud {
        if let Some(token) = cursor {
            body["nextPageToken"] = token.into();
        }
        http.post(&["rest", "api", "3", "search", "jql"])?
    } else {
        body["startAt"] = offset(cursor)?.into();
        http.post(&["rest", "api", "2", "search"])?
    };
    let request = request.json(&body);
    let data = if cloud && cursor.is_some() {
        http.fetch_continuation(request, |v| string(&v["errors"], "nextPageToken").is_ok())
            .await?
    } else {
        http.fetch(request).await?
    };
    complete(&data)?;
    let rows = data["issues"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    let next = if cloud {
        match (data.get("nextPageToken"), data.get("isLast")) {
            (Some(Value::String(c)), None | Some(Value::Bool(false)))
                if validate_cursor(Some(c)).is_ok() =>
            {
                if Some(c.as_str()) == cursor {
                    return Err(Error::CursorExpired);
                }
                Some(c.clone())
            }
            (None | Some(Value::Null), Some(Value::Bool(true))) => None,
            _ => return Err(Error::Malformed),
        }
    } else {
        page_offset(&data, offset(cursor)?, rows.len())?
    };
    let items = rows
        .iter()
        .map(|row| issue(row, collection, cloud))
        .collect::<Result<Vec<_>>>()?;
    if items.windows(2).any(|pair| {
        let [a, b] = [&pair[0].document.id, &pair[1].document.id];
        (a.len(), a) >= (b.len(), b)
    }) {
        return Err(Error::Malformed);
    }
    Ok(Page { items, next })
}

pub(super) async fn read(
    http: &Transport,
    provider: &str,
    collection: &str,
    id: &str,
) -> Result<LocatedDocument> {
    number(collection)?;
    let cloud = provider == "jira.cloud";
    let request = http
        .get(&[
            "rest",
            "api",
            if cloud { "3" } else { "2" },
            "issue",
            number(id)?,
        ])?
        .query(&[("fields", FIELDS.join(","))]);
    issue(&http.fetch(request).await?, collection, cloud)
}

fn issue(row: &Value, collection: &str, cloud: bool) -> Result<LocatedDocument> {
    complete(row)?;
    let fields = &row["fields"];
    if string(&fields["project"], "id")? != collection {
        return Err(Error::Denied);
    }
    let id = number(string(row, "id")?).map_err(|_| Error::Malformed)?;
    let key = string(row, "key")?;
    let title = format!("{key} {}", string(fields, "summary")?);
    let text = match fields.get("description") {
        Some(Value::Null) => String::new(),
        Some(Value::String(s)) if !cloud && !s.contains('\0') => s.clone(),
        Some(node) if cloud && node["type"] == "doc" && node["version"] == 1 => {
            let mut text = String::new();
            adf(node, &mut text, 0)?;
            text.trim().to_owned()
        }
        _ => return Err(Error::Malformed),
    };
    let updated = string(fields, "updated")?;
    let updated_at = DateTime::parse_from_str(updated, "%Y-%m-%dT%H:%M:%S%.f%z")
        .map(|t| t.with_timezone(&Utc))
        .or_else(|_| timestamp(updated))?;
    record_sync::issue(
        key,
        Document {
            id: id.into(),
            collection: collection.into(),
            revision: revision(&[updated, &title, &text]),
            title,
            text,
            url: source_url(row, "self"),
            updated_at: Some(updated_at),
            access: Access::Revalidate,
        },
    )
}

impl Client {
    /// Jira can hide private issues behind a 404. Only the same numeric
    /// issue observed in a different project proves it left this one.
    pub async fn verify_jira_departure(&self, project: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        let version = match client.provider {
            "jira.cloud" => "3",
            "jira.data_center" => "2",
            _ => return Err(Error::Unsupported),
        };
        number(project)?;
        let request = client
            .http
            .get(&["rest", "api", version, "issue", number(id)?])?
            .query(&[("fields", "project")]);
        let row = client.http.fetch(request).await?;
        complete(&row)?;
        if row["id"] != id {
            return Err(Error::Malformed);
        }
        let current =
            number(string(&row["fields"]["project"], "id")?).map_err(|_| Error::Malformed)?;
        if current == project {
            return Err(Error::CursorExpired);
        }
        Ok(())
    }
}

// Only visible text nodes. Never flatten hidden marks, app metadata or links
// into the body or fetch referenced attachments and adjacent issues.
fn adf(node: &Value, text: &mut String, depth: u8) -> Result<()> {
    if depth > 32 {
        return Err(Error::Malformed);
    }
    let kind = string(node, "type")?;
    match kind {
        "text" => text.push_str(
            node["text"]
                .as_str()
                .filter(|s| !s.contains('\0'))
                .ok_or(Error::Malformed)?,
        ),
        "hardBreak" => text.push('\n'),
        _ => {
            if let Some(children) = node.get("content") {
                for child in children.as_array().ok_or(Error::Malformed)? {
                    adf(child, text, depth + 1)?;
                }
            } else if kind == "doc" {
                return Err(Error::Malformed);
            }
            if matches!(kind, "paragraph" | "heading" | "codeBlock" | "tableCell") {
                text.push('\n');
            }
        }
    }
    Ok(())
}
