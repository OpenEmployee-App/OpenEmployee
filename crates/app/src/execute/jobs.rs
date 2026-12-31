//! Provider responses can include secrets or private fields unrelated to a
//! grant. Check the record identity and project before saving any evidence.
use super::{EVIDENCE_LIMIT, Runtime, authenticated, bounded_json, path};
use chrono::DateTime;
use openemployee_domain::{Effect, integrations::Verification, presets::jobs::*};
use openemployee_store::{Lease, LivePermit, OperationAccess, Store, checked_endpoint};
use serde_json::{Value, json};

pub(super) mod airtable;
mod asana;
pub(super) mod calendar;
mod clickup;
pub(super) mod confluence;
pub(super) mod crm;
mod freshdesk;
mod gitlab;
pub(super) mod issue_publication;
mod kubernetes;
pub(super) mod mediawiki;
pub(super) mod notion;
mod personio;
pub(super) mod testrail;
#[cfg(all(
    test,
    not(any(
        feature = "ci-test-rest",
        feature = "ci-test-rest-knowledge",
        feature = "ci-test-rest-other"
    ))
))]
mod tests;
pub(super) mod zendesk;

/// A rejected attempt cannot be credited from a concurrent actor's update.
/// A timeout or an in-use Stripe idempotency key can still hide a completed
/// effect and must follow the ordinary read-back/reconciliation path.
pub(super) fn rejected(provider: &str, status: reqwest::StatusCode) -> bool {
    (preset(provider).is_some()
        || matches!(
            provider,
            "http.openapi"
                | "github.issues"
                | "jira.cloud"
                | "jira.data_center"
                | "microsoft.graph"
                | "google.calendar"
        ))
        && status.is_client_error()
        && status != reqwest::StatusCode::REQUEST_TIMEOUT
        && !(provider == STRIPE && status == reqwest::StatusCode::CONFLICT)
}

// Only a definitive response from the write itself can explain a rejected
// edit. Read failures and ambiguous writes take their existing paths.
pub(super) fn write_refusal(status: reqwest::StatusCode) -> openemployee_store::ProviderResult {
    use openemployee_store::ProviderResult;
    use reqwest::StatusCode;
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ProviderResult::WriteAccessDenied,
        StatusCode::TOO_MANY_REQUESTS => ProviderResult::WriteRateLimited,
        _ => ProviderResult::NotDispatched,
    }
}

pub(super) fn api_request(
    provider: &str,
    request: reqwest::RequestBuilder,
    token: Option<&str>,
) -> reqwest::RequestBuilder {
    let request = match (provider, token) {
        (FRESHDESK, Some(key)) => request.basic_auth(key, Some("X")),
        _ => authenticated(request, token),
    };
    if preset(provider).is_some() {
        request
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
    } else {
        request
    }
}

pub(super) fn readback_request(
    con: &OperationAccess,
    request: reqwest::RequestBuilder,
    token: Option<&str>,
) -> reqwest::RequestBuilder {
    let request = api_request(&con.provider, request, token);
    if con.provider == openemployee_domain::browser::PROVIDER {
        return request
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .header(reqwest::header::ACCEPT, "application/json");
    }
    if con.provider == "http.openapi"
        || con.operation.shared_patch()
        || matches!(
            con.operation.capability.as_str(),
            "tracker.issue.rename" | "calendar.event.rename"
        )
    {
        request.header(reqwest::header::CACHE_CONTROL, "no-cache")
    } else if con.provider == CONFLUENCE {
        request.query(&openemployee_domain::presets::jobs::confluence::page_query())
    } else if preset(&con.provider).is_some() && !con.operation.fixed_query.is_empty() {
        request.query(&con.operation.fixed_query)
    } else {
        request
    }
}

// A proxy can return a ranged representation with status 200. Even valid
// JSON in that response is not proof of a complete record.
fn complete_record(response: &reqwest::Response) -> bool {
    response.status() == reqwest::StatusCode::OK
        && !response
            .headers()
            .contains_key(reqwest::header::CONTENT_RANGE)
}

