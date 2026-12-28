use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::{
    Effect,
    integrations::{ArgType, Method, Operation, Segment, Verification},
    presets::{issue_create, jira_comment, jira_create, linear_comment, linear_create},
    valid_id,
};

pub const PAGE_BYTES: usize = 32_768;
pub const PROVIDER: &str = "browser.form";
const MAX_CHOICES: usize = 16;
const MAX_COUNT: u32 = 1_000_000;

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    #[default]
    Text,
    SingleChoice,
    Date,
    Count,
}

impl Control {
    fn is_text(&self) -> bool {
        *self == Self::Text
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BrowserGuide {
    pub duty: String,
    pub capability: String,
    pub field: String,
    // Omit the default so published text guides keep their original digest.
    #[serde(default, skip_serializing_if = "Control::is_text")]
    pub control: Control,
    pub submit_labels: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Form {
    pub action: String,
    pub field: String,
    pub submit_label: String,
    // Transient portal codes, never part of the portable browser guide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<DateRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<CountRange>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CountRange {
    pub min: u32,
    pub max: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DateRange {
    pub min: String,
    pub max: String,
}

fn calendar_day(value: &str) -> bool {
    value.len() == 10
        && !value.starts_with("0000")
        && value
            .parse::<chrono::NaiveDate>()
            .is_ok_and(|date| date.to_string() == value)
}

pub fn requires_confirmation(role: &crate::RolePack, provider: &str, capability: &str) -> bool {
    provider == PROVIDER
        && role.browser_guides.iter().any(|guide| {
            guide.capability == capability
                && matches!(guide.control, Control::Date | Control::Count)
        })
}

// Publication belongs to the reviewed tracker broker, even for imported guides.
fn form_action(capability: &str) -> bool {
    valid_id(capability)
        && !matches!(
            capability,
            "workspace.browser"
                | issue_create::CAPABILITY
                | linear_create::CAPABILITY
                | linear_comment::CAPABILITY
                | jira_comment::CAPABILITY
                | jira_comment::DC_CAPABILITY
                | jira_create::CAPABILITY
                | jira_create::DC_CAPABILITY
        )
}

impl BrowserGuide {
    pub fn valid(&self) -> bool {
        let mut labels = BTreeSet::new();
        valid_id(&self.duty)
            && form_action(&self.capability)
            && valid_id(&self.field)
            && (1..=8).contains(&self.submit_labels.len())
            && self.submit_labels.iter().all(|label| {
                !label.is_empty()
                    && label.len() <= 80
                    && label.trim() == label
                    && label
                        .chars()
                        .all(|ch| ch.is_alphanumeric() || " -_".contains(ch))
                    && labels.insert(label.to_lowercase())
            })
    }

    pub fn matches_operation(&self, operation: &Operation) -> bool {
        self.valid()
            && self.capability == operation.capability
            && valid_operation(operation)
            && operation.arguments.get(&self.field).is_some_and(|arg| {
                let check: fn(&str) -> bool = match self.control {
                    Control::Text => return arg.kind == ArgType::Text,
                    Control::Count => return arg.kind == ArgType::Integer,
                    Control::SingleChoice => valid_id,
                    Control::Date => calendar_day,
                };
                arg.kind == ArgType::Text
                    && (1..=MAX_CHOICES).contains(&arg.allowed.len())
                    && arg.allowed.iter().all(|v| v.as_str().is_some_and(check))
            })
    }

    pub fn select<'a>(&self, expected_path: &str, forms: &'a [Form]) -> Option<&'a Form> {
        let form = self.unique(expected_path, forms)?;
        (self.control == Control::Text
            && form.choices.is_none()
            && form.date.is_none()
            && form.count.is_none())
        .then_some(form)
    }

    pub fn matches_effect(&self, path: &str, forms: &[Form], effect: &Effect) -> bool {
        if effect.capability != self.capability || effect.arguments.len() != 1 {
            return false;
        }
        let Some(argument) = effect.arguments.get(&self.field) else {
            return false;
        };
        if self.control == Control::Count {
            let Some(form) = self.unique(path, forms) else {
                return false;
            };
            let Some(range) = &form.count else {
                return false;
            };
            return form.choices.is_none()
                && form.date.is_none()
                && range.max <= MAX_COUNT
                && argument
                    .as_u64()
                    .is_some_and(|n| (u64::from(range.min)..=u64::from(range.max)).contains(&n));
        }
        let Some(value) = argument.as_str() else {
            return false;
        };
        if self.control == Control::Text {
            return self.select(path, forms).is_some();
        }
        // A changed range or choice list cannot disambiguate two actions.
        let Some(form) = self.unique(path, forms) else {
            return false;
        };
        if form.count.is_some() {
            return false;
        }
        if let Some(range) = &form.date {
            return self.control == Control::Date
                && form.choices.is_none()
                && calendar_day(value)
                && calendar_day(&range.min)
                && calendar_day(&range.max)
                && range.min.as_str() <= value
                && value <= range.max.as_str();
        }
        let Some(codes) = form
            .choices
            .as_ref()
            .filter(|_| self.control == Control::SingleChoice)
        else {
            return false;
        };
        let mut seen = BTreeSet::new();
        (2..=MAX_CHOICES).contains(&codes.len())
            && codes
                .iter()
                .all(|code| valid_id(code) && seen.insert(code.as_str()))
            && seen.contains(value)
    }

    fn unique<'a>(&self, expected_path: &str, forms: &'a [Form]) -> Option<&'a Form> {
        if !self.valid()
            || !expected_path.starts_with('/')
            || expected_path.starts_with("//")
            || forms.len() > 64
        {
            return None;
        }
        let mut matches = forms.iter().filter(|form| {
            form.action == expected_path
                && form.field == self.field
                && self
                    .submit_labels
                    .iter()
                    .any(|label| label == &form.submit_label)
        });
        let form = matches.next()?;
        matches.next().is_none().then_some(form)
    }
}

