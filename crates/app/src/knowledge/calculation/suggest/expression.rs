//! Lower a small arithmetic notation into the same reviewable, source-only steps.
//! This accepts no code, spreadsheet ranges, literal amounts or implicit inputs.
use super::{Choices, Constant, ModelOp, ModelStep, Operator, OutputUnit};
use openemployee_domain::calculation::MAX_INPUTS;

pub(super) fn compile(source: &str, choices: &Choices) -> Option<Vec<ModelStep>> {
    if source.len() > 4096 || !source.is_ascii() {
        return None;
    }
    let mut parser = Parser {
        rest: source,
        choices,
        steps: vec![],
    };
    let result = parser.expression(0, 0)?;
    if !parser.rest.trim().is_empty() {
        return None;
    }
    // A direct lookup still needs a step, and must name an actual source.
    if parser.steps.is_empty() {
        if !choices.contains_key(&result) {
            return None;
        }
        parser.push(Operator::Sum, vec![result])?;
    }
    Some(parser.steps)
}

struct Parser<'a> {
    rest: &'a str,
    choices: &'a Choices,
    steps: Vec<ModelStep>,
}

impl<'a> Parser<'a> {
    fn push(&mut self, op: impl Into<ModelOp>, args: Vec<String>) -> Option<String> {
        if self.steps.len() >= 64 {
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

    fn atom(&mut self, depth: u8) -> Option<String> {
        if self.take('(') {
            let inside = self.expression(0, depth + 1)?;
            return self.take(')').then_some(inside);
        }
        let name = self.name()?;
        if !self.take('(') {
            // Only the compiler can allocate a reference to an intermediate step.
            return (self.choices.contains_key(name)
                || serde_json::from_value::<Constant>(serde_json::Value::String(name.to_owned()))
                    .is_ok())
            .then(|| name.to_owned());
        }
        if matches!(name, "PCT" | "FRAC") {
            let input = self.name()?;
            if !self.choices.contains_key(input) || !self.take(')') {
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
            _ => None,
        };
        if let Some(op) = output {
            let first = self.expression(0, depth + 1)?;
            if !self.take(',') {
                return None;
            }
            let second = self.expression(0, depth + 1)?;
            if !self.take(')') {
                return None;
            }
            return self.push(op, vec![first, second]);
        }
        let op = match name {
            "SUM" => Operator::Sum,
            "AVERAGE" => Operator::Average,
            "MIN" => Operator::Minimum,
            "MAX" => Operator::Maximum,
            "COUNT" => Operator::Count,
            _ => return None,
        };
        let mut args = Vec::new();
        loop {
            let item = self.name()?;
            if args.len() >= MAX_INPUTS || !self.choices.contains_key(item) {
                return None;
            }
            args.push(item.to_owned());
            if self.take(')') {
                break;
            }
            if !self.take(',') {
                return None;
            }
        }
        self.push(op, args)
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
