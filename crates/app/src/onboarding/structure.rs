//! Strictly decode the model's draft before normalizing the two supported
//! case layouts. Discard the parser's own errors, which can contain private text.
use super::ApiError;
use crate::unique_json::Unique;
use serde_json::{Map, Value};

/// A format hint for compatible endpoints. Keep private evidence and answers
/// out of the schema: providers can cache it separately from the request.
pub(super) fn question_format(topics: &[super::Topic]) -> Value {
    serde_json::json!({
        "type": "json_schema",
        "json_schema": {
            "name": "interview_questions",
            "strict": true,
            "schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["kind", "value"],
                "properties": {
                    "kind": {"type":"string", "enum":["recommendations"]},
                    "value": {
                        "type":"array", "minItems":topics.len(), "maxItems":topics.len(),
                        "items": {
                            "type":"object",
                            "additionalProperties":false,
                            "required":["topic","recommendation","evidence","question"],
                            "properties":{
                                "topic":{"type":"string","enum":topics},
                                "recommendation":{"type":"string","minLength":1,"maxLength":320},
                                "evidence":{"type":"array","maxItems":6,
                                    "items":{"type":"string","pattern":"^E[1-9][0-9]{0,2}$"}},
                                "question":{"type":["string","null"],"minLength":1,"maxLength":160}
                            }
                        }
                    }
                }
            }
        }
    })
}

/// A portable draft has no company-specific schema. Only the server attaches
/// the saved answers, citations and previously unresolved questions.
pub(super) fn short_draft_format() -> Value {
    use serde_json::json;
    let text = |max| json!({"type":"string","minLength":1,"maxLength":max});
    let identifier = json!({"type":"string","pattern":"^[a-z][a-z0-9-]{0,63}$"});
    let case = json!({
        "type":"object","additionalProperties":false,
        "required":["situation","expected","escalate"],
        "properties":{"situation":text(320),"expected":text(320),"escalate":{"type":"boolean"}}
    });
    let duty = json!({
        "type":"object","additionalProperties":false,
        "required":["id","description","outcome_checks","cases"],
        "properties":{
            "id":identifier,"description":text(320),
            "outcome_checks":{"type":"array","minItems":1,"maxItems":4,"items":text(240)},
            "cases":{"type":"array","minItems":2,"maxItems":8,"items":case}
        }
    });
    let role = json!({
        "type":"object","additionalProperties":false,
        "required":["schema_version","role","title","mission","duties","capabilities"],
        "properties":{
            "schema_version":{"type":"integer","enum":[1]},
            "role":identifier,"title":text(100),"mission":text(320),
            "duties":{"type":"array","minItems":1,"maxItems":8,"items":duty},
            "capabilities":{"type":"array","maxItems":0,"items":{"type":"string"}}
        }
    });
    json!({"type":"json_schema","json_schema":{
        "name":"interview_short_draft","strict":true,
        "schema":{
            "type":"object","additionalProperties":false,"required":["kind","value"],
            "properties":{
                "kind":{"type":"string","enum":["draft"]},
                "value":{
                    "type":"object","additionalProperties":false,"required":["role","gaps"],
                    "properties":{
                        "role":role,
                        "gaps":{"type":"array","maxItems":24,"items":text(240)}
                    }
                }
            }
        }
    }})
}

// A retry only adds this fixed, reviewed text. It never replays the rejected
// response, includes the parser error, or accepts instructions from the client.
pub(super) const FORMAT_CHECKLIST: &str = r#"
Format checklist: before returning the draft, check these points silently.
1. Output one JSON object with two keys: kind (the string "draft") and value (an object). Do not add commentary, repeat a key, or add fields to the template.
2. Inside value include role, handbook and gaps. Keep gaps as a list of strings, including [] when there are no open questions.
3. Inside role use schema_version as the number 1, role/title/mission as strings, duties as a list of objects, and capabilities as a list of strings.
4. Each duty has id and description as strings, outcome_checks as a list of statements, and cases as a list of objects. Each case has situation and expected as strings, and escalate as a JSON boolean, never quoted.
5. Include each handbook topic from the template. Each entry has topic and guidance as strings, and evidence as a list of supplied labels or []. Keep the confirmed human decisions separate."#;

