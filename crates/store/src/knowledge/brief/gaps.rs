//! Private review of a saved finding and its server-checked evidence.
//! Rejected answers and passage text never enter this projection.
use super::*;
use crate::{TaskView, TaskWait};
use derived::Evaluation;
use sqlx::types::Json;

mod copy;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchGap {
    stage: Stage,
    reason: Reason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    field: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sources: Option<Comparison>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status_issue: Option<LabelIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    line_check: Option<LineCheck>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LineCheck {
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
    issue: LabelIssue,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Comparison {
    Cited([usize; 2]),
    Additional { cited: usize, other: Uuid },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Evidence,
    Calculation,
    Disposition,
    Processor,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    SourceAccessChanged,
    PercentageUnitMissing,
    SupportInsufficient,
    ValueUnresolved,
    ValuesDiffer,
    OtherRecordDiffers,
    MissingInput,
    SameSourceNumber,
    IncompatibleUnits,
    ZeroDivisor,
    RecordRequired,
    OtherEntry,
    CompletionRequired,
    CompletionDiffers,
    DraftOnly,
    ModelUnavailable,
    ModelNotStarted,
}

impl ResearchGap {
    fn field(stage: Stage, reason: Reason, name: &str) -> Self {
        Self {
            stage,
            reason,
            field: Some(name.to_owned()),
            inputs: vec![],
            sources: None,
            status_issue: None,
            line_check: None,
        }
    }
}

impl Finding {
    pub(super) fn gaps(&self, request: &Request) -> Vec<ResearchGap> {
        if self.decision != Decision::Escalate {
            return Vec::new();
        }
        let mut gaps = Vec::new();
        for field in &request.fields {
            if self.facts.get(field) != Some(&Value::Null) {
                continue;
            }
            let reason = if self
                .support_review
                .as_ref()
                .and_then(|r| r.verdicts.get(field))
                == Some(&ApplicabilityVerdict::Insufficient)
            {
                Reason::SupportInsufficient
            } else {
                // A null on its own does not explain why a check failed.
                Reason::ValueUnresolved
            };
            gaps.push(ResearchGap::field(Stage::Evidence, reason, field));
        }
        for (field, rule) in &request.derived {
            if self.facts.get(field) != Some(&Value::Null) {
                continue;
            }
            let (reason, inputs) = match rule.evaluate(self) {
                Ok(Evaluation::MissingInput(missing)) => (Reason::MissingInput, missing),
                Ok(Evaluation::SameSourceNumber) => (
                    Reason::SameSourceNumber,
                    vec![rule.left.clone(), rule.right.clone()],
                ),
                Ok(Evaluation::IncompatibleUnits) => (
                    Reason::IncompatibleUnits,
                    vec![rule.left.clone(), rule.right.clone()],
                ),
                Ok(Evaluation::ZeroDivisor) => (Reason::ZeroDivisor, vec![rule.right.clone()]),
                _ => continue,
            };
            gaps.push(ResearchGap {
                stage: Stage::Calculation,
                reason,
                field: Some(field.clone()),
                inputs,
                sources: None,
                status_issue: None,
                line_check: None,
            });
        }
        // An unresolved formula escalates before the business-record check.
        // Never imply the record was rejected if that check was not reached.
        if let Some(review) = &self.review
            && review.purpose == request.purpose
            && let BriefPurpose::Reconcile { outcome_field, .. } = &review.purpose
            && !self.facts.values().any(Value::is_null)
        {
            let reason = match review.proposed_decision {
                Decision::Reconciled => Reason::RecordRequired,
                Decision::Prepare => Reason::DraftOnly,
                Decision::Escalate => return gaps,
            };
            gaps.push(ResearchGap::field(
                Stage::Disposition,
                reason,
                outcome_field,
            ));
        }
        gaps
    }
}

#[derive(Default)]
pub(crate) struct BriefDetail {
    pub finding: Option<Finding>,
    pub gaps: Vec<ResearchGap>,
    pub limit: Option<&'static str>,
    pub selection: Option<&'static str>,
    pub labels: BTreeMap<String, String>,
    pub units: BTreeMap<String, String>,
}

fn label_for<'a>(gap: &ResearchGap, request: &'a Request) -> Option<(&'a str, &'a FieldSpec)> {
    if !matches!(gap.reason, Reason::ValueUnresolved) {
        return None;
    }
    let spec = request.field_specs.get(gap.field.as_ref()?)?;
    Some((spec.source_label.as_deref()?, spec))
}

#[derive(FromRow)]
struct Record {
    position: Option<i32>,
    model_label: String,
    peer_label: Option<String>,
    projection: String,
    #[sqlx(flatten)]
    hit: KnowledgeHit,
}

impl Record {
    fn shown_intact(&self) -> bool {
        let mut passage = research::passage(&self.hit);
        passage["citation"] = json!(self.model_label);
        if let Some(marker) = &self.hit.precedence {
            let Some(peer) = &self.peer_label else {
                return false;
            };
            if marker.status != precedence::Status::Governing {
                return false;
            }
            passage["owner_precedence"] = json!({"status":marker.status,"paired_citation":peer});
        }
        sha256(&canonical_json(&passage)) == self.projection
    }
}

#[derive(FromRow)]
struct ReviewedBrief {
    input: Value,
    finding: Option<Json<Finding>>,
    source_changed: bool,
    reservation_id: Option<Uuid>,
}

// A disagreement is a reading aid, not an inference about which source
// governs. Compare only whole, unfiltered records from the accepted call.
async fn comparable_records(
    tx: &mut Tx<'_>,
    viewer: Uuid,
    reservation: Uuid,
    input: &Value,
    citations: &[Uuid],
    state: &str,
) -> Result<Vec<Record>, Error> {
    let mut rows: Vec<Record> = sqlx::query_as(
        "SELECT array_position($3,p.citation_id) AS position,p.*,p.content AS excerpt,
            entry->>'label' AS model_label,entry->>'projection_sha256' AS projection,
            (SELECT peer->>'label' FROM jsonb_array_elements(e.passages) peer
               WHERE peer->>'citation_id'=p.precedence->>'peer') AS peer_label
         FROM research_call_evidence e
         JOIN tasks t ON t.id=e.task_id AND t.revision=e.revision AND t.state=$5
         JOIN seats s ON s.id=t.seat_id AND s.principal_id=e.principal_id AND s.policy_revision=e.policy_revision
         CROSS JOIN LATERAL jsonb_array_elements(e.passages) entry
         JOIN readable_passages p ON p.principal_id=$1 AND p.citation_id=(entry->>'citation_id')::uuid
         WHERE e.reservation_id=$2 AND e.brief_sha256=$4
           AND task_knowledge_readable(t.id,$1) AND task_knowledge_current(t.id)
           AND p.authority IN ('record','procedure')
           AND entry->'text_filtered'='false'::jsonb AND entry->'handbook'='false'::jsonb
           AND entry->>'text_sha256'=encode(sha256(convert_to(p.content,'UTF8')),'hex')
           AND NOT EXISTS (SELECT FROM knowledge_passages other WHERE other.object_id=p.object_id
             AND other.revision=p.revision AND other.locator=p.locator AND other.id<>p.citation_id)
         ORDER BY position NULLS LAST,model_label",
    ).bind(viewer).bind(reservation).bind(citations)
      .bind(sha256(&canonical_json(&input["research_brief"]))).bind(state).fetch_all(&mut **tx).await?;
    // A title or location can be filtered even when the body was untouched.
    rows.retain(Record::shown_intact);
    Ok(rows)
}

#[derive(PartialEq)]
enum Compared<'a> {
    Text(&'a str),
    Amount {
        numerator: String,
        denominator: String,
        currency: bool,
        percentage: bool,
    },
}

fn compared<'a>(spec: &FieldSpec, text: &'a str, content: &str) -> Option<Compared<'a>> {
    match spec.support? {
        Requirement::Verbatim => (valid(text, 2048) && spec.kind.matches(&json!(text), &[content]))
            .then_some(Compared::Text(text)),
        Requirement::SourceNumber => {
            // Compare exact amounts, not the spelling or a rounded JSON number.
            let n = openemployee_domain::calculation::cell_amount(text)?;
            if n.offset != 0 || !quantity_line(text, &n, spec.source_unit.as_deref()) {
                return None;
            }
            Some(Compared::Amount {
                numerator: n.numerator,
                denominator: n.denominator,
                currency: n.raw.contains('$'),
                percentage: n.raw.contains(['%', '\u{066a}']),
            })
        }
        Requirement::Calculation => None,
    }
}

