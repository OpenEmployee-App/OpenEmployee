//! Read-only source adapters for the OpenEmployee knowledge broker.
//!
//! The broker selects an approved endpoint, collection, and effective identity
//! before a call. A result is untrusted evidence, never a grant of authority.

mod airtable;
mod asana;
mod axero;
mod azure_lake;
mod bitbucket;
mod bookstack;
mod box_cloud;
mod braintrust;
mod canvas;
mod clickup;
mod coda;
mod confluence;
mod discord;
mod discourse;
mod document360;
mod drive;
mod dropbox;
mod drupal;
mod egnyte;
mod fireflies;
mod forum;
mod freshdesk;
mod gcs;
mod gitbook;
mod github;
mod gitlab;
mod gmail;
mod gong;
mod graph_files;
mod guru;
mod highspot;
mod html;
mod hubspot;
mod imap;
mod jira;
mod linear;
mod loopio;
mod lumapps;
mod native;
mod notion;
mod object;
mod onyx;
mod outline;
mod outlook;
mod productboard;
mod record_sync;
mod repository;
mod s3;
mod salesforce;
mod scan_window;
mod sigv4;
mod slab;
mod slack;
#[cfg(target_os = "linux")]
mod smb;
mod teams;
mod testrail;
#[cfg(test)]
mod tls_fixture;
mod transport;
mod web;
mod wiki;
mod xenforo;
mod youtrack;
mod zendesk;
mod zoom;
mod zulip;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use transport::Transport;

pub const SDK_VERSION: u16 = 1;

mod catalog;
pub use catalog::{Manifest, catalog, manifests};
pub use drive::DriveMedia;
pub use native::validate_native_endpoint;
pub use notion::{NotionSkip, NotionSkipReason};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Re-read under the requesting identity before every disclosure.
    Revalidate,
    /// For this request only. Do not index or persist any returned content.
    Transient,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub revision: String,
    pub collection: String,
    pub title: String,
    pub text: String,
    pub url: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    pub access: Access,
}

/// An SDK object and the exact source boundaries used when indexing it.
/// An empty record list preserves the original single-body projection.
/// The live reader must produce the same projection as the indexer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocatedDocument {
    pub document: Document,
    pub records: Vec<SourceRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRecord {
    pub locator: String,
    pub text: String,
}

impl From<Document> for LocatedDocument {
    fn from(document: Document) -> Self {
        Self {
            document,
            records: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<String>,
}

impl<T> Page<T> {
    fn map<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(f).collect(),
            next: self.next,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("unsupported provider or operation")]
    Unsupported,
    #[error("invalid endpoint, credential, scope or input")]
    InvalidInput,
    #[error("provider denied access")]
    Denied,
    /// Explicit rejection of the presented credential, not of one item.
    #[error("provider rejected the account login")]
    LoginRejected,
    #[error("resource missing or not visible")]
    Missing,
    #[error("provider cursor expired; reconcile before advancing")]
    CursorExpired,
    #[error("provider rate limited the request")]
    Throttled { retry_after_seconds: Option<u64> },
    #[error("provider temporarily unavailable")]
    Unavailable,
    #[error("invalid provider response")]
    Malformed,
    #[error("response exceeded configured limit")]
    ResponseTooLarge,
}

impl Error {
    pub const fn class(&self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::InvalidInput => "invalid_input",
            Self::Denied | Self::LoginRejected => "denied",
            Self::Missing => "missing",
            Self::CursorExpired => "cursor_expired",
            Self::Throttled { .. } => "throttled",
            Self::Unavailable => "unavailable",
            Self::Malformed => "malformed",
            Self::ResponseTooLarge => "response_too_large",
        }
    }
}

type Result<T> = std::result::Result<T, Error>;

pub struct Client(Backend);

enum Backend {
    Http(Box<HttpClient>),
    Imap(imap::Mailbox),
    #[cfg(target_os = "linux")]
    Smb(smb::Share),
}

