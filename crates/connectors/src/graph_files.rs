use super::*;

const LIST: &str = "id,file,parentReference,remoteItem,deleted";
const FIELDS: &str =
    "id,name,eTag,file,parentReference,webUrl,lastModifiedDateTime,remoteItem,deleted";
const TEMP: &str = "@microsoft.graph.downloadUrl";

pub(super) fn validate(http: &Transport, provider: &str) -> Result<()> {
    let url = http.url(&[])?;
    let parts = url
        .path_segments()
        .ok_or(Error::InvalidInput)?
        .collect::<Vec<_>>();
    match (provider, parts.as_slice()) {
        ("onedrive", [.., "me", "drive"]) => Ok(()),
        ("sharepoint", [.., "sites", site, "drive"]) if !site.is_empty() => Ok(()),
        _ => Err(Error::InvalidInput),
    }
}

fn ids(collection: &str) -> Result<(&str, &str)> {
    let (drive, folder) = collection.split_once('|').ok_or(Error::InvalidInput)?;
    if folder.contains('|') {
        return Err(Error::InvalidInput);
    }
    check_id(drive)?;
    check_id(folder)?;
    Ok((drive, folder))
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let drive = http
        .fetch(http.get(&[])?.query(&[("$select", "id,name")]))
        .await?;
    let root = http
        .fetch(http.get(&["root"])?.query(&[("$select", "id,folder")]))
        .await?;
    if !root["folder"].is_object() {
        return Err(Error::Malformed);
    }
    let id = format!("{}|{}", string(&drive, "id")?, string(&root, "id")?);
    check_id(&id)
        .and_then(|_| ids(&id))
        .map_err(|_| Error::Malformed)?;
    Ok(Page {
        items: vec![Collection {
            id,
            name: string(&drive, "name")?.into(),
        }],
        next: None,
    })
}

fn next_token(data: &Value, expected: &url::Url, cursor: Option<&str>) -> Result<Option<String>> {
    let Some(link) = data.get("@odata.nextLink") else {
        return Ok(None);
    };
    let link =
        url::Url::parse(link.as_str().ok_or(Error::Malformed)?).map_err(|_| Error::Malformed)?;
    if link.origin() != expected.origin()
        || link.path() != expected.path()
        || link.fragment().is_some()
        || link.password().is_some()
        || !link.username().is_empty()
    {
        return Err(Error::Malformed);
    }
    let mut token = None;
    for (key, value) in link.query_pairs() {
        match key.as_ref() {
            "$skiptoken" | "$skipToken"
                if token.is_none() && validate_cursor(Some(&value)).is_ok() =>
            {
                token = Some(value.into_owned())
            }
            "$select" if value == LIST => (),
            "$top" if value == "4" => (),
            _ => return Err(Error::Malformed),
        }
    }
    let token = token.ok_or(Error::Malformed)?;
    if Some(token.as_str()) == cursor {
        return Err(Error::CursorExpired);
    }
    Ok(Some(token))
}

fn supported(v: &Value) -> bool {
    matches!(
        v["file"]["mimeType"].as_str(),
        Some("text/plain" | "text/markdown" | "text/csv" | "application/json")
    ) && v["remoteItem"].is_null()
        && v["deleted"].is_null()
}

fn scope(v: &Value, collection: &str) -> Result<()> {
    let (drive, folder) = ids(collection)?;
    let parent = &v["parentReference"];
    if parent["driveId"] != drive || parent["id"] != folder {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Client {
    /// A missing child on a completed listing is not proof of deletion.
    /// Check the exact item without fetching its contents or a download URL.
    pub async fn verify_graph_file_departure(&self, collection: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        if !matches!(client.provider, "onedrive" | "sharepoint") {
            return Err(Error::Unsupported);
        }
        let (drive, folder) = ids(collection)?;
        check_id(id)?;
        let request = client
            .http
            .get(&["items", id])?
            .query(&[("$select", "id,parentReference,deleted,remoteItem")]);
        let row = client.http.fetch(request).await?;
        if row["id"] != id || row.get("error").is_some() || row.get("errors").is_some() {
            return Err(Error::Malformed);
        }
        let parent = &row["parentReference"];
        // A changed default drive can reuse a local ID. Never follow shortcuts.
        if string(parent, "driveId")? != drive || !row["remoteItem"].is_null() {
            return Err(Error::Denied);
        }
        match &row["deleted"] {
            Value::Object(_) => return Ok(()),
            Value::Null => (),
            _ => return Err(Error::Malformed),
        }
        let current = string(parent, "id")?;
        check_id(current).map_err(|_| Error::Malformed)?;
        if current == id || current.trim() != current || current.contains('|') {
            return Err(Error::Malformed);
        }
        if current == folder {
            return Err(Error::CursorExpired);
        }
        Ok(())
    }
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    let (_, folder) = ids(collection)?;
    let path = ["items", folder, "children"];
    let mut req = http.get(&path)?.query(&[("$select", LIST), ("$top", "4")]);
    if let Some(c) = cursor {
        req = req.query(&[("$skipToken", c)]);
    }
    let data = http.fetch(req).await?;
    if data.get("error").is_some() || data.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    let next = next_token(&data, &http.url(&path)?, cursor)?;
    let rows = data["value"]
        .as_array()
        .filter(|a| a.len() <= 4)
        .ok_or(Error::Malformed)?;
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        let id = string(row, "id")?;
        check_id(id).map_err(|_| Error::Malformed)?;
        if row.get("error").is_some() || row.get("errors").is_some() {
            return Err(Error::Malformed);
        }
        if !seen.insert(id) {
            return Err(Error::CursorExpired);
        }
    }
    let mut items = Vec::new();
    for row in rows {
        if !supported(row) {
            continue;
        }
        scope(row, collection)?;
        items.push(read(http, collection, string(row, "id")?).await?);
    }
    Ok(Page { items, next })
}

async fn item(http: &Transport, collection: &str, id: &str, signed: bool) -> Result<Value> {
    let fields = if signed {
        format!("{FIELDS},{TEMP}")
    } else {
        FIELDS.into()
    };
    let v = http
        .fetch(http.get(&["items", id])?.query(&[("$select", fields)]))
        .await?;
    if v["id"] != id || v.get("error").is_some() || v.get("errors").is_some() {
        return Err(Error::Malformed);
    }
    scope(&v, collection)?;
    if !supported(&v) {
        return Err(Error::Unsupported);
    }
    Ok(v)
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    ids(collection)?;
    let row = item(http, collection, id, true).await?;
    let etag = string(&row, "eTag")?;
    let signed = string(&row, TEMP)?;
    let web = string(&row, "webUrl")?;
    if web == signed {
        return Err(Error::Malformed);
    }
    let text = http.graph_text(signed, web).await?;
    let current = item(http, collection, id, false).await?;
    if string(&current, "eTag")? != etag
        || current["name"] != row["name"]
        || current["webUrl"] != web
        || current["file"]["mimeType"] != row["file"]["mimeType"]
        || current["lastModifiedDateTime"] != row["lastModifiedDateTime"]
    {
        return Err(Error::Unavailable);
    }
    let title = string(&current, "name")?;
    let url = source_url(&current, "webUrl").filter(|url| !url.contains('?'));
    Ok(Document {
        id: id.into(),
        collection: collection.into(),
        title: title.into(),
        revision: revision(&[etag, title, &text]),
        text,
        url,
        updated_at: Some(timestamp(string(&current, "lastModifiedDateTime")?)?),
        access: Access::Revalidate,
    })
}
