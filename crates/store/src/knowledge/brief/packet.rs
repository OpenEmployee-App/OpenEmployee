//! A seat may require one fresh model call for a complete case-file draft.
//! The accepted call must be the review, never the first proposal.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    decision: Decision,
    facts: BTreeMap<String, Value>,
    citations: Vec<String>,
}

fn initial_decision(plan: &Planning, draft: &Value) -> Result<Decision, Error> {
    let candidate: Candidate =
        serde_json::from_value(draft.clone()).map_err(|_| Error::Finding(FindingIssue::Layout))?;
    let fields = plan.input["research_brief"]["fields"]
        .as_array()
        .ok_or(Error::Denied)?;
    if fields.len() != candidate.facts.len()
        || fields.iter().any(|field| {
            !field
                .as_str()
                .and_then(|key| candidate.facts.get(key))
                .is_some_and(|value| !value.is_array() && !value.is_object())
        })
    {
        return Err(Error::Finding(FindingIssue::Fields));
    }
    let (_, labels) = plan.brief_context()?;
    let mut seen = BTreeSet::new();
    if candidate.citations.is_empty()
        || candidate
            .citations
            .iter()
            .any(|label| !labels.contains_key(label) || !seen.insert(label))
    {
        return Err(Error::Finding(FindingIssue::Citations));
    }
    Ok(candidate.decision)
}

// Check each cited record separately: a matching key elsewhere in the
// citation list cannot establish that this record applies to the request.
fn other_subject(question: &str, passages: &[Value], cited: &[String]) -> bool {
    if !record_keys::present(question)
        || record_keys::open_comparison(question).is_some()
        || question.contains("[redacted]")
    {
        return false;
    }
    passages.iter().any(|p| {
        if !matches!(p["authority"].as_str(), Some("record" | "reference"))
            || p.get("handbook_topics").is_some()
            || p.get("owner_precedence").is_some()
            || !cited.iter().any(|label| p["citation"] == *label)
        {
            return false;
        }
        let visible = ["title", "location", "text"].map(|k| p[k].as_str().unwrap_or_default());
        !visible.iter().any(|text| text.contains("[redacted]"))
            && record_keys::other_record(question, visible)
    })
}

#[test]
fn a_nearby_approval_cannot_borrow_a_matching_id_from_another_citation() {
    let check = |question: &str, text: &str, authority: &str, both: bool| {
        let records = [
            json!({"citation":"P1","authority":"record","text":"PO-240: transfer requested."}),
            json!({"citation":"P2","authority":authority,"title":"Orders","location":"Dock","text":text}),
        ];
        let labels = ["P1".into(), "P2".into()];
        other_subject(question, &records, &labels[..if both { 2 } else { 1 }])
    };
    let question = "Is the transfer for PO-240 approved?";
    let other = "PO-2407: written approval on file.";
    assert!(check(question, other, "record", true));
    assert!(check(question, other, "reference", true));
    assert!(!check(question, other, "record", false));
    assert!(!check(question, other, "procedure", true));
    for text in [
        "PO-2407 updates PO-240.",
        "INV-2407 was paid.",
        "PO-2407 [redacted]",
        "No ID.",
    ] {
        assert!(!check(question, text, "record", true), "{text}");
    }
    for q in [
        "Compare PO-240 with nearby records.",
        "Check PO-240 and PO-2407.",
        "Find the transfer approval.",
    ] {
        assert!(!check(q, other, "record", true), "{q}");
    }
}

impl Planning {
    /// Compare the reader's own source selections, not whether a source
    /// proves the answer. Never change a finding, add a citation or hold a
    /// task because of an untrusted index.
    pub fn note_packet_selection(
        &mut self,
        facts: &BTreeMap<String, Value>,
        cited: &[String],
        by_field: &BTreeMap<String, Vec<String>>,
        decision: &[String],
    ) {
        self.packet_selection = None;
        if !self.needs_packet_review() || !by_field.keys().eq(facts.keys()) {
            return;
        }
        let Ok((view, labels)) = self.brief_context() else {
            return;
        };
        let declared = decision
            .iter()
            .chain(by_field.values().flatten())
            .collect::<BTreeSet<_>>();
        if declared
            .iter()
            .copied()
            .chain(cited)
            .any(|s| !labels.contains_key(s))
        {
            return;
        }
        let omitted = |label: &String| !cited.contains(label);
        let missing_field = by_field
            .iter()
            .any(|(name, records)| !facts[name].is_null() && records.iter().any(omitted));
        let missing_decision = decision.iter().any(omitted);
        let issue = match (missing_field, missing_decision) {
            (true, true) => "fields_and_decision",
            (true, false) => "fields",
            (false, true) => "decision",
            (false, false) => {
                // An ID can pass the ordinary check against the combined
                // citation set while the selected field points elsewhere.
                let Some(passages) = view["passages"].as_array() else {
                    return;
                };
                let different_id = by_field.iter().any(|(name, records)| {
                    !records.is_empty()
                        && self.input["research_brief"]["field_specs"][name]["kind"] == "record_id"
                        && facts[name].as_str().is_some_and(|id| {
                            !passages.iter().any(|p| {
                                records.iter().any(|r| p["citation"] == *r)
                                    && p["text"].as_str().is_some_and(|s| contains_record(s, id))
                            })
                        })
                });
                if different_id {
                    "identifier"
                } else if self.input["research_brief"]["question"]
                    .as_str()
                    .is_some_and(|question| other_subject(question, passages, cited))
                {
                    "other_record"
                } else if !facts.values().any(Value::is_null)
                    && cited.iter().any(|label| !declared.contains(label))
                {
                    "unassigned"
                } else {
                    return;
                }
            }
        };
        self.packet_selection = Some((self.reservation, issue));
    }