// A correction may update both the completion status and a dated or
// measured result. Only compare those fields under the same exact record
// ID. All other text (including item and period context) stays significant.
struct EventFrame<'a> {
    status: &'a str,
    context: Vec<&'a str>,
}

impl EventFrame<'_> {
    fn disputes(&self, other: &Option<Self>) -> bool {
        other
            .as_ref()
            .is_some_and(|other| self.status != other.status && self.context == other.context)
    }
}

fn event_frame<'a>(request: &Request, content: &'a str) -> Option<EventFrame<'a>> {
    let (outcome, rule) = request.purpose.completion()?;
    let identity = request.field_specs.get(outcome)?;
    if !matches!(identity.kind, Kind::RecordId) {
        return None;
    }
    let anchor = identity.source_label.as_deref()?;
    let (id, _) = labeled_value(content, anchor)?;
    if !identity.kind.matches(&json!(id), &[content]) {
        return None;
    }
    let (status, start) = labeled_value(content, &rule.label)?;
    if !valid(status, 2048) {
        return None;
    }
    let mut ranges = vec![(start, start + status.len())];
    for spec in request.field_specs.values() {
        if matches!(spec.kind, Kind::Date | Kind::Integer | Kind::Number)
            && let Some(label) = spec.source_label.as_deref()
            && label != anchor
            && label != rule.label
            && let Some((value, offset)) = labeled_value(content, label)
            && compared(spec, value, content).is_some()
        {
            ranges.push((offset, offset + value.len()));
        }
    }
    ranges.sort_unstable();
    ranges.dedup();
    if ranges.len() < 2 {
        return None;
    }
    let mut frame = Vec::with_capacity(ranges.len() + 1);
    let mut cursor = 0;
    for (start, end) in ranges {
        frame.push(&content[cursor..start]);
        cursor = end;
    }
    frame.push(&content[cursor..]);
    Some(EventFrame {
        status,
        context: frame,
    })
}

