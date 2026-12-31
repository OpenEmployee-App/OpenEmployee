//! Complete annual ranges use one observation per year, never the endpoints alone.
use super::*;
use openemployee_domain::calculation::{MAX_INPUTS, cell_amount, table_cells};
use openemployee_store::Human;

pub(in crate::knowledge::calculation) struct Interval<'a> {
    pub(in crate::knowledge::calculation) measure: &'a str,
    pub(in crate::knowledge::calculation) years: std::ops::RangeInclusive<i32>,
    operator: Operator,
}

pub(in crate::knowledge::calculation) fn parse(query: &str) -> Option<Interval<'_>> {
    let text = query.trim();
    let text = text.strip_suffix(['?', '.']).unwrap_or(text);
    let rest = ["what is ", "what was ", "what were ", "calculate "]
        .into_iter()
        .find_map(|verb| text.strip_prefix(verb))?;
    let rest = rest.strip_prefix("the ").unwrap_or(rest);
    let (label, subject) = rest.split_once(' ')?;
    let operator = match label {
        "average" => Operator::Average,
        "total" => Operator::Sum,
        _ => return None,
    };
    let subject = subject.strip_prefix("of ").unwrap_or(subject);
    let (measure, years, separator) = if let Some((measure, years)) = subject.rsplit_once(" from ")
    {
        (measure, years, " to ")
    } else {
        let (measure, years) = subject.rsplit_once(" between ")?;
        (measure, years, " and ")
    };
    let (start, end) = years.split_once(separator)?;
    let year = |s: &str| {
        let (n, None) = table::annual_heading(s)? else {
            return None;
        };
        Some(n)
    };
    let (start, end) = (year(start)?, year(end)?);
    if !(1..MAX_INPUTS as i32).contains(&(end - start))
        || measure.trim().is_empty()
        || measure.len() > 128
        || !measure
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, ' ' | '-'))
        || measure.split_whitespace().any(|w| {
            matches!(
                w,
                "and"
                    | "or"
                    | "per"
                    | "excluding"
                    | "except"
                    | "from"
                    | "to"
                    | "rate"
                    | "rates"
                    | "ratio"
                    | "change"
                    | "growth"
                    | "percent"
                    | "percentage"
            )
        })
    {
        return None;
    }
    Some(Interval {
        measure,
        years: start..=end,
        operator,
    })
}

// Check the actual source only after the proposal. An unselected passage can
// invalidate a claim of completeness but must never become model context.
pub(in crate::knowledge::calculation) async fn validate(
    store: &Store,
    human: &Human,
    question: &str,
    draft: &mut Specification,
    rows: &[KnowledgeHit],
) -> Result<bool, Error> {
    let query = question.to_ascii_lowercase();
    let Some(request) = parse(&query) else {
        return Ok(true);
    };
    let mut checked = std::collections::HashSet::new();
    for row in rows {
        if !draft
            .inputs
            .iter()
            .any(|s| s.citation_id == row.citation_id)
            || table_cells(&row.locator, &row.excerpt).is_none()
            || !checked.insert((row.object_id, row.revision, row.binding, row.generation))
        {
            continue;
        }
        let (whole, more) = store
            .calculation_passages(human, row.citation_id, None, false)
            .await?;
        let Some(first) = whole.first() else {
            return Ok(false);
        };
        let Some(labels) = table_cells(&first.locator, &first.excerpt) else {
            continue;
        };
        if !table::interval_axis(&labels) {
            continue;
        }
        if more.is_some()
            || !whole.iter().all(|r| rows.contains(r))
            || !eligible(&whole)
            || table::scaled_title(first)
            || whole.iter().any(|r| r.precedence.is_some())
        {
            return Ok(false);
        }
        let anchor = store.checked_citation(human, row.citation_id).await?;
        if anchor.file.is_some_and(|f| {
            !matches!(f["format"].as_str(), Some("csv" | "tsv"))
                || !f["warnings"].as_array().is_some_and(Vec::is_empty)
        }) {
            return Ok(false);
        }
        let expected = if let Some(table) = table::complete(&whole) {
            request.compile(&table, first.citation_id, draft.formula.places)
        } else {
            request.plain(&whole, draft.formula.places)
        };
        return Ok(expected.is_some_and(|expected| validate_draft(draft, &expected)));
    }
    Ok(true)
}

// A selected model can order the cells differently. Compare occurrences,
// not amounts: an equal number from another row is still the wrong source.
pub(in crate::knowledge::calculation) fn validate_draft(
    draft: &mut Specification,
    expected: &Specification,
) -> bool {
    if draft.output_unit.is_some()
        || draft.inputs.len() != expected.inputs.len()
        || !expected
            .inputs
            .iter()
            .all(|input| draft.inputs.contains(input))
    {
        return false;
    }
    let steps = &mut draft.formula.steps;
    let Some((last, prior)) = steps.split_last() else {
        return false;
    };
    let scale = expected.formula.steps.get(1).map(|s| s.arguments[1]);
    let explicit = last.operator == Operator::Multiply;
    let aggregate = if explicit {
        let Some(factor) = scale else { return false };
        let Some(idx) = prior.len().checked_sub(1) else {
            return false;
        };
        let previous = Operand::Step(idx);
        if last.arguments != [previous, factor] && last.arguments != [factor, previous] {
            return false;
        }
        prior
    } else {
        steps.as_slice()
    };
    let wanted = &expected.formula.steps[0];
    if !explicit
        && scale.is_some()
        && wanted.operator == Operator::Sum
        && adds_once(aggregate, expected.inputs.len(), scale)
    {
        return true;
    }
    if aggregate != std::slice::from_ref(wanted)
        && !(wanted.operator == Operator::Sum && adds_once(aggregate, expected.inputs.len(), None))
    {
        return false;
    }
    if !explicit && let Some(factor) = scale {
        if steps.len() >= 64 {
            return false;
        }
        steps.push(Step {
            operator: Operator::Multiply,
            arguments: vec![Operand::Step(steps.len() - 1), factor],
        });
    }
    true
}

