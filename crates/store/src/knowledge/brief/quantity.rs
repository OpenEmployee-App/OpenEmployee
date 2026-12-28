//! Bind a verdict to the exact filtered request and source coordinates.
//! The review journal stores no copy of the field or passage text.
use super::*;

// A semantic verdict cannot move a printed amount between distinct rows.
// A procedure, handbook or ambiguous projection is not a case register.
pub(super) fn wrong_row(question: &str, passage: &Value, raw: &str) -> bool {
    passage["authority"] == "record"
        && passage.get("handbook_topics").is_none()
        && record_keys::other_visible_row(
            question,
            passage["title"].as_str().unwrap_or_default(),
            passage["location"].as_str().unwrap_or_default(),
            passage["text"].as_str().unwrap_or_default(),
            raw,
        )
}

pub struct QuantityRequest {
    pub(crate) original: Uuid,
    pub(crate) profile: Uuid,
    pub(crate) context_sha256: String,
    pub(crate) brief_sha256: String,
    pub(crate) feedback_sha256: Option<String>,
    pub(crate) request_sha256: String,
    body: Value,
    candidates: BTreeMap<String, (Value, FieldSupport)>,
}

pub struct QuantityPermit {
    pub reservation_id: Uuid,
    pub completed: Option<SupportReview>,
}

impl Prepared {
    pub(crate) async fn whole_quantity_records(
        &self,
        tx: &mut Tx<'_>,
        input: &Value,
    ) -> Result<BTreeSet<Uuid>, Error> {
        let Some(entries) = &self.manifest else {
            return Ok(BTreeSet::new());
        };
        if !input["research_brief"]["field_specs"]
            .as_object()
            .is_some_and(|specs| {
                specs
                    .values()
                    .any(|s| s["support"] == "source_number" && s["source_label"].is_string())
            })
        {
            return Ok(BTreeSet::new());
        }
        // Use only the authorized projection. Never fill a truncated or
        // masked line by fetching additional source text.
        let ids = entries
            .iter()
            .filter(|e| e["text_filtered"] == false)
            .map(|e| serde_json::from_value(e["citation_id"].clone()).map_err(|_| Error::Denied))
            .collect::<Result<Vec<Uuid>, _>>()?;
        whole_records(tx, &ids).await
    }
}

impl Planning {
    pub fn quantity_request(
        &self,
        facts: &BTreeMap<String, Value>,
        citations: &[String],
        support: &BTreeMap<String, Option<String>>,
    ) -> Result<(Option<QuantityRequest>, Vec<String>), Error> {
        let brief = &self.input["research_brief"];
        let Some(specs) = brief["field_specs"].as_object() else {
            return Ok((None, vec![]));
        };
        let (knowledge, labels) = self.brief_context()?;
        let passages = knowledge["passages"].as_array().ok_or(Error::Denied)?;
        let mut sources = BTreeMap::new();
        let mut checks = Vec::new();
        let mut candidates = BTreeMap::new();
        let mut unresolved = Vec::new();
        // Field names have one deterministic order for the request and the
        // saved bit mask. The worker cannot supply source text or coordinates.
        for (field, value) in facts {
            let Some(spec) = specs.get(field).filter(|s| s["support"] == "source_number") else {
                continue;
            };
            if value.is_null() {
                continue;
            }
            let (Some(number), Some(label)) = (
                value
                    .as_number()
                    .filter(|n| spec["kind"] != "integer" || n.is_i64() || n.is_u64()),
                support.get(field).and_then(Option::as_ref),
            ) else {
                unresolved.push(field.clone());
                continue;
            };
            let Some(&citation) = labels.get(label).filter(|_| citations.contains(label)) else {
                unresolved.push(field.clone());
                continue;
            };
            let source_label = spec["source_label"].as_str();
            if source_label.is_some() && !self.whole_quantity_records.contains(&citation) {
                unresolved.push(field.clone());
                continue;
            }
            let row = passages
                .iter()
                .find(|p| p["citation"] == *label)
                .ok_or(Error::Denied)?;
            let text = row["text"].as_str().ok_or(Error::Denied)?;
            let source_unit = spec["source_unit"].as_str();
            let Some(token) = source_quantity(text, number, source_label, source_unit) else {
                unresolved.push(field.clone());
                continue;
            };
            if wrong_row(
                brief["question"].as_str().unwrap_or_default(),
                row,
                &token.raw,
            ) {
                unresolved.push(field.clone());
                continue;
            }
            sources.insert(label,json!({"citation":label,"title":row["title"],"authority":row["authority"],
                "locator":row["location"],"version":row["version"],"effective_from":row["effective_from"],
                "effective_until":row["effective_until"],"text":text}));
            let mut check = json!({"number":checks.len()+1,"field":field,"description":spec["description"],"kind":spec["kind"],
                "value":value,"quantity":token.raw,"offset":token.offset,"citation":label});
            if let Some(name) = source_label {
                check["source_label"] = json!(name);
            }
            if let Some(unit) = source_unit {
                check["source_unit"] = json!(unit);
            }
            checks.push(check);
            candidates.insert(
                field.clone(),
                (
                    value.clone(),
                    FieldSupport::SourceNumber {
                        citation,
                        raw: token.raw,
                        offset: token.offset,
                    },
                ),
            );
        }
        if candidates.is_empty() {
            return Ok((None, unresolved));
        }
        if candidates.len() > 24 {
            return Err(Error::Finding(FindingIssue::Fields));
        }
        let mut body = json!({"question":brief["question"],"sources":sources.into_values().collect::<Vec<_>>(),"checks":checks});
        if !self.feedback.is_empty() {
            body["review_notes"] = self.review_notes();
        }
        let request = QuantityRequest {
            original: self.reservation,
            profile: self.model.id,
            context_sha256: sha256(&canonical_json(
                self.knowledge.as_ref().ok_or(Error::Denied)?,
            )),
            brief_sha256: sha256(&canonical_json(brief)),
            feedback_sha256: guidance_digest(&self.feedback)?,
            request_sha256: sha256(&canonical_json(&body)),
            body,
            candidates,
        };
        Ok((Some(request), unresolved))
    }