fn differences(
    request: &Request,
    records: &[Record],
    label: &str,
    spec: &FieldSpec,
    selected: Option<Uuid>,
) -> Option<Comparison> {
    let mut seen = Vec::new();
    for record in records {
        let content = record.hit.excerpt.as_str();
        let Some((text, start)) = labeled_value(content, label) else {
            continue;
        };
        let Some(candidate) = compared(spec, text, content) else {
            continue;
        };
        // Comparing only the label would confuse different items or periods.
        // Keep all surrounding values, even when a flat form changes row order.
        let context = (&content[..start], &content[start + text.len()..]);
        let event = (record.hit.authority == "record"
            && request.purpose.completion().is_some_and(|(_, rule)| {
                rule.label == label
                    || matches!(spec.kind, Kind::Date | Kind::Integer | Kind::Number)
            }))
        .then(|| event_frame(request, content))
        .flatten();
        for &(prior, cited, ref value, frame, ref other_event) in &seen {
            if comparisons::same_scope(&record.hit, prior)
                && value != &candidate
                && selected.is_none_or(|id| id == prior.citation_id || id == record.hit.citation_id)
                && (frame == context
                    || event.as_ref().is_some_and(|e| e.disputes(other_event))
                    || precedence::changed_field(&prior.excerpt, content)
                        .is_some_and(|change| change.label == label))
            {
                // Cited rows come first. Never invent a citation for a record
                // the worker received but did not include in the draft.
                return Some(match record.position {
                    Some(other) => Comparison::Cited([cited, other as usize]),
                    None => Comparison::Additional {
                        cited,
                        other: record.hit.citation_id,
                    },
                });
            }
        }
        if let Some(position) = record.position {
            seen.push((&record.hit, position as usize, candidate, context, event));
        }
    }
    None
}

