//! Typed job effects. An integration's credential is never evidence that a seat
//! may use the whole vendor API.
use super::{ArgType, Argument, Method, Operation, Preset, Verification, read};
use crate::{Effect, Error, integrations::IdempotencyHeader, valid_id};
use chrono::DateTime;
use serde_json::{Value, json};

pub mod airtable;
pub mod clickup;
pub mod confluence;
pub mod crm;
pub mod mediawiki;
pub mod notion;
pub mod testrail;
pub mod zendesk_reply;

pub const ZENDESK: &str = "zendesk.tickets";
pub const ZENDESK_STATUS: &str = "support.case.status";
pub const FRESHDESK: &str = "freshdesk.tickets";
pub const STRIPE: &str = "stripe.payment_intents";
pub const QUICKBOOKS: &str = "quickbooks.invoices";
pub const PERSONIO: &str = "personio.people";
pub const ASANA: &str = "asana.tasks";
pub const CLICKUP: &str = "clickup.tasks";
pub const CONFLUENCE: &str = "confluence.pages";
pub const MEDIAWIKI: &str = "mediawiki.pages";
pub const NOTION: &str = "notion.pages";
pub const AIRTABLE: &str = "airtable.records";
pub const TESTRAIL: &str = "testrail.runs";
pub const GITLAB: &str = "gitlab.issues";
pub const KUBERNETES: &str = "kubernetes.deployments";
pub const SALESFORCE: &str = "salesforce.opportunities";
pub const HUBSPOT: &str = "hubspot.deals";

pub fn preset(provider: &str) -> Option<Preset> {
    match provider {
        ZENDESK => Some(Preset::Zendesk),
        FRESHDESK => Some(Preset::Freshdesk),
        STRIPE => Some(Preset::Stripe),
        QUICKBOOKS => Some(Preset::Quickbooks),
        PERSONIO => Some(Preset::Personio),
        ASANA => Some(Preset::Asana),
        CLICKUP => Some(Preset::Clickup),
        CONFLUENCE => Some(Preset::Confluence),
        MEDIAWIKI => Some(Preset::Mediawiki),
        NOTION => Some(Preset::Notion),
        AIRTABLE => Some(Preset::Airtable),
        TESTRAIL => Some(Preset::Testrail),
        GITLAB => Some(Preset::Gitlab),
        KUBERNETES => Some(Preset::Kubernetes),
        SALESFORCE => Some(Preset::Salesforce),
        HUBSPOT => Some(Preset::Hubspot),
        _ => None,
    }
}

fn required(kind: ArgType, allowed: &[&str]) -> Argument {
    Argument {
        kind,
        required: true,
        allowed: allowed.iter().map(|v| json!(v)).collect(),
    }
}

fn change(
    resource: &Operation,
    capability: &str,
    method: Method,
    body: Value,
    pointer: &str,
    argument: &str,
) -> Operation {
    let mut action = resource.clone();
    action.capability = capability.into();
    action.method = method;
    action.body = serde_json::from_value(body).expect("static action template");
    action.verification = Verification::Readback {
        path: resource.path.clone(),
        pointer: pointer.into(),
        argument: argument.into(),
    };
    action
}

pub(super) fn zendesk() -> Vec<Operation> {
    let ticket = read("support.case.read", &["tickets", ":resource"], 1);
    // The ticket route has no organization component. Bind the missing
    // scope locally and require it on both observations of the result.
    let mut status = read("support.case.status", &["tickets"], 2);
    status.path.push(super::Segment::ResourcePart { index: 1 });
    let mut classify = change(
        &ticket,
        "support.case.classify",
        Method::Put,
        json!({"ticket":{"priority":{"$arg":"priority"},"safe_update":true,
            "updated_stamp":{"$arg":"updated_stamp"}}}),
        "/ticket/priority",
        "priority",
    );
    classify.arguments = [
        (
            "priority".into(),
            required(ArgType::Text, &["low", "normal", "high", "urgent"]),
        ),
        ("updated_stamp".into(), required(ArgType::Text, &[])),
    ]
    .into();
    // The typed adapter adds the attempt reference and checks the public
    // comment, audit and ticket rather than trusting an update response.
    let mut reply = change(
        &status,
        zendesk_reply::REPLY,
        Method::Put,
        json!({"ticket":{"comment":{"body":{"$arg":"body"},"public":true},
            "safe_update":true,"updated_stamp":{"$arg":"updated_stamp"}}}),
        "/updated_stamp",
        "updated_stamp",
    );
    reply.arguments = [
        ("workflow".into(), required(ArgType::Object, &[])),
        ("updated_stamp".into(), required(ArgType::Text, &[])),
        ("body".into(), required(ArgType::Text, &[])),
    ]
    .into();
    vec![ticket, classify, status, reply]
}

