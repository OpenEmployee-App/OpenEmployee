//! Shared checks for project, support and CRM record projections.
use super::*;
use std::collections::BTreeSet;

/// Compare listing metadata before issuing any content requests.
pub(super) struct PageRef {
    pub(super) id: String,
    pub(super) version: String,
    pub(super) row: Value,
}

impl scan_window::Row for PageRef {
    fn id(&self) -> &str {
        &self.id
    }
    fn version(&self) -> &str {
        &self.version
    }
}

pub(super) fn references(
    page: Page<Value>,
    cursor: Option<&str>,
    parse: impl Fn(Value) -> Result<PageRef>,
) -> Result<Page<PageRef>> {
    let items = page
        .items
        .into_iter()
        .map(parse)
        .collect::<Result<Vec<_>>>()?;
    let mut seen = BTreeSet::new();
    if items.iter().any(|r| !seen.insert(&r.id)) {
        return Err(if cursor.is_some() {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    Ok(Page {
        items,
        next: page.next,
    })
}

pub(super) fn clean(v: &Value) -> Result<()> {
    if !v.is_object()
        || ["error", "errors", "err", "ECODE", "errorCode"]
            .iter()
            .any(|k| v.get(k).is_some())
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

pub(super) fn unique<T: scan_window::Row>(items: Vec<T>, cursor: Option<&str>) -> Result<Vec<T>> {
    let mut seen = BTreeSet::new();
    if items.iter().any(|row| !seen.insert(row.id())) {
        return Err(if cursor.is_some() {
            Error::CursorExpired
        } else {
            Error::Malformed
        });
    }
    Ok(items)
}

// The human-readable key identifies this issue in conversation. It must
// come from the provider field, never the editable summary or description.
pub(super) fn issue(key: &str, mut document: Document) -> Result<LocatedDocument> {
    if key.len() > 512 || key.trim() != key || key.chars().any(char::is_control) {
        return Err(Error::Malformed);
    }
    // The old single-body projection has different evidence. Do not reuse
    // its revision or let a changed key inherit an earlier reader proof.
    document.revision = revision(&["issue-locator-v1", key, &document.revision]);
    let record = SourceRecord {
        locator: key.into(),
        text: if document.text.trim().is_empty() {
            document.title.clone()
        } else {
            document.text.clone()
        },
    };
    Ok(LocatedDocument {
        document,
        records: vec![record],
    })
}

pub(super) fn numeric(s: &str) -> Result<u64> {
    s.parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == s)
        .ok_or(Error::InvalidInput)
}

pub(super) fn number(v: &Value, field: &str) -> Result<u64> {
    v[field].as_u64().filter(|n| *n > 0).ok_or(Error::Malformed)
}

impl Client {
    /// Verify an omitted record using the exact indexed ID. A refusal or
    /// missing record does not prove that it left the selected collection.
    pub async fn verify_record_departure(&self, collection: &str, id: &str) -> Result<()> {
        let Backend::Http(c) = &self.0 else {
            return Err(Error::Unsupported);
        };
        check_id(collection)?;
        check_id(id)?;
        match c.provider {
            "asana" => asana::departure(&c.http, collection, id).await,
            "clickup" => clickup::departure(&c.http, collection, id).await,
            "youtrack" => youtrack::departure(&c.http, collection, id).await,
            "zendesk" => zendesk::departure(&c.http, collection, id).await,
            "freshdesk" => freshdesk::departure(&c.http, collection, id).await,
            "salesforce" => salesforce::departure(&c.http, collection, id).await,
            "hubspot" => hubspot::departure(&c.http, collection, id).await,
            "canvas" => canvas::departure(&c.http, collection, id).await,
            "outline" => outline::departure(&c.http, collection, id).await,
            "productboard" => productboard::departure(&c.http, collection, id).await,
            "bookstack" => bookstack::departure(&c.http, collection, id).await,
            "coda" => coda::departure(&c.http, collection, id).await,
            "mediawiki" | "wikipedia" => wiki::departure(&c.http, collection, id).await,
            "discourse" => discourse::departure(&c.http, collection, id).await,
            "xenforo" => xenforo::departure(&c.http, collection, id).await,
            "discord" => discord::departure(&c.http, collection, id).await,
            "zulip" => zulip::departure(&c.http, collection, id).await,
            "drupal" => drupal::departure(&c.http, collection, id).await,
            "lumapps" => lumapps::departure(&c.http, collection, id).await,
            "axero" => axero::departure(&c.http, collection, id).await,
            "guru" => guru::departure(&c.http, collection, id).await,
            "document360" => document360::departure(&c.http, collection, id).await,
            "slab" => slab::departure(&c.http, collection, id).await,
            "gitbook" => gitbook::departure(&c.http, collection, id).await,
            "highspot" => highspot::departure(&c.http, collection, id).await,
            "fireflies" => fireflies::departure(&c.http, collection, id).await,
            "gong" => gong::departure(&c.http, collection, id).await,
            "zoom" => zoom::departure(&c.http, collection, id).await,
            // None of these APIs proves deletion by absence alone.
            "airtable" | "braintrust" | "loopio" => match self.read_located(collection, id).await {
                Ok(_) => Err(Error::CursorExpired),
                Err(e) => Err(e),
            },
            _ => Err(Error::Unsupported),
        }
    }
}