impl Client {
    #[cfg(all(debug_assertions, feature = "fixture-evidence"))]
    fn evidence<T>(&self, method: &str, result: &Result<T>, empty: impl FnOnce(&T) -> bool) {
        // Only catalog labels and result classes. Never print arguments, credentials or payloads.
        let provider = match &self.0 {
            Backend::Http(c) => c.provider,
            Backend::Imap(_) => "imap",
            #[cfg(target_os = "linux")]
            Backend::Smb(_) => "smb",
        };
        let outcome = match result {
            Ok(item) if empty(item) => "empty",
            Ok(_) => "ok",
            Err(error) => error.class(),
        };
        eprintln!("OE_SDK_V1 {provider} {method} {outcome}");
    }

    pub fn new(provider: &str, endpoint: &str, credential: &str) -> Result<Self> {
        let backend = match provider {
            "imap" => Backend::Imap(imap::Mailbox::new(endpoint, credential)?),
            #[cfg(target_os = "linux")]
            "smb" => Backend::Smb(smb::Share::new(endpoint, credential)?),
            _ => Backend::Http(Box::new(HttpClient::new(provider, endpoint, credential)?)),
        };
        Ok(Self(backend))
    }

    pub async fn discover(&self, cursor: Option<&str>) -> Result<Page<Collection>> {
        validate_cursor(cursor)?;
        let result = match &self.0 {
            Backend::Http(c) => c.discover(cursor).await,
            Backend::Imap(c) => c.discover(cursor).await,
            #[cfg(target_os = "linux")]
            Backend::Smb(c) => c.discover(cursor).await,
        };
        #[cfg(all(debug_assertions, feature = "fixture-evidence"))]
        self.evidence("discover", &result, |page| page.items.is_empty());
        result
    }

    /// Narrow discovery by a title. This never searches document contents
    /// or turns a returned candidate into an authorized collection.
    pub async fn discover_by_title(
        &self,
        query: &str,
        cursor: Option<&str>,
    ) -> Result<Page<Collection>> {
        validate_cursor(cursor)?;
        match &self.0 {
            Backend::Http(c) if c.provider == "notion" => {
                notion::titles(&c.http, Some(query), cursor).await
            }
            _ => Err(Error::Unsupported),
        }
    }

    /// Re-read the exact selected Notion page, including its trash state.
    /// Search visibility alone is insufficient to start synchronization.
    pub async fn verify_notion_page(&self, page_id: &str) -> Result<()> {
        check_id(page_id)?;
        match &self.0 {
            Backend::Http(c) if c.provider == "notion" => {
                notion::verify_page(&c.http, page_id).await
            }
            _ => Err(Error::Unsupported),
        }
    }

    pub async fn scan(&self, collection: &str, cursor: Option<&str>) -> Result<Page<Document>> {
        let result = self
            .scan_located(collection, cursor)
            .await
            .map(|page| page.map(|d| d.document));
        #[cfg(all(debug_assertions, feature = "fixture-evidence"))]
        self.evidence("scan", &result, |page| page.items.is_empty());
        result
    }

    pub async fn scan_located(
        &self,
        collection: &str,
        cursor: Option<&str>,
    ) -> Result<Page<LocatedDocument>> {
        check_id(collection)?;
        validate_cursor(cursor)?;
        match &self.0 {
            Backend::Http(c) => c.scan(collection, cursor).await,
            Backend::Imap(c) => c.scan(collection, cursor).await.map(|p| p.map(Into::into)),
            #[cfg(target_os = "linux")]
            Backend::Smb(c) => c.scan(collection, cursor).await.map(|p| p.map(Into::into)),
        }
    }

    pub async fn search(
        &self,
        collection: &str,
        query: &str,
        cursor: Option<&str>,
    ) -> Result<Page<Document>> {
        self.search_located(collection, query, cursor)
            .await
            .map(|page| page.map(|item| item.document))
    }

    /// Compare live results with indexed evidence using the same source
    /// boundaries as a scan and a direct read.
    pub async fn search_located(
        &self,
        collection: &str,
        query: &str,
        cursor: Option<&str>,
    ) -> Result<Page<LocatedDocument>> {
        let result = match &self.0 {
            Backend::Http(c) => c.search(collection, query, cursor).await,
            Backend::Imap(_) => Err(Error::Unsupported),
            #[cfg(target_os = "linux")]
            Backend::Smb(_) => Err(Error::Unsupported),
        };
        #[cfg(all(debug_assertions, feature = "fixture-evidence"))]
        self.evidence("search", &result, |page| page.items.is_empty());
        result
    }