pub fn zendesk_status_target(resource: &str) -> Option<(u64, u64)> {
    let (organization, ticket) = resource.split_once('/')?;
    if !positive_id(organization) || !positive_id(ticket) {
        return None;
    }
    Some((organization.parse().ok()?, ticket.parse().ok()?))
}

pub fn zendesk_status_grant(provider: &str, grant: &crate::Grant) -> bool {
    provider == ZENDESK
        && grant.capability == ZENDESK_STATUS
        && !grant.include_children
        && grant.arguments.is_empty()
        && zendesk_status_target(&grant.resource).is_some()
}

pub(super) fn freshdesk() -> Vec<Operation> {
    // Freshdesk addresses tickets by ID alone. The first scope component
    // pins the authorized group and must match every observed ticket.
    let mut ticket = read("support.case.read", &["tickets"], 2);
    ticket.path.push(super::Segment::ResourcePart { index: 1 });
    let mut assign = change(
        &ticket,
        "support.case.assign",
        Method::Put,
        json!({"responder_id":{"$arg":"responder_id"}}),
        "/responder_id",
        "responder_id",
    );
    let mut pending = change(
        &ticket,
        "support.case.pending",
        Method::Put,
        json!({"status":{"$arg":"status"}}),
        "/status",
        "status",
    );
    assign.arguments = [
        ("responder_id".into(), required(ArgType::Integer, &[])),
        ("updated_at".into(), required(ArgType::Text, &[])),
    ]
    .into();
    pending.arguments = assign.arguments.clone();
    pending.arguments.insert(
        "status".into(),
        Argument {
            kind: ArgType::Integer,
            required: true,
            allowed: vec![json!(3)],
        },
    );
    vec![ticket, assign, pending]
}

fn freshdesk_target(resource: &str) -> bool {
    resource
        .split_once('/')
        .is_some_and(|(group, ticket)| positive_id(group) && positive_id(ticket))
}

fn responder(value: &Value) -> bool {
    value.as_i64().is_some_and(|v| v > 0)
}

pub fn freshdesk_grant(grant: &crate::Grant) -> bool {
    !grant.include_children
        && freshdesk_target(&grant.resource)
        && match grant.capability.as_str() {
            "support.case.read" => true,
            "support.case.assign" | "support.case.pending" => {
                grant.require_review
                    && grant
                        .arguments
                        .get("responder_id")
                        .is_some_and(|ids| !ids.is_empty() && ids.iter().all(responder))
            }
            _ => false,
        }
}

pub(super) fn stripe() -> Vec<Operation> {
    let payment = read("payment.intent.read", &["payment_intents", ":resource"], 1);
    let mut link = change(
        &payment,
        "payment.intent.link",
        Method::Post,
        json!({"metadata[openemployee_invoice]":{"$arg":"invoice"}}),
        "/metadata/openemployee_invoice",
        "invoice",
    );
    link.arguments = [
        ("invoice".into(), required(ArgType::Text, &[])),
        ("amount_received".into(), required(ArgType::Integer, &[])),
        ("currency".into(), required(ArgType::Text, &[])),
        ("livemode".into(), required(ArgType::Boolean, &[])),
    ]
    .into();
    link.idempotency_header = Some(IdempotencyHeader::IdempotencyKey);
    vec![payment, link]
}

pub fn currency(value: &str) -> bool {
    value.len() == 3 && value.bytes().all(|b| b.is_ascii_lowercase())
}

