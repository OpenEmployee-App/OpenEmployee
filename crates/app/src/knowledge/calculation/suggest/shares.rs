//! Check a direct share against the requested period and both named rows.
use super::*;
use openemployee_domain::calculation::table_cells;

pub(super) fn consistent(question: &str, plan: &Specification, rows: &[KnowledgeHit]) -> bool {
    let Some((part, total, period, unit)) = lookup::share_request(question) else {
        return true;
    };
    // Never infer heading authority from a number that happens to look
    // like a year. The label must belong to this exact revision and grant.
    let columns = Column::for_suggestion(&plan.inputs, rows);
    // Two different statements can have different scales. Only a single
    // shared caption cancels out; cross-report checks run separately.
    let one_statement = columns.len() == plan.inputs.len()
        && columns
            .get(&0)
            .is_some_and(|first| columns.values().all(|c| c.citation_id == first.citation_id));
    let mut matched = 0;
    let mut source = None;
    for (index, selected) in plan.inputs.iter().enumerate() {
        let Some(column) = columns.get(&index) else {
            continue;
        };
        let Some(header) = rows.iter().find(|r| r.citation_id == column.citation_id) else {
            continue;
        };
        let Some(labels) = table_cells(&header.locator, &header.excerpt) else {
            continue;
        };
        let measure_axis = table::measure_axis(&labels);
        let named = measure_axis && labels[1..].iter().all(|c| table::period_label(c.value));
        let financial = one_statement && !measure_axis && table::interval_axis(&labels);
        if !named && !financial {
            continue;
        }
        if financial && !table::annual_matrix(&labels) {
            return false;
        }
        let Some(row) = rows.iter().find(|r| r.citation_id == selected.citation_id) else {
            return false;
        };
        let Some(fields) = table_cells(&row.locator, &row.excerpt) else {
            return false;
        };
        let label = fields[0].value.trim();
        matched += 1;
        let mut seen = BTreeSet::new();
        let same_period = column.text.trim() == period
            || (financial
                && table::annual_heading(&column.text)
                    .is_some_and(|(year, _)| period == year.to_string()));
        if !labels[1..].iter().all(|c| seen.insert(c.value.trim()))
            || !same_period
            || part.eq_ignore_ascii_case(total)
            || *source.get_or_insert(column.citation_id) != column.citation_id
            || !label.eq_ignore_ascii_case(if index == 0 { part } else { total })
        {
            return false;
        }
    }
    if matched == 0 {
        return true;
    }
    let Some(first) = plan.formula.steps.first() else {
        return false;
    };
    matched == 2
        && plan.inputs.len() == 2
        && plan.output_unit == Some(unit)
        && first.operator == Operator::Divide
        && first.arguments == [Operand::Input(0), Operand::Input(1)]
        && plan.formula.steps.len() == if unit == OutputUnit::Percent { 2 } else { 1 }
}

// For a unit-bearing table, the column over an amount can be "Value"
// rather than a year. Resolve the complete authorized table after selection;
// omitted rows can disprove uniqueness but cannot become model context.
pub(super) async fn typed(
    store: &Store,
    human: &openemployee_store::Human,
    question: &str,
    plan: &Specification,
    rows: &[KnowledgeHit],
) -> Result<bool, Error> {
    let Some((_, _, _, unit)) = lookup::share_request(question) else {
        return Ok(true);
    };
    let Some(anchor) = rows.iter().find(|row| {
        plan.inputs
            .first()
            .is_some_and(|input| input.citation_id == row.citation_id)
    }) else {
        return Ok(true);
    };
    if table_cells(&anchor.locator, &anchor.excerpt).is_none() {
        return Ok(true);
    }
    // Mixed statements use the separate cross-document scale checks.
    if plan.inputs.iter().any(|input| {
        !rows
            .iter()
            .any(|row| row.citation_id == input.citation_id && row.object_id == anchor.object_id)
    }) {
        return Ok(true);
    }
    let (whole, more) = store
        .calculation_passages(human, anchor.citation_id, None, false)
        .await?;
    let Some(first) = whole.first() else {
        return Ok(false);
    };
    if !table_cells(&first.locator, &first.excerpt).is_some_and(|fields| table::unit_axis(&fields))
    {
        return Ok(true);
    }
    if more.is_some()
        || !whole
            .iter()
            .all(|r| rows.contains(r) && r.authority == "record")
        || store
            .checked_citation(human, anchor.citation_id)
            .await?
            .file
            .is_some_and(|f| {
                !matches!(f["format"].as_str(), Some("csv" | "tsv"))
                    || !f["warnings"].as_array().is_some_and(Vec::is_empty)
            })
    {
        return Ok(false);
    }
    let Some(expected) = lookup::plan(&whole, question, plan.formula.places) else {
        return Ok(false);
    };
    Ok(quotient(&expected, unit).is_some_and(|pair| quotient(plan, unit) == Some(pair)))
}

// Match occurrences and the *relative* power of ten. A common scale may
// cancel, and either leg may be converted, but no expression is rewritten.
fn quotient(plan: &Specification, unit: OutputUnit) -> Option<(&Selection, &Selection, i16)> {
    if plan.inputs.len() != 2 || plan.output_unit != Some(unit) {
        return None;
    }
    unit.check(&plan.formula).ok()?;
    let terms = plan
        .formula
        .steps
        .len()
        .checked_sub(if unit == OutputUnit::Percent { 2 } else { 1 })?;
    let (previous, tail) = plan.formula.steps.split_at(terms);
    let [a, b] = tail.first()?.arguments.as_slice() else {
        return None;
    };
    if previous.len()
        != [a, b]
            .iter()
            .filter(|op| matches!(op, Operand::Step(_)))
            .count()
    {
        return None;
    }
    let term = |op: &Operand| {
        use Operand::{Constant as Factor, Input, Step};
        let (i, power) = match *op {
            Input(i) => (i, 0),
            Step(i) => {
                let conversion = previous.get(i)?;
                let (k, c, sign) = match (conversion.operator, conversion.arguments.as_slice()) {
                    (Operator::Multiply, [Input(k), Factor(c)] | [Factor(c), Input(k)]) => {
                        (*k, *c, 1)
                    }
                    (Operator::Divide, [Input(k), Factor(c)]) => (*k, *c, -1),
                    _ => return None,
                };
                let power = match c {
                    Constant::One => 0,
                    Constant::Hundred => 2,
                    Constant::Thousand => 3,
                    Constant::Million => 6,
                    Constant::Billion => 9,
                    _ => return None,
                };
                (k, sign * power)
            }
            _ => return None,
        };
        Some((plan.inputs.get(i)?, power))
    };
    let (part, l) = term(a)?;
    let (total, r) = term(b)?;
    (part != total).then_some((part, total, l - r))
}
