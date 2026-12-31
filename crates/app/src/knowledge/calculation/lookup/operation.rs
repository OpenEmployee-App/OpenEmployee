//! Compile a complete question into a fixed operation over exact observations.
//! A missing unit in the question requires one unique, matching source unit.
use super::*;

struct Field<'a> {
    measure: &'a str,
    period: &'a str,
}

pub(super) struct Operation<'a> {
    left: Field<'a>,
    right: Option<Field<'a>>,
    unit: Option<&'a str>,
    operator: Operator,
    output: Option<OutputUnit>,
}

fn field<'a>(measure: &'a str, period: &'a str) -> Option<Field<'a>> {
    if measure.is_empty()
        || measure.contains(" in ")
        || measure.contains(" to ")
        || measure.contains(" from ")
        || measure.contains(" for ")
        || !table::period_label(period)
    {
        return None;
    }
    Some(Field { measure, period })
}

pub(super) fn parse(question: &str) -> Option<Operation<'_>> {
    let text = question.trim();
    let text = text.strip_suffix('?').unwrap_or(text);
    let ask = ["What was ", "What is ", "What were ", "Calculate "]
        .into_iter()
        .find_map(|p| prefix(text, p));
    if let Some(query) = ask {
        for (label, operator) in [
            ("the signed change in ", Operator::Subtract),
            ("the signed difference in ", Operator::Subtract),
            ("the percentage change in ", Operator::PercentageChange),
            ("the percent change in ", Operator::PercentageChange),
            ("the growth rate in ", Operator::PercentageChange),
        ] {
            if let Some(change) = prefix(query, label) {
                let (measure, periods) = change.rsplit_once(" from ")?;
                let (start, end) = periods.split_once(" to ")?;
                return Some(Operation {
                    left: field(measure, end)?,
                    right: Some(field(measure, start)?),
                    unit: None,
                    operator,
                    output: None,
                });
            }
        }
        if let Some((subject, period)) = query.rsplit_once(" for ")
            && let Some((measure, unit)) = subject.rsplit_once(" in ")
            && AMOUNT_UNITS.contains(&unit)
        {
            return Some(Operation {
                left: field(measure, period)?,
                right: None,
                unit: Some(unit),
                operator: Operator::Sum,
                output: None,
            });
        }
    }
    let (part, total, period, output) = if let Some(query) = ask {
        let (pair, period) = query.rsplit_once(" in ")?;
        if let Some(ratio) = prefix(pair, "the ratio of ") {
            let (part, total) = ratio.split_once(" to ")?;
            (part, total, period, OutputUnit::Ratio)
        } else {
            let (part, total) = pair.split_once(" as a percentage of ")?;
            (part, total, period, OutputUnit::Percent)
        }
    } else {
        let query =
            prefix(text, "What percentage of ").or_else(|| prefix(text, "What percent of "))?;
        let (pair, period) = query.rsplit_once(" in ")?;
        let (total, part) = pair.split_once(" was ")?;
        (part, total, period, OutputUnit::Percent)
    };
    Some(Operation {
        left: field(part, period)?,
        right: Some(field(total, period)?),
        unit: None,
        operator: output.operation(),
        output: Some(output),
    })
}

// A model proposal for the same question must preserve the field roles
// and reporting period used by an exact local lookup.
pub(in crate::knowledge::calculation) fn share_request(
    question: &str,
) -> Option<(&str, &str, &str, OutputUnit)> {
    let op = parse(question)?;
    let right = op.right?;
    Some((op.left.measure, right.measure, op.left.period, op.output?))
}