pub(super) fn bad_json() -> ApiError {
    ApiError::Interview(
        "interview_draft_json",
        "The reply was not a readable role draft. Check your draft options or choose another approved model.",
    )
}

pub(super) const OUTLINE: &str = r#"Write a compact duty outline. The application supplies IDs for duties, the saved handbook and the practice format. Reply with exactly this JSON shape:
{"role":"job-name","title":"<job title>","mission":"<purpose>","duties":[{"work":"<duty>","check":"<observable completion check>","routine":"<ordinary situation>","result":"<expected action and result>","exception":"<case requiring a person>","ask":"<where to stop, who to ask and what to confirm>"}],"gaps":[]}
Use a short lowercase ASCII job ID starting with a letter, then letters, numbers or hyphens. Group related work into at most eight distinct duties. Use one concise sentence per field, with realistic synthetic examples. List uncovered responsibilities and unresolved questions as strings in gaps. Omit tools, grants, internal names, addresses, links and evidence labels. Never claim tests have passed."#;

// Expand the two explicitly named cases before the ordinary duty, privacy
// and workbook checks. A compact response cannot supply tools or authority.
pub(super) fn outline(text: &str) -> Result<Value, ApiError> {
    use serde_json::json;
    let Unique(raw) = crate::inference::proposal_object(text).ok_or_else(bad_json)?;
    fields(
        &raw,
        &["role", "title", "mission", "duties", "gaps"],
        &[],
        "The outline needs the job, duties and open questions. Your interview is unchanged.",
    )?;
    let items = raw["duties"].as_array().ok_or_else(wrong_type)?;
    if !(1..=8).contains(&items.len()) {
        return Err(ApiError::Interview(
            "interview_duties",
            "An outline needs one to eight duties. Try a full draft for a larger role.",
        ));
    }
    let mut duties = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let keys = ["work", "check", "routine", "result", "exception", "ask"];
        fields(
            item,
            &keys,
            &[],
            "Every duty needs an outcome check, a routine example and an exception with the expected responses.",
        )?;
        if keys.iter().any(|key| !item[*key].is_string()) {
            return Err(wrong_type());
        }
        duties.push(json!({
            "id":format!("duty-{}", index+1), "description":item["work"],
            "outcome_checks":[item["check"]],
            "cases":[
                {"situation":item["routine"],"expected":item["result"],"escalate":false},
                {"situation":item["exception"],"expected":item["ask"],"escalate":true}
            ]
        }));
    }
    Ok(json!({"kind":"draft","value":{
        "role":{"schema_version":1,"role":raw["role"],"title":raw["title"],
            "mission":raw["mission"],"duties":duties,"capabilities":[]},
        "gaps":raw["gaps"],"handbook":[]
    }}))
}

pub(super) fn suggestion_instructions(topics: &[super::Topic]) -> String {
    let mut example = Map::new();
    for topic in topics {
        let name = serde_json::json!(topic);
        example.insert(
            name.as_str().unwrap().into(),
            serde_json::json!({
                "answer":"<one short suggestion>", "evidence":[]
            }),
        );
    }
    format!(
        r#"The teacher will confirm each suggestion. Supply only a short proposed answer per topic. Return exactly this JSON object with the placeholders replaced:
{}
Use one specific sentence per answer. Cite up to six supporting labels from allowed_evidence in each evidence array. Use [] for a proposed default. Honor earlier decisions. If evidence conflicts, say what needs checking. Do not write questions, repeat notes, propose new permissions or imply the teacher approved anything."#,
        Value::Object(example)
    )
}

