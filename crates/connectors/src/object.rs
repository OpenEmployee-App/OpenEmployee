use super::*;

pub(super) fn complete(v: &Value) -> Result<()> {
    if !v.is_object()
        || v.get("error").is_some()
        || v.get("errors").is_some()
        || v["type"] == "error"
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

pub(super) struct Metadata {
    id: String,
    version: String,
    pub row: Value,
}

impl scan_window::Row for Metadata {
    fn id(&self) -> &str {
        &self.id
    }
    fn version(&self) -> &str {
        &self.version
    }
}

/// Check every entry in a page, including folders and unsupported files
/// that can move the page boundary. Fetch bytes only after validation.
pub(super) fn snapshot(
    page: Page<Value>,
    identify: impl Fn(&Value) -> Result<String>,
) -> Result<Page<Metadata>> {
    let mut seen = std::collections::BTreeSet::new();
    let mut items = Vec::with_capacity(page.items.len());
    for row in page.items {
        complete(&row)?;
        let id = identify(&row)?;
        if !seen.insert(id.clone()) {
            return Err(Error::Malformed);
        }
        items.push(Metadata {
            id,
            version: revision(&[&row.to_string()]),
            row,
        });
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

pub(super) fn absolute(path: &str) -> Result<&str> {
    let tail = path.strip_prefix('/').ok_or(Error::Malformed)?;
    if path.chars().any(char::is_control)
        || tail.split('/').any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(Error::Malformed);
    }
    Ok(path)
}

impl Client {
    pub async fn verify_shared_file_departure(&self, folder: &str, id: &str) -> Result<()> {
        let Backend::Http(client) = &self.0 else {
            return Err(Error::Unsupported);
        };
        check_id(folder)?;
        check_id(id)?;
        match client.provider {
            "box" => box_cloud::departure(&client.http, folder, id).await,
            "dropbox" => dropbox::departure(&client.http, folder, id).await,
            "egnyte" => egnyte::departure(&client.http, folder, id).await,
            "google.cloud_storage" => gcs::departure(&client.http, folder, id).await,
            "azure.datalake" => azure_lake::departure(&client.http, folder, id).await,
            _ => Err(Error::Unsupported),
        }
    }
}

pub(super) fn text_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "txt" | "csv" | "json" | "md"
        )
    })
}
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

pub(super) fn id(key: &str) -> Result<String> {
    if key.is_empty()
        || key.len() > 1024
        || key.chars().any(char::is_control)
        || matches!(key, "." | "..")
    {
        return Err(Error::InvalidInput);
    }
    Ok(URL_SAFE_NO_PAD.encode(key))
}
pub(super) fn key(encoded: &str) -> Result<String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| Error::InvalidInput)?;
    let key = String::from_utf8(bytes).map_err(|_| Error::InvalidInput)?;
    if id(&key)? != encoded {
        return Err(Error::InvalidInput);
    }
    Ok(key)
}
pub(super) fn textual(mime: &str) -> bool {
    matches!(
        mime.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "text/plain" | "text/csv" | "text/markdown" | "application/json"
    )
}
