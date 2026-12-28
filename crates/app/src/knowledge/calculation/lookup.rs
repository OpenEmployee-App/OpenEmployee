//! Exact table questions use the same reviewed arithmetic as manual picks.
use super::*;
use openemployee_domain::calculation::{Constant, Formula, Operand, Operator, Step};
use openemployee_store::{
    Error,
    calculation::{OutputUnit, Selection},
};
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    request_id: Uuid,
    citation_id: Uuid,
    question: String,
    places: u8,
}

fn prefix<'a>(text: &'a str, phrase: &str) -> Option<&'a str> {
    let (start, rest) = text.split_at_checked(phrase.len())?;
    start.eq_ignore_ascii_case(phrase).then_some(rest)
}

// Only compare ordinary amounts automatically. A rate may instead need a
// change in percentage points; unfamiliar unit codes need human review.
const AMOUNT_UNITS: &[&str] = &[
    "USD", "EUR", "GBP", "CAD", "AUD", "NZD", "JPY", "CNY", "INR", "AED", "CHF", "kg", "lb",
    "items", "units", "orders", "hours", "MB", "GB", "TB", "MiB", "GiB",
];

fn points(
    table: &table::Alignment<'_>,
    header: Uuid,
    request: &str,
    places: u8,
) -> Option<Specification> {
    let (measure, periods) = request.rsplit_once(" change from ")?;
    let (from, to) = periods.split_once(" to ")?;
    if from == to {
        return None;
    }
    let mut inputs = Vec::new();
    let mut steps = Vec::new();
    let mut rate = |period: &str| {
        // Establish uniqueness before inspecting units. A second row in
        // another unit is a conflicting observation, not a conversion hint.
        let mut matches = table
            .iter()
            .flat_map(|(id, row)| row.values().map(move |q| (id, q)))
            .filter(|(_, q)| q.measure.eq_ignore_ascii_case(measure) && q.period == period);
        let (id, quantity) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        let source = Operand::Input(inputs.len());
        inputs.push(Selection {
            citation_id: *id,
            offset: quantity.offset,
        });
        let divisor = match quantity.rate? {
            table::Rate::PrintedPercent => return Some(source),
            table::Rate::BarePercent => Constant::Hundred,
            table::Rate::Fraction => Constant::One,
        };
        let normalized = Operand::Step(steps.len());
        steps.push(Step {
            operator: Operator::Divide,
            arguments: vec![source, Operand::Constant(divisor)],
        });
        Some(normalized)
    };
    let current = rate(to)?;
    let prior = rate(from)?;
    let unit = OutputUnit::PercentagePoints;
    let conversion = unit.conversion(steps.len())?;
    steps.push(Step {
        operator: unit.operation(),
        arguments: vec![current, prior],
    });
    steps.push(conversion);
    Some(Specification {
        formula: Formula { places, steps },
        output_unit: Some(unit),
        column_rows: vec![header],
        manifests: vec![],
        inputs,
    })
}

fn plan(rows: &[KnowledgeHit], question: &str, places: u8) -> Option<Specification> {
    let table = table::complete(rows)?;
    let text = question.trim();
    let text = text.strip_suffix('?').unwrap_or(text);
    if let Some(change) = prefix(text, "How many percentage points did ") {
        return points(&table, rows.first()?.citation_id, change, places);
    }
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
            let lookup = prefix(text, "What was ").or_else(|| prefix(text, "What is "))?;
            let (subject, period) = lookup.rsplit_once(" for ")?;
            (subject, None, period)
        };
    let (measure, unit) = subject.rsplit_once(" in ")?;
    let mut inputs = Vec::new();
    let mut steps = Vec::new();
    let mut select = |period: &str| {
        let mut hits = table
            .iter()
            .flat_map(|(citation_id, values)| values.values().map(move |q| (citation_id, q)))
            .filter(|(_, q)| {
                q.measure.eq_ignore_ascii_case(measure) && q.unit == unit && q.period == period
            });
        let (id, quantity) = hits.next()?;
        // A separate symbol might contradict the unit column. Leave
        // currency symbols and percent conversions to explicit review.
        if quantity.marked
            || hits.next().is_some()
            || (from == Some((period, Operator::PercentageChange)) && !quantity.positive)
        {
            return None;
        }
        let source = Operand::Input(inputs.len());
        inputs.push(Selection {
            citation_id: *id,
            offset: quantity.offset,
        });
        let Some(scale) = quantity.scale else {
            return Some(source);
        };
        // Normalize each period independently. The same printed amount
        // can mean thousands in one period and millions in the next.
        let scaled = Operand::Step(steps.len());
        steps.push(Step {
            operator: Operator::Multiply,
            arguments: vec![source, Operand::Constant(scale)],
        });
        Some(scaled)
    };
    let current = select(to)?;
    if let Some((earlier, operator)) = from {
        if earlier == to
            || (operator == Operator::PercentageChange && !AMOUNT_UNITS.contains(&unit))
        {
            return None;
        }
        let prior = select(earlier)?;
        steps.push(Step {
            operator,
            arguments: vec![current, prior],
        });
    } else if steps.is_empty() {
        steps.push(Step {
            operator: Operator::Sum,
            arguments: vec![current],
        });
    }
    Some(Specification {
        formula: Formula { places, steps },
        output_unit: None,
        column_rows: vec![rows.first()?.citation_id],
        manifests: vec![],
        inputs,
    })
}

pub(super) async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(request): Json<Request>,
) -> Result<Json<Review>, ApiError> {
    let human = actor(&store, &headers).await?;
    if request.request_id.is_nil()
        || request.question.trim().is_empty()
        || request.question.len() > 512
        || request.question.chars().any(char::is_control)
        || request.places > 18
    {
        return Err(ApiError::BadInput(
            "Check the question and number of decimal places.",
        ));
    }
    let anchor = store.checked_citation(&human, request.citation_id).await?;
    if let Some(file) = anchor.file
        && (!matches!(file["format"].as_str(), Some("csv" | "tsv"))
            || !file["warnings"].as_array().is_some_and(Vec::is_empty))
    {
        return Err(ApiError::BadInput(
            "Choose a complete CSV or TSV without extraction warnings.",
        ));
    }
    let (rows, more) = store
        .calculation_passages(&human, request.citation_id, None, false)
        .await?;
    if more.is_some() {
        return Err(ApiError::BadInput(
            "Choose a table with at most 64 rows including headings.",
        ));
    }
    if !rows.contains(&anchor.hit) {
        return Err(Error::NotFound.into());
    }
    let specification = plan(&rows, &request.question, request.places).ok_or(ApiError::BadInput(
        "Check the measure, unit, scale and period. Percentage change needs a positive starting amount. For percentage points, label rates as percent or fraction. You can also choose the values manually.",
    ))?;
    let draft = store
        .preview_calculation(&human, request.request_id, specification)
        .await?;
    if draft.columns.len() != draft.evidence.len()
        || draft.columns.values().any(|column| {
            column.citation_id != rows[0].citation_id
                || column.digest != rows[0].digest
                || column.decision_id.is_some()
        })
        || draft
            .evidence
            .iter()
            .any(|item| !rows.contains(&item.passage))
    {
        return Err(Error::NotFound.into());
    }
    Ok(Json(draft))
}