/// A partial or ambiguous representation cannot establish a version boundary.
pub(super) fn record_version(response: &reqwest::Response) -> Option<&str> {
    use reqwest::header::ETAG;
    if !complete_record(response) {
        return None;
    }
    let mut tags = response.headers().get_all(ETAG).iter();
    let value = tags.next()?.to_str().ok()?;
    (tags.next().is_none() && openemployee_domain::integrations::strong_etag(value))
        .then_some(value)
}

/// An asynchronous or lost response doesn't establish who wrote the record.
/// The GET never sends the attempt ID. A connector can report the ID that
/// actually produced the current revision; duplicated evidence is ambiguous.
fn applied_attempt(
    permit: &openemployee_store::LivePermit,
    response: &reqwest::Response,
    acknowledged: bool,
) -> bool {
    let mut applied = response
        .headers()
        .get_all("openemployee-applied-attempt")
        .iter();
    match applied.next() {
        None => acknowledged,
        Some(value) => {
            (permit.rename_with_readback()
                || permit.connection().operation.idempotency_header.is_some())
                && applied.next().is_none()
                && value.as_bytes() == permit.id().to_string().as_bytes()
        }
    }
}

pub(super) async fn readback_proof(
    permit: &openemployee_store::LivePermit,
    response: reqwest::Response,
    token: Option<&str>,
    acknowledged: bool,
) -> Option<Value> {
    let con = permit.connection();
    let effect = permit.effect();
    if con.provider == openemployee_domain::browser::PROVIDER {
        let mut kinds = response
            .headers()
            .get_all(reqwest::header::CONTENT_TYPE)
            .iter();
        let kind = kinds.next()?.to_str().ok()?.split(';').next()?.trim();
        if response.status() != reqwest::StatusCode::OK
            || response
                .headers()
                .contains_key(reqwest::header::CONTENT_RANGE)
            || kinds.next().is_some()
            || !kind.eq_ignore_ascii_case("application/json")
        {
            return None;
        }
        let record = unique_record(response, EVIDENCE_LIMIT, token).await?;
        return openemployee_domain::browser::readback(effect, &record);
    }
    if (con.operation.shared_patch() || permit.rename_with_readback())
        && (!complete_record(&response) || !applied_attempt(permit, &response, acknowledged))
    {
        return None;
    }
    if let Some(arg) = &con.operation.etag_argument
        && record_version(&response)? == effect.arguments.get(arg)?.as_str()?
    {
        return None;
    }
    let disputed_version = if permit.rename_with_readback() && !acknowledged {
        let tag = record_version(&response)?;
        if tag.len() <= 2 {
            return None;
        }
        Some(openemployee_domain::sha256(tag.as_bytes()))
    } else {
        None
    };
    let body = readback_body(&con.provider, effect, response, token).await?;
    if con.provider == "http.openapi" {
        return openemployee_domain::openapi::readback(&con.operation, effect, &body);
    }
    let mut receipt = proof(&con.provider, effect, body)?;
    if let Some(version) = disputed_version {
        receipt["applied_attempt"] = json!(permit.id());
        receipt["record_version_sha256"] = json!(version);
    }
    Some(receipt)
}

pub(super) async fn unique_record(
    response: reqwest::Response,
    limit: usize,
    token: Option<&str>,
) -> Option<Value> {
    let bytes = super::bounded_bytes(response, limit).await?;
    let record = serde_json::from_slice::<crate::unique_json::Unique>(&bytes)
        .ok()?
        .0;
    if token.is_some_and(|secret| super::contains_credential(&record, secret)) {
        return None;
    }
    Some(record)
}

