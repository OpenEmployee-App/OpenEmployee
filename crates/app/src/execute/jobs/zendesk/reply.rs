//! Post through the ticket only. The reply actor, customer and public
//! visibility come from the approved binding, never a supplied address.
use super::super::{
    Runtime, api_request, checked_endpoint, complete_record, rejected, unique_record, write_refusal,
};
use chrono::{DateTime, Utc};
use openemployee_domain::presets::jobs::{
    ZENDESK,
    zendesk_reply::{self as contract, Audience},
};
use openemployee_store::{Human, Lease, LivePermit, ProviderResult, Store};
use reqwest::Url;
use serde_json::{Value, json};

enum Authority<'a> {
    Posting(&'a Lease),
    Checking(&'a Human),
}

struct Ticket<'a> {
    runtime: &'a Runtime,
    store: &'a Store,
    authority: Authority<'a>,
    permit: &'a LivePermit,
    token: &'a str,
    org: u64,
    id: u64,
    audience: Audience,
}

impl<'a> Ticket<'a> {
    fn new(
        runtime: &'a Runtime,
        store: &'a Store,
        authority: Authority<'a>,
        permit: &'a LivePermit,
        token: Option<&'a str>,
    ) -> Option<Self> {
        let effect = permit.effect();
        let (org, id) = contract::scope(&effect.target.resource)?;
        let audience = Audience::parse(effect.arguments.get("workflow")?)?;
        (permit.connection().provider == ZENDESK && effect.capability == contract::REPLY).then_some(
            Self {
                runtime,
                store,
                authority,
                permit,
                token: token?,
                org,
                id,
                audience,
            },
        )
    }

    async fn check(&self) -> Option<()> {
        match self.authority {
            Authority::Posting(lease) => self
                .store
                .recheck_job_dispatch(lease, self.permit)
                .await
                .ok(),
            Authority::Checking(actor) => self
                .store
                .recheck_record_reconciliation(actor, self.permit)
                .await
                .ok(),
        }
    }

    fn url(&self, parts: &[&str]) -> Option<Url> {
        let mut url = checked_endpoint(&self.permit.connection().endpoint).ok()?;
        url.path_segments_mut().ok()?.pop_if_empty().extend(parts);
        Some(url)
    }

    async fn get(&self, url: Url) -> Option<Value> {
        self.check().await?;
        let response = api_request(ZENDESK, self.runtime.client.get(url), Some(self.token))
            .send()
            .await
            .ok()?;
        if !complete_record(&response) {
            return None;
        }
        let body = unique_record(response, 1_048_576, Some(self.token)).await?;
        (body.is_object() && body.get("error").is_none() && body.get("errors").is_none())
            .then_some(body)
    }

    async fn identities(&self) -> Option<()> {
        let agent = self.get(self.url(&["users", "me"])?).await?;
        let requester = self
            .get(self.url(&["users", &self.audience.requester_id.to_string()])?)
            .await?;
        for (profile, id, role) in [
            (&agent["user"], self.audience.agent_id, "agent"),
            (&requester["user"], self.audience.requester_id, "end-user"),
        ] {
            if profile["id"] != id
                || profile["role"] != role
                || profile["active"] != true
                || profile["verified"] != true
                || profile["suspended"] != false
            {
                return None;
            }
        }
        (requester["user"]["organization_id"] == self.org).then_some(())
    }

    fn ticket_url(&self) -> Option<Url> {
        self.url(&["tickets", &self.id.to_string()])
    }

    fn matches(&self, record: &Value, stamp: &str) -> bool {
        record["id"] == self.id
            && record["organization_id"] == self.org
            && record["assignee_id"] == self.audience.agent_id
            && record["requester_id"] == self.audience.requester_id
            && record["updated_at"] == stamp
            && record["status"] == "open"
            && record["is_public"] == true
            && matches!(record["via"]["channel"].as_str(), Some("web" | "email"))
            && [
                "collaborator_ids",
                "email_cc_ids",
                "follower_ids",
                "sharing_agreement_ids",
            ]
            .iter()
            .all(|k| record[k].as_array().is_some_and(Vec::is_empty))
    }

    async fn preflight(&self) -> Option<reqwest::RequestBuilder> {
        self.identities().await?;
        let target = self.ticket_url()?;
        let before = self.get(target.clone()).await?;
        let args = &self.permit.effect().arguments;
        let stamp = args["updated_stamp"].as_str()?;
        if !self.matches(&before["ticket"], stamp)
            || DateTime::parse_from_rfc3339(stamp).ok()? > Utc::now()
        {
            return None;
        }
        let payload = json!({"ticket":{"safe_update":true,"updated_stamp":stamp,
            "metadata":{"openemployee_attempt":self.permit.id()},
            "comment":{"public":true,"body":args["body"]}}});
        if crate::execute::contains_credential(&payload, self.token) {
            return None;
        }
        Some(api_request(ZENDESK, self.runtime.client.put(target), Some(self.token)).json(&payload))
    }

