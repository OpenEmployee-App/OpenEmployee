use super::{Runtime, bounded_json, retry_seconds};
use chrono::{DateTime, SecondsFormat, Utc};
use openemployee_store::{
    Error, InboxFailure as Failure, InboxLease, InboxMessage, InboxPage, Keyring, Store,
    checked_endpoint,
};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::BTreeSet, time::Duration};

type Read<T> = Result<T, Failure>;
use Failure::InvalidResponse as Invalid;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

struct Reader<'a> {
    store: &'a Store,
    runtime: &'a Runtime,
    lease: &'a InboxLease,
    token: &'a str,
    base: Url,
}

#[derive(Clone, Copy, PartialEq)]
enum Lookup {
    Graph,
    Snapshot,
    History,
    Message,
}

impl Runtime {
    pub async fn poll_mail(&self, store: &Store, key: &Keyring) -> Result<bool, Error> {
        let Some(lease) = store.claim_inbox().await? else {
            return Ok(false);
        };
        // Keep headroom for committing the page before the 90-second lease expires.
        let fetched = tokio::time::timeout(Duration::from_secs(70), async {
            let token = lease.credential(key).map_err(|_| Failure::Unauthorized)?;
            let cursor = lease.cursor(key).map_err(|_| Invalid)?;
            let cursor = cursor.as_ref().map(|s| s.as_str());
            let reader = Reader {
                store,
                runtime: self,
                lease: &lease,
                token: &token,
                base: checked_endpoint(&lease.endpoint).map_err(|_| Invalid)?,
            };
            match lease.provider.as_str() {
                "microsoft.graph" => reader.graph(cursor).await,
                "google.gmail" => reader.gmail(cursor).await,
                _ => Err(Invalid),
            }
        })
        .await
        .unwrap_or(Err(Failure::Unavailable));
        let failure = match fetched {
            Ok(page) => match store.finish_inbox(key, &lease, page).await {
                Ok(_) | Err(Error::Conflict(_)) => return Ok(true),
                Err(Error::Denied) => Failure::Unauthorized,
                Err(Error::Invalid(_)) => Invalid,
                Err(other) => return Err(other),
            },
            Err(reason) => reason,
        };
        match store.inbox_failed(&lease, failure).await {
            Ok(()) | Err(Error::Conflict(_)) => Ok(true),
            Err(other) => Err(other),
        }
    }
}

impl Reader<'_> {
    fn url(&self, path: &[&str]) -> Read<Url> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| Invalid)?
            .pop_if_empty()
            .extend(path);
        Ok(url)
    }

    async fn read<T: DeserializeOwned>(&self, url: Url, lookup: Lookup) -> Read<Option<T>> {
        self.store
            .check_inbox(self.lease)
            .await
            .map_err(|_| Failure::Unauthorized)?;
        let mut request = self.runtime.client.get(url).bearer_auth(self.token);
        if lookup == Lookup::Graph {
            request = request.header("Prefer", r#"IdType="ImmutableId", odata.maxpagesize=25"#);
        }
        let response = request.send().await.map_err(|_| Failure::Unavailable)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND if lookup == Lookup::Message => return Ok(None),
            StatusCode::GONE if lookup == Lookup::Graph => return Err(Failure::ExpiredCursor),
            StatusCode::NOT_FOUND if lookup == Lookup::History => {
                return Err(Failure::ExpiredCursor);
            }
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => {
                return Err(Failure::Throttled(
                    retry_seconds(response.headers()).unwrap_or(60),
                ));
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(Failure::Unauthorized),
            status if status.is_server_error() => return Err(Failure::Unavailable),
            _ => return Err(Invalid),
        }
        let value = bounded_json(response, 512_000, Some(self.token))
            .await
            .ok_or(Invalid)?;
        serde_json::from_value(value).map(Some).map_err(|_| Invalid)
    }

    async fn graph(&self, cursor: Option<&str>) -> Read<InboxPage> {
        let mut url = self.url(&["me", "mailFolders", "inbox", "messages", "delta"])?;
        if let Some(query) = cursor {
            graph_query(query, None)?;
            url.set_query(Some(query));
        } else {
            let time = self
                .lease
                .lower_bound
                .to_rfc3339_opts(SecondsFormat::Secs, true);
            url.query_pairs_mut()
                .append_pair(
                    "$select",
                    "id,receivedDateTime,subject,bodyPreview,from,isDraft",
                )
                .append_pair("$filter", &format!("receivedDateTime ge {time}"));
        }
        let body: GraphPage = self
            .read(url.clone(), Lookup::Graph)
            .await?
            .ok_or(Invalid)?;
        let (link, more) = match (body.next, body.delta) {
            (Some(value), None) => (value, true),
            (None, Some(value)) => (value, false),
            _ => return Err(Invalid),
        };
        let query = graph_link(&url, &link, more)?;
        let mut messages = Vec::new();
        if body.value.len() > 50 {
            return Err(Invalid);
        }
        for item in body.value {
            if item.removed.is_some() || item.is_draft == Some(true) {
                continue;
            }
            if item.is_draft != Some(false) {
                return Err(Invalid);
            }
            messages.push(InboxMessage {
                id: item.id,
                received_at: item.received_date_time.ok_or(Invalid)?,
                subject: item.subject.unwrap_or_default(),
                excerpt: item.body_preview.unwrap_or_default(),
                sender: item
                    .from
                    .and_then(|from| from.email_address.address)
                    .unwrap_or_default(),
            });
        }
        Ok(InboxPage {
            messages,
            cursor: query,
            more,
        })
    }
}

