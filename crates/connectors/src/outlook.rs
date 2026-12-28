//! Microsoft Graph v1.0: delegated, folder-scoped message bodies.
use super::*;
use reqwest::RequestBuilder;

const FOLDERS: &str = "id,displayName";
const MESSAGES: &str = "id,parentFolderId,subject,body,lastModifiedDateTime,changeKey,webLink";
const PREFER: &str = "IdType=\"ImmutableId\", outlook.body-content-type=\"text\"";
const CHECKPOINT: &str = "outlook:1:";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    folder: String,
    previous: Option<String>,
    next: String,
    digest: String,
}

fn offset(text: &str) -> Option<u64> {
    text.parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == text)
}

impl Position {
    fn open(folder: &str, cursor: &str) -> Result<Self> {
        let encoded = cursor
            .strip_prefix(CHECKPOINT)
            .ok_or(Error::CursorExpired)?;
        let saved: Self = serde_json::from_str(encoded).map_err(|_| Error::CursorExpired)?;
        let prior = match &saved.previous {
            Some(text) => offset(text).ok_or(Error::CursorExpired)?,
            None => 0,
        };
        if saved.folder != revision(&[folder])
            || offset(&saved.next).is_none_or(|v| v <= prior)
            || saved.digest.len() != 64
            || !saved.digest.bytes().all(|v| v.is_ascii_hexdigit())
        {
            return Err(Error::CursorExpired);
        }
        Ok(saved)
    }
}

fn shape(items: &[Document]) -> String {
    revision(
        &items
            .iter()
            .flat_map(|d| [d.id.as_str(), d.revision.as_str()])
            .collect::<Vec<_>>(),
    )
}

fn list(
    http: &Transport,
    parts: &[&str],
    fields: &str,
    cursor: Option<&str>,
) -> Result<RequestBuilder> {
    let mut request = http
        .get(parts)?
        .header("prefer", PREFER)
        .query(&[("$select", fields), ("$top", "25")]);
    if let Some(cursor) = cursor {
        let skip = offset(cursor).ok_or(Error::InvalidInput)?;
        request = request.query(&[("$skip", skip)]);
    }
    Ok(request)
}