pub(super) fn quickbooks() -> Vec<Operation> {
    let invoice = read("accounting.invoice.read", &["invoice", ":resource"], 1);
    let mut annotate = change(
        &invoice,
        "accounting.invoice.annotate",
        Method::Post,
        json!({"Id":{"$resource":true},"SyncToken":{"$arg":"sync_token"},
            "sparse":true,"PrivateNote":{"$arg":"reference"}}),
        "/Invoice/PrivateNote",
        "reference",
    );
    // QuickBooks sparse updates take the ID in the body, not the route.
    annotate.path = super::path(&["invoice"]);
    annotate.arguments = [
        ("reference".into(), required(ArgType::Text, &[])),
        ("sync_token".into(), required(ArgType::Text, &[])),
    ]
    .into();
    vec![invoice, annotate]
}

pub(super) fn personio() -> Vec<Operation> {
    use super::Segment;
    let profile = read("hr.profile.read", &["persons", ":resource"], 1);
    let mut employment = read("hr.employment.read", &["persons"], 2);
    employment.path.extend([
        Segment::ResourcePart { index: 0 },
        Segment::Literal {
            text: "employments".into(),
        },
        Segment::ResourcePart { index: 1 },
    ]);
    let mut name = change(
        &profile,
        "hr.profile.preferred_name",
        Method::Patch,
        json!({"preferred_name":{"$arg":"preferred_name"}}),
        "/preferred_name",
        "preferred_name",
    );
    name.arguments = [
        ("preferred_name".into(), required(ArgType::Text, &[])),
        ("updated_at".into(), required(ArgType::Text, &[])),
    ]
    .into();
    vec![profile, employment, name]
}

pub(super) fn asana() -> Vec<Operation> {
    let mut task = read("project.task.read", &["tasks", ":resource"], 1);
    task.fixed_query.insert(
        "opt_fields".into(),
        "gid,resource_type,resource_subtype,name,completed,modified_at,assignee.gid".into(),
    );
    let mut assign = change(
        &task,
        "project.task.assign",
        Method::Put,
        json!({"data":{"assignee":{"$arg":"assignee"}}}),
        "/data/assignee/gid",
        "assignee",
    );
    assign.arguments = [
        ("assignee".into(), required(ArgType::Text, &[])),
        ("modified_at".into(), required(ArgType::Text, &[])),
    ]
    .into();
    vec![task, assign]
}

pub(super) fn clickup() -> Vec<Operation> {
    let mut item = read("project.task.read", &["task"], 3);
    item.path.push(super::Segment::ResourcePart { index: 2 });
    let mut assign = change(
        &item,
        "project.task.assign",
        Method::Put,
        json!({"assignees":{"add":[{"$arg":"assignee"}],"rem":[]}}),
        "/assignee",
        "assignee",
    );
    let mut estimate = change(
        &item,
        "project.task.estimate",
        Method::Put,
        json!({"time_estimate":{"$arg":"estimate_ms"}}),
        "/estimate_ms",
        "estimate_ms",
    );
    assign.arguments = ["assignee", "estimate_ms", "updated_ms"]
        .map(|name| (name.into(), required(ArgType::Integer, &[])))
        .into();
    assign
        .arguments
        .insert("status_id".into(), required(ArgType::Text, &[]));
    estimate.arguments = assign.arguments.clone();
    estimate.arguments.insert(
        "previous_estimate_ms".into(),
        required(ArgType::Integer, &[]),
    );
    vec![item, assign, estimate]
}

pub(super) fn testrail() -> Vec<Operation> {
    // TestRail uses a query path after index.php. Only the typed adapter
    // constructs that path; recording the receipt is local.
    let mut retest = read("qa.retest.record", &["index.php"], 4);
    retest
        .arguments
        .insert("comparison".into(), required(ArgType::Object, &[]));
    vec![retest]
}

pub(super) fn airtable() -> Vec<Operation> {
    use super::Segment;
    // GET /base/table/record may fall back to any table in this base.
    // All observations use a filtered list on the exact table instead.
    let mut item = read("project.task.read", &[], 3);
    item.path = vec![
        Segment::ResourcePart { index: 0 },
        Segment::ResourcePart { index: 1 },
    ];
    item.arguments
        .insert("transition".into(), required(ArgType::Object, &[]));
    let mut update = change(
        &item,
        "project.risk.update",
        Method::Patch,
        json!({"fields":{"$arg":"fields"},"typecast":false,"returnFieldsByFieldId":true}),
        "/fields",
        "fields",
    );
    update.path = vec![Segment::Resource];
    update
        .arguments
        .insert("fields".into(), required(ArgType::Object, &[]));
    for key in [
        "proof",
        "title",
        "previous_time",
        "previous_actor",
        "created_time",
        "schema_sha256",
    ] {
        update
            .arguments
            .insert(key.into(), required(ArgType::Text, &[]));
    }
    vec![item, update]
}

