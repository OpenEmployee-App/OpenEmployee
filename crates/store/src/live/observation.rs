//! A repeated read may not silently replace a newer observation on this task.
use super::{Effect, EffectKind, Error, Json, Lease, LivePermit, OperationAccess, Tx, Value};
use openemployee_domain::presets::jobs::{self, *};

pub(super) fn native_file(connection: &OperationAccess) -> bool {
    connection.operation.capability == "file.metadata.read"
        && connection.operation.effect_kind() == EffectKind::Read
        && matches!(
            connection.provider.as_str(),
            "google.drive" | "microsoft.graph"
        )
}

pub(super) fn workplace_read(connection: &OperationAccess) -> bool {
    native_file(connection)
        || (connection.operation.effect_kind() == EffectKind::Read
            && matches!(
                (
                    connection.operation.capability.as_str(),
                    connection.provider.as_str()
                ),
                ("mail.message.read", "microsoft.graph" | "google.gmail")
                    | ("calendar.event.read", "microsoft.graph" | "google.calendar")
            ))
}

pub(super) async fn consistent(
    tx: &mut Tx<'_>,
    lease: &Lease,
    permit: &LivePermit,
    current: &Value,
) -> Result<bool, Error> {
    let provider = permit.connection.provider.as_str();
    let writes: Vec<String> = match jobs::preset(provider) {
        Some(preset) => preset
            .operations()
            .into_iter()
            .filter(|op| op.effect_kind() == EffectKind::Write)
            .map(|op| op.capability)
            .collect(),
        // Workplace files are metadata-only. No mail or calendar write on
        // the same Graph connection can establish the file's revision.
        None if native_file(&permit.connection) => Vec::new(),
        None => return Err(Error::Denied),
    };
    // A verified edit can establish a newer version than any explicit read.
    // Compare only the exact read or a confirmed write to that same target.
    let previous: Vec<(Json<Effect>, Value)> = sqlx::query_as(
        "SELECT p.effect,r.evidence FROM proposals p JOIN attempts a ON a.proposal_id=p.id
         JOIN receipts r ON r.attempt_id=a.id
         WHERE p.task_id=$1 AND a.seat_id=$2
           AND (p.effect=$3 OR (p.effect->'target'=$4 AND p.effect->>'capability'=ANY($5)))
           AND p.state='verified' AND a.outcome='verified' AND r.verified",
    )
    .bind(lease.task_id)
    .bind(lease.seat_id)
    .bind(Json(&permit.effect))
    .bind(Json(&permit.effect.target))
    .bind(&writes)
    .fetch_all(&mut **tx)
    .await?;
    Ok(previous.iter().all(|(Json(effect), old)| {
        let result = if effect == &permit.effect {
            compatible(provider, old, current)
        } else {
            after_edit(provider, effect, old, &permit.effect, current)
        };
        result == Some(true)
    }))
}

fn after_edit(
    provider: &str,
    edit: &Effect,
    receipt: &Value,
    read: &Effect,
    current: &Value,
) -> Option<bool> {
    let clock = |value: &Value| jobs::crm::version(provider, value.as_str()?);
    match provider {
        NOTION => notion_revision(receipt, Some(edit), current),
        AIRTABLE => {
            // Different transitions can watch different last-modified fields.
            let same = edit.arguments.get("transition")? == read.arguments.get("transition")?;
            Some(
                clock(&current["created_time"])? == clock(edit.arguments.get("created_time")?)?
                    && (!same || clock(&current["previous_time"])? >= clock(&receipt["modified"])?),
            )
        }
        CONFLUENCE => {
            // Restoring an unreviewed marker removes its page version. The
            // reviewed value in the inverse still identifies the checked page.
            let key = if edit.capability == confluence::RESTORE {
                "previous_review"
            } else {
                "review"
            };
            let page = edit.arguments.get(key)?["page_version"].as_u64()?;
            Some(current["page_version"].as_u64()? >= page && marker_compatible(receipt, current)?)
        }
        KUBERNETES => {
            // A link receipt has no spec generation. The exact pre-edit
            // resourceVersion cannot be current, but other tokens are opaque.
            let metadata = &current["metadata"];
            Some(
                metadata.get("uid")? == receipt["metadata"].get("uid")?
                    && metadata.get("resourceVersion")? != edit.arguments.get("version")?,
            )
        }
        _ => compatible(provider, receipt, current),
    }
}

pub(super) fn notion_prior(change: &Effect) -> Option<Value> {
    let args = &change.arguments;
    let workflow = notion::Workflow::parse(args.get("workflow")?)?;
    let (source, page) = notion::scope(&change.target.resource)?;
    Some(serde_json::json!({
        "data_source_id":source, "page_id":page,
        "page_title":args.get("page_title")?, "previous_time":args.get("previous_time")?,
        "previous_editor":args.get("previous_editor")?, "schema_sha256":args.get("schema_sha256")?,
        "property_id":workflow.property_id,
        "status":{"id":workflow.from.id, "name":workflow.from.name},
        "reviewable":true,
    }))
}