    pub(super) fn record_selection(&self, receipt: &mut Value) {
        if let Some((reservation, issue)) = self.packet_selection
            && reservation == self.reservation
            && self.needs_packet_review()
        {
            receipt["packet_selection"] = json!(issue);
        }
    }

    pub fn indexed_packet(&self) -> bool {
        self.direct_brief_replies
            && self.guided_brief_replies
            && self.brief_reply_limit == Some(8192)
            && self.is_reviewable_packet()
    }

    // Draft submission checks the stored policy independently of the format
    // choices the caller used to prepare the provider request.
    pub(super) fn is_reviewable_packet(&self) -> bool {
        let brief = &self.input["research_brief"];
        self.knowledge
            .as_ref()
            .is_some_and(|k| k["packet_in_view"] == true)
            && brief["review_packet"] == true
            && brief.get("purpose").is_none()
            && brief["derived"].as_object().is_none_or(|d| d.is_empty())
            && !brief["field_specs"]
                .as_object()
                .is_some_and(|specs| specs.values().any(|s| s["support"].is_string()))
            && brief["fields"]
                .as_array()
                .is_some_and(|fields| fields.len() <= 8)
    }

    pub fn needs_packet_review(&self) -> bool {
        self.review_packet_findings && self.indexed_packet()
    }
}

impl Store {
    pub async fn reserve_packet_review(
        &self,
        lease: &Lease,
        plan: &mut Planning,
        draft: &Value,
    ) -> Result<(), Error> {
        if !lease.research_only()
            || lease.private_review()
            || !plan.needs_packet_review()
            || !draft.is_object()
            || canonical_json(draft).len() > 16384
        {
            return Err(Error::Denied);
        }
        let escalated = initial_decision(plan, draft)? == Decision::Escalate;
        let mut tx = self.begin_reservation().await?;
        // context locks this seat and task, serializing the one permitted
        // review with other reservations, expiry and authorization changes.
        let ctx = context(&mut tx, lease).await?;
        let model = crate::live::pin_task_model(&mut tx, lease, ctx.agent).await?;
        if ctx.mode == "replay"
            || model.id != plan.model.id
            || !research::policy(&mut tx, lease.seat_id)
                .await?
                .is_some_and(|p| p.review_packet_findings)
        {
            return Err(Error::Denied);
        }
        let parent = plan.reservation;
        check_guidance(&mut tx, parent, model.id).await?;
        let review = crate::spend::reserve(&mut tx, lease, &model, ctx.now).await?;
        let copied = sqlx::query(
            "INSERT INTO research_call_evidence
             (reservation_id,task_id,revision,generation,principal_id,context_sha256,passages,feedback_sha256,brief_sha256,policy_revision)
             SELECT $1,e.task_id,e.revision,e.generation,e.principal_id,e.context_sha256,e.passages,
                    e.feedback_sha256,e.brief_sha256,e.policy_revision
             FROM research_call_evidence e JOIN model_reservations r ON r.id=e.reservation_id
             JOIN model_calls c ON c.reservation_id=r.id AND c.profile_id=r.profile_id
                AND c.purpose='task' AND c.status='success'
             WHERE r.id=$2 AND r.profile_id=$3 AND r.seat_id=$4 AND r.task_id=$5 AND e.task_id=r.task_id
                AND e.revision=$6 AND e.generation=$7 AND e.principal_id=$8 AND e.policy_revision=$9
                AND e.brief_sha256=$10 AND e.context_sha256=$11 AND e.feedback_sha256 IS NOT DISTINCT FROM $12
                AND NOT EXISTS(SELECT 1 FROM history h WHERE h.task_id=r.task_id AND h.event='model.call_reserved'
                    AND h.detail ? 'packet_review_for' AND
                    (h.detail->>'packet_review_for'=r.id::text OR h.detail->>'reservation_id'=r.id::text))")
            .bind(review).bind(parent).bind(model.id).bind(lease.seat_id).bind(lease.task_id)
            .bind(ctx.revision).bind(lease.generation).bind(ctx.agent).bind(ctx.policy_revision)
            .bind(sha256(&canonical_json(&plan.input["research_brief"])))
            .bind(sha256(&canonical_json(plan.knowledge.as_ref().ok_or(Error::Denied)?)))
            .bind(guidance_digest(&plan.feedback)?)
            .execute(&mut *tx).await?.rows_affected();
        if copied != 1 {
            return Err(Error::Denied);
        }
        let mut details = json!({"reservation_id":review,"packet_review_for":parent,
            "packet_escalated":escalated,"candidate_sha256":sha256(&canonical_json(draft))});
        plan.record_selection(&mut details);
        crate::work::log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "model.call_reserved",
            details,
        )
        .await?;
        tx.commit().await?;
        plan.reservation = review;
        plan.packet_selection = None;
        Ok(())
    }
}

pub(super) async fn enforce_review(
    tx: &mut Tx<'_>,
    lease: &Lease,
    reservation: Uuid,
    decision: &mut Decision,
) -> Result<(), Error> {
    // Only an explicit false clears this restriction. A pre-upgrade in-flight
    // review has no original verdict; keep its work for a human to assess.
    let escalated: bool = sqlx::query_scalar(
        "SELECT (detail->'packet_escalated') IS DISTINCT FROM 'false'::jsonb
        FROM history WHERE task_id=$1 AND event='model.call_reserved'
        AND detail->>'reservation_id'=$2::uuid::text AND detail ? 'packet_review_for'",
    )
    .bind(lease.task_id)
    .bind(reservation)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if escalated {
        *decision = Decision::Escalate;
    }
    Ok(())
}