// Never forward a credential to an @odata.nextLink. Only carry the provider's
// exact decimal offset into a freshly built request within the same folder.
fn next(
    http: &Transport,
    parts: &[&str],
    fields: &str,
    data: &Value,
    cursor: Option<&str>,
) -> Result<Option<String>> {
    let Some(link) = data.get("@odata.nextLink") else {
        return Ok(None);
    };
    let url =
        url::Url::parse(link.as_str().ok_or(Error::Malformed)?).map_err(|_| Error::Malformed)?;
    let expected = http.url(parts)?;
    if url.origin() != expected.origin()
        || url.path() != expected.path()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Malformed);
    }
    let mut position = None;
    let mut selected = false;
    let mut top = false;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "$skip" if position.is_none() => {
                position = Some(offset(&v).ok_or(Error::Malformed)?);
            }
            "$select" if !selected && v == fields => selected = true,
            "$top" if !top && v == "25" => top = true,
            _ => return Err(Error::Malformed),
        }
    }
    let offset = position.ok_or(Error::Malformed)?;
    if offset
        <= cursor
            .unwrap_or("0")
            .parse::<u64>()
            .map_err(|_| Error::InvalidInput)?
    {
        return Err(if cursor.is_some() {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    Ok(Some(offset.to_string()))
}

fn rows(data: &Value) -> Result<&Vec<Value>> {
    if data.get("error").is_some()
        || data.get("errors").is_some()
        || data.get("@odata.deltaLink").is_some()
    {
        return Err(Error::Malformed);
    }
    data["value"]
        .as_array()
        .filter(|a| a.len() <= 25)
        .ok_or(Error::Malformed)
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    let path = ["me", "mailFolders"];
    let data = http.fetch(list(http, &path, FOLDERS, cursor)?).await?;
    let items = rows(&data)?
        .iter()
        .map(|v| {
            let id = string(v, "id")?;
            check_id(id).map_err(|_| Error::Malformed)?;
            Ok(Collection {
                id: id.into(),
                name: string(v, "displayName")?.into(),
            })
        })
        .collect::<Result<_>>()?;
    Ok(Page {
        items,
        next: next(http, &path, FOLDERS, &data, cursor)?,
    })
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let saved = cursor.map(|c| Position::open(collection, c)).transpose()?;
    let start = saved.as_ref().map(|s| s.next.as_str());
    let mut page = messages(http, collection, start).await?;
    if let Some(previous) = &saved {
        // Graph offsets can shift after a message moves. Re-read the
        // previous batch after the next response, under the same folder.
        let prior = messages(http, collection, previous.previous.as_deref()).await?;
        if prior.next.as_deref() != start
            || shape(&prior.items) != previous.digest
            || page
                .items
                .iter()
                .any(|d| prior.items.iter().any(|p| p.id == d.id))
        {
            return Err(Error::CursorExpired);
        }
    }
    if let Some(next) = page.next.take() {
        let position = Position {
            folder: revision(&[collection]),
            previous: start.map(str::to_owned),
            next,
            digest: shape(&page.items),
        };
        page.next = Some(format!(
            "{CHECKPOINT}{}",
            serde_json::to_string(&position).map_err(|_| Error::Malformed)?
        ));
    }
    Ok(page)
}

async fn messages(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let path = ["me", "mailFolders", collection, "messages"];
    let data = http.fetch(list(http, &path, MESSAGES, cursor)?).await?;
    let items: Vec<Document> = rows(&data)?
        .iter()
        .map(|v| document(collection, v))
        .collect::<Result<_>>()?;
    let mut seen = std::collections::BTreeSet::new();
    if items.iter().any(|d| !seen.insert(&d.id)) {
        return Err(if cursor.is_some() {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    Ok(Page {
        items,
        next: next(http, &path, MESSAGES, &data, cursor)?,
    })
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    let request = http
        .get(&["me", "mailFolders", collection, "messages", id])?
        .header("prefer", PREFER)
        .query(&[("$select", MESSAGES)]);
    document(collection, &http.fetch(request).await?)
}

impl Client {
    /// For a formerly indexed ID, only the exact immutable message in a
    /// different named folder confirms a move. Do not request its contents.
    pub async fn verify_outlook_departure(&self, folder: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if client.provider != "microsoft.graph" {
            return Err(Error::Unsupported);
        }
        check_id(folder)?;
        check_id(id)?;
        let request = client
            .http
            .get(&["me", "messages", id])?
            .header("prefer", PREFER)
            .query(&[("$select", "id,parentFolderId")]);
        let row = client.http.fetch(request).await?;
        if row["id"] != id || row.get("error").is_some() || row.get("errors").is_some() {
            return Err(Error::Malformed);
        }
        let parent = string(&row, "parentFolderId")?;
        check_id(parent).map_err(|_| Error::Malformed)?;
        if parent == id || parent.trim() != parent {
            return Err(Error::Malformed);
        }
        if parent == folder {
            return Err(Error::CursorExpired);
        }
        Ok(())
    }
}

fn document(collection: &str, v: &Value) -> Result<Document> {
    if v.get("error").is_some() || v.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    if string(v, "parentFolderId")? != collection {
        return Err(Error::Denied);
    }
    if !string(&v["body"], "contentType")?.eq_ignore_ascii_case("text") {
        return Err(Error::Malformed);
    }
    let title = v["subject"].as_str().ok_or(Error::Malformed)?;
    let text = v["body"]["content"].as_str().ok_or(Error::Malformed)?;
    let id = string(v, "id")?;
    check_id(id).map_err(|_| Error::Malformed)?;
    if text.contains('\0') || title.contains('\0') {
        return Err(Error::Malformed);
    }
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: if title.is_empty() {
            "(no subject)".into()
        } else {
            title.into()
        },
        text: text.into(),
        updated_at: Some(timestamp(string(v, "lastModifiedDateTime")?)?),
        revision: revision(&[string(v, "changeKey")?, title, text]),
        url: source_url(v, "webLink"),
        access: Access::Revalidate,
    })
}
