//! Lower a small arithmetic notation into the same reviewable, source-only steps.
//! This accepts no code, spreadsheet ranges, literal amounts or implicit inputs.
use super::{Choices, Constant, ModelOp, ModelStep, Operator, OutputUnit, Reason};
use openemployee_domain::calculation::MAX_INPUTS;

pub(super) fn compile(source: &str, choices: &Choices) -> Result<Vec<ModelStep>, Reason> {
    if source.len() > 4096 || !source.is_ascii() {
        return Err(Reason::ExpressionSyntax);
    }
    let mut parser = Parser {
        rest: source,
        choices,
        steps: vec![],
        failure: Reason::ExpressionSyntax,
    };
    let result = parser.expression(0, 0).ok_or(parser.failure)?;
    if !parser.rest.trim().is_empty() {
        return Err(Reason::ExpressionSyntax);
    }
    // A direct lookup still needs a step, and must name an actual source.
    if parser.steps.is_empty() {
        if !choices.contains_key(&result) {
            return Err(Reason::UnknownOperand);
        }
        parser
            .push(Operator::Sum, vec![result])
            .ok_or(parser.failure)?;
    }
    Ok(parser.steps)
}

struct Parser<'a> {
    rest: &'a str,
    choices: &'a Choices,
    steps: Vec<ModelStep>,
    failure: Reason,
}

impl<'a> Parser<'a> {
    fn push(&mut self, op: impl Into<ModelOp>, args: Vec<String>) -> Option<String> {
        if self.steps.len() >= 64 {
            self.failure = Reason::StepLimit;
            return None;
        }
        let name = format!("s{}", self.steps.len());
        self.steps.push(ModelStep {
            op: op.into(),
            args,
        });
        Some(name)
    }

    fn take(&mut self, c: char) -> bool {
        if let Some(next) = self.rest.trim_start().strip_prefix(c) {
            self.rest = next;
            true
        } else {
            false
        }
    }