    pub async fn read(&self, collection: &str, id: &str) -> Result<Document> {
        let result = self.read_located(collection, id).await.map(|d| d.document);
        #[cfg(all(debug_assertions, feature = "fixture-evidence"))]
        self.evidence("read", &result, |_| false);
        result
    }

    pub async fn read_located(&self, collection: &str, id: &str) -> Result<LocatedDocument> {
        check_id(collection)?;
        check_id(id)?;
        let item = match &self.0 {
            Backend::Http(c) => c.read(collection, id).await?,
            Backend::Imap(c) => c.read(collection, id).await?.into(),
            #[cfg(target_os = "linux")]
            Backend::Smb(c) => c.read(collection, id).await?.into(),
        };
        if item.document.id != id || item.document.collection != collection {
            return Err(Error::Malformed);
        }
        Ok(item)
    }
}

struct HttpClient {
    provider: &'static str,
    http: Transport,
}

impl HttpClient {
    pub fn new(provider: &str, endpoint: &str, credential: &str) -> Result<Self> {
        let provider = *catalog()
            .iter()
            .find(|&&p| p == provider)
            .ok_or(Error::Unsupported)?;
        let http = Transport::new(endpoint, credential, provider)?;
        if matches!(provider, "web" | "google.sites") {
            web::validate(http.endpoint(), provider)?;
        }
        if matches!(provider, "onedrive" | "sharepoint") {
            graph_files::validate(&http, provider)?;
        }
        Ok(Self { provider, http })
    }

    pub async fn discover(&self, cursor: Option<&str>) -> Result<Page<Collection>> {
        match self.provider {
            "github.issues" => github::discover(&self.http, cursor).await,
            "lumapps" => lumapps::discover(&self.http, cursor).await,
            "axero" => axero::discover(&self.http, cursor).await,
            "slab" => slab::discover(&self.http, cursor).await,
            "highspot" => highspot::discover(&self.http, cursor).await,
            "loopio" => loopio::discover(&self.http, cursor).await,
            "azure.datalake" => azure_lake::discover(&self.http, cursor).await,
            "egnyte" => egnyte::discover(&self.http, cursor).await,
            "guru" => guru::discover(&self.http, cursor).await,
            "document360" => document360::discover(&self.http, cursor).await,
            "testrail" => testrail::discover(&self.http, cursor).await,
            "xenforo" => xenforo::discover(&self.http, cursor).await,
            "discourse" => discourse::discover(&self.http, cursor).await,
            "braintrust" => braintrust::discover(&self.http, cursor).await,
            "drupal" => drupal::discover(&self.http, cursor).await,
            "gitbook" => gitbook::discover(&self.http, cursor).await,
            "web" | "google.sites" => web::discover(&self.http, cursor).await,
            "box" => box_cloud::discover(&self.http, cursor).await,
            "dropbox" => dropbox::discover(&self.http, cursor).await,
            "gong" => gong::discover(&self.http, cursor).await,
            "zoom" => zoom::discover(&self.http, cursor).await,
            "productboard" => productboard::discover(&self.http, cursor).await,
            "fireflies" => fireflies::discover(&self.http, cursor).await,
            "zulip" => zulip::discover(&self.http, cursor).await,
            "discord" => discord::discover(&self.http, cursor).await,
            "s3" | "r2" | "oci.storage" => s3::discover(&self.http, cursor).await,
            "google.cloud_storage" => gcs::discover(&self.http, cursor).await,
            "airtable" => airtable::discover(&self.http, cursor).await,
            "hubspot" => hubspot::discover(&self.http, cursor).await,
            "salesforce" => salesforce::discover(&self.http, cursor).await,
            "coda" => coda::discover(&self.http, cursor).await,
            "canvas" => canvas::discover(&self.http, cursor).await,
            "zendesk" => zendesk::discover(&self.http, cursor).await,
            "bookstack" => bookstack::discover(&self.http, cursor).await,
            "freshdesk" => freshdesk::discover(&self.http, cursor).await,
            "clickup" => clickup::discover(&self.http, cursor).await,
            "youtrack" => youtrack::discover(&self.http, cursor).await,
            "asana" => asana::discover(&self.http, cursor).await,
            "onedrive" | "sharepoint" => graph_files::discover(&self.http, cursor).await,
            "bitbucket" => bitbucket::discover(&self.http, cursor).await,
            "gitlab" => gitlab::discover(&self.http, cursor).await,
            "notion" => notion::discover(&self.http, cursor).await,
            "outline" => outline::discover(&self.http, cursor).await,
            "confluence" => confluence::discover(&self.http, cursor).await,
            "mediawiki" | "wikipedia" => wiki::discover(&self.http, cursor).await,
            "teams" => teams::discover(&self.http, cursor).await,
            "google.gmail" => gmail::discover(&self.http, cursor).await,
            "linear" => linear::discover(&self.http, cursor).await,
            "slack" => slack::discover(&self.http, cursor).await,
            "microsoft.graph" => outlook::discover(&self.http, cursor).await,
            "google.drive" => drive::discover(&self.http, cursor).await,
            "jira.cloud" | "jira.data_center" => {
                jira::discover(&self.http, self.provider, cursor).await
            }
            _ => Err(Error::Unsupported),
        }
    }