// A null field has no source attribution. Describe only an observable
// problem on the sole intact citation, never the reason the worker abstained.
fn line_check(
    draft: &Finding,
    records: &[Record],
    label: &str,
    spec: &FieldSpec,
) -> Option<LineCheck> {
    let [citation] = draft.citations.as_slice() else {
        return None;
    };
    let record = records
        .iter()
        .find(|r| r.position == Some(1) && r.hit.citation_id == *citation)?;
    let text = &record.hit.excerpt;
    let issue = match checked_label(text, label) {
        Err(reason) => reason,
        Ok(("", _)) => LabelIssue::Blank,
        Ok((value, _)) if compared(spec, value, text).is_none() => LabelIssue::Different,
        Ok(_) => return None,
    };
    Some(LineCheck {
        label: label.to_owned(),
        unit: spec.source_unit.clone(),
        issue,
    })
}

// An explicit outcome retains the quoted value for the disposition check.
// A label or description can ask for a different row than the main question.
fn check_quote(request: &Request, name: &str) -> bool {
    request.field_specs.get(name).is_some_and(|spec| {
        matches!(spec.support, Some(Requirement::Verbatim))
            && spec.source_label.is_none()
            && spec.description.is_none()
    }) && !matches!(&request.purpose, BriefPurpose::Reconcile { outcome_field, .. } if outcome_field == name)
        && record_keys::open_comparison(&request.question).is_none()
}

fn withhold_other_rows(request: &Request, draft: &mut Finding, records: &[Record]) {
    draft.support.retain(|field, proof| {
        let (citation, value) = match proof {
            FieldSupport::SourceNumber { citation, raw, .. } => (*citation, raw.as_str()),
            FieldSupport::Verbatim { citation } if check_quote(request, field) => {
                let Some(value) = draft.facts.get(field).and_then(Value::as_str) else {
                    return true;
                };
                (*citation, value)
            }
            _ => return true,
        };
        if records.iter().any(|record| {
            record.position.is_some()
                && record.hit.citation_id == citation
                && record.hit.quote_is_on_other_row(&request.question, value)
        }) {
            draft.facts.insert(field.clone(), Value::Null);
            draft.decision = Decision::Escalate;
            return false;
        }
        true
    });
}

// A matching line proves what one record says. It cannot settle a disagreement
// with another record shown on this call. Never add citations or choose a
// winner. The reviewer independently rechecks the pair on read.
pub(super) async fn check_evidence(
    tx: &mut Tx<'_>,
    worker: Uuid,
    plan: &Planning,
    request: &Request,
    finding: &mut Finding,
    input: &Value,
) -> Result<(), Error> {
    let copied = copy::CopyFields::requested(request);
    let completion = request.purpose.completion().is_some();
    let check_rows = record_keys::selects_row(&request.question)
        && finding
            .support
            .keys()
            .any(|field| check_quote(request, field));
    if (completion || copied.is_some() || check_rows)
        && plan.input["research_brief"] != input["research_brief"]
    {
        return Err(Error::Finding(FindingIssue::Support));
    }
    let multiple = plan
        .knowledge
        .as_ref()
        .and_then(|k| k["passages"].as_array())
        .is_some_and(|passages| passages.len() > 1);
    if copied.is_none() && !(completion || multiple || check_rows) {
        return Ok(());
    }
    if copied.is_none()
        && !check_rows
        && !request.field_specs.iter().any(|(name, spec)| {
            spec.source_label.is_some()
                && matches!(
                    finding.support.get(name),
                    Some(FieldSupport::Verbatim { .. } | FieldSupport::SourceNumber { .. })
                )
        })
    {
        return Ok(());
    }
    let records = comparable_records(
        tx,
        worker,
        plan.reservation,
        &plan.input,
        &finding.citations,
        "running",
    )
    .await?;
    if let Some(copied) = copied {
        copied.check(finding, &records);
    }
    if check_rows {
        withhold_other_rows(request, finding, &records);
    }
    withhold_disagreements(request, finding, &records);
    if completion_gap(request, finding, &records).is_some() {
        finding.decision = Decision::Escalate;
    }
    Ok(())
}