    fn name(&mut self) -> Option<&'a str> {
        let s = self.rest.trim_start();
        let len = s
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'.')
            .count();
        self.rest = &s[len..];
        (len != 0).then_some(&s[..len])
    }

    fn argument(&mut self, depth: u8) -> Option<(Option<&'a str>, String)> {
        let before = self.rest;
        let label = self.name().filter(|_| self.take(':'));
        if label.is_none() {
            self.rest = before;
        }
        Some((label, self.expression(0, depth + 1)?))
    }

    fn atom(&mut self, depth: u8) -> Option<String> {
        if self.take('(') {
            let inside = self.expression(0, depth + 1)?;
            return self.take(')').then_some(inside);
        }
        let name = self.name()?;
        if !self.take('(') {
            // Only the compiler can allocate a reference to an intermediate step.
            if !self.choices.contains_key(name)
                && serde_json::from_value::<Constant>(serde_json::Value::String(name.to_owned()))
                    .is_err()
            {
                self.failure = Reason::UnknownOperand;
                return None;
            }
            return Some(name.to_owned());
        }
        if name == "ABS" {
            let value = self.expression(0, depth + 1)?;
            return self
                .take(')')
                .then(|| self.push(Operator::Absolute, vec![value]))?;
        }
        if matches!(name, "PCT" | "FRAC") {
            let input = self.name()?;
            if !self.choices.contains_key(input) {
                self.failure = Reason::UnknownOperand;
                return None;
            }
            if !self.take(')') {
                return None;
            }
            let scale = if name == "PCT" {
                super::rates::Scale::FromPercent
            } else {
                super::rates::Scale::FromFraction
            };
            return self.push(ModelOp::Rate(scale), vec![input.to_owned()]);
        }
        let output = match name {
            "RATIO" => Some(ModelOp::Output(OutputUnit::Ratio)),
            "PERCENT" => Some(ModelOp::Output(OutputUnit::Percent)),
            "POINTS" => Some(ModelOp::Output(OutputUnit::PercentagePoints)),
            "CHANGE" => Some(ModelOp::Arithmetic(Operator::PercentageChange)),
            "DELTA" => Some(ModelOp::Arithmetic(Operator::Subtract)),
            _ => None,
        };
        if let Some(op) = output {
            let (left, first) = self.argument(depth)?;
            if !self.take(',') {
                return None;
            }
            let (right, second) = self.argument(depth)?;
            if !self.take(')') {
                return None;
            }
            // The reviewed operation always uses part/base or end/start,
            // independent of the order in which the model states the roles.
            let roles = match name {
                "RATIO" | "PERCENT" => ("part", "base"),
                _ => ("end", "start"),
            };
            let arguments = match (left, right) {
                (None, None) if name != "DELTA" => vec![first, second],
                (Some(a), Some(b)) if (a, b) == roles => vec![first, second],
                (Some(a), Some(b)) if (b, a) == roles => vec![second, first],
                _ => return None,
            };
            return self.push(op, arguments);
        }
        let op = match name {
            "SUM" => Operator::Sum,
            "AVERAGE" => Operator::Average,
            "MIN" => Operator::Minimum,
            "MAX" => Operator::Maximum,
            "COUNT" => Operator::Count,
            _ => {
                self.failure = Reason::UnknownFunction;
                return None;
            }
        };
        let list = self.take('[');
        let mut args = Vec::new();
        let mut common = None;
        loop {
            let mut item = self.name()?;
            // Positive, identical scale factors commute with these four
            // aggregates. Keep their inputs as original, distinct cells.
            let factor = if list || op == Operator::Count {
                None
            } else if self.take('*') {
                let mut scale = self.name()?;
                if self.choices.contains_key(scale) {
                    std::mem::swap(&mut item, &mut scale);
                }
                Some((Operator::Multiply, scale))
            } else if self.take('/') {
                Some((Operator::Divide, self.name()?))
            } else {
                None
            };
            if args.is_empty() {
                common = factor;
            }
            if factor != common
                || factor.is_some_and(|(_, c)| {
                    !matches!(c, "hundred" | "thousand" | "million" | "billion")
                })
            {
                return None;
            }
            if args.len() >= MAX_INPUTS || !self.choices.contains_key(item) {
                self.failure = if args.len() >= MAX_INPUTS {
                    Reason::StepLimit
                } else {
                    Reason::UnknownOperand
                };
                return None;
            }
            if (list || factor.is_some()) && args.iter().any(|arg| arg == item) {
                self.failure = Reason::InvalidStep;
                return None;
            }
            args.push(item.to_owned());
            if self.take(if list { ']' } else { ')' }) {
                if list && !self.take(')') {
                    return None;
                }
                break;
            }
            if !self.take(',') {
                return None;
            }
        }
        let result = self.push(op, args)?;
        match common {
            Some((operator, factor)) => self.push(operator, vec![result, factor.to_owned()]),
            None => Some(result),
        }
    }

    fn expression(&mut self, minimum: u8, depth: u8) -> Option<String> {
        if depth > 24 {
            return None;
        }
        let mut left = self.atom(depth)?;
        loop {
            let text = self.rest.trim_start();
            let (precedence, op) = match text.as_bytes().first() {
                Some(b'>' | b'<') => (1, Operator::Greater),
                Some(b'=') => (1, Operator::Equal),
                Some(b'+') => (2, Operator::Add),
                Some(b'-') => (2, Operator::Subtract),
                Some(b'*') => (3, Operator::Multiply),
                Some(b'/') => (3, Operator::Divide),
                _ => break,
            };
            if precedence < minimum {
                break;
            }
            self.rest = &text[1..];
            let right = self.expression(precedence + 1, depth + 1)?;
            let args = if text.starts_with('<') {
                vec![right, left]
            } else {
                vec![left, right]
            };
            left = self.push(op, args)?;
        }
        Some(left)
    }
}