pub(super) async fn response_body(
    provider: &str,
    response: reqwest::Response,
    token: Option<&str>,
) -> Option<Value> {
    // Check before projection: retaining the last ID, status or version
    // could turn contradictory provider evidence into a verified receipt.
    let typed_job = preset(provider).is_some();
    let value = if typed_job {
        unique_record(response, EVIDENCE_LIMIT, token).await?
    } else {
        bounded_json(response, EVIDENCE_LIMIT, token).await?
    };
    // Some provider gateways return both a projected record and an error.
    // A matching value cannot turn that failed request into a receipt.
    if typed_job && (value.get("error").is_some() || value.get("errors").is_some()) {
        return None;
    }
    if provider == CONFLUENCE
        && confluence::text(&value).is_some_and(|text| token.is_some_and(|t| text.contains(t)))
    {
        return None;
    }
    if provider == FRESHDESK {
        use base64::{Engine, engine::general_purpose::STANDARD};
        // The normal check covers the raw key. Basic's encoded wire value
        // must never be accepted in a provider response either.
        let encoded = STANDARD.encode(format!("{}:X", token?));
        if super::contains_credential(&value, &encoded) {
            return None;
        }
    }
    Some(value)
}

// GitHub uses the same issue route for pull requests, and numbers are
// unique only within a repository. Polls and readbacks need the same proof.
pub(super) async fn readback_body(
    provider: &str,
    effect: &Effect,
    response: reqwest::Response,
    token: Option<&str>,
) -> Option<Value> {
    if (preset(provider).is_some()
        || provider == "http.openapi"
        || matches!(
            effect.capability.as_str(),
            "tracker.issue.read"
                | "tracker.issue.rename"
                | "chat.channel.read"
                | "mail.message.read"
                | "file.metadata.read"
                | "calendar.event.read"
                | "calendar.event.rename"
        ))
        && !complete_record(&response)
    {
        return None;
    }
    if (effect.capability == "chat.channel.read" && matches!(provider, "teams" | "slack"))
        || native_mail(provider, effect)
        || (effect.capability == "file.metadata.read"
            && matches!(provider, "microsoft.graph" | "google.drive"))
    {
        // A later JSON key must not obscure a draft, shortcut or deletion marker.
        return unique_record(response, EVIDENCE_LIMIT, token).await;
    }
    if provider != "github.issues"
        || !matches!(
            effect.capability.as_str(),
            "tracker.issue.read" | "tracker.issue.rename"
        )
    {
        return response_body(provider, response, token).await;
    }
    let url = response.url().to_string();
    let (repo, number) = url.rsplit_once("/issues/")?;
    let item = response_body(provider, response, token).await?;
    let actual = item["number"].as_u64()?;
    if actual == 0
        || actual.to_string() != number
        || number != effect.target.resource
        || item["url"] != url
        || item["repository_url"] != repo
        || item.get("pull_request").is_some()
    {
        return None;
    }
    if effect.capability == "tracker.issue.read" {
        return Some(item);
    }
    Some(json!({"number":actual,"title":item["title"].as_str()?}))
}

impl Runtime {
    pub(super) async fn job_preflight(
        &self,
        store: &Store,
        lease: &Lease,
        permit: &LivePermit,
        token: Option<&str>,
    ) -> bool {
        let con = permit.connection();
        let effect = permit.effect();
        let Verification::Readback { path: segments, .. } = &con.operation.verification else {
            return matches!(con.operation.verification, Verification::Read);
        };
        if con.provider == FRESHDESK {
            let Some(key) = token else {
                return false;
            };
            if self
                .check_responder(&con.endpoint, effect, key)
                .await
                .is_none()
                || store.recheck_job_dispatch(lease, permit).await.is_err()
            {
                return false;
            }
        }
        let Some(url) = checked_endpoint(&con.endpoint)
            .ok()
            .and_then(|base| path(base, segments, effect, None))
        else {
            return false;
        };
        let Ok(response) = readback_request(con, self.client.get(url), token)
            .send()
            .await
        else {
            return false;
        };
        let Some(v) = readback_body(&con.provider, effect, response, token).await else {
            return false;
        };
        let id = effect.target.resource.as_str();
        match con.provider.as_str() {
            "github.issues" => v.get("title") != effect.arguments.get("title"),
            CONFLUENCE => confluence::can_review(&v, effect),
            CLICKUP => {
                self.clickup_preflight(store, lease, permit, token, &v)
                    .await
            }
            FRESHDESK => freshdesk::can_change(&v, effect),
            SALESFORCE | HUBSPOT => crm::can_change(&con.provider, &v, effect),
            ASANA => asana::can_assign(&v, effect),
            GITLAB => gitlab::can_assign(&v, effect),
            KUBERNETES => kubernetes::can_link(&v, effect),
            PERSONIO => personio::can_update(&v, effect),
            QUICKBOOKS => invoice(&v, id).is_some_and(|item| {
                item["SyncToken"] == effect.arguments["sync_token"] && blank_note(item)
            }),
            STRIPE => payment(&v, effect)
                .is_some_and(|metadata| !metadata.contains_key("openemployee_invoice")),
            ZENDESK => ticket(&v, id).is_some_and(|ticket| {
                ticket["updated_at"] == effect.arguments["updated_stamp"]
                    && ticket["priority"] != effect.arguments["priority"]
                    && matches!(
                        ticket["status"].as_str(),
                        Some("new" | "open" | "pending" | "hold")
                    )
            }),
            _ => false,
        }
    }
}

