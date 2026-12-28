//! A percentage-point result identifies the output, not the scale in which
//! the source was printed. Make each conversion part of the reviewed steps.
use super::*;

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
