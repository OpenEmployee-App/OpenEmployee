use super::*;
use serde_json::json;

const TEAMS: &str = "query Teams($after: String) { teams(first: 50, after: $after) { nodes { id name } pageInfo { endCursor hasNextPage } } }";
const ISSUES: &str = "query Issues($team: String!, $after: String, $filter: IssueFilter) { team(id: $team) { id issues(first: 25, after: $after, filter: $filter) { nodes { id identifier title description updatedAt archivedAt url team { id } } pageInfo { endCursor hasNextPage } } } }";
const ISSUE: &str = "query Issue($id: String!) { issue(id: $id) { id identifier title description updatedAt archivedAt url team { id } } }";
const LOCATION: &str =
    "query IssueLocation($id: String!) { issue(id: $id) { id archivedAt team { id } } }";

fn stable(id: &str) -> Result<&str> {
    if !uuid::Uuid::try_parse(id).is_ok_and(|v| !v.is_nil() && v.to_string() == id) {
        return Err(Error::InvalidInput);
    }
    Ok(id)
}

fn rejected(body: &Value) -> bool {
    body["errors"].as_array().is_some_and(|errors| {
        !errors.is_empty()
            && errors.iter().all(|e| {
                matches!(
                    e["extensions"]["code"].as_str(),
                    Some("INVALID_CURSOR" | "CURSOR_EXPIRED")
                )
            })
    })
}

async fn load(http: &Transport, query: &str, variables: Value) -> Result<Value> {
    let request = http
        .post(&["graphql"])?
        .json(&json!({"query":query, "variables":variables}));
    let continuation = variables["after"].is_string();
    let mut body = if continuation {
        http.fetch_continuation(request, rejected).await?
    } else {
        http.fetch(request).await?
    };
    if body.get("error").is_some() {
        return Err(Error::Malformed);
    }
    if continuation && rejected(&body) {
        return Err(Error::CursorExpired);
    }
    if let Some(errors) = body.get("errors") {
        let errors = errors.as_array().ok_or(Error::Malformed)?;
        if !errors.is_empty() {
            return Err(
                if errors.iter().all(|e| {
                    e.pointer("/extensions/code")
                        .is_some_and(|v| v == "RATELIMITED")
                }) {
                    Error::Throttled {
                        retry_after_seconds: None,
                    }
                } else {
                    Error::Denied
                },
            );
        }
    }
    if !body["data"].is_object() {
        return Err(Error::Malformed);
    }
    Ok(body["data"].take())
}

fn next(v: &Value, cursor: Option<&str>) -> Result<Option<String>> {
    match v["pageInfo"]["hasNextPage"]
        .as_bool()
        .ok_or(Error::Malformed)?
    {
        false => Ok(None),
        true => {
            let c = string(&v["pageInfo"], "endCursor")?;
            if Some(c) == cursor {
                return Err(Error::CursorExpired);
            }
            if validate_cursor(Some(c)).is_err() {
                return Err(Error::Malformed);
            }
            Ok(Some(c.to_owned()))
        }
    }
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let data = load(http, TEAMS, json!({"after":cursor})).await?;
    let teams = &data["teams"];
    let nodes = teams["nodes"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?;
    let items = nodes
        .iter()
        .map(|team| {
            let id = string(team, "id")?;
            stable(id).map_err(|_| Error::Malformed)?;
            Ok(Collection {
                id: id.into(),
                name: string(team, "name")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: next(teams, cursor)?,
    })
}

pub(super) async fn list(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<LocatedDocument>> {
    stable(collection)?;
    if query.is_some() {
        return page(http, collection, query, cursor).await;
    }
    scan_window::Window::open("linear:1:", collection, cursor)?
        .read(|token| async move { page(http, collection, None, token.as_deref()).await })
        .await
}

async fn page(
    http: &Transport,
    collection: &str,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<LocatedDocument>> {
    let filter=query.map(|q|json!({"or":[{"title":{"containsIgnoreCase":q}},{"description":{"containsIgnoreCase":q}}]}));
    let data = load(
        http,
        ISSUES,
        json!({"after":cursor,"team":collection,"filter":filter}),
    )
    .await?;
    let team = &data["team"];
    if team["id"] != collection {
        return Err(Error::Denied);
    }
    let issues = &team["issues"];
    let nodes = issues["nodes"]
        .as_array()
        .filter(|a| a.len() <= 25)
        .ok_or(Error::Malformed)?;
    let mut seen = std::collections::BTreeSet::new();
    for node in nodes {
        if !seen.insert(string(node, "id")?) {
            return Err(if cursor.is_some() {
                Error::CursorExpired
            } else {
                Error::Malformed
            });
        }
    }
    let items = nodes
        .iter()
        .map(|v| document(v, collection))
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: next(issues, cursor)?,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<LocatedDocument> {
    stable(collection)?;
    stable(id)?;
    let data = load(http, ISSUE, json!({"id":id})).await?;
    if data["issue"].is_null() {
        return Err(Error::Missing);
    }
    document(&data["issue"], collection)
}

fn location(row: &Value) -> Result<(&str, bool)> {
    if row.get("error").is_some() || row.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    stable(string(row, "id")?).map_err(|_| Error::Malformed)?;
    let team = stable(string(&row["team"], "id")?).map_err(|_| Error::Malformed)?;
    let archived = match row.get("archivedAt") {
        Some(Value::Null) => false,
        Some(Value::String(t)) => {
            timestamp(t)?;
            true
        }
        _ => return Err(Error::Malformed),
    };
    Ok((team, archived))
}

impl Client {
    /// A null issue can reflect lost access. Check only the exact immutable
    /// ID, current team and archive status, never the new team's text.
    pub async fn verify_linear_departure(&self, collection: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "linear" {
            return Err(Error::Unsupported);
        }
        stable(collection)?;
        stable(id)?;
        let data = load(&client.http, LOCATION, json!({"id":id})).await?;
        let row = data.get("issue").ok_or(Error::Malformed)?;
        if row.is_null() {
            return Err(Error::Missing);
        }
        if row["id"] != id {
            return Err(Error::Malformed);
        }
        let (team, archived) = location(row)?;
        if team == collection && !archived {
            return Err(Error::CursorExpired);
        }
        Ok(())
    }
}

fn document(row: &Value, collection: &str) -> Result<LocatedDocument> {
    let (team, archived) = location(row)?;
    if team != collection || archived {
        return Err(Error::Denied);
    }
    let key = string(row, "identifier")?;
    let title = format!("{key} {}", string(row, "title")?);
    let text = match row.get("description") {
        Some(Value::Null) => "",
        Some(Value::String(text)) if !text.contains('\0') => text,
        _ => return Err(Error::Malformed),
    };
    let id = string(row, "id")?;
    let updated = string(row, "updatedAt")?;
    record_sync::issue(
        key,
        Document {
            id: id.into(),
            collection: collection.into(),
            revision: revision(&[updated, &title, text]),
            title,
            text: text.into(),
            url: source_url(row, "url"),
            updated_at: Some(timestamp(updated)?),
            access: Access::Revalidate,
        },
    )
}