fn invoice<'a>(body: &'a Value, id: &str) -> Option<&'a Value> {
    let item = body.get("Invoice")?;
    if item["Id"] != id
        || body.get("Fault").is_some()
        || item["SyncToken"].as_str()?.parse::<u64>().is_err()
        || !item["Balance"].is_number()
        || !item["TotalAmt"].is_number()
    {
        return None;
    }
    Some(item)
}

fn blank_note(item: &Value) -> bool {
    matches!(item.get("PrivateNote"), None | Some(Value::Null)) || item["PrivateNote"] == ""
}

fn payment<'a>(v: &'a Value, effect: &Effect) -> Option<&'a serde_json::Map<String, Value>> {
    if v["id"] != effect.target.resource
        || v["object"] != "payment_intent"
        || !v["livemode"].is_boolean()
        || !v["currency"].as_str().is_some_and(currency)
        || !v["amount"].is_u64()
        || !v["amount_received"].is_u64()
        || !matches!(
            v["status"].as_str()?,
            "requires_payment_method"
                | "requires_confirmation"
                | "requires_action"
                | "processing"
                | "requires_capture"
                | "canceled"
                | "succeeded"
        )
    {
        return None;
    }
    if effect.capability == "payment.intent.link"
        && (v["status"] != "succeeded"
            || ["currency", "amount_received", "livemode"]
                .iter()
                .any(|key| v.get(*key) != effect.arguments.get(*key)))
    {
        return None;
    }
    v["metadata"].as_object()
}

fn ticket<'a>(value: &'a Value, id: &str) -> Option<&'a Value> {
    let t = value.get("ticket")?;
    if t["id"].as_u64()?.to_string() != id
        || !matches!(
            t["status"].as_str()?,
            "new" | "open" | "pending" | "hold" | "solved" | "closed"
        )
        || !matches!(t.get("priority")?, Value::Null)
            && !matches!(
                t["priority"].as_str()?,
                "low" | "normal" | "high" | "urgent"
            )
    {
        return None;
    }
    DateTime::parse_from_rfc3339(t["updated_at"].as_str()?).ok()?;
    Some(t)
}

// Request the same proof on existing bindings as on new installations.
// Drive's default response omits the trash flag and shared drive support
// must be declared even when reading one already approved file by ID.
pub(super) fn file_request(
    provider: &str,
    request: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    let query: &[(&str, &str)] = match provider {
        "microsoft.graph" => &[(
            "$select",
            "id,name,size,eTag,file,folder,package,remoteItem,deleted",
        )],
        "google.drive" => &[
            (
                "fields",
                "id,name,size,version,mimeType,trashed,shortcutDetails",
            ),
            ("supportsAllDrives", "true"),
        ],
        _ => return request,
    };
    request
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .query(query)
}