    pub fn review_notes(&self) -> Value {
        Value::Array(
            self.feedback
                .iter()
                .map(|item| json!({"scope":item.scope,"note":item.note}))
                .collect(),
        )
    }
}

impl QuantityRequest {
    pub fn body(&self) -> &Value {
        &self.body
    }
    pub fn len(&self) -> usize {
        self.candidates.len()
    }
    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty()
    }
    pub fn fields(&self) -> impl Iterator<Item = &String> {
        self.candidates.keys()
    }
    pub fn proof(&self, field: &str) -> Option<&FieldSupport> {
        self.candidates.get(field).map(|(_, p)| p)
    }

    pub(crate) fn result(&self, id: Uuid, mask: i32) -> Result<(SupportReview, String), Error> {
        if mask < 0 || mask >= (1 << self.len()) {
            return Err(Error::Denied);
        }
        let mut verdicts = BTreeMap::new();
        let mut approved = BTreeMap::new();
        for (index, (name, claim)) in self.candidates.iter().enumerate() {
            let verdict = if mask & (1 << index) != 0 {
                approved.insert(name, claim);
                ApplicabilityVerdict::Supported
            } else {
                ApplicabilityVerdict::Insufficient
            };
            verdicts.insert(name.clone(), verdict);
        }
        let review = SupportReview {
            reservation_id: id,
            request_sha256: self.request_sha256.clone(),
            verdicts,
        };
        let digest = sha256(&canonical_json(&json!([review, approved])));
        Ok((review, digest))
    }
}

pub(super) fn result_digest(finding: &Finding, review: &SupportReview) -> Result<String, Error> {
    let mut approved = BTreeMap::new();
    for (field, verdict) in &review.verdicts {
        if *verdict == ApplicabilityVerdict::Supported {
            let value = finding
                .facts
                .get(field)
                .ok_or(Error::Finding(FindingIssue::Support))?;
            let proof = finding
                .support
                .get(field)
                .ok_or(Error::Finding(FindingIssue::Support))?;
            approved.insert(field, (value, proof));
        }
    }
    Ok(sha256(&canonical_json(&json!([review, approved]))))
}

impl Store {
    /// Record a complete numbered response exactly once, after the model
    /// meter is closed. A retry may recover the same verdict, never edit it.
    pub async fn finish_support_review_call(
        &self,
        lease: &Lease,
        request: &QuantityRequest,
        reservation: Uuid,
        verdicts: &[ApplicabilityVerdict],
    ) -> Result<SupportReview, Error> {
        if verdicts.len() != request.len() {
            return Err(Error::Finding(FindingIssue::Support));
        }
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        check_guidance(&mut tx, reservation, request.profile).await?;
        let mask = verdicts.iter().enumerate().fold(0, |bits, (i, v)| {
            bits | (i32::from(*v == ApplicabilityVerdict::Supported) << i)
        });
        let (review, result_sha256) = request.result(reservation, mask)?;
        sqlx::query("UPDATE research_quantity_reviews q SET supported_mask=$1,result_sha256=$2
            FROM research_call_evidence e JOIN model_calls c ON c.reservation_id=e.reservation_id
            WHERE q.original_id=$3 AND q.reservation_id=$4 AND q.request_sha256=$5
              AND e.reservation_id=q.reservation_id AND e.task_id=$6 AND e.revision=$7
              AND e.generation=$8 AND e.principal_id=$9 AND e.policy_revision=$10
              AND e.brief_sha256=$11 AND e.feedback_sha256 IS NOT DISTINCT FROM $12
              AND e.context_sha256=$13 AND c.profile_id=$14 AND c.purpose='task' AND c.status='success'
              AND (q.result_sha256 IS NULL OR (q.result_sha256=$2 AND q.supported_mask=$1))
            RETURNING q.reservation_id")
            .bind(mask).bind(result_sha256).bind(request.original).bind(reservation).bind(&request.request_sha256)
            .bind(lease.task_id).bind(ctx.revision).bind(lease.generation).bind(ctx.agent).bind(ctx.policy_revision)
            .bind(&request.brief_sha256).bind(&request.feedback_sha256)
            .bind(support_review_context_sha256(&request.context_sha256,&request.request_sha256))
            .bind(request.profile).fetch_optional(&mut *tx).await?.ok_or(Error::Finding(FindingIssue::Support))?;
        tx.commit().await?;
        Ok(review)
    }
}