// An identifier can be correct even when the event is still pending.
// Preserve the fact and test the separate condition on its own source.
fn completion_gap(request: &Request, finding: &Finding, records: &[Record]) -> Option<ResearchGap> {
    let (field, rule) = request.purpose.completion()?;
    let mut gap = ResearchGap::field(Stage::Disposition, Reason::CompletionRequired, field);
    let Some(FieldSupport::Verbatim { citation }) = finding.support.get(field) else {
        return Some(gap);
    };
    let spec = &request.field_specs[field];
    // A procedure can dispute another instruction, never prove completion.
    let Some(source) = records.iter().find(|record| {
        record.hit.authority == "record"
            && record.hit.citation_id == *citation
            && record.position.is_some()
    }) else {
        return Some(gap);
    };
    let status = FieldSpec {
        kind: Kind::Text,
        support: Some(Requirement::Verbatim),
        description: None,
        source_label: None,
        source_unit: None,
    };
    if let Some(pair) = differences(request, records, &rule.label, &status, Some(*citation)) {
        gap.reason = Reason::CompletionDiffers;
        gap.sources = Some(pair);
        return Some(gap);
    }
    // Explain only the status of the exact cited reference. Don't report
    // the observed value or diagnose a partial or different source.
    let text = &source.hit.excerpt;
    if spec
        .source_label
        .as_deref()
        .zip(finding.facts.get(field).and_then(Value::as_str))
        .is_some_and(|(label, value)| labeled_line(text, label, value))
    {
        gap.status_issue = Some(match checked_label(text, &rule.label) {
            Ok((value, _)) if value == rule.equals => return None,
            Ok(("", _)) => LabelIssue::Blank,
            Ok(_) => LabelIssue::Different,
            Err(reason) => reason,
        });
    }
    Some(gap)
}

fn withhold_disagreements(request: &Request, finding: &mut Finding, records: &[Record]) {
    for (name, spec) in &request.field_specs {
        let (
            Some(label),
            Some(FieldSupport::Verbatim { citation } | FieldSupport::SourceNumber { citation, .. }),
        ) = (spec.source_label.as_deref(), finding.support.get(name))
        else {
            continue;
        };
        if differences(request, records, label, spec, Some(*citation)).is_some() {
            finding.facts.insert(name.clone(), Value::Null);
            finding.support.remove(name);
            finding.decision = Decision::Escalate;
        }
    }
}

// A current reviewer may be able to read every original passage while the
// governing decision no longer matches. Never signal this for partial access.
pub(crate) async fn governing_changed(
    tx: &mut Tx<'_>,
    task: &TaskView,
    viewer: Uuid,
) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT coalesce(bool_and(p.citation_id IS NOT NULL)
                    AND bool_or(d.precedence_id IS DISTINCT FROM (p.precedence->>'decision_id')::uuid),false)
         FROM tasks t JOIN seats s ON s.id=t.seat_id
         JOIN task_knowledge_dependencies d ON d.task_id=t.id
         LEFT JOIN readable_passages p ON p.principal_id=$5 AND p.citation_id=d.citation_id
            AND p.collection_id=d.collection_id AND p.revision=d.revision AND p.digest=d.digest
         WHERE t.id=$1 AND t.seat_id=$2 AND t.revision=$3 AND t.updated_at=$4
           AND t.state='waiting' AND t.input ? 'research_brief'
           AND EXISTS(SELECT FROM research_briefs b WHERE b.task_id=t.id
                      AND b.revision=t.revision AND b.principal_id=s.principal_id)
           AND EXISTS(SELECT FROM principals a WHERE a.id=$5 AND a.enabled
              AND (a.kind='admin' OR (a.kind='employee' AND EXISTS(
                  SELECT FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=a.id
                  AND m.role IN ('owner','reviewer')))))",
    )
    .bind(task.id)
    .bind(task.seat_id)
    .bind(task.revision)
    .bind(task.updated_at)
    .bind(viewer)
    .fetch_one(&mut **tx)
    .await?)
}