// Continue only the original Inbox delta request. The provider supplies an
// opaque query, never the authority, path or next destination for the client.
fn graph_link(request: &Url, link: &str, more: bool) -> Read<String> {
    let url = Url::parse(link).map_err(|_| Invalid)?;
    if url.origin() != request.origin()
        || url.path() != request.path()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(Invalid);
    }
    let query = url.query().ok_or(Invalid)?;
    graph_query(query, Some(more))?;
    Ok(query.to_string())
}

fn graph_query(query: &str, more: Option<bool>) -> Read<()> {
    let mut pairs = url::form_urlencoded::parse(query.as_bytes());
    let (key, value) = pairs.next().ok_or(Invalid)?;
    if query.len() > 16_384
        || value.is_empty()
        || pairs.next().is_some()
        || !match key.as_ref() {
            "$skiptoken" => more != Some(false),
            "$deltatoken" => more != Some(true),
            _ => false,
        }
    {
        return Err(Invalid);
    }
    Ok(())
}

#[derive(Deserialize)]
struct GraphPage {
    value: Vec<GraphMessage>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    delta: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GraphMessage {
    id: String,
    #[serde(rename = "@removed")]
    removed: Option<serde_json::Map<String, serde_json::Value>>,
    received_date_time: Option<DateTime<Utc>>,
    is_draft: Option<bool>,
    subject: Option<String>,
    body_preview: Option<String>,
    from: Option<GraphSender>,
}

#[derive(Deserialize)]
struct GraphSender {
    #[serde(rename = "emailAddress")]
    email_address: Address,
}

#[derive(Deserialize)]
struct Address {
    address: Option<String>,
}

// Capture a history ID *before* listing the initial inbox. New arrivals
// during pagination are replayed from that point, with duplicate IDs absorbed
// by the same transaction as the next cursor.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GmailCursor {
    snapshot: bool,
    history: String,
    page: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailPage {
    history_id: Option<String>,
    next_page_token: Option<String>,
    result_size_estimate: Option<u64>,
    messages: Option<Vec<Reference>>,
    history: Option<Vec<Change>>,
}

#[derive(Deserialize)]
struct Reference {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    #[serde(default)]
    messages_added: Vec<Added>,
    #[serde(default)]
    labels_added: Vec<LabelChange>,
}

#[derive(Deserialize)]
struct Added {
    message: Reference,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LabelChange {
    message: Reference,
    label_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailMessage {
    id: String,
    label_ids: Vec<String>,
    internal_date: String,
    snippet: Option<String>,
    payload: Payload,
}

#[derive(Deserialize)]
struct Payload {
    #[serde(default)]
    headers: Vec<Header>,
}

#[derive(Deserialize)]
struct Header {
    name: String,
    value: String,
}

fn history_id(value: &str) -> Read<u64> {
    value
        .parse::<u64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or(Invalid)
}

impl Reader<'_> {
    async fn gmail(&self, cursor: Option<&str>) -> Read<InboxPage> {
        let mut state: GmailCursor = if let Some(saved) = cursor {
            serde_json::from_str(saved).map_err(|_| Invalid)?
        } else {
            let mut url = self.url(&["users", "me", "profile"])?;
            url.query_pairs_mut().append_pair("fields", "historyId");
            let profile: GmailPage = self.read(url, Lookup::Snapshot).await?.ok_or(Invalid)?;
            GmailCursor {
                snapshot: true,
                history: profile.history_id.ok_or(Invalid)?,
                page: None,
            }
        };
        let baseline = history_id(&state.history)?;
        let (mut url, kind) = if state.snapshot {
            let mut url = self.url(&["users", "me", "messages"])?;
            // Gmail's after: is exclusive and second-granularity. The store
            // applies the precise lower bound to the authenticated timestamp.
            url.query_pairs_mut()
                .append_pair("labelIds", "INBOX")
                .append_pair(
                    "q",
                    &format!("after:{}", self.lease.lower_bound.timestamp() - 1),
                )
                .append_pair("fields", "nextPageToken,messages(id),resultSizeEstimate");
            (url, Lookup::Snapshot)
        } else {
            let mut url = self.url(&["users", "me", "history"])?;
            url.query_pairs_mut().append_pair("labelId","INBOX")
                .append_pair("startHistoryId",&state.history)
                .append_pair("historyTypes","messageAdded").append_pair("historyTypes","labelAdded")
                .append_pair("fields","nextPageToken,historyId,history(messagesAdded(message(id)),labelsAdded(message(id),labelIds))");
            (url, Lookup::History)
        };
        url.query_pairs_mut().append_pair("maxResults", "20");
        if let Some(token) = &state.page {
            url.query_pairs_mut().append_pair("pageToken", token);
        }
        let result: GmailPage = self.read(url, kind).await?.ok_or(Invalid)?;
        if let Some(token) = &result.next_page_token
            && (token.is_empty()
                || token.len() > 4096
                || token.chars().any(char::is_control)
                || state.page.as_ref() == Some(token))
        {
            return Err(Invalid);
        }
        state.page = result.next_page_token;
        let mut ids = BTreeSet::new();
        if state.snapshot {
            if result.messages.is_none() && result.result_size_estimate != Some(0) {
                return Err(Invalid);
            }
            ids.extend(
                result
                    .messages
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| m.id),
            );
            state.snapshot = state.page.is_some();
        } else {
            let latest = result.history_id.ok_or(Invalid)?;
            if history_id(&latest)? < baseline {
                return Err(Invalid);
            }
            for change in result.history.unwrap_or_default() {
                ids.extend(change.messages_added.into_iter().map(|m| m.message.id));
                ids.extend(
                    change
                        .labels_added
                        .into_iter()
                        .filter(|m| m.label_ids.iter().any(|label| label == "INBOX"))
                        .map(|m| m.message.id),
                );
            }
            if state.page.is_none() {
                state.history = latest
            }
        }
        if ids.len() > 50 {
            return Err(Invalid);
        }
        let mut messages = Vec::new();
        for id in ids {
            if id.is_empty()
                || id.len() > 512
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Err(Invalid);
            }
            let mut url = self.url(&["users", "me", "messages", &id])?;
            url.query_pairs_mut()
                .append_pair("format", "metadata")
                .append_pair("metadataHeaders", "Subject")
                .append_pair("metadataHeaders", "From")
                .append_pair(
                    "fields",
                    "id,labelIds,internalDate,snippet,payload(headers)",
                );
            let Some(item): Option<GmailMessage> = self.read(url, Lookup::Message).await? else {
                // The message was deleted between listing and hydration.
                continue;
            };
            if item.id != id {
                return Err(Invalid);
            }
            if !item.label_ids.iter().any(|v| v == "INBOX")
                || item
                    .label_ids
                    .iter()
                    .any(|v| matches!(v.as_str(), "DRAFT" | "TRASH" | "SPAM"))
            {
                continue;
            }
            let header = |name: &str| {
                item.payload
                    .headers
                    .iter()
                    .find(|h| h.name.eq_ignore_ascii_case(name))
                    .map(|h| h.value.clone())
                    .unwrap_or_default()
            };
            messages.push(InboxMessage {
                id,
                received_at: DateTime::from_timestamp_millis(
                    item.internal_date.parse().map_err(|_| Invalid)?,
                )
                .ok_or(Invalid)?,
                subject: header("Subject"),
                sender: header("From"),
                excerpt: item.snippet.unwrap_or_default(),
            });
        }
        Ok(InboxPage {
            messages,
            more: state.page.is_some(),
            cursor: serde_json::to_string(&state).map_err(|_| Invalid)?,
        })
    }
}
