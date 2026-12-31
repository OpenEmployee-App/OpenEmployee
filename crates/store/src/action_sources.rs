//! Server-owned evidence only. An action cannot declare itself trusted.
use crate::{Error, work::Tx};
use openemployee_domain::{
    canonical_json,
    provenance::{SourceProvenance, SourceTrust},
    sha256,
};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

#[cfg(test)]
mod tests;

const DIRECT: i32 = 1;
const INTAKE: i32 = 2;
const MAIL: i32 = 4;
const WEB: i32 = 8;
const DOCUMENT: i32 = 16;
const DELEGATED: i32 = 32;

#[derive(FromRow)]
struct Origin {
    id: Uuid,
    parent_id: Option<Uuid>,
    revision: i64,
    generation: Uuid,
    kinds: i32,
    withdrawn: bool,
    direct: bool,
    missing: bool,
}

pub(crate) struct Lineage {
    pub digest: String,
    pub reasons: Vec<String>,
}

impl Lineage {
    pub fn review(&self) -> bool {
        !self.reasons.is_empty()
    }
}

// Taking the generation locks also serializes a concurrent first source
// insert with the final dispatch check, even if this task was previously clean.
pub(crate) async fn bind(
    tx: &mut Tx<'_>,
    task: Uuid,
    effect: Option<&openemployee_domain::Effect>,
    base: String,
) -> Result<Lineage, Error> {
    let origins:Vec<Origin>=sqlx::query_as(
        "WITH RECURSIVE lineage AS (
            SELECT t.id,coalesce(t.parent_id,u.original_id) parent_id,t.requester_id,t.revision,
                 t.input->>'source' AS hint,coalesce(u.conflicting_evidence,false) AS conflict,ARRAY[t.id] AS path FROM tasks t
            LEFT JOIN task_follow_ups u ON u.task_id=t.id WHERE t.id=$1
            UNION ALL
            SELECT t.id,coalesce(t.parent_id,u.original_id),t.requester_id,t.revision,t.input->>'source',coalesce(u.conflicting_evidence,false),l.path||t.id
            FROM tasks t JOIN lineage l ON l.parent_id=t.id
            LEFT JOIN task_follow_ups u ON u.task_id=t.id
            WHERE NOT t.id=ANY(l.path) AND cardinality(l.path)<16
         )
         SELECT l.id,l.parent_id,l.revision,f.generation,f.kinds,f.withdrawn,
            (f.kinds&1<>0 AND EXISTS(SELECT FROM intake i JOIN principals p ON p.id=i.connection
                WHERE i.task_id=l.id AND i.provider='direct' AND i.connection=l.requester_id
                  AND p.kind IN ('employee','admin') AND p.enabled)) AS direct,
            (l.conflict OR coalesce(l.hint='mail.message',false) AND NOT EXISTS(SELECT FROM mail_items mi WHERE mi.task_id=l.id)
              OR (f.kinds&16<>0 AND NOT EXISTS(SELECT FROM current_document_reviews d WHERE d.task_id=l.id))
              OR (f.kinds&4<>0 AND EXISTS(SELECT FROM mail_items m LEFT JOIN mail_sources s ON s.id=m.source_id
                  AND s.connection_id=m.connection_id WHERE m.task_id=l.id AND (s.id IS NULL OR s.paused)))
              OR (f.kinds&32<>0 AND EXISTS(SELECT FROM task_delegations d
                  WHERE d.task_id=l.id AND d.expires_at<=clock_timestamp()))) AS missing
         FROM lineage l JOIN action_source_fences f ON f.task_id=l.id
         ORDER BY cardinality(l.path) FOR SHARE OF f",
    ).bind(task).fetch_all(&mut **tx).await?;
    let mut flags = 0;
    let mut unavailable = false;
    let mut expected = Some(task);
    let mut entries = Vec::with_capacity(origins.len());
    for source in &origins {
        if expected != Some(source.id) {
            return Err(Error::Denied);
        }
        expected = source.parent_id;
        let missing = source.withdrawn
            || source.missing
            || (source.kinds & DIRECT != 0 && !source.direct)
            || (source.kinds == 0 && source.parent_id.is_none());
        unavailable |= missing;
        flags |= source.kinds;
        entries.push(json!([
            source.id,
            source.generation,
            source.revision,
            source.kinds,
            missing
        ]));
    }
    // Never truncate an unknown, cyclic or excessively deep ancestry into
    // a trusted prefix. A missing fence cannot be repaired by a client.
    if expected.is_some() {
        return Err(Error::Denied);
    }
    let external = flags & (INTAKE | MAIL | WEB | DOCUMENT | DELEGATED) != 0;
    let source = SourceProvenance {
        source_id: task,
        revision: sha256(&canonical_json(&json!(entries))),
        trust: if unavailable {
            SourceTrust::Missing
        } else if external {
            SourceTrust::Untrusted
        } else if origins.len() > 1 {
            SourceTrust::Authorized
        } else {
            SourceTrust::Direct
        },
        introduced_destination: false,
    };
    let mut reasons = vec![];
    if source.requires_review() {
        for (enabled, code) in [
            (unavailable, "missing"),
            (flags & MAIL != 0, "mail"),
            (flags & WEB != 0, "web"),
            (flags & DOCUMENT != 0, "document"),
            (flags & INTAKE != 0, "intake"),
            (flags & DELEGATED != 0 || origins.len() > 1, "delegated"),
        ] {
            if enabled {
                reasons.push(code.to_string());
            }
        }
    }
    // Preserve existing exact digests on clean, directly requested work.
    // The base already binds all capabilities, destinations and arguments.
    let base = if let Some(effect) = effect
        && source.requires_review()
    {
        // The connection identifier can outlive a change of account or
        // endpoint. Include the resolved operation and sealed-key version.
        let access:Option<crate::OperationAccess>=sqlx::query_as(
            "SELECT c.id,c.endpoint,c.provider,c.secret,o.definition AS operation FROM connections c
             JOIN operations o ON o.connection_id=c.id WHERE c.id=$1 AND c.enabled AND o.capability=$2
             FOR SHARE OF c,o"
        ).bind(effect.target.connection).bind(&effect.capability)
        .fetch_optional(&mut **tx).await?;
        match access {
            Some(target) => target.bind_destination(base),
            None => base, // Replay fixtures have no external connection.
        }
    } else {
        base
    };
    let digest = if source.trust == SourceTrust::Direct {
        base
    } else {
        sha256(&canonical_json(&json!(["action-sources.v1", base, source])))
    };
    Ok(Lineage { digest, reasons })
}