// The lookup counters belong to one task, seat and policy revision. Do not
// interpret a missing answer, an older draft or an empty search as exhaustion.
async fn exhausted(
    tx: &mut Tx<'_>,
    task: &TaskView,
    viewer: Uuid,
    reservation: Uuid,
    brief: &Value,
) -> Result<Option<&'static str>, Error> {
    let usage: Option<(i32, i32, Json<research::ResearchPolicy>)> = sqlx::query_as(
        "SELECT w.searches,w.opens,r.policy
         FROM research_call_evidence e
         JOIN tasks t ON t.id=e.task_id AND t.revision=e.revision AND t.state='waiting'
         JOIN seats s ON s.id=t.seat_id AND s.principal_id=e.principal_id AND s.policy_revision=e.policy_revision
         JOIN task_research w ON w.task_id=t.id AND w.seat_id=s.id
              AND w.task_revision=t.revision AND w.policy_revision=s.policy_revision
         JOIN seat_research r ON r.seat_id=s.id AND r.role_digest=s.role_digest AND r.policy<>'null'::jsonb
         WHERE e.reservation_id=$1 AND e.brief_sha256=$2 AND t.id=$3 AND t.seat_id=$4
           AND t.revision=$5 AND t.updated_at=$6 AND task_knowledge_current(t.id)
           AND task_knowledge_readable(t.id,$7)",
    )
    .bind(reservation)
    .bind(sha256(&canonical_json(brief)))
    .bind(task.id)
    .bind(task.seat_id)
    .bind(task.revision)
    .bind(task.updated_at)
    .bind(viewer)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((searches, opens, policy)) = usage else {
        return Ok(None);
    };
    let limit = policy.search_limit();
    Ok(match (searches == limit, opens == 2 * limit) {
        (true, true) => Some("both"),
        (true, false) => Some("searches"),
        (false, true) => Some("opens"),
        _ => None,
    })
}

