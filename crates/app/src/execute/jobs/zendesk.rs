//! A status observation is evidence about the ticket, not a customer reply.
pub(in crate::execute) mod reply;
use super::{EVIDENCE_LIMIT, Runtime, api_request, checked_endpoint, path};
use crate::execute::{bounded_bytes, contains_credential};
use chrono::{DateTime, Utc};
use openemployee_domain::presets::jobs::{ZENDESK, zendesk_status_target};
use openemployee_store::{Lease, LivePermit, Store};
use reqwest::{StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    ticket: Status,
}

#[derive(Deserialize, Serialize, PartialEq)]
struct Status {
    id: u64,
    organization_id: u64,
    status: String,
    updated_at: String,
}

async fn observe(runtime: &Runtime, url: &Url, token: &str, scope: (u64, u64)) -> Option<Status> {
    let res = api_request(ZENDESK, runtime.client.get(url.clone()), Some(token))
        .header(header::CACHE_CONTROL, "no-cache")
        .send()
        .await
        .ok()?;
    if res.status() != StatusCode::OK || res.headers().contains_key(header::CONTENT_RANGE) {
        return None;
    }
    let bytes = bounded_bytes(res, EVIDENCE_LIMIT).await?;
    let body: Value = serde_json::from_slice(&bytes).ok()?;
    if !body.get("ticket")?.is_object() || contains_credential(&body, token) {
        return None;
    }
    // Deserialize the original bytes, not the Value: duplicate status, ID or
    // version keys must be rejected rather than silently taking the last.
    let ticket = serde_json::from_slice::<Record>(&bytes).ok()?.ticket;
    if (ticket.organization_id, ticket.id) != scope
        || !matches!(
            ticket.status.as_str(),
            "new" | "open" | "pending" | "hold" | "solved" | "closed"
        )
        || DateTime::parse_from_rfc3339(&ticket.updated_at).ok()? > Utc::now()
    {
        return None;
    }
    Some(ticket)
}

pub(crate) async fn status(
    runtime: &Runtime,
    store: &Store,
    lease: &Lease,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    let connection = permit.connection();
    let effect = permit.effect();
    let scope = zendesk_status_target(&effect.target.resource)?;
    let url = path(
        checked_endpoint(&connection.endpoint).ok()?,
        &connection.operation.path,
        effect,
        None,
    )?;
    let token = token?;
    store.recheck_record(lease, permit).await.ok()?;
    let first = observe(runtime, &url, token, scope).await?;
    store.recheck_record(lease, permit).await.ok()?;
    let current = observe(runtime, &url, token, scope).await?;
    if first != current {
        return None;
    }
    store.recheck_record(lease, permit).await.ok()?;
    Some(serde_json::json!({"ticket":current}))
}