fn file_metadata(provider: &str, body: &Value) -> Option<Value> {
    let name = body["name"].as_str()?;
    if name.trim().is_empty()
        || name.len() > 4096
        || name.chars().any(char::is_control)
        || incomplete_item(body)
        || [
            "deleted",
            "folder",
            "package",
            "remoteItem",
            "shortcutDetails",
        ]
        .iter()
        .any(|key| !body[*key].is_null())
    {
        return None;
    }
    let graph = provider == "microsoft.graph";
    let mime = if graph {
        body["file"]["mimeType"].as_str()?
    } else {
        if body["trashed"] != false {
            return None;
        }
        body["mimeType"].as_str()?
    };
    let (kind, subtype) = mime.split_once('/')?;
    if [kind, subtype].iter().any(|part| {
        part.is_empty()
            || part.len() > 127
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&c))
    }) || matches!(
        mime.to_ascii_lowercase().as_str(),
        "application/vnd.google-apps.folder"
            | "application/vnd.google-apps.shortcut"
            | "application/vnd.google-apps.drive-sdk"
    ) {
        return None;
    }
    let mut receipt = json!({"id":body["id"],"name":name,"mimeType":mime});
    if let Some(size) = body.get("size") {
        // Drive encodes int64 as a decimal string.
        let bytes = if graph {
            size.as_u64()?
        } else {
            size.as_str()?.parse::<u64>().ok()?
        };
        receipt["size"] = json!(bytes);
    }
    let revision = if graph { "eTag" } else { "version" };
    if let Some(value) = body.get(revision) {
        let text = value.as_str()?;
        if text.trim().is_empty()
            || text.len() > 512
            || text.chars().any(char::is_control)
            || (!graph && text.parse::<u64>().is_err())
        {
            return None;
        }
        receipt[revision] = json!(text);
    }
    Some(receipt)
}

pub(super) fn native_mail(provider: &str, effect: &Effect) -> bool {
    effect.capability == "mail.message.read"
        && matches!(provider, "microsoft.graph" | "google.gmail")
}

fn incomplete_item(body: &Value) -> bool {
    [
        "error",
        "errors",
        "@removed",
        "@odata.nextLink",
        "nextPageToken",
    ]
    .iter()
    .any(|key| body.get(*key).is_some())
}

// Direct reads can include archived messages. Neither an exact ID nor the
// text of an unsent draft proves that a message was exchanged.
fn usable_mail_state(provider: &str, body: &Value) -> bool {
    if incomplete_item(body) {
        return false;
    }
    if provider == "microsoft.graph" {
        return body["isDraft"] == false;
    }
    let Some(labels) = body["labelIds"].as_array() else {
        return false;
    };
    let mut seen = std::collections::BTreeSet::new();
    labels.iter().all(|label| {
        label.as_str().is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                && !name.eq_ignore_ascii_case("DRAFT")
                && seen.insert(name)
        })
    })
}