pub fn valid_operation(op: &Operation) -> bool {
    let Verification::Readback {
        path,
        pointer,
        argument,
    } = &op.verification
    else {
        return false;
    };
    let fixed = |segments: &[Segment]| {
        matches!(segments.split_last(), Some((Segment::Resource,prefix))
        if !prefix.is_empty() && prefix.iter().all(|part| matches!(part, Segment::Literal {..})))
    };
    form_action(&op.capability)
        && op.method == Method::Post
        && argument != "id"
        && op.resource_depth == Some(1)
        && fixed(&op.path)
        && fixed(path)
        && op.query.is_empty()
        && op.fixed_query.is_empty()
        && op.mcp.is_none()
        && op.body.len() == 1
        && op.arguments.len() == 1
        && op.arguments.get(argument).is_some_and(|arg| {
            arg.required
                && match arg.kind {
                    ArgType::Text => true,
                    ArgType::Integer => {
                        (1..=MAX_CHOICES).contains(&arg.allowed.len())
                            && arg
                                .allowed
                                .iter()
                                .all(|v| v.as_u64().is_some_and(|n| n <= u64::from(MAX_COUNT)))
                    }
                    _ => false,
                }
        })
        && op.body.get(argument) == Some(&serde_json::json!({"$arg":argument}))
        && pointer == &format!("/{argument}")
}

/// The portal may return a larger record. Only the exact target and the
/// approved field are evidence, including during reconciliation.
pub fn readback(effect: &Effect, record: &serde_json::Value) -> Option<serde_json::Value> {
    let (field, value) = effect.arguments.first_key_value()?;
    if !form_action(&effect.capability)
        || effect.arguments.len() != 1
        || field == "id"
        || record.get("id")?.as_str()? != effect.target.resource
        || record.get(field)? != value
    {
        return None;
    }
    Some(serde_json::json!({"id":effect.target.resource, (field):value}))
}