// An addition tree is a sum only if every amount and intermediate is used
// exactly once. Count edges instead of expanding repeated subexpressions.
fn adds_once(steps: &[Step], count: usize, factor: Option<Operand>) -> bool {
    if steps.len() + 1 != count * if factor.is_some() { 2 } else { 1 } {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    steps.iter().enumerate().all(|(index, step)| {
        if step.operator == Operator::Multiply {
            let ([Operand::Input(i), f] | [f, Operand::Input(i)]) = step.arguments.as_slice()
            else {
                return false;
            };
            return Some(*f) == factor && *i < count && seen.insert(Operand::Input(*i));
        }
        step.operator == Operator::Add
            && step.arguments.len() == 2
            && step.arguments.iter().all(|&a| {
                seen.insert(a)
                    && match a {
                        Operand::Input(i) => factor.is_none() && i < count,
                        Operand::Step(i) => i < index,
                        Operand::Constant(_) => false,
                    }
            })
    })
}

pub(super) fn eligible(rows: &[KnowledgeHit]) -> bool {
    rows.iter().all(|r| {
        r.authority == "record"
            && !r.title.split(|c: char| !c.is_alphabetic()).any(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "forecast"
                        | "forecasts"
                        | "forecasted"
                        | "projection"
                        | "projections"
                        | "projected"
                        | "budgeted"
                        | "planned"
                        | "estimated"
                )
            })
    })
}

impl Interval<'_> {
    // A plain statement can establish the positions for an aggregate without
    // inventing a currency or enabling the separate, typed local lookup.
    fn plain(self, rows: &[KnowledgeHit], places: u8) -> Option<Specification> {
        let first = rows.first()?;
        let labels = table_cells(&first.locator, &first.excerpt)?;
        let scale = table::interval_scale(&labels)?;
        let mut found = None;
        for (i, row) in rows.iter().enumerate() {
            let fields = table_cells(&row.locator, &row.excerpt)?;
            if fields.len() != labels.len() || fields[0].address != format!("A{}", i + 1) {
                return None;
            }
            if i != 0 && fields[0].value.trim().eq_ignore_ascii_case(self.measure) {
                if found.is_some() {
                    return None;
                }
                found = Some((row.citation_id, fields));
            }
        }
        let (citation_id, fields) = found?;
        let mut inputs = Vec::new();
        let mut marked = None;
        for year in self.years.clone() {
            let i = labels.iter().skip(1).position(|field| {
                table::annual_heading(field.value).is_some_and(|(y, _)| y == year)
            })? + 1;
            let cell = &fields[i];
            let n = cell_amount(cell.value)?;
            if cell.value.trim() != n.raw
                || n.raw.contains(['%', '\u{066a}'])
                || *marked.get_or_insert(n.has_unit_mark()) != n.has_unit_mark()
            {
                return None;
            }
            inputs.push(Selection {
                citation_id,
                offset: cell.offset + n.offset,
            });
        }
        Some(self.aggregate(inputs, Some(scale), vec![first.citation_id], places))
    }

    pub(super) fn compile(
        self,
        table: &table::Alignment<'_>,
        header: Uuid,
        places: u8,
    ) -> Option<Specification> {
        let mut inputs = Vec::new();
        let mut unit = None;
        let mut scale = None;
        for year in self.years.clone() {
            let label = year.to_string();
            let mut appearances = table
                .iter()
                .flat_map(|(id, cells)| cells.values().map(move |q| (*id, q)))
                .filter(|(_, q)| q.measure.eq_ignore_ascii_case(self.measure) && q.period == label);
            let (citation_id, q) = appearances.next()?;
            if appearances.next().is_some()
                || q.marked
                || !AMOUNT_UNITS.contains(&q.unit)
                || *unit.get_or_insert(q.unit) != q.unit
                || *scale.get_or_insert(q.scale) != q.scale
            {
                return None;
            }
            inputs.push(Selection {
                citation_id,
                offset: q.offset,
            });
        }
        Some(self.aggregate(inputs, scale?, vec![header], places))
    }

    pub(in crate::knowledge::calculation) fn aggregate(
        self,
        inputs: Vec<Selection>,
        scale: Option<Constant>,
        column_rows: Vec<Uuid>,
        places: u8,
    ) -> Specification {
        let mut steps = vec![Step {
            operator: self.operator,
            arguments: (0..inputs.len()).map(Operand::Input).collect(),
        }];
        if let Some(factor) = scale.filter(|s| *s != Constant::One) {
            steps.push(Step {
                operator: Operator::Multiply,
                arguments: vec![Operand::Step(0), Operand::Constant(factor)],
            });
        }
        Specification {
            inputs,
            formula: Formula { places, steps },
            output_unit: None,
            manifests: vec![],
            column_rows,
        }
    }
}