pub(super) fn mediawiki() -> Vec<Operation> {
    // Only the typed adapter can construct the action query, obtain a CSRF
    // token or compute the full replacement text. Never accept a raw edit.
    let mut page = read("knowledge.wiki.read", &["api.php"], 2);
    page.arguments
        .insert("workflow".into(), required(ArgType::Object, &[]));
    let mut amend = change(
        &page,
        "knowledge.wiki.amend",
        Method::Post,
        json!({"action":"edit","baserevid":{"$arg":"revision"},"nocreate":1}),
        "/parent_id",
        "revision",
    );
    amend
        .arguments
        .insert("revision".into(), required(ArgType::Integer, &[]));
    for key in ["page_title", "original", "before", "after"] {
        amend
            .arguments
            .insert(key.into(), required(ArgType::Text, &[]));
    }
    vec![page, amend]
}

pub(super) fn notion() -> Vec<Operation> {
    let mut page = read("knowledge.page.read", &["pages"], 2);
    page.path.push(super::Segment::ResourcePart { index: 1 });
    page.arguments
        .insert("workflow".into(), required(ArgType::Object, &[]));
    let mut review = change(
        &page,
        "knowledge.page.review",
        Method::Patch,
        json!({"properties":{"$arg":"properties"}}),
        "/properties",
        "properties",
    );
    review
        .arguments
        .insert("properties".into(), required(ArgType::Object, &[]));
    for key in [
        "page_title",
        "previous_time",
        "previous_editor",
        "schema_sha256",
    ] {
        review
            .arguments
            .insert(key.into(), required(ArgType::Text, &[]));
    }
    vec![page, review]
}

pub(super) fn confluence() -> Vec<Operation> {
    use super::Segment;
    let mut page = read("knowledge.page.read", &["pages"], 2);
    page.path.push(Segment::ResourcePart { index: 1 });
    page.fixed_query = confluence::page_query();
    let mut review = change(
        &page,
        "knowledge.page.review",
        Method::Put,
        json!({"key":confluence::KEY,"value":{"$arg":"review"},"version":{"number":{"$arg":"new_version"}}}),
        "/review",
        "review",
    );
    review.path.extend([
        Segment::Literal {
            text: "properties".into(),
        },
        Segment::Argument {
            name: "property_id".into(),
        },
    ]);
    review.fixed_query.clear();
    review.arguments = [
        ("property_id".into(), required(ArgType::Text, &[])),
        ("page_title".into(), required(ArgType::Text, &[])),
        ("previous_version".into(), required(ArgType::Integer, &[])),
        ("new_version".into(), required(ArgType::Integer, &[])),
        ("previous_review".into(), required(ArgType::Object, &[])),
        ("review".into(), required(ArgType::Object, &[])),
    ]
    .into();
    let mut restore = change(
        &page,
        "knowledge.page.review.restore",
        Method::Put,
        json!({"key":confluence::KEY,"value":{"$arg":"review"},
            "version":{"number":{"$arg":"new_version"},"message":{"$arg":"version_message"}}}),
        "/review",
        "review",
    );
    restore.path = review.path.clone();
    restore.fixed_query.clear();
    restore.arguments = review.arguments.clone();
    for key in ["original_attempt", "version_message"] {
        restore
            .arguments
            .insert(key.into(), required(ArgType::Text, &[]));
    }
    vec![page, review, restore]
}

pub(super) fn gitlab() -> Vec<Operation> {
    use super::Segment;
    let mut issue = read("development.issue.read", &["projects"], 2);
    issue.path.extend([
        Segment::ResourcePart { index: 0 },
        Segment::Literal {
            text: "issues".into(),
        },
        Segment::ResourcePart { index: 1 },
    ]);
    let mut assign = change(
        &issue,
        "development.issue.assign",
        Method::Put,
        json!({"assignee_ids":[{"$arg":"assignee"}]}),
        "/assignees/0/id",
        "assignee",
    );
    assign.arguments = [
        ("issue_id".into(), required(ArgType::Integer, &[])),
        ("assignee".into(), required(ArgType::Integer, &[])),
        ("updated_at".into(), required(ArgType::Text, &[])),
    ]
    .into();
    vec![issue, assign]
}