pub(super) fn short_suggestions(
    text: Option<&str>,
    topics: &[super::Topic],
) -> Result<Value, ApiError> {
    use serde_json::json;
    let Unique(raw) = text.and_then(crate::inference::proposal_object).ok_or(
        ApiError::Interview(
            "interview_round_json",
            "The suggestions were incomplete or repeated a field. Your earlier answers are saved.",
        ),
    )?;
    let invalid = || {
        ApiError::Interview(
            "interview_round_fields",
            "Each topic needs a short suggestion and its sources. Your earlier answers are saved.",
        )
    };
    let by_topic = raw
        .as_object()
        .filter(|m| m.len() == topics.len())
        .ok_or_else(invalid)?;
    let mut rows = Vec::with_capacity(topics.len());
    for topic in topics {
        let key = json!(topic);
        let row = by_topic
            .get(key.as_str().ok_or_else(invalid)?)
            .and_then(Value::as_object)
            .filter(|m| m.len() == 2)
            .ok_or_else(invalid)?;
        let answer = row
            .get("answer")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let refs = row
            .get("evidence")
            .and_then(Value::as_array)
            .filter(|r| r.len() <= 6 && r.iter().all(Value::is_string))
            .ok_or_else(invalid)?;
        rows.push(
            json!({"topic":topic, "recommendation":answer, "evidence":refs,
            "question":topic.editor_question()}),
        );
    }
    Ok(json!({"kind":"recommendations","value":rows}))
}

// Never echo field names, values or parser diagnostics from a rejected answer.
pub(super) fn recommendations(text: Option<&str>) -> Result<Value, ApiError> {
    use super::Topic;
    use ApiError::Interview;
    let Unique(raw) = text.and_then(crate::inference::proposal_object).ok_or(Interview(
        "interview_round_json",
        "The model sent an incomplete interview round or repeated a field. Your earlier answers are saved.",
    ))?;
    if raw["kind"] != "recommendations" {
        return Err(Interview(
            "interview_round_kind",
            "The model returned the wrong kind of response. Request the current interview round again.",
        ));
    }
    let fields = || {
        Interview(
            "interview_round_fields",
            "The model added or omitted fields in this interview round. Your earlier answers are saved.",
        )
    };
    if raw.as_object().is_none_or(|v| v.len() != 2) {
        return Err(fields());
    }
    for item in raw["value"].as_array().ok_or_else(fields)? {
        let row = item.as_object().ok_or_else(fields)?;
        if row.keys().any(|k| {
            !matches!(
                k.as_str(),
                "topic" | "recommendation" | "question" | "evidence"
            )
        }) || ["topic", "recommendation", "evidence"]
            .iter()
            .any(|k| !row.contains_key(*k))
        {
            return Err(fields());
        }
        if serde_json::from_value::<Topic>(item["topic"].clone()).is_err() {
            return Err(Interview(
                "interview_round_topic",
                "The model used an unrecognized topic. Request the current questions again.",
            ));
        }
        if !item["recommendation"].is_string() {
            return Err(Interview(
                "interview_round_answer",
                "Each suggested answer must be plain text. The model returned a different format.",
            ));
        }
        if !item["question"].is_null() && !item["question"].is_string() {
            return Err(Interview(
                "interview_round_question",
                "The model returned a question in the wrong format. Your earlier answers are saved.",
            ));
        }
        if !item["evidence"]
            .as_array()
            .is_some_and(|refs| refs.iter().all(Value::is_string))
        {
            return Err(Interview(
                "interview_round_evidence",
                "The model did not provide a list of source references for each suggestion.",
            ));
        }
    }
    Ok(raw)
}

pub(super) fn wrong_kind() -> ApiError {
    ApiError::Interview(
        "interview_draft_kind",
        "The model did not identify its reply as a role draft. Request the draft again with the format checklist.",
    )
}

pub(super) fn wrong_type() -> ApiError {
    ApiError::Interview(
        "interview_draft_type",
        "The draft used a value in the wrong format or an unrecognized topic. Use the format checklist to distinguish text, lists and yes or no decisions.",
    )
}

fn missing(message: &'static str) -> ApiError {
    ApiError::Interview("interview_draft_missing", message)
}

fn fields(
    value: &Value,
    required: &[&str],
    optional: &[&str],
    hint: &'static str,
) -> Result<(), ApiError> {
    let object = value.as_object().ok_or_else(wrong_type)?;
    if object
        .keys()
        .any(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        return Err(ApiError::Interview(
            "interview_draft_extra",
            "The model added unsupported fields to the role, handbook or examples. Try the format checklist to request only the expected fields.",
        ));
    }
    if required.iter().any(|key| !object.contains_key(*key)) {
        return Err(missing(hint));
    }
    Ok(())
}