// Existing exact lookup forms allow a caller-specified unit. Keep them
// distinct from a unit inferred only when both observations agree.
pub(super) fn explicit(text: &str) -> Option<Operation<'_>> {
    let comparison = prefix(text, "Compare ");
    let (subject, from, to) =
        if let Some(change) = prefix(text, "What was the percentage change in ") {
            let (subject, periods) = change.rsplit_once(" from ")?;
            let (from, to) = periods.split_once(" to ")?;
            (subject, Some((from, Operator::PercentageChange)), to)
        } else if let Some(change) = prefix(text, "How did ") {
            let (subject, periods) = change.rsplit_once(" change from ")?;
            let (from, to) = periods.split_once(" to ")?;
            (subject, Some((from, Operator::Subtract)), to)
        } else {
            let lookup = comparison
                .or_else(|| prefix(text, "What was "))
                .or_else(|| prefix(text, "What is "))?;
            let (subject, period) = lookup.rsplit_once(" for ")?;
            (subject, None, period)
        };
    let (measure, unit) = subject.rsplit_once(" in ")?;
    let (left, right, operator, output) = if comparison.is_some() {
        let (pair, kind) = measure.rsplit_once(" as a ")?;
        let (part, base) = pair.split_once(" to ")?;
        if part.eq_ignore_ascii_case(base) || base.contains(" to ") || pair.contains(" as a ") {
            return None;
        }
        let output = match kind {
            "ratio" => OutputUnit::Ratio,
            "percentage" => OutputUnit::Percent,
            _ => return None,
        };
        (
            Field {
                measure: part,
                period: to,
            },
            Some(Field {
                measure: base,
                period: to,
            }),
            output.operation(),
            Some(output),
        )
    } else if let Some((earlier, operator)) = from {
        if earlier == to {
            return None;
        }
        (
            Field {
                measure,
                period: to,
            },
            Some(Field {
                measure,
                period: earlier,
            }),
            operator,
            None,
        )
    } else {
        (
            Field {
                measure,
                period: to,
            },
            None,
            Operator::Sum,
            None,
        )
    };
    Some(Operation {
        left,
        right,
        unit: Some(unit),
        operator,
        output,
    })
}

impl Operation<'_> {
    pub(super) fn compile(
        &self,
        table: &table::Alignment<'_>,
        header: Uuid,
        places: u8,
    ) -> Option<Specification> {
        let mut inputs = Vec::new();
        let mut steps = Vec::new();
        let mut unit = None;
        let mut pick = |field: &Field<'_>, positive| {
            let mut found = table
                .iter()
                .flat_map(|(id, row)| row.values().map(move |q| (*id, q)))
                .filter(|(_, q)| {
                    q.measure.eq_ignore_ascii_case(field.measure)
                        && q.period == field.period
                        && self.unit.is_none_or(|expected| q.unit == expected)
                });
            let (citation_id, q) = found.next()?;
            if found.next().is_some()
                || q.marked
                || ((self.unit.is_none()
                    || self.output.is_some()
                    || self.operator == Operator::PercentageChange)
                    && !AMOUNT_UNITS.contains(&q.unit))
                || (positive && !q.positive)
                || *unit.get_or_insert(q.unit) != q.unit
            {
                return None;
            }
            let selected = Selection {
                citation_id,
                offset: q.offset,
            };
            if inputs.contains(&selected) {
                return None;
            }
            let operand = Operand::Input(inputs.len());
            inputs.push(selected);
            let Some(scale) = q.scale else {
                return Some(operand);
            };
            let scaled = Operand::Step(steps.len());
            steps.push(Step {
                operator: Operator::Multiply,
                arguments: vec![operand, Operand::Constant(scale)],
            });
            Some(scaled)
        };
        let mut arguments = vec![pick(&self.left, false)?];
        if let Some(right) = &self.right {
            arguments.push(pick(right, self.operator != Operator::Subtract)?);
        }
        if self.right.is_some() || steps.is_empty() {
            steps.push(Step {
                operator: self.operator,
                arguments,
            });
        }
        if let Some(conversion) = self
            .output
            .and_then(|unit| unit.conversion(steps.len() - 1))
        {
            steps.push(conversion);
        }
        Some(Specification {
            inputs,
            formula: Formula { places, steps },
            output_unit: self.output,
            column_rows: vec![header],
            manifests: vec![],
        })
    }
}