/// Shared by initial dispatch and later operator reconciliation.
pub(super) fn proof(provider: &str, effect: &Effect, body: Value) -> Option<Value> {
    let id = effect.target.resource.as_str();
    // Selected OpenAPI and custom operations can also implement these reads.
    // An exact ID is necessary even when the provider has its own proof below.
    if matches!(
        effect.capability.as_str(),
        "mail.message.read" | "file.metadata.read" | "calendar.event.read"
    ) && body["id"].as_str() != Some(id)
    {
        return None;
    }
    if native_mail(provider, effect) && !usable_mail_state(provider, &body) {
        return None;
    }
    // An equally named record on another task cannot prove a handoff.
    // A rename only needs its target and title, not private comments or guests.
    match (provider, effect.capability.as_str()) {
        ("teams" | "slack", "chat.channel.read") => {
            if body.get("error").is_some() || body.get("errors").is_some() {
                return None;
            }
            let (channel, expected, field) = if provider == "slack" {
                if body["ok"] != true {
                    return None;
                }
                (&body["channel"], id, "name")
            } else {
                (&body, id.split_once('/')?.1, "displayName")
            };
            let name = channel[field].as_str()?;
            if channel["id"] != expected
                || name.trim().is_empty()
                || name.len() > 512
                || name.chars().any(char::is_control)
            {
                return None;
            }
            let record = json!({"id":expected,(field):name});
            return Some(if provider == "slack" {
                json!({"ok":true,"channel":record})
            } else {
                record
            });
        }
        ("microsoft.graph" | "google.drive", "file.metadata.read") => {
            return file_metadata(provider, &body);
        }
        ("microsoft.graph" | "google.calendar", "calendar.event.rename") => {
            if body["id"] != id {
                return None;
            }
            let field = if provider == "microsoft.graph" {
                "subject"
            } else {
                "summary"
            };
            return Some(json!({"id":id,(field):body[field].as_str()?}));
        }
        ("jira.cloud" | "jira.data_center", "tracker.issue.read" | "tracker.issue.rename") => {
            let field = if body["key"] == id {
                "key"
            } else if body["id"] == id {
                "id"
            } else {
                return None;
            };
            if effect.capability == "tracker.issue.read" {
                return Some(body);
            }
            return Some(
                json!({(field):id,"fields":{"summary":body.pointer("/fields/summary")?.as_str()?}}),
            );
        }
        _ => {}
    }
    match provider {
        // Multi-read proof must never fall back to raw provider JSON.
        NOTION | AIRTABLE | TESTRAIL | MEDIAWIKI => None,
        CONFLUENCE => confluence::proof(&body, effect),
        CLICKUP => clickup::proof(&body, effect),
        FRESHDESK => freshdesk::proof(&body, effect),
        SALESFORCE | HUBSPOT => crm::proof(provider, &body, effect),
        ASANA => asana::proof(&body, effect),
        GITLAB => gitlab::proof(&body, effect),
        KUBERNETES => kubernetes::proof(&body, effect),
        PERSONIO => personio::proof(&body, effect),
        QUICKBOOKS => {
            let item = invoice(&body, id)?;
            let mut receipt = json!({"Id":id,"SyncToken":item["SyncToken"]});
            if effect.capability == "accounting.invoice.read" {
                receipt["Balance"] = item["Balance"].clone();
                receipt["TotalAmt"] = item["TotalAmt"].clone();
                receipt["DocNumber"] = json!(item["DocNumber"].as_str()?);
                receipt["private_note_available"] = json!(blank_note(item));
                if let Some(code) = item.pointer("/CurrencyRef/value") {
                    let code = code.as_str()?;
                    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
                        return None;
                    }
                    receipt["currency"] = json!(code);
                }
            } else {
                let version = effect
                    .arguments
                    .get("sync_token")?
                    .as_str()?
                    .parse::<u64>()
                    .ok()?;
                if item["SyncToken"].as_str()?.parse::<u64>().ok()? <= version {
                    return None;
                }
                receipt["PrivateNote"] = json!(item["PrivateNote"].as_str()?);
            }
            Some(json!({"Invoice":receipt}))
        }
        STRIPE => {
            let metadata = payment(&body, effect)?;
            let mut receipt = json!({"id":id, "status":body["status"],"currency":body["currency"],
                "livemode":body["livemode"],"amount_received":body["amount_received"]});
            if effect.capability == "payment.intent.read" {
                receipt["amount"] = body["amount"].clone();
            }
            if let Some(reference) = metadata.get("openemployee_invoice") {
                if !reference
                    .as_str()
                    .is_some_and(openemployee_domain::valid_id)
                {
                    return None;
                }
                receipt["metadata"] = json!({"openemployee_invoice":reference});
            }
            Some(receipt)
        }
        ZENDESK => {
            let t = ticket(&body, id)?;
            let mut receipt =
                json!({"id":t["id"],"priority":t["priority"],"updated_at":t["updated_at"]});
            match effect.capability.as_str() {
                "support.case.read" => {
                    receipt["status"] = t["status"].clone();
                    receipt["subject"] =
                        json!(t["subject"].as_str()?.chars().take(512).collect::<String>());
                }
                "support.case.classify" => {
                    let before = DateTime::parse_from_rfc3339(
                        effect.arguments.get("updated_stamp")?.as_str()?,
                    )
                    .ok()?;
                    let after = DateTime::parse_from_rfc3339(t["updated_at"].as_str()?).ok()?;
                    if after <= before {
                        return None;
                    }
                }
                _ => return None,
            }
            Some(json!({"ticket":receipt}))
        }
        _ if preset(provider).is_some() => None,
        _ => Some(body),
    }
}