pub(super) fn kubernetes() -> Vec<Operation> {
    use super::Segment;
    let mut deployment = read(
        "reliability.deployment.read",
        &["apis", "apps", "v1", "namespaces"],
        2,
    );
    deployment.path.extend([
        Segment::ResourcePart { index: 0 },
        Segment::Literal {
            text: "deployments".into(),
        },
        Segment::ResourcePart { index: 1 },
    ]);
    let mut link = change(
        &deployment,
        "reliability.deployment.link",
        Method::Patch,
        json!({"metadata":{"resourceVersion":{"$arg":"version"},"uid":{"$arg":"uid"},
            "annotations":{"openemployee.app/incident":{"$arg":"incident"}}}}),
        "/metadata/annotations/openemployee.app~1incident",
        "incident",
    );
    link.arguments = ["uid", "version", "incident"]
        .map(|name| (name.into(), required(ArgType::Text, &[])))
        .into();
    vec![deployment, link]
}

pub(super) fn salesforce() -> Vec<Operation> {
    let item = read(
        "crm.opportunity.read",
        &["sobjects", "Opportunity", ":resource"],
        1,
    );
    let owner = change(
        &item,
        "crm.opportunity.assign",
        Method::Patch,
        json!({"OwnerId":{"$arg":"owner"}}),
        "/owner",
        "owner",
    );
    let date = change(
        &item,
        "crm.forecast.update",
        Method::Patch,
        json!({"CloseDate":{"$arg":"close_date"}}),
        "/close_date",
        "close_date",
    );
    let handoff = change(
        &item,
        "crm.order.handoff",
        Method::Patch,
        json!({"OpenEmployee_Handoff__c":{"$arg":"handoff"}}),
        "/handoff",
        "handoff",
    );
    crm::operations(SALESFORCE, item, owner, date, handoff)
}

pub(super) fn hubspot() -> Vec<Operation> {
    let item = read(
        "crm.opportunity.read",
        &["objects", "deals", ":resource"],
        1,
    );
    let owner = change(
        &item,
        "crm.opportunity.assign",
        Method::Patch,
        json!({"properties":{"hubspot_owner_id":{"$arg":"owner"}}}),
        "/owner",
        "owner",
    );
    let date = change(
        &item,
        "crm.forecast.update",
        Method::Patch,
        json!({"properties":{"closedate":{"$arg":"close_date"}}}),
        "/close_date",
        "close_date",
    );
    let handoff = change(
        &item,
        "crm.order.handoff",
        Method::Patch,
        json!({"properties":{"openemployee_handoff":{"$arg":"handoff"}}}),
        "/handoff",
        "handoff",
    );
    crm::operations(HUBSPOT, item, owner, date, handoff)
}

fn dns_label(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn canonical_uid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok_and(|uuid| !uuid.is_nil() && uuid.to_string() == s)
}

pub fn incident(s: &str) -> bool {
    valid_id(s) && s.strip_prefix("INC-").is_some_and(valid_id)
}

pub fn requires_assignee_scope(operation: &Operation) -> bool {
    match operation.capability.as_str() {
        "project.task.assign" => asana().contains(operation),
        "development.issue.assign" => gitlab().contains(operation),
        _ => false,
    }
}

pub fn positive_id(value: &str) -> bool {
    !value.starts_with('0')
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u64>().is_ok()
}