    fn inspect_audit(&self, audit: &Value) -> Option<Value> {
        let marker = self.permit.id().to_string();
        let stamp = audit["created_at"].as_str()?;
        if audit["ticket_id"] != self.id
            || audit["author_id"] != self.audience.agent_id
            || audit["metadata"]["custom"]["openemployee_attempt"] != marker
            || DateTime::parse_from_rfc3339(stamp).ok()? > Utc::now()
        {
            return None;
        }
        let mut comments = audit["events"]
            .as_array()?
            .iter()
            .filter(|e| e["type"] == "Comment");
        let comment = comments.next()?;
        if comments.next().is_some()
            || comment["public"] != true
            || comment["body"] != self.permit.effect().arguments["body"]
            || !comment["attachments"].as_array()?.is_empty()
            || comment
                .get("author_id")
                .is_some_and(|id| id != self.audience.agent_id)
        {
            return None;
        }
        contract::receipt(
            self.permit.effect(),
            self.permit.id(),
            audit["id"].as_u64()?,
            comment["id"].as_u64()?,
            stamp,
        )
    }

    async fn confirm(&self, expected: Option<&Value>) -> Option<Value> {
        // Never follow a provider paging URL or reconstruct a lost write.
        // Only the latest matching public comment on this ticket qualifies.
        self.identities().await?;
        let ticket_id = self.id.to_string();
        let mut url = self.url(&["tickets", &ticket_id, "audits"])?;
        url.query_pairs_mut().append_pair("sort_order", "desc");
        let log = self.get(url).await?;
        let audits = log["audits"].as_array()?;
        let audit = audits.first()?;
        let proof = self.inspect_audit(audit)?;
        if expected.is_some_and(|e| e != &proof)
            || audits[1..].iter().any(|other| {
                other["metadata"]["custom"]["openemployee_attempt"]
                    == audit["metadata"]["custom"]["openemployee_attempt"]
                    || other["id"] == audit["id"]
            })
        {
            return None;
        }
        let mut url = self.url(&["tickets", &ticket_id, "comments"])?;
        url.query_pairs_mut()
            .append_pair("sort_order", "desc")
            .append_pair("per_page", "1");
        let current = self.get(url).await?;
        let [comment] = current["comments"].as_array()?.as_slice() else {
            return None;
        };
        let body = &self.permit.effect().arguments["body"];
        if comment["author_id"] != self.audience.agent_id
            || comment["id"] != proof["comment_id"]
            || comment["audit_id"] != proof["audit_id"]
            || comment["public"] != true
            || comment["body"] != *body
            || comment["plain_body"] != *body
            || comment["created_at"] != proof["ticket"]["updated_at"]
            || !comment["attachments"].as_array()?.is_empty()
        {
            return None;
        }
        let after = self.get(self.ticket_url()?).await?;
        if !self.matches(&after["ticket"], proof["ticket"]["updated_at"].as_str()?) {
            return None;
        }
        self.check().await?;
        Some(proof)
    }
}

pub(in crate::execute) async fn exchange(
    runtime: &Runtime,
    store: &Store,
    lease: &Lease,
    permit: &LivePermit,
    token: Option<&str>,
) -> ProviderResult {
    let Some(ticket) = Ticket::new(runtime, store, Authority::Posting(lease), permit, token) else {
        return ProviderResult::NotDispatched;
    };
    let Some(request) = ticket.preflight().await else {
        return ProviderResult::WritePreflightFailed;
    };
    if ticket.check().await.is_none() {
        return ProviderResult::NotDispatched;
    }
    let Ok(response) = request.send().await else {
        return ProviderResult::Uncertain;
    };
    if rejected(ZENDESK, response.status()) {
        return write_refusal(response.status());
    }
    if !complete_record(&response) {
        return ProviderResult::Uncertain;
    }
    let Some(updated) = unique_record(response, 1_048_576, token).await else {
        return ProviderResult::Uncertain;
    };
    let Some(proof) = ticket.inspect_audit(&updated["audit"]) else {
        return ProviderResult::Uncertain;
    };
    if updated.get("error").is_some()
        || updated.get("errors").is_some()
        || !ticket.matches(
            &updated["ticket"],
            proof["ticket"]["updated_at"].as_str().unwrap_or_default(),
        )
    {
        return ProviderResult::Uncertain;
    }
    match ticket.confirm(Some(&proof)).await {
        Some(evidence) => ProviderResult::Verified { evidence },
        None => ProviderResult::Uncertain,
    }
}

pub(in crate::execute) async fn reconcile(
    runtime: &Runtime,
    store: &Store,
    actor: &Human,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    Ticket::new(runtime, store, Authority::Checking(actor), permit, token)?
        .confirm(None)
        .await
}
