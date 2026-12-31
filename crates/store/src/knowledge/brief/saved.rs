//! Recheck saved source quantities and record references for the review desk.
use super::*;

#[derive(FromRow)]
struct SavedSource {
    citation_id: Uuid,
    collection_id: Uuid,
    content: String,
    text_sha256: String,
    filtered: bool,
    whole: bool,
}

// Recheck an earlier draft against the same filtered text and citations.
// A new worker call or another source must never repair an old answer.
pub(super) async fn recheck(
    tx: &mut Tx<'_>,
    viewer: Uuid,
    task: &crate::TaskView,
    reservation: Option<Uuid>,
    brief: &Value,
    request: &Request,
    draft: &mut Finding,
) -> Result<(), Error> {
    let fields: Vec<_> = request
        .field_specs
        .iter()
        .filter(|(name, spec)| {
            matches!(spec.support, Some(Requirement::SourceNumber))
                && draft.facts.get(*name).is_some_and(|value| !value.is_null())
        })
        .collect();
    let literal: Vec<_> = request
        .fields
        .iter()
        .filter(|name| {
            draft
                .facts
                .get(*name)
                .and_then(Value::as_str)
                .is_some_and(|raw| {
                    record_keys::present(raw)
                        || request.field_specs.get(*name).is_some_and(|spec| {
                            matches!(spec.kind, Kind::Time | Kind::Text)
                                && matches!(spec.support, Some(Requirement::Verbatim))
                        })
                })
        })
        .collect();
    if fields.is_empty() && literal.is_empty() {
        return Ok(());
    }
    let sources: Vec<SavedSource> = sqlx::query_as(
        "SELECT p.citation_id, p.collection_id, p.content,
            entry->>'text_sha256' AS text_sha256, (entry->>'text_filtered')::boolean AS filtered,
            NOT EXISTS (SELECT FROM knowledge_passages other WHERE other.object_id=p.object_id
               AND other.revision=p.revision AND other.locator=p.locator AND other.id<>p.citation_id) AS whole
         FROM research_call_evidence e
         JOIN tasks t ON t.id=e.task_id AND t.revision=e.revision
         JOIN seats s ON s.id=t.seat_id AND s.principal_id=e.principal_id AND s.policy_revision=e.policy_revision
         CROSS JOIN LATERAL jsonb_array_elements(e.passages) entry
         JOIN readable_passages p ON p.principal_id=$1 AND p.citation_id=(entry->>'citation_id')::uuid
         WHERE e.reservation_id=$2 AND t.id=$3 AND t.seat_id=$4 AND t.revision=$5
           AND p.citation_id=ANY($6) AND task_knowledge_current(t.id) AND task_knowledge_readable(t.id,$1)
           AND e.brief_sha256=$7 AND t.updated_at=$8
           AND entry ? 'text_sha256' AND entry ? 'text_filtered'",
    )
    .bind(viewer)
    .bind(reservation)
    .bind(task.id)
    .bind(task.seat_id)
    .bind(task.revision)
    .bind(&draft.citations)
    .bind(sha256(&canonical_json(brief)))
    .bind(task.updated_at)
    .fetch_all(&mut **tx)
    .await?;
    let rules = if sources.iter().any(|source| source.filtered) {
        crate::content::current(tx, task.seat_id).await?.rules.0
    } else {
        Vec::new()
    };
    let mut shown = BTreeMap::new();
    for source in sources {
        let text = if source.filtered {
            let mut text = Value::String(source.content);
            let tag = format!("knowledge.collection.{}", source.collection_id);
            if !openemployee_domain::content::filter_sources(
                &mut text,
                &["knowledge.search", &tag],
                &rules,
                &mut Vec::new(),
            ) {
                continue;
            }
            let Value::String(text) = text else { continue };
            text
        } else {
            source.content
        };
        if sha256(text.as_bytes()) == source.text_sha256 {
            shown.insert(source.citation_id, (text, source.whole && !source.filtered));
        }
    }
    if !literal.is_empty() {
        let cited: Vec<_> = shown.values().map(|(text, _)| text.as_str()).collect();
        for name in literal {
            let value = &draft.facts[name];
            let valid = match request.field_specs.get(name) {
                Some(spec) if matches!(spec.support, Some(Requirement::Verbatim)) => {
                    if let Some(FieldSupport::Verbatim { citation }) = draft.support.get(name)
                        && let Some((text, whole)) = shown.get(citation)
                        && (spec.source_label.is_none() || *whole)
                        && let Some(raw) = value.as_str()
                    {
                        spec.matches_verbatim(text, raw)
                    } else {
                        false
                    }
                }
                Some(spec) => spec.kind.matches(value, &cited),
                None => Kind::Text.matches(value, &cited),
            };
            if !valid {
                draft.facts.insert(name.clone(), Value::Null);
                draft.support.remove(name);
                draft.decision = Decision::Escalate;
            }
        }
    }
    for (name, spec) in fields {
        if let Some(FieldSupport::SourceNumber {
            citation,
            raw,
            offset,
        }) = draft.support.get(name)
            && let Some((text, whole)) = shown.get(citation)
            && (spec.source_label.is_none() || *whole)
            && draft
                .support_review
                .as_ref()
                .and_then(|r| r.verdicts.get(name))
                == Some(&ApplicabilityVerdict::Supported)
            && let Some(claim) = draft.facts[name].as_number()
            && let Some(token) = source_quantity(
                text,
                claim,
                spec.source_label.as_deref(),
                spec.source_unit.as_deref(),
            )
            && token.raw == *raw
            && token.offset == *offset
        {
            continue;
        }
        draft.facts.insert(name.clone(), Value::Null);
        draft.support.remove(name);
        draft.decision = Decision::Escalate;
    }
    Ok(())
}