fn cases(value: &Value, nested: bool) -> Result<(), ApiError> {
    let examples = value.as_array().ok_or_else(wrong_type)?;
    for example in examples {
        fields(
            example,
            &["situation", "expected", "escalate"],
            &["duty"],
            "A practice case is missing its situation, expected result or escalation choice. Retry with the format checklist.",
        )?;
        if !nested && example.get("duty").is_none() {
            return Err(missing(
                "A practice case has no assigned duty. Retry with the format checklist.",
            ));
        }
        if !example["situation"].is_string()
            || !example["expected"].is_string()
            || !example["escalate"].is_boolean()
            || example.get("duty").is_some_and(|v| !v.is_string())
        {
            return Err(ApiError::Interview(
                "interview_draft_type",
                "A practice case used an invalid value. The situation and result must be text, and the escalation choice must be true or false.",
            ));
        }
    }
    Ok(())
}

pub(super) fn read(text: &str, use_interview_handbook: bool) -> Result<Value, ApiError> {
    let Unique(mut raw) = crate::inference::proposal_object(text).ok_or_else(bad_json)?;
    if raw["kind"] != "draft" {
        return Err(wrong_kind());
    }
    fields(
        &raw,
        &["kind", "value"],
        &[],
        "The model labeled a role draft but left out its contents. Retry with the format checklist.",
    )?;
    if use_interview_handbook {
        fields(
            &raw["value"],
            &["role", "gaps"],
            &["scenarios"],
            "The shorter draft still needs a role and a list of open questions. Try again or use the full draft.",
        )?;
        // The typed draft has a handbook field in both modes. Only the saved
        // interview may populate this one, never the provider.
        raw["value"]["handbook"] = Value::Array(Vec::new());
    }
    let draft = &raw["value"];
    fields(
        draft,
        &["role", "handbook", "gaps"],
        &["scenarios"],
        "The reply needs a role, an operating handbook and a list of open questions, even if that list is empty. Retry with the format checklist.",
    )?;
    let role = &draft["role"];
    fields(
        role,
        &[
            "schema_version",
            "role",
            "title",
            "mission",
            "duties",
            "capabilities",
        ],
        &["tool_modules", "browser_guides", "discovery"],
        "The role is missing its version, identifier, title, mission, duties or capabilities list. Retry with the format checklist.",
    )?;
    let external = draft.get("scenarios");
    if let Some(examples) = external {
        cases(examples, false)?;
    }
    for duty in role["duties"].as_array().ok_or_else(wrong_type)? {
        fields(
            duty,
            &["id", "description"],
            &["cases", "outcome_checks", "evidence"],
            "A duty is missing its identifier or description. Retry with the format checklist.",
        )?;
        let proof = duty.get("outcome_checks").or_else(|| duty.get("evidence"))
            .ok_or_else(|| missing("A duty has no outcome checks. Review the requested outputs and try the format checklist."))?;
        if !duty["id"].is_string()
            || !duty["description"].is_string()
            || !proof
                .as_array()
                .is_some_and(|list| list.iter().all(Value::is_string))
        {
            return Err(ApiError::Interview(
                "interview_draft_type",
                "A duty used an invalid format. Its identifier and description must be text, and its outcome checks must be a list of statements.",
            ));
        }
        if let Some(examples) = duty.get("cases") {
            cases(examples, true)?;
        } else if external.and_then(Value::as_array).is_none_or(Vec::is_empty) {
            return Err(missing(
                "A duty is missing its practice cases. Review routine and exception examples before drafting again.",
            ));
        }
    }
    for entry in draft["handbook"].as_array().ok_or_else(wrong_type)? {
        fields(
            entry,
            &["topic", "guidance", "evidence"],
            &[],
            "A handbook entry is missing its topic, instructions or evidence list. Retry with the format checklist.",
        )?;
    }
    // The existing typed decoder and workbook remain the authority for
    // values, provenance, human decisions and readiness.
    Ok(raw)
}
