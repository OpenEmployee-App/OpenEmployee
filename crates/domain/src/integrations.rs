use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use crate::{Effect, EffectKind, Error, valid_id};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }

    pub const fn kind(self) -> EffectKind {
        if matches!(self, Self::Get) {
            EffectKind::Read
        } else {
            EffectKind::Write
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Segment {
    Literal { text: String },
    Resource,
    ResourcePart { index: usize },
    Argument { name: String },
    Response { pointer: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Verification {
    Read,
    /// A provider's response contains a durable receipt, not just an accepted status.
    Receipt {
        pointer: String,
    },
    ResponseMatch {
        receipt: String,
        pointer: String,
        argument: String,
    },
    /// Project named values from an MCP structured result only after the
    /// tool identifies the resource supplied independently by the broker.
    McpRecord {
        resource_field: String,
        receipt_field: String,
        fields: Vec<String>,
    },
    /// Fetch a specific record and compare its state to the authorized arguments.
    Readback {
        path: Vec<Segment>,
        pointer: String,
        argument: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgType {
    Text,
    Integer,
    Boolean,
    Object,
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Argument {
    pub kind: ArgType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub allowed: Vec<Value>,
}

impl Argument {
    pub fn accepts(&self, v: &Value) -> bool {
        let kind_ok = match self.kind {
            ArgType::Text => v.as_str().is_some_and(|x| x.len() <= 4096),
            ArgType::Integer => v.as_i64().is_some(),
            ArgType::Boolean => v.is_boolean(),
            ArgType::Object => v.is_object(),
            ArgType::List => v.is_array(),
        };
        kind_ok && (self.allowed.is_empty() || self.allowed.contains(v))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub capability: String,
    pub method: Method,
    pub path: Vec<Segment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_depth: Option<usize>,
    #[serde(default)]
    pub arguments: BTreeMap<String, Argument>,
    #[serde(default)]
    pub body: BTreeMap<String, Value>,
    #[serde(default)]
    pub query: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fixed_query: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpTool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_header: Option<IdempotencyHeader>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub independent_patch: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag_argument: Option<String>,
    pub verification: Verification,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpTool {
    pub name: String,
    pub protocol_version: String,
    pub resource_argument: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdempotencyHeader {
    IdempotencyKey,
    RequestId,
}

impl IdempotencyHeader {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::IdempotencyKey => "idempotency-key",
            Self::RequestId => "x-request-id",
        }
    }
}

fn pointer_valid(value: &str) -> bool {
    value.len() <= 512 && (value.is_empty() || value.starts_with('/'))
}

fn mcp_proof(verification: &Verification) -> bool {
    // A JSON-RPC envelope echoes our own request ID even when the server
    // supplies no business receipt. Only the tool result can carry proof.
    let result = |pointer: &str| {
        pointer
            .strip_prefix("/result/")
            .is_some_and(|p| !p.is_empty())
    };
    match verification {
        Verification::Receipt { pointer } => result(pointer),
        Verification::McpRecord {
            resource_field,
            receipt_field,
            fields,
        } => {
            let mut names = BTreeSet::new();
            (1..=16).contains(&fields.len())
                && [resource_field, receipt_field]
                    .into_iter()
                    .chain(fields)
                    .all(|name| valid_id(name) && names.insert(name))
        }
        Verification::ResponseMatch {
            receipt, pointer, ..
        } => result(receipt) && result(pointer),
        _ => false,
    }
}

fn path_valid(
    path: &[Segment],
    arguments: &BTreeMap<String, Argument>,
    allow_response: bool,
    depth: Option<usize>,
) -> bool {
    !path.is_empty()
        && path.len() <= 32
        && path.iter().all(|segment| match segment {
            Segment::Literal { text } => valid_id(text),
            Segment::Resource => true,
            Segment::ResourcePart { index } => depth.is_some_and(|depth| *index < depth),
            Segment::Argument { name } => arguments
                .get(name)
                .is_some_and(|a| a.required && a.kind == ArgType::Text),
            Segment::Response { pointer } => allow_response && pointer_valid(pointer),
        })
}

fn template_valid(value: &Value, arguments: &BTreeMap<String, Argument>, depth: usize) -> bool {
    if depth > 20 {
        return false;
    }
    match value {
        Value::Object(map) if map.contains_key("$arg") => {
            map.len() == 1
                && map
                    .get("$arg")
                    .and_then(Value::as_str)
                    .and_then(|name| arguments.get(name))
                    .is_some_and(|a| a.required)
        }
        Value::Object(map) if map.contains_key("$resource") => {
            map.len() == 1 && map["$resource"] == Value::Bool(true)
        }
        Value::Object(map) => map
            .values()
            .all(|v| template_valid(v, arguments, depth + 1)),
        Value::Array(items) => items
            .iter()
            .all(|v| template_valid(v, arguments, depth + 1)),
        _ => true,
    }
}

impl Operation {
    /// Exact top-level scalar projection. Do not expose the SDK's parallel
    /// text representation, annotations, metadata or unrelated record fields.
    pub fn mcp_record(&self, effect: &Effect, reply: &Value) -> Option<Value> {
        let Verification::McpRecord {
            resource_field,
            receipt_field,
            fields,
        } = &self.verification
        else {
            return None;
        };
        let result = reply.get("result")?;
        if result
            .get("isError")
            .is_some_and(|v| v.as_bool() != Some(false))
        {
            return None;
        }
        let values = result.get("structuredContent")?.as_object()?;
        let mut selected = serde_json::Map::new();
        for field in fields {
            selected.insert(field.clone(), values.get(field)?.clone());
        }
        let proof = serde_json::json!({"resource":values.get(resource_field)?, "provider_receipt":values.get(receipt_field)?,
            "fields":selected});
        self.valid_mcp_record(effect, &proof).then_some(proof)
    }

    /// Also checked at receipt persistence, including after recovery.
    pub fn valid_mcp_record(&self, effect: &Effect, proof: &Value) -> bool {
        let Verification::McpRecord { fields, .. } = &self.verification else {
            return false;
        };
        let receipt = &proof["provider_receipt"];
        self.validate().is_ok()
            && self.validate_effect(effect).is_ok()
            && proof.as_object().is_some_and(|object| object.len() == 3)
            && proof["resource"].as_str() == Some(effect.target.resource.as_str())
            && (receipt.as_str().is_some_and(|s| {
                !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
            }) || receipt.as_u64().is_some())
            && proof["fields"].as_object().is_some_and(|items| {
                items.len() == fields.len()
                    && fields.iter().all(|name| {
                        items.get(name).is_some_and(|value| {
                            value.is_boolean()
                                || value.is_i64()
                                || value.is_u64()
                                || value
                                    .as_str()
                                    .is_some_and(|v| v.len() <= 4096 && !v.contains('\0'))
                        })
                    })
            })
            && crate::canonical_json(proof).len() <= 16_384
    }

    /// GraphQL transports queries and mutations over the same HTTP verb.
    /// Only this exact built-in query may be classified as a read.
    pub fn is_linear_issue_query(&self) -> bool {
        self.method == Method::Post && self == &crate::presets::linear_issue_read()
    }

    pub fn effect_kind(&self) -> EffectKind {
        if self.is_linear_issue_query() {
            EffectKind::Read
        } else {
            self.method.kind()
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        if !valid_id(&self.capability)
            || !path_valid(&self.path, &self.arguments, false, self.resource_depth)
            || self.arguments.len() > 64
            || self.fixed_query.len() > 32
            || self.fixed_query.iter().any(|(k, v)| {
                !valid_id(k)
                    || v.len() > 4096
                    || v.chars().any(char::is_control)
                    || self.query.contains_key(k)
            })
            || self
                .resource_depth
                .is_some_and(|depth| !(1..=8).contains(&depth))
            || (self.method == Method::Get && self.idempotency_header.is_some())
            || self.arguments.keys().any(|v| !valid_id(v))
            || self.query.iter().any(|(k, v)| {
                !valid_id(k)
                    || (v != "$resource"
                        && !self
                            .arguments
                            .get(v)
                            .is_some_and(|a| a.required && a.kind == ArgType::Text))
            })
            || self
                .body
                .values()
                .any(|v| !template_valid(v, &self.arguments, 0))
            || serde_json::to_vec(self)
                .expect("serializable operation")
                .len()
                > 65_536
        {
            return Err(Error::Invalid("registered operation"));
        }
        if let Some(mcp) = &self.mcp
            && (!valid_id(&mcp.name)
                || !matches!(mcp.protocol_version.as_str(), "2025-06-18" | "2025-11-25")
                || self.method != Method::Post
                || !self
                    .path
                    .iter()
                    .all(|part| matches!(part, Segment::Literal { .. }))
                || !self.body.is_empty()
                || !self.query.is_empty()
                || !self.fixed_query.is_empty()
                || self.idempotency_header.is_some()
                || !mcp_proof(&self.verification)
                || mcp
                    .resource_argument
                    .as_ref()
                    .is_some_and(|name| !valid_id(name) || self.arguments.contains_key(name)))
        {
            return Err(Error::Invalid("approved MCP tool"));
        }
        match &self.verification {
            Verification::McpRecord { .. }
                if self
                    .mcp
                    .as_ref()
                    .is_some_and(|tool| tool.resource_argument.is_some()) => {}
            Verification::Read if self.method == Method::Get && self.body.is_empty() => {}
            Verification::Read if self.is_linear_issue_query() => {}
            Verification::Receipt { pointer }
                if self.method != Method::Get && !pointer.is_empty() && pointer_valid(pointer) => {}
            Verification::ResponseMatch {
                receipt,
                pointer,
                argument,
            } if self.method != Method::Get
                && !receipt.is_empty()
                && pointer_valid(receipt)
                && pointer_valid(pointer)
                && self.arguments.get(argument).is_some_and(|a| a.required) => {}
            Verification::Readback {
                path,
                pointer,
                argument,
            } if self.method != Method::Get
                && path_valid(path, &self.arguments, true, self.resource_depth)
                && pointer_valid(pointer)
                && self.arguments.get(argument).is_some_and(|a| a.required) => {}
            _ => return Err(Error::Invalid("operation verification")),
        }
        let fixed_record_patch = self.method == Method::Patch
            && self.query.is_empty()
            && self.fixed_query.is_empty()
            && self
                .path
                .iter()
                .filter(|s| matches!(s, Segment::Resource))
                .count()
                == 1
            && self
                .path
                .iter()
                .all(|s| matches!(s, Segment::Literal { .. } | Segment::Resource));
        if self.independent_patch {
            let Verification::Readback {
                path,
                pointer,
                argument,
            } = &self.verification
            else {
                return Err(Error::Invalid("independent patch requires exact readback"));
            };
            let matches_field = pointer
                .strip_prefix('/')
                .filter(|key| valid_id(key))
                .and_then(|key| self.body.get(key))
                .is_some_and(|value| value.get("$arg").and_then(Value::as_str) == Some(argument));
            if !fixed_record_patch || self.body.len() != 1 || *path != self.path || !matches_field {
                return Err(Error::Invalid(
                    "independent patch must prove its single changed field on the same record",
                ));
            }
        }
        if let Some(name) = &self.etag_argument
            && (!fixed_record_patch
                || !self
                    .arguments
                    .get(name)
                    .is_some_and(|arg| arg.required && arg.kind == ArgType::Text)
                || !matches!(&self.verification, Verification::Readback { path, .. } if *path == self.path))
        {
            return Err(Error::Invalid(
                "provider version preconditions require a PATCH and readback on one fixed record",
            ));
        }
        Ok(())
    }

    /// These options are only valid on PATCHes that read the same fixed record.
    pub fn shared_patch(&self) -> bool {
        self.independent_patch || self.etag_argument.is_some()
    }

    pub fn affected_fields(&self) -> Vec<String> {
        if self.independent_patch {
            self.body.keys().cloned().collect()
        } else {
            Vec::new()
        }
    }

    pub fn has_resource_path(&self) -> bool {
        self.path
            .iter()
            .any(|s| matches!(s, Segment::Resource | Segment::ResourcePart { .. }))
            || self.query.values().any(|v| v == "$resource")
            || self
                .mcp
                .as_ref()
                .is_some_and(|tool| tool.resource_argument.is_some())
    }

    pub fn validate_effect(&self, effect: &Effect) -> Result<(), Error> {
        effect.check()?;
        if self.capability != effect.capability
            || self
                .resource_depth
                .is_some_and(|depth| effect.target.resource.split('/').count() != depth)
            || effect
                .arguments
                .keys()
                .any(|k| !self.arguments.contains_key(k))
        {
            return Err(Error::NotGranted);
        }
        for (key, rule) in &self.arguments {
            let v = effect.arguments.get(key);
            let Some(v) = v else {
                if rule.required {
                    return Err(Error::Invalid("missing operation argument"));
                }
                continue;
            };
            if !rule.accepts(v) {
                return Err(Error::Invalid("operation argument"));
            }
        }
        if let Some(name) = &self.etag_argument
            && !effect
                .arguments
                .get(name)
                .and_then(Value::as_str)
                .is_some_and(strong_etag)
        {
            return Err(Error::Invalid("expected provider ETag"));
        }
        Ok(())
    }
}

pub fn strong_etag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    (2..=512).contains(&bytes.len())
        && bytes.first() == Some(&b'"')
        && bytes.last() == Some(&b'"')
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|&byte| byte == 0x21 || (0x23..=0x7e).contains(&byte))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case", deny_unknown_fields)]
pub enum DataRule {
    AllAuthorized,
    Sources { names: BTreeSet<String> },
}

impl DataRule {
    pub fn permits(&self, source: &str) -> bool {
        match self {
            Self::AllAuthorized => true,
            Self::Sources { names } => names.contains(source),
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        if let Self::Sources { names } = self
            && (names.len() > 512 || names.iter().any(|s| !valid_id(s)))
        {
            return Err(Error::Invalid("model source policy"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub enum QuoteReviewTokens {
    #[default]
    Standard,
    Extended,
}

impl TryFrom<u16> for QuoteReviewTokens {
    type Error = &'static str;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        match value {
            512 => Ok(Self::Standard),
            2048 => Ok(Self::Extended),
            _ => Err("quote_review_tokens must be 512 or 2048"),
        }
    }
}

impl From<QuoteReviewTokens> for u16 {
    fn from(value: QuoteReviewTokens) -> Self {
        match value {
            QuoteReviewTokens::Standard => 512,
            QuoteReviewTokens::Extended => 2048,
        }
    }
}

impl QuoteReviewTokens {
    fn is_standard(&self) -> bool {
        *self == Self::Standard
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelProfile {
    pub label: String,
    pub endpoint: String,
    pub model: String,
    pub data: DataRule,
    #[serde(default)]
    pub max_call_micros: Option<i64>,
    #[serde(default, skip_serializing_if = "QuoteReviewTokens::is_standard")]
    pub quote_review_tokens: QuoteReviewTokens,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct_task_replies: bool,
    /// Omit the provider's JSON mode parameter only for Knowledge drafts and quote reviews.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omit_knowledge_answer_response_format: bool,
    /// Request JSON by prompt only for worker decisions and ordinary role interviews.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omit_worker_response_format: bool,
    #[serde(default)]
    pub teams: BTreeSet<Uuid>,
    #[serde(default)]
    pub seats: BTreeSet<Uuid>,
}

impl ModelProfile {
    pub fn available_to(&self, team: Uuid, seat: Uuid) -> bool {
        (self.teams.is_empty() && self.seats.is_empty())
            || self.teams.contains(&team)
            || self.seats.contains(&seat)
    }

    pub fn validate(&self) -> Result<(), Error> {
        self.data.validate()?;
        if self.label.trim().is_empty()
            || self.label.len() > 160
            || !crate::valid_resource(&self.model)
            || self.endpoint.len() > 1024
            || self.teams.len() > 2048
            || self.seats.len() > 2048
            || self
                .max_call_micros
                .is_some_and(|cost| !(0..=1_000_000_000).contains(&cost))
        {
            return Err(Error::Invalid("model profile"));
        }
        Ok(())
    }
}