    pub async fn scan(
        &self,
        collection: &str,
        cursor: Option<&str>,
    ) -> Result<Page<LocatedDocument>> {
        let page = match self.provider {
            "github.issues" => github::scan(&self.http, collection, cursor).await,
            "lumapps" => lumapps::scan(&self.http, collection, cursor).await,
            "axero" => axero::scan(&self.http, collection, cursor).await,
            "slab" => slab::list(&self.http, collection, None, cursor).await,
            "highspot" => highspot::scan(&self.http, collection, cursor).await,
            "loopio" => loopio::scan(&self.http, collection, cursor).await,
            "azure.datalake" => azure_lake::scan(&self.http, collection, cursor).await,
            "egnyte" => egnyte::scan(&self.http, collection, cursor).await,
            "guru" => guru::scan(&self.http, collection, cursor).await,
            "document360" => document360::scan(&self.http, collection, cursor).await,
            "testrail" => return testrail::scan(&self.http, collection, cursor).await,
            "xenforo" => xenforo::scan(&self.http, collection, cursor).await,
            "discourse" => discourse::scan(&self.http, collection, cursor).await,
            "braintrust" => braintrust::scan(&self.http, collection, cursor).await,
            "drupal" => drupal::scan(&self.http, collection, cursor).await,
            "gitbook" => gitbook::scan(&self.http, collection, cursor).await,
            "web" | "google.sites" => web::scan(&self.http, collection, cursor).await,
            "box" => box_cloud::scan(&self.http, collection, cursor).await,
            "dropbox" => dropbox::scan(&self.http, collection, cursor).await,
            "gong" => gong::scan(&self.http, collection, cursor).await,
            "zoom" => zoom::scan(&self.http, collection, cursor).await,
            "productboard" => productboard::scan(&self.http, collection, cursor).await,
            "fireflies" => fireflies::list(&self.http, collection, None, cursor).await,
            "zulip" => zulip::list(&self.http, collection, None, cursor).await,
            "discord" => discord::scan(&self.http, collection, cursor).await,
            "s3" | "r2" | "oci.storage" => s3::scan(&self.http, collection, cursor).await,
            "google.cloud_storage" => gcs::scan(&self.http, collection, cursor).await,
            "airtable" => airtable::scan(&self.http, collection, cursor).await,
            "hubspot" => hubspot::list(&self.http, collection, None, cursor).await,
            "salesforce" => salesforce::scan(&self.http, collection, cursor).await,
            "coda" => coda::scan(&self.http, collection, cursor).await,
            "canvas" => canvas::scan(&self.http, collection, cursor).await,
            "zendesk" => zendesk::scan(&self.http, collection, cursor).await,
            "bookstack" => bookstack::scan(&self.http, collection, cursor).await,
            "freshdesk" => freshdesk::scan(&self.http, collection, cursor).await,
            "clickup" => clickup::scan(&self.http, collection, cursor).await,
            "youtrack" => return youtrack::scan(&self.http, collection, cursor).await,
            "asana" => asana::scan(&self.http, collection, cursor).await,
            "onedrive" | "sharepoint" => graph_files::scan(&self.http, collection, cursor).await,
            "bitbucket" => bitbucket::scan(&self.http, collection, cursor).await,
            "gitlab" => gitlab::list(&self.http, collection, None, cursor).await,
            "notion" => return notion::scan(&self.http, collection, cursor).await,
            "outline" => outline::list(&self.http, collection, None, cursor).await,
            "confluence" => confluence::scan(&self.http, collection, cursor).await,
            "mediawiki" | "wikipedia" => wiki::list(&self.http, collection, None, cursor).await,
            "teams" => teams::scan(&self.http, collection, cursor).await,
            "google.gmail" => gmail::list(&self.http, collection, None, cursor).await,
            "linear" => return linear::list(&self.http, collection, None, cursor).await,
            "microsoft.graph" => outlook::scan(&self.http, collection, cursor).await,
            "google.drive" => drive::list(&self.http, collection, None, cursor).await,
            "jira.cloud" | "jira.data_center" => {
                return jira::list(&self.http, self.provider, collection, None, cursor).await;
            }
            _ => Err(Error::Unsupported),
        }?;
        Ok(page.map(Into::into))
    }

