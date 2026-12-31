//! A percentage-point result identifies the output, not the scale in which
//! the source was printed. Make each conversion part of the reviewed steps.
use super::*;

// A point gap compares two rates in the same unit. Neither a relative
// change nor a ratio answers this question, even with the right two inputs.
struct PointRequest<'a> {
    subject: &'a str,
    left: i32,
    right: i32,
    magnitude: bool,
}

fn point_request(text: &str) -> Option<PointRequest<'_>> {
    let text = text.trim();
    let (question, dates) = text
        .strip_suffix(['?', '.'])
        .unwrap_or(text)
        .rsplit_once(" from ")?;
    let (first, last) = dates.split_once(" to ")?;
    let (from, None) = table::annual_heading(first)? else {
        return None;
    };
    let (to, None) = table::annual_heading(last)? else {
        return None;
    };
    let (subject, kind) = if let Some(rest) = question
        .strip_prefix("how many percentage points did ")
        .or_else(|| question.strip_prefix("by how many percentage points did "))
    {
        rest.rsplit_once(' ')?
    } else {
        let rest = ["what was the ", "what is the ", "calculate the "]
            .into_iter()
            .find_map(|prefix| question.strip_prefix(prefix))?;
        let body = rest.strip_prefix("signed ").unwrap_or(rest);
        let (kind, subject) = body
            .strip_prefix("percentage point ")
            .or_else(|| body.strip_prefix("percentage-point "))?
            .split_once(" in ")?;
        if body != rest && kind != "change" {
            return None;
        }
        (subject, kind)
    };
    if from == to
        || subject.is_empty()
        || subject.len() > 96
        || !subject
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, ' ' | '-'))
        || subject.split_whitespace().any(|w| {
            matches!(
                w,
                "and" | "or" | "excluding" | "except" | "per" | "from" | "to" | "versus"
            )
        })
    {
        return None;
    }
    let (left, right, magnitude) = match kind {
        "change" => (to, from, false),
        "fall" | "drop" | "decrease" => (from, to, true),
        "rise" | "increase" => (to, from, true),
        _ => return None,
    };
    Some(PointRequest {
        subject,
        left,
        right,
        magnitude,
    })
}

