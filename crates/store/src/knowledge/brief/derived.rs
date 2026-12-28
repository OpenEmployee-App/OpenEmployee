//! Private draft calculations are specified by the requester, never by a model.
use super::*;
use chrono::NaiveDate;
use openemployee_domain::calculation::{Formula, Operand, Operator, ResultValue, Step, numbers};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Derivation {
    pub operator: DerivationOperator,
    pub left: String,
    pub right: String,
    pub places: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DerivationOperator {
    Add,
    Subtract,
    Multiply,
    Divide,
    DaysBetween,
}

impl Request {
    pub(super) fn valid_derivations(&self) -> bool {
        if self.derived.is_empty() {
            return true;
        }
        let mut names: BTreeSet<_> = self.fields.iter().map(|s| s.to_ascii_lowercase()).collect();
        self.derived.len() <= 8
            && names.len() == self.fields.len()
            && self.derived.iter().all(|(name, rule)| {
                let dates = rule.operator == DerivationOperator::DaysBetween;
                let preserves_unit = matches!(
                    rule.operator,
                    DerivationOperator::Add | DerivationOperator::Subtract
                );
                openemployee_domain::valid_id(name)
                    && names.insert(name.to_ascii_lowercase())
                    && rule.left != rule.right
                    && (rule.unit.is_none() || preserves_unit)
                    && rule.places <= if dates { 0 } else { 18 }
                    && [&rule.left, &rule.right].iter().all(|key| {
                        self.field_specs.get(*key).is_some_and(|spec| {
                            if dates {
                                matches!(spec.kind, Kind::Date)
                                    && matches!(spec.support, Some(Requirement::Verbatim))
                            } else {
                                matches!(spec.support, Some(Requirement::SourceNumber))
                                    && spec.source_unit == rule.unit
                            }
                        })
                    })
            })
    }
}

pub(super) enum Evaluation {
    Value(String),
    MissingInput(Vec<String>),
    SameSourceNumber,
    IncompatibleUnits,
    ZeroDivisor,
}

impl Derivation {
    // A verdict covers one operand. Only the source tokens distinguish
    // $0.05 from 5%; both appear as 0.05 in the numeric facts.
    fn incompatible_units(&self, draft: &Finding) -> bool {
        if !matches!(
            self.operator,
            DerivationOperator::Add | DerivationOperator::Subtract
        ) {
            return false;
        }
        let marks = |key: &str| match draft.support.get(key) {
            Some(FieldSupport::SourceNumber { raw, .. }) => {
                Some((raw.contains('$'), raw.contains(['%', '\u{066a}'])))
            }
            _ => None,
        };
        matches!((marks(&self.left), marks(&self.right)), (Some(a), Some(b)) if a != b || a == (true, true))
    }

    pub(super) fn evaluate(&self, draft: &Finding) -> Result<Evaluation, Error> {
        use DerivationOperator::*;
        let invalid = || Error::Finding(FindingIssue::Support);
        let left = draft.facts.get(&self.left).ok_or_else(invalid)?;
        let right = draft.facts.get(&self.right).ok_or_else(invalid)?;
        if left.is_null() || right.is_null() {
            let missing = [(&self.left, left), (&self.right, right)]
                .into_iter()
                .filter(|(_, value)| value.is_null())
                .map(|(name, _)| name.clone())
                .collect();
            return Ok(Evaluation::MissingInput(missing));
        }
        let first = draft.support.get(&self.left).ok_or_else(invalid)?;
        let second = draft.support.get(&self.right).ok_or_else(invalid)?;
        if self.operator == DaysBetween {
            let date = |value: &Value, support: &FieldSupport| {
                if !matches!(support, FieldSupport::Verbatim { .. }) {
                    return Err(invalid());
                }
                NaiveDate::parse_from_str(value.as_str().ok_or_else(invalid)?, "%Y-%m-%d")
                    .map_err(|_| invalid())
            };
            let days = date(right, second)?.signed_duration_since(date(left, first)?);
            return Ok(Evaluation::Value(days.num_days().to_string()));
        }
        // Two field names cannot turn one occurrence into two operands.
        if first == second {
            return Ok(Evaluation::SameSourceNumber);
        }
        if self.incompatible_units(draft) {
            return Ok(Evaluation::IncompatibleUnits);
        }
        let amount = |support: &FieldSupport| {
            let FieldSupport::SourceNumber { raw, .. } = support else {
                return Err(invalid());
            };
            numbers(raw)
                .into_iter()
                .next()
                .filter(|v| v.raw == *raw)
                .ok_or_else(invalid)
        };
        let inputs = [amount(first)?, amount(second)?];
        let operator = match self.operator {
            Add => Operator::Add,
            Subtract => Operator::Subtract,
            Multiply => Operator::Multiply,
            Divide if inputs[1].numerator == "0" => return Ok(Evaluation::ZeroDivisor),
            Divide => Operator::Divide,
            DaysBetween => return Err(invalid()),
        };
        let formula = Formula {
            steps: vec![Step {
                operator,
                arguments: vec![Operand::Input(0), Operand::Input(1)],
            }],
            places: self.places,
        };
        match formula.evaluate(&inputs)?.pop() {
            Some(ResultValue::Decimal { display, .. }) => Ok(Evaluation::Value(match &self.unit {
                Some(unit) => format!("{display} {unit}"),
                None => display,
            })),
            _ => Err(invalid()),
        }
    }
}

impl Finding {
    // Reopening a draft must not keep a result after withholding an operand,
    // or present legacy mixed-unit arithmetic as a checked calculation.
    pub(super) fn withhold_unsupported_outputs(&mut self, request: &Request) {
        for (name, rule) in &request.derived {
            if self.facts.get(name).is_some_and(|value| !value.is_null())
                && (rule.incompatible_units(self)
                    || [&rule.left, &rule.right]
                        .iter()
                        .any(|key| self.facts.get(*key).is_none_or(Value::is_null)))
            {
                self.facts.insert(name.clone(), Value::Null);
                self.support.remove(name);
                self.decision = Decision::Escalate;
            }
        }
    }

    pub(super) fn derive_outputs(&mut self, request: &Request) -> Result<(), Error> {
        for (name, rule) in &request.derived {
            if self.facts.contains_key(name) || self.support.contains_key(name) {
                return Err(Error::Finding(FindingIssue::Fields));
            }
            let value = if let Evaluation::Value(display) = rule.evaluate(self)? {
                self.support
                    .insert(name.clone(), FieldSupport::Derived(rule.clone()));
                Value::String(display)
            } else {
                self.decision = Decision::Escalate;
                Value::Null
            };
            self.facts.insert(name.clone(), value);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