    /// Live, source-scoped search. Unsupported operations never fall back to
    /// a broader query, a scan or a different provider.
    pub async fn search(
        &self,
        collection: &str,
        query: &str,
        cursor: Option<&str>,
    ) -> Result<Page<LocatedDocument>> {
        validate_cursor(cursor)?;
        check_id(collection)?;
        if query.trim().is_empty() || query.len() > 1024 || query.chars().any(char::is_control) {
            return Err(Error::InvalidInput);
        }
        let page = match self.provider {
            "slack" => slack::search(&self.http, collection, query, cursor).await,
            "slab" => slab::list(&self.http, collection, Some(query), cursor).await,
            "fireflies" => fireflies::list(&self.http, collection, Some(query), cursor).await,
            "zulip" => zulip::list(&self.http, collection, Some(query), cursor).await,
            "hubspot" => hubspot::list(&self.http, collection, Some(query), cursor).await,
            "gitlab" => gitlab::list(&self.http, collection, Some(query), cursor).await,
            "outline" => outline::list(&self.http, collection, Some(query), cursor).await,
            "mediawiki" | "wikipedia" => {
                wiki::list(&self.http, collection, Some(query), cursor).await
            }
            "google.gmail" => gmail::list(&self.http, collection, Some(query), cursor).await,
            "linear" => return linear::list(&self.http, collection, Some(query), cursor).await,
            "onyx" => onyx::search(&self.http, collection, query, cursor).await,
            "google.drive" => drive::list(&self.http, collection, Some(query), cursor).await,
            "jira.cloud" | "jira.data_center" => {
                return jira::list(&self.http, self.provider, collection, Some(query), cursor)
                    .await;
            }
            _ => Err(Error::Unsupported),
        }?;
        Ok(page.map(Into::into))
    }