fn rate_input(arg: Operand, steps: &[Step]) -> Option<usize> {
    match arg {
        Operand::Input(i) => Some(i),
        Operand::Step(i) => {
            let step = steps.get(i)?;
            match (step.operator, step.arguments.as_slice()) {
                (
                    Operator::Divide,
                    [
                        Operand::Input(j),
                        Operand::Constant(Constant::One | Constant::Hundred),
                    ],
                ) => Some(*j),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn point_comparison(
    question: &str,
    spec: &mut Specification,
    rows: &[KnowledgeHit],
) -> bool {
    use openemployee_domain::calculation::{ResultValue, table_cells};
    let lower = question.to_ascii_lowercase();
    let Some(request) = point_request(&lower) else {
        return true;
    };
    // This check concerns directly reported annual rates. A question about
    // rates derived from counts or supplied only in prose stays on its path.
    let columns = Column::for_suggestion(&spec.inputs, rows);
    let Some(header) = columns
        .values()
        .next()
        .and_then(|c| rows.iter().find(|r| r.citation_id == c.citation_id))
    else {
        return !spec.inputs.iter().any(|s| {
            rows.iter().any(|r| {
                r.citation_id == s.citation_id && table_cells(&r.locator, &r.excerpt).is_some()
            })
        });
    };
    let Some(labels) = table_cells(&header.locator, &header.excerpt) else {
        return false;
    };
    if !table::interval_axis(&labels)
        || !labels
            .iter()
            .skip(1)
            .any(|c| table::annual_heading(c.value).is_some())
    {
        return true;
    }
    let mut targets = rows.iter().filter(|r| {
        table_cells(&r.locator, &r.excerpt).is_some_and(|cells| {
            let label = cells[0].value.trim().to_ascii_lowercase();
            label == request.subject
                || label.strip_prefix(request.subject).is_some_and(|s| {
                    matches!(s, " (percent)" | " (percentage)" | " (%)" | " (fraction)")
                })
        })
    });
    let Some(row) = targets.next() else {
        // A rate calculated from two sets of counts has no direct rate row.
        return spec.inputs.len() > 2;
    };
    if !table::annual_matrix(&labels)
        || targets.next().is_some()
        || spec.inputs.len() != 2
        || spec.inputs.iter().any(|s| s.citation_id != row.citation_id)
        || [row, header].iter().any(|r| {
            r.precedence.is_some()
                || r.authority != "record"
                || annual::proposed(&r.title.to_ascii_lowercase())
        })
    {
        return false;
    }
    let steps = &spec.formula.steps;
    let named = spec.output_unit == Some(OutputUnit::PercentagePoints);
    let raw = spec.output_unit.is_none() && steps.len() == 1;
    let expanded = spec.output_unit.is_none()
        && steps.len() == 2
        && steps[1].operator == Operator::Multiply
        && matches!(
            steps[1].arguments.as_slice(),
            [Operand::Step(0), Operand::Constant(Constant::Hundred)]
                | [Operand::Constant(Constant::Hundred), Operand::Step(0)]
        );
    if !(raw || named || expanded) {
        return false;
    }
    let Some(base) = steps.len().checked_sub(if raw { 1 } else { 2 }) else {
        return false;
    };
    let operation = &steps[base];
    let [l, r] = operation.arguments.as_slice() else {
        return false;
    };
    if operation.operator != Operator::Subtract {
        return false;
    }
    let aligned = table::align(rows);
    let Some(fields) = table_cells(&row.locator, &row.excerpt) else {
        return false;
    };
    let mut operands = [*l, *r];
    let mut normalized = steps[..base].to_vec();
    for (arg, year) in operands.iter_mut().zip([request.left, request.right]) {
        let Some(i) = rate_input(*arg, steps) else {
            return false;
        };
        if !columns.get(&i).is_some_and(|c| {
            c.citation_id == header.citation_id
                && table::annual_heading(&c.text).is_some_and(|(y, _)| y == year)
        }) {
            return false;
        }
        let selected = &spec.inputs[i];
        let Some(number) = fields.iter().skip(1).find_map(|cell| {
            let n = cell_amount(cell.value)?;
            (cell.value.trim() == n.raw && cell.offset + n.offset == selected.offset).then_some(n)
        }) else {
            return false;
        };
        let printed = number.raw.contains(['%', '\u{066a}']);
        let scale = aligned
            .get(&row.citation_id)
            .and_then(|m| m.values().find(|q| q.offset == selected.offset))
            .and_then(|q| q.rate);
        if aligned.contains_key(&row.citation_id) && scale.is_none() {
            return false;
        }
        if raw {
            if !matches!(scale, Some(table::Rate::BarePercent)) || printed {
                return false;
            }
        } else if !named {
            // Preserve the equivalent explicit (end-start)*100 form.
            if !printed || !matches!(arg, Operand::Input(_)) {
                return false;
            }
        } else if !printed && matches!(arg, Operand::Input(_)) {
            // Only an explicit Unit column permits a missing input conversion.
            let factor = match scale {
                Some(table::Rate::BarePercent) => Constant::Hundred,
                Some(table::Rate::Fraction) => Constant::One,
                _ => return false,
            };
            normalized.push(Step {
                operator: Operator::Divide,
                arguments: vec![*arg, Operand::Constant(factor)],
            });
            *arg = Operand::Step(normalized.len() - 1);
        }
    }
    if normalized.len() != base {
        if normalized.len() > 62 {
            return false;
        }
        normalized.push(Step {
            operator: Operator::Subtract,
            arguments: operands.to_vec(),
        });
        let Some(conversion) = OutputUnit::PercentagePoints.conversion(normalized.len() - 1) else {
            return false;
        };
        normalized.push(conversion);
        spec.formula.steps = normalized;
    }
    if !request.magnitude {
        return true;
    }
    let values = spec
        .inputs
        .iter()
        .filter_map(|s| complete_numbers(&row.excerpt).find(|n| n.offset == s.offset))
        .collect::<Vec<_>>();
    spec.formula.evaluate(&values).is_ok_and(|results| {
        matches!(
            results.last(),
            Some(ResultValue::Decimal { numerator, .. })
                if numerator != "0" && !numerator.starts_with('-')
        )
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scale {
    FromPercent,
    FromFraction,
}

impl Scale {
    pub(super) fn divisor(self) -> &'static str {
        match self {
            Self::FromPercent => "hundred",
            Self::FromFraction => "one",
        }
    }
}

// A rate name such as "expense ratio" or "utilization" is not a scale.
// Recognize explicit labels only; never treat a different quantity's sign
// or a request for a percentage-point result as a source declaration.
fn label_scale(text: &str) -> Option<Constant> {
    let text = text
        .trim_matches(|c: char| c.is_whitespace() || ":,;()[]".contains(c))
        .to_ascii_lowercase();
    let mut words = text
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '%' | '\u{066a}'))
        .filter(|s| !s.is_empty())
        .rev();
    let scale = match words.next()? {
        "percent" | "percentage" | "%" | "\u{066a}" => Constant::Hundred,
        "fraction" | "fractions" => Constant::One,
        _ => return None,
    };
    (!words.any(|w| {
        matches!(
            w,
            "not"
                | "no"
                | "or"
                | "percent"
                | "percentage"
                | "fraction"
                | "fractions"
                | "%"
                | "\u{066a}"
        )
    }))
    .then_some(scale)
}

fn declared_scale(
    row: &KnowledgeHit,
    number: &openemployee_domain::calculation::Number,
    column: Option<&Column>,
    expected: Constant,
) -> bool {
    let cells = openemployee_domain::calculation::table_cells(&row.locator, &row.excerpt);
    let (text, start, label) = if let Some(cells) = &cells {
        let Some(cell) = cells.iter().find(|c| c.contains(number)) else {
            return false;
        };
        let first = cells[0].value;
        let label = (cell.offset != cells[0].offset && !first.contains(char::is_numeric))
            .then(|| label_scale(first))
            .flatten();
        (cell.value, number.offset - cell.offset, label)
    } else {
        (&row.excerpt[..], number.offset, None)
    };
    let before = &text[..start];
    let after = &text[start + number.raw.len()..];
    let boundary = [';', '\n', '\r', '\t', '|'];
    let prefix = before.rsplit(boundary).next().unwrap_or_default();
    let suffix = after.split(boundary).next().unwrap_or_default();
    if prefix.contains(char::is_numeric) || suffix.contains(char::is_numeric) {
        return false;
    }
    let mut declarations = [
        label,
        column.and_then(|c| label_scale(&c.text)),
        label_scale(prefix),
        label_scale(suffix.trim_end_matches('.')),
    ]
    .into_iter()
    .flatten();
    declarations.next() == Some(expected) && declarations.all(|scale| scale == expected)
}

// Only newly proposed rate conversions use this check. Historical arithmetic
// and submitted manual programs already specify the exact operations.
pub(super) fn grounded(spec: &Specification, rows: &[KnowledgeHit]) -> bool {
    let steps = &spec.formula.steps;
    let [.., base, _conversion] = steps.as_slice() else {
        return true;
    };
    let rates = match spec.output_unit {
        Some(OutputUnit::PercentagePoints) => &base.arguments[..],
        Some(OutputUnit::Percent)
            if matches!(
                base.arguments.as_slice(),
                [_, Operand::Constant(Constant::One)]
            ) =>
        {
            &base.arguments[..1]
        }
        _ => return true,
    };
    let aligned = table::align(rows);
    let columns = Column::for_suggestion(&spec.inputs, rows);
    let original = |index: usize| {
        let selected = spec.inputs.get(index)?;
        let row = rows
            .iter()
            .find(|row| row.citation_id == selected.citation_id)?;
        let number = complete_numbers(&row.excerpt).find(|n| n.offset == selected.offset)?;
        Some((number, row))
    };
    rates.iter().all(|arg| match *arg {
        Operand::Input(index) => {
            original(index).is_some_and(|(n, _)| n.raw.contains(['%', '\u{066a}']))
        }
        Operand::Step(index) => {
            let Some(step) = steps.get(index).filter(|s| s.operator == Operator::Divide) else {
                return false;
            };
            match step.arguments.as_slice() {
                // A printed percent already includes division by one hundred.
                [
                    Operand::Input(i),
                    Operand::Constant(scale @ (Constant::One | Constant::Hundred)),
                ] => original(*i).is_some_and(|(n, row)| {
                    if n.has_unit_mark() {
                        return false;
                    }
                    if let Some(quantities) = aligned.get(&row.citation_id) {
                        let rate = quantities
                            .values()
                            .find(|q| q.offset == n.offset)
                            .and_then(|q| q.rate);
                        return matches!(
                            (rate, scale),
                            (Some(table::Rate::BarePercent), Constant::Hundred)
                                | (Some(table::Rate::Fraction), Constant::One)
                        );
                    }
                    declared_scale(row, &n, columns.get(i), *scale)
                }),
                // A computed fraction (for example fulfilled / requested).
                [
                    Operand::Input(_) | Operand::Step(_),
                    Operand::Input(_) | Operand::Step(_),
                ] => true,
                _ => false,
            }
        }
        Operand::Constant(_) => false,
    })
}