fn notion_revision(old: &Value, edit: Option<&Effect>, new: &Value) -> Option<bool> {
    let stamp = |value: &Value| jobs::crm::version(NOTION, value.as_str()?);
    let prior = stamp(
        &old[if edit.is_some() {
            "last_edited_time"
        } else {
            "previous_time"
        }],
    )?;
    let current = stamp(&new["previous_time"])?;
    if current != prior {
        return Some(current > prior);
    }
    // Notion can give different edits the same timestamp. Schema metadata
    // has its own clock; only compare page facts, and only compare the
    // status itself when both observations concern the same property.
    let (title, editor, property, status) = if let Some(change) = edit {
        let property = change
            .arguments
            .get("workflow")?
            .get("property_id")?
            .as_str()?;
        (
            change.arguments.get("page_title")?,
            old.get("last_edited_by")?,
            property,
            old.get("properties")?
                .get(property)?
                .pointer("/status/id")?,
        )
    } else {
        (
            old.get("page_title")?,
            old.get("previous_editor")?,
            old.get("property_id")?.as_str()?,
            old.pointer("/status/id")?,
        )
    };
    Some(
        new.get("page_title")? == title
            && new.get("previous_editor")? == editor
            && (new.get("property_id")?.as_str()? != property
                || new.pointer("/status/id")? == status),
    )
}

fn marker_compatible(old: &Value, new: &Value) -> Option<bool> {
    match (old.get("property_id"), new.get("property_id")) {
        (Some(a), Some(b)) if a == b => {
            Some(new["property_version"].as_u64()? >= old["property_version"].as_u64()?)
        }
        _ => Some(true),
    }
}

fn file_revision(provider: &str, old: &Value, new: &Value) -> Option<bool> {
    let drive = provider == "google.drive";
    let key = if drive { "version" } else { "eTag" };
    let Some(previous) = old.get(key) else {
        return Some(true);
    };
    let previous = previous.as_str()?;
    let current = new.get(key)?.as_str()?;
    if drive {
        let previous = previous.parse::<u64>().ok()?;
        let current = current.parse::<u64>().ok()?;
        if previous != current {
            return Some(current > previous);
        }
    } else if previous != current {
        // A different Graph eTag cannot establish relative age.
        return Some(true);
    }
    // Compare only facts available on both reads of the same revision.
    Some(
        old.get("id")? == new.get("id")?
            && old.get("name")? == new.get("name")?
            && old["mimeType"]
                .as_str()?
                .eq_ignore_ascii_case(new["mimeType"].as_str()?)
            && old
                .get("size")
                .zip(new.get("size"))
                .is_none_or(|(a, b)| a == b),
    )
}

fn compatible(provider: &str, old: &Value, new: &Value) -> Option<bool> {
    let clock = |v: &Value, path: &str| jobs::crm::version(provider, v.pointer(path)?.as_str()?);
    let since = |path: &str| Some(clock(new, path)? >= clock(old, path)?);
    match provider {
        "google.drive" | "microsoft.graph" => file_revision(provider, old, new),
        MEDIAWIKI => {
            let prev = old["revision"].as_u64()?;
            let rev = new["revision"].as_u64()?;
            Some(
                new.get("wiki_id")? == old.get("wiki_id")?
                    && new.get("page_id")? == old.get("page_id")?
                    && (rev > prev || rev == prev && new.get("sha256")? == old.get("sha256")?),
            )
        }
        ZENDESK => since("/ticket/updated_at"),
        ASANA => since("/data/modified_at"),
        HUBSPOT | SALESFORCE | PERSONIO | FRESHDESK => since("/updated_at"),
        GITLAB => Some(old.get("id")? == new.get("id")? && since("/updated_at")?),
        AIRTABLE => Some(
            clock(old, "/created_time")? == clock(new, "/created_time")?
                && since("/previous_time")?,
        ),
        NOTION => notion_revision(old, None, new),
        CLICKUP => Some(new["updated_ms"].as_i64()? >= old["updated_ms"].as_i64()?),
        QUICKBOOKS => {
            let token = |v: &Value| v["Invoice"]["SyncToken"].as_str()?.parse::<u64>().ok();
            Some(token(new)? >= token(old)?)
        }
        CONFLUENCE => {
            let page = new["page_version"].as_u64()? >= old["page_version"].as_u64()?;
            Some(page && marker_compatible(old, new)?)
        }
        // resourceVersion is opaque. The generation orders spec revisions,
        // not watch events, annotations or replica counts.
        KUBERNETES => Some(
            old["metadata"].get("uid")? == new["metadata"].get("uid")?
                && new["metadata"]["generation"].as_u64()?
                    >= old["metadata"]["generation"].as_u64()?,
        ),
        // Failed attempts can return to the payment-method step. Do not
        // impose an ordering on nonterminal states or infer a refund.
        STRIPE => {
            let status = old["status"].as_str()?;
            Some(
                old.get("livemode")? == new.get("livemode")?
                    && (!matches!(status, "succeeded" | "canceled") || new["status"] == status),
            )
        }
        TESTRAIL => Some(old == new),
        _ => None,
    }
}
