//! A read-only assignment stops at a private, cited draft. Only the reviewer
//! can decide what to do with it. No receipt or completion is implied.
use super::*;
use crate::{
    Lease, Planning,
    work::{Context, context, release, set_state},
};
use openemployee_domain::{canonical_json, sha256};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) mod comparisons;
mod derived;
pub use derived::{Derivation, DerivationOperator};
mod gaps;
pub use gaps::ResearchGap;
pub(crate) use gaps::{for_review, governing_changed};
mod packet;
mod purpose;
pub use purpose::{BriefPurpose, BriefReview};
mod quantity;
mod saved;
pub use quantity::{QuantityPermit, QuantityRequest};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    question: String,
    fields: Vec<String>,
    #[serde(default)]
    purpose: BriefPurpose,
    #[serde(default)]
    review_packet: bool,
    #[serde(default)]
    field_specs: BTreeMap<String, FieldSpec>,
    #[serde(default)]
    derived: BTreeMap<String, Derivation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldSpec {
    kind: Kind,
    description: Option<String>,
    support: Option<Requirement>,
    source_label: Option<String>,
    source_unit: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Requirement {
    Verbatim,
    SourceNumber,
    Calculation,
}

fn valid_label(label: &str) -> bool {
    valid(label, 120) && !label.contains([':', '\u{2028}', '\u{2029}'])
}

impl FieldSpec {
    fn matches_verbatim(&self, text: &str, raw: &str) -> bool {
        if let Some(label) = &self.source_label
            && !labeled_line(text, label, raw)
        {
            return false;
        }
        match self.kind {
            Kind::RecordId => contains_record(text, raw),
            Kind::Date => date(raw) && contains_record(text, raw),
            Kind::Time => clock_time(raw) && contains_time(text, raw),
            Kind::Text => verbatim(text, raw),
            _ => false,
        }
    }

    fn allowed(&self, has_calculation: bool) -> bool {
        if let Some(unit) = &self.source_unit
            && (!matches!(self.support, Some(Requirement::SourceNumber))
                || self.source_label.is_none()
                || unit.is_empty()
                || unit.len() > 32
                || !unit.chars().all(char::is_alphabetic))
        {
            return false;
        }
        if let Some(label) = &self.source_label
            && (!matches!(
                self.support,
                Some(Requirement::Verbatim | Requirement::SourceNumber)
            ) || !valid_label(label))
        {
            return false;
        }
        match self.support {
            None => true,
            Some(Requirement::Verbatim) => {
                matches!(
                    self.kind,
                    Kind::Text | Kind::RecordId | Kind::Date | Kind::Time
                )
            }
            Some(Requirement::SourceNumber) => matches!(self.kind, Kind::Integer | Kind::Number),
            Some(Requirement::Calculation) => {
                has_calculation
                    && matches!(
                        self.kind,
                        Kind::Text | Kind::Boolean | Kind::Number | Kind::Integer
                    )
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Text,
    RecordId,
    Date,
    Time,
    Integer,
    Number,
    Boolean,
}

fn date(text: &str) -> bool {
    text.len() == 10
        && chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok_and(|d| d.to_string() == text)
}

fn clock_time(raw: &str) -> bool {
    raw.len() == 5
        && chrono::NaiveTime::parse_from_str(raw, "%H:%M")
            .is_ok_and(|time| time.format("%H:%M").to_string() == raw)
}

fn contains_time(text: &str, raw: &str) -> bool {
    // A timestamp, second-precision value, or signed offset isn't a standalone time.
    text.split(|c: char| !(c.is_alphanumeric() || "-+_:./".contains(c)))
        .any(|part| part.trim_end_matches('.') == raw)
}

fn contains_record(text: &str, id: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || "-_./:#".contains(c)))
        .any(|token| token.trim_end_matches(['.', ':']) == id)
        && record_keys::supported(id, [text])
}

impl Kind {
    fn matches(&self, value: &Value, cited: &[&str]) -> bool {
        match self {
            Self::Text => value
                .as_str()
                .is_some_and(|draft| record_keys::supported(draft, cited.iter().copied())),
            Self::Date => value.as_str().is_some_and(date),
            Self::Time => value.as_str().is_some_and(clock_time),
            Self::Number => value.is_number(),
            Self::Integer => value.is_i64() || value.is_u64(),
            Self::Boolean => value.is_boolean(),
            Self::RecordId => value.as_str().is_some_and(|id| {
                !date(id)
                    && valid(id, 160)
                    && id.chars().any(char::is_alphanumeric)
                    && cited.iter().any(|s| contains_record(s, id))
            }),
        }
    }
}

#[test]
fn clock_time_is_an_exact_minute_not_a_date_or_a_description() {
    let spec: FieldSpec =
        serde_json::from_value(json!({"kind":"time","support":"verbatim"})).unwrap();
    for raw in ["00:00", "08:15", "23:59"] {
        assert!(Kind::Time.matches(&json!(raw), &[]));
        assert!(spec.matches_verbatim(&format!("Gate opens at {raw}."), raw));
    }
    for raw in [
        "9:00",
        "24:00",
        "12:60",
        "00:15:30",
        "08:15Z",
        "Area 4 08:15",
        "08:15 ",
        "2027-02-03",
    ] {
        assert!(!Kind::Time.matches(&json!(raw), &[]));
    }
    for source in [
        "08:15:45",
        "2027-02-03T08:15",
        "08:15+04:00",
        "008:15",
        "08:15Z",
    ] {
        assert!(!spec.matches_verbatim(source, "08:15"));
    }
    let labeled: FieldSpec = serde_json::from_value(
        json!({"kind":"time","support":"verbatim","source_label":"Opening"}),
    )
    .unwrap();
    let log = "Closing: 18:15\nOpening: 08:15";
    assert!(labeled.matches_verbatim(log, "08:15"));
    assert!(!labeled.matches_verbatim(log, "18:15"));
    assert!(!labeled.matches_verbatim("Opening: 08:15\nOpening: 09:15", "08:15"));
}

#[test]
fn typed_results_need_an_exact_identifier_and_a_real_date() {
    let cited = ["Reference TX-145.3, closed 2024-02-29. Receipt R61."];
    for id in ["TX-145.3", "R61"] {
        assert!(Kind::RecordId.matches(&json!(id), &cited));
    }
    for id in ["TX-145", "R6", "145", "R15", "2024-02-29", "2024"] {
        assert!(!Kind::RecordId.matches(&json!(id), &cited));
    }
    let shortened = ["Signed under TX-145\u{2011}B."];
    assert!(!Kind::RecordId.matches(&json!("TX-145"), &shortened));
    assert!(Kind::Date.matches(&json!("2024-02-29"), &cited));
    assert!(!Kind::Date.matches(&json!("2025-02-29"), &cited));
    assert!(!Kind::Integer.matches(&json!(1.5), &cited));
    assert!(!Kind::Number.matches(&json!("1.5"), &cited));
    assert!(!Kind::Boolean.matches(&json!("true"), &cited));
    assert!(
        parse(
            &json!({"research_brief":{"question":"What was received?", "fields":["id"],
        "field_specs":{"unrequested":{"kind":"record_id"}}}})
        )
        .is_err()
    );
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Prepare,
    Escalate,
    Reconciled,
}

/// A fixed reason for rejecting a private draft. It contains no model text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingIssue {
    Lookup,
    Citations,
    Fields,
    Unresolved,
    Value,
    Support,
    Governing,
    Decision,
    Layout,
    Format,
}

impl FindingIssue {
    pub fn code(self) -> &'static str {
        match self {
            Self::Lookup => "brief_lookup",
            Self::Citations => "brief_citations",
            Self::Fields => "brief_fields",
            Self::Unresolved => "brief_unresolved",
            Self::Value => "brief_value",
            Self::Support => "brief_support",
            Self::Governing => "brief_governing",
            Self::Decision => "brief_decision",
            Self::Layout => "brief_layout",
            Self::Format => "brief_format",
        }
    }

    pub(crate) fn from_code(code: &str) -> Option<Self> {
        use FindingIssue::*;
        [
            Lookup, Citations, Fields, Unresolved, Value, Support, Governing, Decision, Layout,
            Format,
        ]
        .into_iter()
        .find(|issue| issue.code() == code)
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Finding {
    pub decision: Decision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<BriefReview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub support_review: Option<SupportReview>,
    pub facts: BTreeMap<String, Value>,
    pub citations: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub support: BTreeMap<String, FieldSupport>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SupportReview {
    pub reservation_id: Uuid,
    pub request_sha256: String,
    pub verdicts: BTreeMap<String, ApplicabilityVerdict>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApplicabilityVerdict {
    Supported,
    Insufficient,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum FieldSupport {
    Verbatim {
        citation: Uuid,
    },
    SourceNumber {
        citation: Uuid,
        raw: String,
        offset: usize,
    },
    Calculation,
    Derived(Derivation),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum LabelIssue {
    Missing,
    Repeated,
    Malformed,
    Blank,
    Different,
}

fn checked_label<'a>(text: &'a str, label: &str) -> Result<(&'a str, usize), LabelIssue> {
    let mut start = 0;
    let mut matched = None;
    for row in text.split_inclusive('\n') {
        let line = row
            .strip_suffix("\r\n")
            .or_else(|| row.strip_suffix('\n'))
            .unwrap_or(row);
        if let Some((name, body)) = line.split_once(':')
            && name.trim_matches([' ', '\t']) == label
        {
            if matched.is_some() {
                return Err(LabelIssue::Repeated);
            }
            if body.contains(['\r', '\u{2028}', '\u{2029}']) {
                return Err(LabelIssue::Malformed);
            }
            let value = body.trim_start_matches([' ', '\t']);
            matched = Some((
                value.trim_end_matches([' ', '\t']),
                start + line.len() - value.len(),
            ));
        }
        start += row.len();
    }
    matched.ok_or(LabelIssue::Missing)
}

fn labeled_value<'a>(text: &'a str, label: &str) -> Option<(&'a str, usize)> {
    checked_label(text, label).ok()
}

fn labeled_line(text: &str, label: &str, value: &str) -> bool {
    labeled_value(text, label).is_some_and(|(body, _)| body == value)
}

fn source_quantity(
    text: &str,
    claim: &serde_json::Number,
    label: Option<&str>,
    unit: Option<&str>,
) -> Option<openemployee_domain::calculation::Number> {
    let token = openemployee_domain::calculation::source_number(text, claim)?;
    // An identical token elsewhere cannot stand in for a skipped occurrence.
    let Some(label) = label else {
        return unit.is_none().then_some(token);
    };
    let (body, offset) = labeled_value(text, label)?;
    if offset != token.offset {
        return None;
    }
    quantity_line(body, &token, unit).then_some(token)
}

fn quantity_line(
    body: &str,
    token: &openemployee_domain::calculation::Number,
    unit: Option<&str>,
) -> bool {
    let Some(rest) = body.strip_prefix(&token.raw) else {
        return false;
    };
    match unit {
        None => rest.is_empty(),
        // A currency sign or a percent already defines the notation. Never
        // silently convert it or combine it with a second printed unit.
        Some(unit) => {
            !token.has_unit_mark()
                && rest.starts_with([' ', '\t'])
                && rest.trim_start_matches([' ', '\t']) == unit
        }
    }
}

fn verbatim(text: &str, value: &str) -> bool {
    if value.is_empty() || value.trim() != value {
        return false;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    // Both ends must be complete words, including in non-ASCII text.
    quotation::intact_occurrence(text, value, |offset| {
        let end = offset + value.len();
        !(value.starts_with(word) && text[..offset].ends_with(word)
            || value.ends_with(word) && text[end..].starts_with(word))
    })
}

impl Finding {
    fn resolve_support(
        &mut self,
        req: &Request,
        shown: &[Value],
        calculation: Option<&calculation::handoff::Reviewed>,
    ) -> bool {
        let mut checks = 0;
        for (field, spec) in &req.field_specs {
            let Some(requirement) = spec.support else {
                continue;
            };
            let Some(value) = self.facts.get(field) else {
                return false;
            };
            if value.is_null() {
                continue;
            }
            checks += 1;
            let Some(proposal) = self.support.get_mut(field) else {
                return false;
            };
            if matches!(requirement, Requirement::Calculation) {
                if !matches!(proposal, FieldSupport::Calculation)
                    || !calculation.is_some_and(|proof| proof.matches_result(value))
                {
                    return false;
                }
                continue;
            }
            if matches!(requirement, Requirement::SourceNumber) {
                if self.support_review.is_none() {
                    return false;
                }
                let FieldSupport::SourceNumber {
                    citation,
                    raw,
                    offset,
                } = proposal
                else {
                    return false;
                };
                if !self.citations.contains(citation) {
                    return false;
                }
                let Some(passage) = shown.iter().find(|p| {
                    p["citation"].as_str().and_then(|s| Uuid::parse_str(s).ok()) == Some(*citation)
                }) else {
                    return false;
                };
                let Some(text) = passage["text"].as_str() else {
                    return false;
                };
                let Some(token) = value.as_number().and_then(|claim| {
                    source_quantity(
                        text,
                        claim,
                        spec.source_label.as_deref(),
                        spec.source_unit.as_deref(),
                    )
                }) else {
                    return false;
                };
                if token.raw != *raw
                    || token.offset != *offset
                    || quantity::wrong_row(&req.question, passage, raw)
                {
                    return false;
                }
                continue;
            }
            // The executor supplies only a citation. Independently derive any
            // numeric span from the filtered bytes of that exact call.
            let FieldSupport::Verbatim { citation } = *proposal else {
                return false;
            };
            if !self.citations.contains(&citation) {
                return false;
            }
            let Some(text) = shown
                .iter()
                .find(|p| {
                    p["citation"].as_str().and_then(|s| Uuid::parse_str(s).ok()) == Some(citation)
                })
                .and_then(|p| p["text"].as_str())
            else {
                return false;
            };
            if !value
                .as_str()
                .is_some_and(|raw| spec.matches_verbatim(text, raw))
            {
                return false;
            }
        }
        // A model cannot add an unchecked evidence badge to another value,
        // or to an unresolved field in an escalation.
        self.support.len() == checks
    }
}

#[test]
fn printed_units_are_part_of_the_same_complete_quantity() {
    let amount = json!(42);
    let check = |text: &str, unit: &str| {
        source_quantity(
            text,
            amount.as_number().unwrap(),
            Some("Weight"),
            Some(unit),
        )
    };
    let text = "Crate: East\r\nWeight:  42.00\tkg\r\n";
    let hit = check(text, "kg").unwrap();
    assert_eq!(hit.offset, text.find("42").unwrap());
    assert_eq!(hit.raw, "42.00");
    assert!(check("Weight: 42 公斤", "公斤").is_some());
    assert_eq!(check("Weight: ٤٢٫٠٠ kg", "kg").unwrap().raw, "٤٢٫٠٠");
    for wrong in [
        "Weight: 42",
        "Weight: 0,042 kg",
        "Weight: 42 KG",
        "Weight: 42kg",
        "Weight: 42 kg estimated",
        "Weight: 42\nkg",
        "Weight: $42 kg",
        "Weight: 4200% kg",
        "Weight: ٤٢٠٠٪ kg",
        "Weight: 42 lb\nProposed: 42 kg",
        "Weight: 42 kg\nOther: 42",
        "Weight: 42 kg\nWeight: 41 kg",
        "Weight: 42 kg/m",
    ] {
        assert!(check(wrong, "kg").is_none(), "{wrong}");
    }
    let req = |unit: &str| {
        json!({"research_brief":{
        "question":"Check the weight", "fields":["weight","count"],
        "field_specs":{"weight":{"kind":"number","support":"source_number",
                "source_label":"Weight","source_unit":unit},
            "count":{"kind":"integer","support":"source_number"}}}})
    };
    for invalid in [
        "",
        " kg",
        "k\ng",
        "kg:",
        "kg.",
        "1",
        "kg extra",
        &"a".repeat(33),
    ] {
        assert!(parse(&req(invalid)).is_err());
    }
    let mut request = req("kg");
    assert!(parse(&request).is_ok());
    request["research_brief"]["derived"] = json!({"bad":{
        "left":"weight","right":"count","operator":"add","places":0}});
    assert!(parse(&request).is_err());
    let mut request = req("kg");
    request["research_brief"]["field_specs"]["weight"]["source_label"] = Value::Null;
    assert!(parse(&request).is_err());
}

#[test]
fn labeled_amount_checks_the_unique_exact_token_and_its_position() {
    let value = json!(0.05);
    let check = |text: &str, label: &str| {
        source_quantity(text, value.as_number().unwrap(), Some(label), None)
    };
    let source = "Proposé: 8%\r\n\tApprouvé :\t5%  \r\n";
    let token = check(source, "Approuvé").unwrap();
    assert_eq!(token.raw, "5%");
    assert_eq!(token.offset, source.find("5%").unwrap());
    for wrong in [
        "Proposed: 5%\nApproved: 8%",
        "Approved: 5%\nApproved: 8%",
        "Approved: 5%\nPrior: 0.05",
        "Approved: 5% (pending)",
        "Approved: 0,005%",
        "Approved: 5%\nApproved:",
        "Unapproved: 5%",
    ] {
        assert!(check(wrong, "Approved").is_none(), "{wrong}");
    }
    // The parser skips a possible time after a digit and a colon. It must
    // not silently switch to the same raw token on a different line.
    assert!(check("Rate 2: 5%\nPrior: 5%", "Rate 2").is_none());
}

#[test]
fn labeled_evidence_rejects_wrong_lines_fragments_and_ambiguous_keys() {
    let text = "Proposed date: 2026-07-09\r\n Approved date: 2026-07-14\r\n";
    assert!(labeled_line(text, "Approved date", "2026-07-14"));
    for wrong in ["2026-07-09", "2026-07", "2026", " 2026-07-14"] {
        assert!(!labeled_line(text, "Approved date", wrong));
    }
    for source in [
        "approved date: 2026-07-14",
        "Note: Approved date: 2026-07-14",
        "Approved date: 2026-07-14 (estimated)",
        "Approved date:\n2026-07-14",
        "Approved date: 2026-07-14\nApproved date: 2026-07-14",
        "Approved date: 2026-07-14\nApproved date:\t",
    ] {
        assert!(!labeled_line(source, "Approved date", "2026-07-14"));
    }
    let request = |label: &str, kind: &str, support: &str| {
        json!({
            "research_brief":{"question":"What was approved?", "fields":["date"],
            "field_specs":{"date":{"kind":kind,"support":support,"source_label":label}}}
        })
    };
    assert!(parse(&request(&"日".repeat(40), "date", "verbatim")).is_ok());
    for label in [
        "",
        " a",
        "a ",
        "a:b",
        "a\nb",
        "a\u{2028}b",
        "a\u{2029}b",
        &"日".repeat(41),
    ] {
        assert!(parse(&request(label, "date", "verbatim")).is_err());
    }
    assert!(parse(&request("Amount", "number", "source_number")).is_ok());
    assert!(parse(&request("Amount", "number", "calculation")).is_err());
    let mut missing = request("Date", "date", "verbatim");
    missing["research_brief"]["field_specs"]["date"]
        .as_object_mut()
        .unwrap()
        .remove("support");
    assert!(parse(&missing).is_err());
}

#[test]
fn an_approved_quantity_still_has_to_belong_to_the_requested_row() {
    let req = parse(&json!({"research_brief":{
        "question":"What is the freight for PO-422 and SH-99?", "fields":["freight"],
        "field_specs":{"freight":{"kind":"number","support":"source_number"}}
    }}))
    .unwrap();
    let id = Uuid::new_v4();
    let register = "PO-410 | SH-87 | $45.25\nPO-422 | SH-99 | $82.75";
    let check = |authority: &str, price: f64, raw: &str| {
        let shown = [json!({"citation":id,"authority":authority,"text":register})];
        let mut draft: Finding = serde_json::from_value(json!({
            "decision":"prepare","facts":{"freight":price},"citations":[id],
            "support":{"freight":{"kind":"source_number","citation":id,
                "raw":raw,"offset":register.find(raw).unwrap()}},
            "support_review":{"reservation_id":Uuid::new_v4(),"request_sha256":"a".repeat(64),
                "verdicts":{"freight":"supported"}}
        }))
        .unwrap();
        draft.resolve_support(&req, &shown, None)
    };
    assert!(!check("record", 45.25, "$45.25"));
    assert!(check("record", 82.75, "$82.75"));
    assert!(check("procedure", 45.25, "$45.25"));
}

#[test]
fn exact_text_requires_one_complete_occurrence_in_the_selected_source() {
    let spec: FieldSpec =
        serde_json::from_value(json!({"kind":"text","support":"verbatim"})).unwrap();
    for (source, clipped, whole) in [
        ("Signed by Jose\u{301}.", "Jose", "Jose\u{301}"),
        ("Signer: O\u{2019}Neill.", "Neill", "O\u{2019}Neill"),
        ("Status: pre-approved.", "approved", "pre-approved"),
        ("Tier: low\u{2011}volume.", "low", "low\u{2011}volume"),
        ("Rate: -12.5%.", "12.5", "-12.5%"),
        ("Plan A: $450.00", "450.00", "$450.00"),
    ] {
        assert!(
            !spec.matches_verbatim(source, clipped),
            "{source} {clipped}"
        );
        assert!(spec.matches_verbatim(source, whole), "{source} {whole}");
    }
    assert!(spec.matches_verbatim("Not pre-approved; approved upon review.", "approved"));
    assert!(spec.matches_verbatim("unrelated Red Red Red signed", "Red Red"));
    assert!(!spec.matches_verbatim("王立研究所", "研究"));
    let long = "x".repeat(1500);
    assert!(spec.matches_verbatim(&long, &long));
}

#[test]
fn supported_fields_use_complete_values_and_never_attach_to_unknowns() {
    let input = json!({"research_brief":{"question":"Who confirmed the appointment?","fields":["owner","date"],
        "field_specs":{"owner":{"kind":"text","support":"verbatim"},
            "date":{"kind":"date","support":"verbatim"}}}});
    let req = parse(&input).unwrap();
    let source = Uuid::new_v4();
    let visible = [json!({"citation":source,"text":"Team: Record Office. Date: 2028-02-29."})];
    let mut draft = Finding {
        decision: Decision::Escalate,
        review: None,
        support_review: None,
        facts: [
            ("owner".into(), json!("Record Office")),
            ("date".into(), Value::Null),
        ]
        .into(),
        support: [("owner".into(), FieldSupport::Verbatim { citation: source })].into(),
        citations: vec![source],
    };
    assert!(draft.resolve_support(&req, &visible, None));
    draft
        .support
        .insert("date".into(), FieldSupport::Verbatim { citation: source });
    assert!(!draft.resolve_support(&req, &visible, None));
    draft.facts.insert("date".into(), json!("2028-02-29"));
    assert!(draft.resolve_support(&req, &visible, None));
    draft.facts.insert("owner".into(), json!("Record Off"));
    assert!(!draft.resolve_support(&req, &visible, None));
    let second = Uuid::new_v4();
    let records = [
        json!({"citation":source,"text":"Office HQ-42-A. Formerly HQ-42. Date: 2028-02-29."}),
        json!({"citation":second,"text":"Office HQ-42."}),
    ];
    draft.citations.push(second);
    draft.facts.insert("owner".into(), json!("Office HQ-42"));
    assert!(!draft.resolve_support(&req, &records, None));
    draft
        .support
        .insert("owner".into(), FieldSupport::Verbatim { citation: second });
    assert!(draft.resolve_support(&req, &records, None));
    for (kind, rule) in [
        ("integer", "verbatim"),
        ("date", "source_number"),
        ("boolean", "source_number"),
        ("number", "calculation"),
        ("date", "calculation"),
        ("text", "calculation"),
    ] {
        let mut invalid = input.clone();
        invalid["research_brief"]["field_specs"]["owner"] = json!({"kind":kind,"support":rule});
        assert!(parse(&invalid).is_err());
    }
}

fn parse(input: &Value) -> Result<Request, Error> {
    let req: Request =
        serde_json::from_value(input.get("research_brief").ok_or(Error::Denied)?.clone())
            .map_err(|_| Error::Invalid("research brief"))?;
    if (req.review_packet
        && (input.get("knowledge_citations").is_some()
            || input.get("reviewed_calculation").is_some()))
        || !valid(&req.question, 4096)
        || req.fields.is_empty()
        || req.fields.len() + req.derived.len() > 24
        || !req.valid_purpose()
        || !req.valid_derivations()
        || req.fields.iter().any(|f| !openemployee_domain::valid_id(f))
        || req.fields.iter().collect::<BTreeSet<_>>().len() != req.fields.len()
        || req.field_specs.iter().any(|(field, spec)| {
            !req.fields.contains(field)
                || !spec.allowed(input.get("reviewed_calculation").is_some())
                || spec.description.as_ref().is_some_and(|s| !valid(s, 512))
        })
        || input.as_object().is_none_or(|obj| {
            obj.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "research_brief" | "knowledge_citations" | "reviewed_calculation"
                )
            })
        })
    {
        return Err(Error::Invalid("research brief"));
    }
    Ok(req)
}

pub(crate) fn check_percentage_fields(input: &Value) -> Result<(), Error> {
    if parse(input)?.field_specs.values().any(|spec| {
        matches!(spec.support, Some(Requirement::Calculation)) && !matches!(spec.kind, Kind::Text)
    }) {
        return Err(Error::Conflict(
            "Choose Text so the reviewed percent or percentage-point unit stays with the value.",
        ));
    }
    Ok(())
}

pub(crate) fn validate(input: &Value) -> Result<(), Error> {
    if input.get("reviewed_calculation").is_some()
        && (input.get("research_brief").is_none() || input.get("knowledge_citations").is_some())
    {
        return Err(Error::Invalid(
            "a reviewed calculation requires a dedicated research brief",
        ));
    }
    if input.get("research_brief").is_some() {
        parse(input)?;
    }
    Ok(())
}

impl Lease {
    pub fn research_only(&self) -> bool {
        self.input.get("research_brief").is_some()
    }
}

// Only this projection assigns call-local labels. The executor and the
// manifest use the same order, after filtering, selection and precedence.
fn project(knowledge: &Value) -> Result<(Value, BTreeMap<String, Uuid>), Error> {
    let mut projected = knowledge.clone();
    let passages = projected["passages"].as_array_mut().ok_or(Error::Denied)?;
    let mut labels = BTreeMap::new();
    for (index, passage) in passages.iter_mut().enumerate() {
        let label = format!("P{}", index + 1);
        let id = serde_json::from_value(passage["citation"].take()).map_err(|_| Error::Denied)?;
        labels.insert(label.clone(), id);
        passage["citation"] = json!(label);
    }
    Ok((projected, labels))
}

impl Planning {
    pub fn brief_context(&self) -> Result<(Value, BTreeMap<String, Uuid>), Error> {
        project(self.knowledge.as_ref().ok_or(Error::Denied)?)
    }
}

// A window edge is not a field boundary. Require a unique passage at
// the original location both before asking for review and at submission.
async fn whole_records(tx: &mut Tx<'_>, citations: &[Uuid]) -> Result<BTreeSet<Uuid>, Error> {
    if citations.is_empty() {
        return Ok(BTreeSet::new());
    }
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT p.id FROM knowledge_passages p WHERE p.id=ANY($1)
           AND NOT EXISTS(SELECT FROM knowledge_passages other WHERE other.object_id=p.object_id
               AND other.revision=p.revision AND other.locator=p.locator AND other.id<>p.id)",
    )
    .bind(citations)
    .fetch_all(&mut **tx)
    .await?;
    Ok(ids.into_iter().collect())
}

pub(crate) struct Prepared {
    knowledge: Value,
    manifest: Option<Vec<Value>>,
    pub(crate) brief_reply_limit: Option<u32>,
    pub(crate) direct_brief_replies: bool,
    pub(crate) guided_brief_replies: bool,
    pub(crate) review_packet_findings: bool,
}

impl Prepared {
    pub(super) fn new(
        lease: &Lease,
        knowledge: Value,
        hits: &[KnowledgeHit],
        procedure_policy: Option<i64>,
        policy: &ResearchPolicy,
    ) -> Result<Self, Error> {
        let brief_reply_limit = policy.reply_limit()?;
        let manifest = if lease.research_only() {
            let (projected, labels) = project(&knowledge)?;
            let shown = projected["passages"].as_array().ok_or(Error::Denied)?;
            if shown.len() != hits.len() {
                return Err(Error::Denied);
            }
            let mut entries = Vec::with_capacity(shown.len());
            for (passage, hit) in shown.iter().zip(hits) {
                let label = passage["citation"].as_str().ok_or(Error::Denied)?;
                if labels.get(label) != Some(&hit.citation_id) {
                    return Err(Error::Denied);
                }
                let text = passage["text"].as_str().ok_or(Error::Denied)?;
                // Offsets refer to the visible UTF-8 projection, never to the
                // original or the position/size of a redacted fragment.
                let mut entry = json!({
                    "label":label, "citation_id":hit.citation_id,
                    "collection_id":hit.collection_id, "object_id":hit.object_id,
                    "revision":hit.revision, "handbook":passage.get("handbook_topics").is_some(),
                    "text_filtered":text != hit.excerpt, "text_bytes":text.len(),
                    "text_sha256":sha256(text.as_bytes()),
                    "projection_sha256":sha256(&canonical_json(passage)),
                });
                if let Some(revision) = procedure_policy {
                    entry["procedure_policy_revision"] = json!(revision);
                }
                entries.push(entry);
            }
            Some(entries)
        } else {
            None
        };
        Ok(Self {
            knowledge,
            manifest,
            direct_brief_replies: lease.research_only() && policy.direct_brief_replies,
            guided_brief_replies: lease.research_only() && policy.guided_brief_replies,
            review_packet_findings: lease.research_only() && policy.review_packet_findings,
            brief_reply_limit: if lease.research_only() {
                brief_reply_limit
            } else {
                None
            },
        })
    }

    pub(crate) async fn reserve(
        self,
        tx: &mut Tx<'_>,
        lease: &Lease,
        ctx: &Context,
        reservation: Uuid,
        feedback: &[crate::Feedback],
        input: &Value,
    ) -> Result<Value, Error> {
        if let Some(entries) = &self.manifest {
            sqlx::query(
                "INSERT INTO research_call_evidence
                (reservation_id,task_id,revision,generation,principal_id,context_sha256,passages,feedback_sha256,brief_sha256,policy_revision)
                VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(reservation)
            .bind(lease.task_id)
            .bind(ctx.revision)
            .bind(lease.generation)
            .bind(ctx.agent)
            .bind(sha256(&canonical_json(&self.knowledge)))
            .bind(sqlx::types::Json(entries))
            .bind(guidance_digest(feedback)?)
            .bind(sha256(&canonical_json(&input["research_brief"])))
            .bind(ctx.policy_revision)
            .execute(&mut **tx)
            .await?;
        }
        Ok(self.knowledge)
    }
}

fn guidance_digest(feedback: &[crate::Feedback]) -> Result<Option<String>, Error> {
    if feedback.is_empty() {
        return Ok(None);
    }
    Ok(Some(sha256(&canonical_json(&serde_json::to_value(
        feedback,
    )?))))
}

// Bind the second-pass verdict to its exact question, candidate fields and values.
pub(crate) fn support_review_context_sha256(context_sha256: &str, request_sha256: &str) -> String {
    sha256(&canonical_json(&json!([
        "openemployee.support-review.v1",
        context_sha256,
        request_sha256
    ])))
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

// Fence the entire research call even without a correction. A model
// reservation can outlive the lease that prepared its private context.
pub(crate) async fn check_guidance(
    tx: &mut Tx<'_>,
    reservation: Uuid,
    profile: Uuid,
) -> Result<(), Error> {
    let pinned: Option<(Uuid,Uuid,Uuid,Option<String>,bool)> = sqlx::query_as(
        "SELECT e.task_id,r.seat_id,s.team_id,e.feedback_sha256,
            (t.revision=e.revision AND t.state='running' AND t.seat_id=r.seat_id
             AND t.pinned_model IS NOT DISTINCT FROM $2 AND r.profile_id=$2 AND s.generation=e.generation
             AND (e.policy_revision IS NULL OR s.policy_revision=e.policy_revision)
             AND s.principal_id=e.principal_id AND a.enabled AND NOT s.paused AND EXISTS (
                 SELECT 1 FROM leases l WHERE l.task_id=t.id AND l.seat_id=s.id
                 AND l.generation=e.generation AND l.expires_at>clock_timestamp()))
         FROM research_call_evidence e JOIN model_reservations r ON r.id=e.reservation_id
         JOIN tasks t ON t.id=e.task_id JOIN seats s ON s.id=r.seat_id
         JOIN principals a ON a.id=s.principal_id
         WHERE e.reservation_id=$1 FOR SHARE OF s,t,a"
    ).bind(reservation).bind(profile).fetch_optional(&mut **tx).await?;
    let Some((task, seat, team, expected, eligible)) = pinned else {
        return Ok(());
    };
    let model = crate::live::profile(tx, profile)
        .await?
        .ok_or(Error::Denied)?;
    if !eligible || !model.profile.available_to(team, seat) {
        return Err(Error::Denied);
    }
    let controls = crate::live::controls(tx).await?;
    if !controls.allows_source("human.request") || !model.profile.data.permits("human.request") {
        return Err(Error::Denied);
    }
    if crate::discovery::procedures::review(tx, task)
        .await?
        .is_some()
    {
        // The seat policy revision advances on source-rule changes. Reject
        // a prepared quote if the policy changed before dispatch or review.
        sqlx::query("SELECT 1 FROM research_call_evidence e JOIN seats s ON s.id=$2
            WHERE e.reservation_id=$1 AND e.passages->0->'procedure_policy_revision'=to_jsonb(s.policy_revision)")
            .bind(reservation).bind(seat).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    }
    let rules = crate::content::current(tx, seat).await?;
    let notes =
        crate::live::visible_feedback(tx, task, &model, &controls, &rules, &mut Vec::new()).await?;
    if guidance_digest(&notes)? != expected {
        return Err(Error::Denied);
    }
    Ok(())
}

// A follow-up query can contain information from a review note even when it
// doesn't quote the note. Check the original call again at each use.
pub(super) async fn followup_guidance(
    tx: &mut Tx<'_>,
    task: Uuid,
    generation: i64,
) -> Result<(), Error> {
    let calls: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT e.reservation_id,r.profile_id FROM research_call_evidence e
         JOIN tasks t ON t.id=e.task_id AND t.revision=e.revision
         JOIN model_reservations r ON r.id=e.reservation_id AND r.seat_id=t.seat_id
         WHERE e.task_id=$1 AND e.generation=$2 AND e.feedback_sha256 IS NOT NULL",
    )
    .bind(task)
    .bind(generation)
    .fetch_all(&mut **tx)
    .await?;
    for (reservation, profile) in calls {
        check_guidance(tx, reservation, profile).await?;
    }
    Ok(())
}

impl Store {
    pub async fn submit_finding(
        &self,
        lease: &Lease,
        mut finding: Finding,
        plan: &crate::Planning,
    ) -> Result<(), Error> {
        let req = parse(&lease.input)?;
        // Match identifiers only against the post-filter passages actually
        // shown in this call. Never probe hidden source text for a model guess.
        let knowledge = plan.knowledge.as_ref().ok_or(Error::Denied)?;
        let shown = knowledge["passages"].as_array().ok_or(Error::Denied)?;
        let cited: Vec<_> = shown
            .iter()
            .filter_map(|p| {
                let id = Uuid::parse_str(p["citation"].as_str()?).ok()?;
                if finding.citations.contains(&id) {
                    p["text"].as_str()
                } else {
                    None
                }
            })
            .collect();
        if finding.citations.is_empty()
            || finding.citations.len() > 16
            || cited.len() != finding.citations.len()
        {
            return Err(Error::Finding(FindingIssue::Citations));
        }
        if finding.facts.len() != req.fields.len()
            || !req.fields.iter().all(|k| finding.facts.contains_key(k))
        {
            return Err(Error::Finding(FindingIssue::Fields));
        }
        let proposed = finding.decision;
        if proposed != Decision::Escalate && finding.facts.values().any(Value::is_null) {
            // Preserve independently checkable facts for review. A partial
            // answer can only move toward escalation, never completion.
            if finding.facts.values().all(Value::is_null) {
                return Err(Error::Finding(FindingIssue::Unresolved));
            }
            finding.decision = Decision::Escalate;
        }
        if req.field_specs.iter().any(|(k, spec)| {
            let value = &finding.facts[k];
            !value.is_null() && !spec.kind.matches(value, &cited)
        }) {
            return Err(Error::Finding(FindingIssue::Value));
        }
        if let Some(review) = &finding.support_review {
            if review.verdicts.is_empty() || !valid_sha256(&review.request_sha256) {
                return Err(Error::Finding(FindingIssue::Support));
            }
            for (field, verdict) in &review.verdicts {
                let Some(spec) = req.field_specs.get(field) else {
                    return Err(Error::Finding(FindingIssue::Support));
                };
                if !matches!(spec.support, Some(Requirement::SourceNumber)) {
                    return Err(Error::Finding(FindingIssue::Support));
                }
                match verdict {
                    ApplicabilityVerdict::Supported
                        if finding
                            .facts
                            .get(field)
                            .is_some_and(|value| !value.is_null())
                            && matches!(
                                finding.support.get(field),
                                Some(FieldSupport::SourceNumber { .. })
                            ) => {}
                    ApplicabilityVerdict::Insufficient
                        if finding.facts.get(field).is_some_and(Value::is_null)
                            && !finding.support.contains_key(field)
                            && finding.decision == Decision::Escalate => {}
                    _ => return Err(Error::Finding(FindingIssue::Support)),
                }
            }
        }
        if req.field_specs.iter().any(|(field, spec)| {
            matches!(spec.support, Some(Requirement::SourceNumber))
                && !finding.facts[field].is_null()
                && !finding.support_review.as_ref().is_some_and(|review| {
                    review.verdicts.get(field) == Some(&ApplicabilityVerdict::Supported)
                })
        }) {
            return Err(Error::Finding(FindingIssue::Support));
        }
        if finding.review.is_some()
            || finding.facts.values().any(|v| match v {
                Value::String(s) => s.trim().is_empty() || s.len() > 2048 || s.contains('\0'),
                Value::Number(_) | Value::Bool(_) | Value::Null => false,
                _ => true,
            })
            || serde_json::to_vec(&finding)?.len() > 16384
        {
            return Err(Error::Finding(FindingIssue::Format));
        }
        // Untyped fields may contain identifiers too. A stale plan can also
        // have different text: authenticate the call before reporting a gap.
        let references_match = finding.facts.iter().all(|(name, value)| {
            req.field_specs.contains_key(name)
                || !value.is_string()
                || Kind::Text.matches(value, &cited)
        });
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        check_guidance(&mut tx, plan.reservation, plan.model.id).await?;
        let policy = research::policy(&mut tx, lease.seat_id)
            .await?
            .ok_or(Error::Denied)?;
        if ctx.mode == "replay" {
            return Err(Error::Denied);
        }
        if policy.review_packet_findings && plan.is_reviewable_packet() {
            packet::enforce_review(&mut tx, lease, plan.reservation, &mut finding.decision).await?;
        }
        let calculation = calculation::handoff::for_lease(&mut tx, lease).await?;
        if let Some(proof) = &calculation
            && !proof
                .citations
                .iter()
                .all(|id| finding.citations.contains(id))
        {
            return Err(Error::Denied);
        }
        if !finding.resolve_support(&req, shown, calculation.as_ref()) {
            return Err(Error::Finding(FindingIssue::Support));
        }
        let needs_support_review = req.field_specs.iter().any(|(field, spec)| {
            matches!(spec.support, Some(Requirement::SourceNumber))
                && !finding.facts[field].is_null()
        });
        let support_review = finding.support_review.as_ref();
        if needs_support_review && support_review.is_none() {
            return Err(Error::Finding(FindingIssue::Support));
        }
        if let Some(review) = support_review {
            let context_sha256 = sha256(&canonical_json(knowledge));
            let review_context_sha256 =
                support_review_context_sha256(&context_sha256, &review.request_sha256);
            let valid: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                    SELECT 1 FROM model_reservations checked
                    JOIN research_quantity_reviews q ON q.reservation_id=checked.id
                    JOIN research_call_evidence checked_e ON checked_e.reservation_id=checked.id
                    JOIN model_calls checked_call ON checked_call.reservation_id=checked.id
                        AND checked_call.profile_id=checked.profile_id AND checked_call.purpose='task'
                        AND checked_call.status='success'
                    JOIN model_reservations original ON original.id=$2
                    JOIN research_call_evidence original_e ON original_e.reservation_id=original.id
                    JOIN tasks t ON t.id=checked.task_id
                    WHERE checked.id=$1 AND checked.id<>original.id
                        AND checked.task_id=$3 AND checked.seat_id=$4
                        AND checked.profile_id=original.profile_id
                        AND original.task_id=checked.task_id AND original.seat_id=checked.seat_id
                        AND t.pinned_model=checked.profile_id AND t.revision=$5 AND t.state='running'
                        AND checked_e.task_id=checked.task_id AND checked_e.revision=t.revision
                        AND checked_e.generation=$6 AND checked_e.principal_id=$7
                        AND checked_e.context_sha256=$8
                        AND original_e.context_sha256=$9
                        AND checked_e.passages=original_e.passages
                        AND checked_e.feedback_sha256 IS NOT DISTINCT FROM $10
                        AND checked_e.feedback_sha256 IS NOT DISTINCT FROM original_e.feedback_sha256
                        AND q.original_id=original.id AND q.request_sha256=$11 AND q.result_sha256=$12
                        AND original_e.brief_sha256=$13 AND checked_e.brief_sha256=original_e.brief_sha256
                        AND original_e.policy_revision=$14 AND checked_e.policy_revision=original_e.policy_revision
                )",
            )
            .bind(review.reservation_id)
            .bind(plan.reservation)
            .bind(lease.task_id)
            .bind(lease.seat_id)
            .bind(ctx.revision)
            .bind(lease.generation)
            .bind(ctx.agent)
            .bind(review_context_sha256)
            .bind(context_sha256)
            .bind(guidance_digest(&plan.feedback)?)
            .bind(&review.request_sha256)
            .bind(quantity::result_digest(&finding,review)?)
            .bind(sha256(&canonical_json(&plan.input["research_brief"])))
            .bind(ctx.policy_revision)
            .fetch_one(&mut *tx)
            .await?;
            if !valid {
                return Err(Error::Finding(FindingIssue::Support));
            }
        }
        let sources: Vec<KnowledgeHit> = sqlx::query_as(
            "SELECT p.*, p.content AS excerpt FROM task_knowledge_dependencies d
            JOIN readable_passages p USING(principal_id,citation_id)
            WHERE d.task_id=$1 AND d.principal_id=$2 AND d.citation_id=ANY($3)",
        )
        .bind(lease.task_id)
        .bind(ctx.agent)
        .bind(&finding.citations)
        .fetch_all(&mut *tx)
        .await?;
        if sources.len() != finding.citations.len() {
            return Err(Error::Denied);
        }
        let mut labeled = BTreeSet::new();
        for (name, spec) in &req.field_specs {
            if spec.source_label.is_none() || finding.facts[name].is_null() {
                continue;
            }
            let Some(
                FieldSupport::Verbatim { citation } | FieldSupport::SourceNumber { citation, .. },
            ) = finding.support.get(name)
            else {
                return Err(Error::Finding(FindingIssue::Support));
            };
            // A shortened or redacted passage cannot prove a whole line.
            // Compare for equality only; never fill a value from unshown text.
            let complete = sources.iter().any(|source| {
                source.citation_id == *citation
                    && shown.iter().any(|row| {
                        row["citation"] == citation.to_string()
                            && row["text"].as_str() == Some(source.excerpt.as_str())
                    })
            });
            if !complete
                || plan.input["research_brief"]["field_specs"][name]["source_label"]
                    != lease.input["research_brief"]["field_specs"][name]["source_label"]
                || plan.input["research_brief"]["field_specs"][name]["source_unit"]
                    != lease.input["research_brief"]["field_specs"][name]["source_unit"]
            {
                return Err(Error::Finding(FindingIssue::Support));
            }
            labeled.insert(*citation);
        }
        if whole_records(&mut tx, &labeled.iter().copied().collect::<Vec<_>>()).await? != labeled {
            return Err(Error::Finding(FindingIssue::Support));
        }
        if precedence::missing_governing(&sources, finding.citations.iter().copied()).is_some() {
            return Err(Error::Finding(FindingIssue::Governing));
        }
        gaps::check_evidence(&mut tx, ctx.agent, plan, &req, &mut finding, &lease.input).await?;
        finding.derive_outputs(&req)?;
        finding.apply_purpose(req, proposed, shown);
        if serde_json::to_vec(&finding)?.len() > 16384 {
            return Err(Error::Finding(FindingIssue::Format));
        }
        let saved: bool = sqlx::query_scalar("WITH current_call AS (
            SELECT t.id,t.revision,t.pinned_model,r.id AS reservation FROM tasks t
            JOIN model_reservations r ON r.task_id=t.id AND r.seat_id=t.seat_id AND r.profile_id=t.pinned_model
            JOIN model_calls c ON c.reservation_id=r.id AND c.profile_id=r.profile_id AND c.purpose='task' AND c.status='success'
            JOIN research_call_evidence e ON e.reservation_id=r.id AND e.task_id=t.id
                AND e.revision=t.revision AND e.generation=$2 AND e.principal_id=$3
            WHERE t.id=$1 AND t.input ? 'research_brief' AND t.pinned_model IS NOT NULL
              AND r.id=$5 AND e.context_sha256=$6
              AND e.feedback_sha256 IS NOT DISTINCT FROM $7
              AND t.input->'research_brief'=$8 AND e.brief_sha256=$9
              AND NOT EXISTS(SELECT 1 FROM proposals p WHERE p.task_id=t.id AND p.state IN ('proposed','dispatching','uncertain'))
        ), accepted AS (
            INSERT INTO research_briefs(task_id,revision,generation,principal_id,profile_id,finding,reservation_id)
            SELECT id,revision,$2,$3,pinned_model,$4,reservation FROM current_call WHERE $10
            RETURNING task_id
        ) SELECT EXISTS(SELECT FROM accepted) FROM current_call")
            .bind(lease.task_id).bind(lease.generation).bind(ctx.agent).bind(sqlx::types::Json(&finding))
            .bind(plan.reservation).bind(sha256(&canonical_json(knowledge)))
            .bind(guidance_digest(&plan.feedback)?)
            .bind(&lease.input["research_brief"])
            .bind(sha256(&canonical_json(&plan.input["research_brief"])))
            .bind(references_match)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        if !saved {
            return Err(Error::Finding(FindingIssue::Value));
        }
        set_state(&mut tx, lease.task_id, "waiting").await?;
        release(&mut tx, lease).await?;
        let mut details = json!({"citations":finding.citations.len(),"revision":ctx.revision});
        plan.record_selection(&mut details);
        if details.get("packet_selection").is_some() {
            details["reservation_id"] = json!(plan.reservation);
        }
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "knowledge.finding_submitted",
            details,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