/// Called on the broker's current operation, including during recovery. Reject
/// noncanonical IDs before a provider can interpret them as collection routes.
pub fn validate(provider: &str, operation: &Operation, effect: &Effect) -> Result<(), Error> {
    if mediawiki::reserved(&effect.capability) && provider != MEDIAWIKI {
        return Err(Error::Invalid("wiki actions require the MediaWiki preset"));
    }
    if matches!(
        effect.capability.as_str(),
        ZENDESK_STATUS | zendesk_reply::REPLY
    ) && provider != ZENDESK
    {
        return Err(Error::Invalid(
            "Zendesk ticket operations require the Zendesk preset",
        ));
    }
    let Some(preset) = preset(provider) else {
        return Ok(());
    };
    let id = &effect.target.resource;
    let valid = match provider {
        CLICKUP => clickup::valid_effect(effect),
        CONFLUENCE => confluence::valid_effect(effect),
        MEDIAWIKI => mediawiki::valid_effect(effect),
        NOTION => notion::valid_effect(effect),
        AIRTABLE => airtable::valid_effect(effect),
        TESTRAIL => testrail::valid_effect(effect),
        FRESHDESK => {
            freshdesk_target(id)
                && effect.arguments.get("responder_id").is_none_or(responder)
                && effect.arguments.get("updated_at").is_none_or(|v| {
                    v.as_str()
                        .is_some_and(|time| DateTime::parse_from_rfc3339(time).is_ok())
                })
        }
        SALESFORCE | HUBSPOT => crm::effect_valid(provider, effect),
        KUBERNETES => {
            id.split_once('/').is_some_and(|(namespace, name)| {
                dns_label(namespace) && name.split('.').all(dns_label)
            }) && effect
                .arguments
                .get("uid")
                .is_none_or(|v| v.as_str().is_some_and(canonical_uid))
                && effect
                    .arguments
                    .get("version")
                    .is_none_or(|v| v.as_str().is_some_and(valid_id))
                && effect
                    .arguments
                    .get("incident")
                    .is_none_or(|v| v.as_str().is_some_and(incident))
        }
        GITLAB => {
            id.split('/').all(positive_id)
                && ["assignee", "issue_id"].iter().all(|key| {
                    effect
                        .arguments
                        .get(*key)
                        .is_none_or(|v| v.as_u64().is_some_and(|n| n > 0))
                })
                && effect.arguments.get("updated_at").is_none_or(|v| {
                    v.as_str()
                        .is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok())
                })
        }
        ASANA => {
            positive_id(id)
                && effect
                    .arguments
                    .get("assignee")
                    .is_none_or(|v| v.as_str().is_some_and(positive_id))
                && effect.arguments.get("modified_at").is_none_or(|v| {
                    v.as_str()
                        .is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok())
                })
        }
        PERSONIO => {
            id.split('/')
                .all(|part| positive_id(part) || canonical_uid(part))
                && effect.arguments.get("preferred_name").is_none_or(|v| {
                    v.as_str().is_some_and(|s| {
                        s.len() <= 240
                            && s.trim() == s
                            && s.chars().any(char::is_alphabetic)
                            && s.chars().all(|c| {
                                c.is_alphabetic()
                                    || matches!(c, ' ' | '-' | '.' | '\'' | '\u{2019}')
                            })
                    })
                })
                && effect.arguments.get("updated_at").is_none_or(|v| {
                    v.as_str()
                        .is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok())
                })
        }
        QUICKBOOKS => {
            positive_id(id)
                && effect
                    .arguments
                    .get("sync_token")
                    .is_none_or(|v| v.as_str().is_some_and(|s| s == "0" || positive_id(s)))
                && effect.arguments.get("reference").is_none_or(|v| {
                    v.as_str()
                        .is_some_and(|s| valid_id(s) && s.strip_prefix("OE-").is_some_and(valid_id))
                })
        }
        STRIPE => {
            id.strip_prefix("pi_").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
            }) && effect
                .arguments
                .get("invoice")
                .is_none_or(|v| v.as_str().is_some_and(valid_id))
                && effect
                    .arguments
                    .get("currency")
                    .is_none_or(|v| v.as_str().is_some_and(currency))
                && effect
                    .arguments
                    .get("amount_received")
                    .is_none_or(|v| v.as_u64().is_some_and(|n| n > 0))
        }
        ZENDESK if effect.capability == zendesk_reply::REPLY => zendesk_reply::valid(effect),
        ZENDESK if effect.capability == ZENDESK_STATUS => {
            zendesk_status_target(id).is_some() && effect.arguments.is_empty()
        }
        ZENDESK => {
            positive_id(id)
                && effect.arguments.get("updated_stamp").is_none_or(|stamp| {
                    stamp
                        .as_str()
                        .is_some_and(|s| DateTime::parse_from_rfc3339(s).is_ok())
                })
        }
        _ => false,
    };
    if valid && preset.operations().contains(operation) {
        Ok(())
    } else {
        Err(Error::Invalid("job action or target"))
    }
}