// Read the request and the accepted draft together. A prior revision, another
// worker or a reviewer who lost a source cannot explain this wait.
pub(crate) async fn for_review(
    tx: &mut Tx<'_>,
    task: &TaskView,
    viewer: Uuid,
    wait: Option<&TaskWait>,
) -> Result<BriefDetail, Error> {
    let row = sqlx::query_as::<_, ReviewedBrief>(
        "SELECT t.input,brief.finding,
              CASE WHEN $6 THEN NOT task_knowledge_current(t.id) ELSE false END AS source_changed,
              brief.reservation_id
         FROM tasks t JOIN seats s ON s.id=t.seat_id
         LEFT JOIN LATERAL (SELECT b.finding,b.reservation_id FROM research_briefs b
              WHERE b.task_id=t.id AND b.revision=t.revision AND b.principal_id=s.principal_id
              ORDER BY b.generation DESC LIMIT 1) brief ON true
         WHERE t.id=$1 AND t.seat_id=$2 AND t.revision=$3 AND t.updated_at=$4
           AND t.input ? 'research_brief' AND task_knowledge_readable(t.id,$5)
           AND EXISTS(SELECT 1 FROM principals p WHERE p.id=$5 AND p.enabled
               AND (p.kind='admin' OR (p.kind='employee' AND EXISTS(
                 SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=p.id
                 AND m.role IN ('owner','reviewer')))))",
    )
    .bind(task.id)
    .bind(task.seat_id)
    .bind(task.revision)
    .bind(task.updated_at)
    .bind(viewer)
    .bind(matches!(wait, Some(TaskWait::OperatorReview)))
    .fetch_optional(&mut **tx)
    .await?;
    let Some(ReviewedBrief {
        input,
        finding,
        source_changed,
        reservation_id,
    }) = row
    else {
        return Ok(BriefDetail::default());
    };
    let mut finding = finding.map(|f| f.0);
    if let (Some(draft), Some(reference)) = (&finding, input.get("reviewed_calculation")) {
        let checked = match calculation::handoff::for_review(tx, task.id, reference).await {
            Ok(checked) => checked,
            Err(
                Error::NotFound
                | Error::Denied
                | Error::Invalid(_)
                | Error::Conflict(_)
                | Error::Domain(_),
            ) => {
                return Ok(BriefDetail::default());
            }
            Err(error) => return Err(error),
        };
        // An earlier executor accepted a bare decimal as a verified
        // percentage. Do not relabel that historical answer on its behalf.
        if checked.percentage_display().is_some()
            && draft.support.iter().any(|(field, proof)| {
                matches!(proof, FieldSupport::Calculation)
                    && draft
                        .facts
                        .get(field)
                        .is_none_or(|value| !checked.matches_result(value))
            })
        {
            let mut result = BriefDetail::default();
            if task.state == "waiting" && wait.is_none() {
                result.gaps.push(ResearchGap {
                    stage: Stage::Calculation,
                    reason: Reason::PercentageUnitMissing,
                    field: None,
                    inputs: vec![],
                    sources: None,
                    status_issue: None,
                    line_check: None,
                });
            }
            return Ok(result);
        }
    }
    let request = finding.as_ref().and_then(|_| parse(&input).ok());
    let mut records = Vec::new();
    let mut completion = None;
    let mut other_entry = false;
    if let (Some(draft), Some(request)) = (&mut finding, &request) {
        saved::recheck(
            tx,
            viewer,
            task,
            reservation_id,
            &input["research_brief"],
            request,
            draft,
        )
        .await?;
        let record_check = match &request.purpose {
            BriefPurpose::Reconcile { outcome_field, .. }
                if (draft.decision == Decision::Reconciled
                    || draft.review.as_ref().is_some_and(|r| {
                        r.purpose == request.purpose && r.proposed_decision == Decision::Reconciled
                    }))
                    && record_keys::selects_row(&request.question) =>
            {
                match draft.support.get(outcome_field) {
                    Some(FieldSupport::Verbatim { citation }) => Some((*citation, outcome_field)),
                    _ => None,
                }
            }
            _ => None,
        };
        let copied = copy::CopyFields::requested(request);
        if let Some(id) = reservation_id
            && (copied.is_some()
                || record_check.is_some()
                || (record_keys::selects_row(&request.question)
                    && draft.support.iter().any(|(name, proof)| {
                        matches!(proof, FieldSupport::SourceNumber { .. })
                            || check_quote(request, name)
                    }))
                || request
                    .field_specs
                    .values()
                    .any(|spec| spec.source_label.is_some()))
        {
            // Earlier drafts could select one of two conflicting records. Recheck
            // the original call once, using the current reviewer's visibility.
            records =
                comparable_records(tx, viewer, id, &input, &draft.citations, &task.state).await?;
            withhold_disagreements(request, draft, &records);
            // Recheck older positive verdicts only against the original
            // intact projection visible to this reviewer. Leave the archive
            // and any supported sibling fields alone.
            withhold_other_rows(request, draft, &records);
            if let Some((citation, field)) = record_check
                && let Some(record) = records
                    .iter()
                    .find(|r| r.position.is_some() && r.hit.citation_id == citation)
            {
                let hit = &record.hit;
                other_entry = KnowledgeHit::cites_other_record(&request.question, [hit])
                    || draft
                        .facts
                        .get(field)
                        .and_then(Value::as_str)
                        .is_some_and(|value| hit.quote_is_on_other_row(&request.question, value));
                if other_entry {
                    draft.decision = Decision::Escalate;
                }
            }
        }
        if let Some(copied) = copied {
            copied.check(draft, &records);
        }
        draft.withhold_unsupported_outputs(request);
        completion = completion_gap(request, draft, &records);
        if completion.is_some() {
            draft.decision = Decision::Escalate;
        }
    }
    let mut gaps = match (&finding, wait, task.state.as_str()) {
        (Some(f), None, "waiting") if f.decision == Decision::Escalate => {
            request.as_ref().map(|req| f.gaps(req)).unwrap_or_default()
        }
        // A present blocker, not a guess at the origin of a generic hold.
        // The viewer must still be authorized for every exact revision.
        (None, Some(TaskWait::OperatorReview), "waiting") if source_changed => vec![ResearchGap {
            stage: Stage::Evidence,
            reason: Reason::SourceAccessChanged,
            field: None,
            inputs: vec![],
            sources: None,
            status_issue: None,
            line_check: None,
        }],
        (
            None,
            Some(problem @ (TaskWait::ModelUnavailable { .. } | TaskWait::ModelNotStarted)),
            "waiting",
        ) => vec![ResearchGap {
            stage: Stage::Processor,
            reason: match problem {
                TaskWait::ModelNotStarted => Reason::ModelNotStarted,
                _ => Reason::ModelUnavailable,
            },
            field: None,
            inputs: vec![],
            sources: None,
            status_issue: None,
            line_check: None,
        }],
        _ => vec![],
    };
    let mut labels = BTreeMap::new();
    let mut units = BTreeMap::new();
    if let (Some(draft), Some(request)) = (&finding, request) {
        if other_entry {
            for gap in &mut gaps {
                if matches!(gap.reason, Reason::RecordRequired) {
                    gap.reason = Reason::OtherEntry;
                }
            }
        } else if let Some(gap) = completion
            && wait.is_none()
            && task.state == "waiting"
            && (matches!(gap.reason, Reason::CompletionDiffers)
                || !draft.facts.values().any(Value::is_null))
            && draft.review.as_ref().is_some_and(|r| {
                r.purpose == request.purpose && r.proposed_decision != Decision::Prepare
            })
        {
            gaps.retain(|existing| !matches!(existing.reason, Reason::RecordRequired));
            gaps.push(gap);
        }
        if !records.is_empty() {
            for gap in &mut gaps {
                let Some((label, spec)) = label_for(gap, &request) else {
                    continue;
                };
                if let Some(pair) = differences(&request, &records, label, spec, None) {
                    gap.reason = match pair {
                        Comparison::Cited(_) => Reason::ValuesDiffer,
                        Comparison::Additional { .. } => Reason::OtherRecordDiffers,
                    };
                    gap.sources = Some(pair);
                } else {
                    gap.line_check = line_check(draft, &records, label, spec);
                }
            }
        }
        for (name, spec) in request.field_specs {
            if let Some(label) = spec.source_label
                && matches!(
                    (draft.facts.get(&name), draft.support.get(&name)),
                    (Some(Value::String(_)), Some(FieldSupport::Verbatim { .. }))
                        | (
                            Some(Value::Number(_)),
                            Some(FieldSupport::SourceNumber { .. })
                        )
                )
            {
                if let Some(unit) = spec.source_unit {
                    units.insert(name.clone(), unit);
                }
                labels.insert(name, label);
            }
        }
    }
    let limit = if let Some(id) = reservation_id
        && gaps.iter().any(|g| {
            matches!(
                g.reason,
                Reason::ValueUnresolved | Reason::SupportInsufficient
            )
        }) {
        exhausted(tx, task, viewer, id, &input["research_brief"]).await?
    } else {
        None
    };
    // Never use a prior draft's review note for a different reservation.
    // The private detail guard above checks both team and source access.
    let selection = if let Some(id) = reservation_id
        && finding.is_some()
        && task.state == "waiting"
        && wait.is_none()
        && input["research_brief"]["review_packet"] == true
    {
        let issue: Option<String> = sqlx::query_scalar(
            "SELECT h.detail->>'packet_selection' FROM history h
             JOIN research_call_evidence e ON e.reservation_id=$1 AND e.task_id=h.task_id
                AND e.principal_id=h.actor_id
             JOIN seats s ON s.principal_id=e.principal_id AND s.id=$2 AND s.policy_revision=e.policy_revision
             WHERE h.task_id=$3 AND h.event='knowledge.finding_submitted'
                AND h.detail->>'reservation_id'=$1::uuid::text AND h.detail ? 'packet_selection'
                AND e.revision=$4 AND task_knowledge_current(h.task_id)
                AND task_knowledge_readable(h.task_id,$5)"
        ).bind(id).bind(task.seat_id).bind(task.id).bind(task.revision).bind(viewer)
            .fetch_optional(&mut **tx).await?;
        [
            "fields",
            "decision",
            "fields_and_decision",
            "identifier",
            "other_record",
            "unassigned",
        ]
        .into_iter()
        .find(|key| Some(*key) == issue.as_deref())
    } else {
        None
    };
    Ok(BriefDetail {
        finding,
        gaps,
        limit,
        selection,
        labels,
        units,
    })
}