    pub async fn read(&self, collection: &str, id: &str) -> Result<LocatedDocument> {
        let item = match self.provider {
            "github.issues" => github::read(&self.http, collection, id).await?,
            "lumapps" => lumapps::read(&self.http, collection, id).await?,
            "axero" => axero::read(&self.http, collection, id).await?,
            "slab" => slab::read(&self.http, collection, id).await?,
            "highspot" => highspot::read(&self.http, collection, id).await?,
            "loopio" => loopio::read(&self.http, collection, id).await?,
            "azure.datalake" => azure_lake::read(&self.http, collection, id).await?,
            "egnyte" => egnyte::read(&self.http, collection, id).await?,
            "guru" => guru::read(&self.http, collection, id).await?,
            "document360" => document360::read(&self.http, collection, id).await?,
            "testrail" => return testrail::read(&self.http, collection, id).await,
            "xenforo" => xenforo::read(&self.http, collection, id).await?,
            "discourse" => discourse::read(&self.http, collection, id).await?,
            "braintrust" => braintrust::read(&self.http, collection, id).await?,
            "drupal" => drupal::read(&self.http, collection, id).await?,
            "gitbook" => gitbook::read(&self.http, collection, id).await?,
            "web" | "google.sites" => web::read(&self.http, collection, id).await?,
            "box" => box_cloud::read(&self.http, collection, id).await?,
            "dropbox" => dropbox::read(&self.http, collection, id).await?,
            "gong" => gong::read(&self.http, collection, id).await?,
            "zoom" => zoom::read(&self.http, collection, id).await?,
            "productboard" => productboard::read(&self.http, collection, id).await?,
            "fireflies" => fireflies::read(&self.http, collection, id).await?,
            "zulip" => zulip::read(&self.http, collection, id).await?,
            "discord" => discord::read(&self.http, collection, id).await?,
            "s3" | "r2" | "oci.storage" => s3::read(&self.http, collection, id).await?,
            "google.cloud_storage" => gcs::read(&self.http, collection, id).await?,
            "airtable" => airtable::read(&self.http, collection, id).await?,
            "hubspot" => hubspot::read(&self.http, collection, id).await?,
            "salesforce" => salesforce::read(&self.http, collection, id).await?,
            "coda" => coda::read(&self.http, collection, id).await?,
            "canvas" => canvas::read(&self.http, collection, id).await?,
            "zendesk" => zendesk::read(&self.http, collection, id).await?,
            "bookstack" => bookstack::read(&self.http, collection, id).await?,
            "freshdesk" => freshdesk::read(&self.http, collection, id).await?,
            "clickup" => clickup::read(&self.http, collection, id).await?,
            "youtrack" => return youtrack::read(&self.http, collection, id).await,
            "asana" => asana::read(&self.http, collection, id).await?,
            "onedrive" | "sharepoint" => graph_files::read(&self.http, collection, id).await?,
            "bitbucket" => bitbucket::read(&self.http, collection, id).await?,
            "gitlab" => gitlab::read(&self.http, collection, id).await?,
            "notion" => return notion::read(&self.http, collection, id).await,
            "outline" => outline::read(&self.http, collection, id).await?,
            "confluence" => confluence::read(&self.http, collection, id).await?,
            "mediawiki" | "wikipedia" => wiki::read(&self.http, collection, id).await?,
            "teams" => teams::read(&self.http, collection, id).await?,
            "google.gmail" => gmail::read(&self.http, collection, id).await?,
            "linear" => return linear::read(&self.http, collection, id).await,
            "slack" => slack::read(&self.http, collection, id).await?,
            "microsoft.graph" => outlook::read(&self.http, collection, id).await?,
            "google.drive" => drive::read(&self.http, collection, id).await?,
            "jira.cloud" | "jira.data_center" => {
                return jira::read(&self.http, self.provider, collection, id).await;
            }
            _ => return Err(Error::Unsupported),
        };
        Ok(item.into())
    }
}

fn validate_cursor(cursor: Option<&str>) -> Result<()> {
    if cursor.is_some_and(|c| c.is_empty() || c.len() > 4096 || c.chars().any(char::is_control)) {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

fn check_id(id: &str) -> Result<()> {
    if id.trim().is_empty()
        || id.len() > 1536
        || matches!(id, "." | "..")
        || id.contains(['/', '\\', '%', '?', '#'])
        || id.chars().any(char::is_control)
    {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

fn string<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v.get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        .ok_or(Error::Malformed)
}

fn numeric_page(cursor: Option<&str>) -> Result<u32> {
    cursor
        .unwrap_or("1")
        .parse::<u32>()
        .ok()
        .filter(|n| (1..1_000_000).contains(n))
        .ok_or(Error::InvalidInput)
}

fn timestamp(value: &str) -> Result<DateTime<Utc>> {
    value.parse().map_err(|_| Error::Malformed)
}

fn revision(fields: &[&str]) -> String {
    let mut h = Sha256::new();
    for field in fields {
        h.update((field.len() as u64).to_be_bytes());
        h.update(field.as_bytes());
    }
    hex::encode(h.finalize())
}

fn source_url(v: &Value, name: &str) -> Option<String> {
    let url = url::Url::parse(v.get(name)?.as_str()?).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
        .then(|| url.to_string())
}
