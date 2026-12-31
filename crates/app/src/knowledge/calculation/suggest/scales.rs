//! Compare declared units and scales without guessing conversions from values.
use super::*;
pub(super) mod money;

#[derive(Clone, Debug, PartialEq)]
struct Scale {
    unit: String,
    power: i16,
}

fn scale(text: &str, exact: bool) -> Option<Scale> {
    let mut words = text.split_ascii_whitespace();
    let first = words.next()?.to_ascii_lowercase();
    let power = match first.as_str() {
        "thousand" | "thousands" => 3,
        "million" | "millions" => 6,
        "billion" | "billions" => 9,
        _ => 0,
    };
    let value = if power == 0 {
        first
    } else {
        let mut unit = words.next()?;
        if unit.eq_ignore_ascii_case("of") {
            unit = words.next()?;
        }
        unit.to_ascii_lowercase()
    };
    let unit = match value.trim_end_matches([',', '.', ';', ')', ']']) {
        "litres" => "liters",
        "euros" => "eur",
        unit => unit,
    };
    // Reporting headers use either "millions of EUR" or "EUR millions".
    // Only accept a complete trailing scale, never a currency conversion.
    if power == 0 && money::currency(unit) {
        let mut tail = words.clone();
        let mut next = tail.next();
        if next.is_some_and(|word| word.eq_ignore_ascii_case("in")) {
            next = tail.next();
        }
        if let Some(word) = next {
            let factor = match word
                .trim_end_matches([',', '.', ';', ')', ']'])
                .to_ascii_lowercase()
                .as_str()
            {
                "thousand" | "thousands" => Some(3),
                "million" | "millions" => Some(6),
                "billion" | "billions" => Some(9),
                _ => None,
            };
            if let Some(power) = factor {
                return tail.next().is_none().then(|| Scale {
                    unit: unit.to_owned(),
                    power,
                });
            }
        }
    }
    if !matches!(
        unit,
        "units"
            | "shares"
            | "dollars"
            | "usd"
            | "eur"
            | "gbp"
            | "cad"
            | "aud"
            | "nzd"
            | "jpy"
            | "cny"
            | "inr"
            | "aed"
            | "chf"
            | "liters"
            | "kwh"
            | "kg"
            | "lb"
            | "hours"
            | "tons"
            | "tonnes"
    ) || words
        .next()
        .is_some_and(|s| exact || s.eq_ignore_ascii_case("per"))
    {
        return None;
    }
    Some(Scale {
        unit: unit.to_owned(),
        power,
    })
}

// Only a named measure with a complete unit suffix can qualify other
// cells in its row. In particular, a bare first cell can be a data value.
fn row_scale(
    row: &KnowledgeHit,
    column: &Column,
    rows: &[KnowledgeHit],
    offset: usize,
) -> Option<Scale> {
    use openemployee_domain::calculation::table_cells;
    let header = rows.iter().find(|r| r.citation_id == column.citation_id)?;
    let labels = table_cells(&header.locator, &header.excerpt)?;
    let axis = labels[0].value.split_ascii_whitespace().next_back()?;
    // Rates and identifiers can sit beside monetary or physical amounts.
    let heading = column.text.trim();
    if heading.is_empty()
        || heading.contains(['%', '\u{066a}', '/'])
        || heading.split(|c: char| !c.is_alphabetic()).any(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "code"
                    | "id"
                    | "identifier"
                    | "per"
                    | "percent"
                    | "percentage"
                    | "fraction"
                    | "ratio"
                    | "rate"
                    | "scale"
            )
        })
    {
        return None;
    }
    if !matches!(
        axis.to_ascii_lowercase().as_str(),
        "measure" | "metric" | "account" | "item" | "category" | "product" | "service"
    ) {
        return None;
    }
    let fields = table_cells(&row.locator, &row.excerpt)?;
    let cell = fields
        .iter()
        .skip(1)
        .find(|c| (c.offset..c.offset + c.value.len()).contains(&offset))?;
    let amount = cell_amount(cell.value)?;
    if cell.offset + amount.offset != offset {
        return None;
    }
    let label = fields[0].value.trim();
    let (name, declared) = if let Some(body) = label.strip_suffix(')') {
        body.rsplit_once('(')?
    } else if let Some(body) = label.strip_suffix(']') {
        body.rsplit_once('[')?
    } else {
        label.rsplit_once([',', ':'])?
    };
    if !name.contains(char::is_alphabetic)
        || !name
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, ' ' | '-' | '&' | '\''))
        || !declared
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == ' ')
    {
        return None;
    }
    if let Some(power) = caption(declared) {
        return Some(Scale {
            unit: "dollars".into(),
            power,
        });
    }
    scale(declared, true)
}

fn source(
    selection: &Selection,
    column: Option<&Column>,
    rows: &[KnowledgeHit],
    aligned: &table::Alignment<'_>,
) -> Result<Option<Scale>, ()> {
    let row = rows
        .iter()
        .find(|row| row.citation_id == selection.citation_id)
        .ok_or(())?;
    let number = complete_numbers(&row.excerpt)
        .find(|n| n.offset == selection.offset)
        .ok_or(())?;
    if number.raw.contains(['%', '\u{066a}']) {
        return Ok(None);
    }
    let quantity = aligned
        .get(&selection.citation_id)
        .and_then(|fields| fields.values().find(|q| q.offset == selection.offset));
    let typed = quantity.and_then(|q| {
        let mut mark = scale(q.unit, false)?;
        if let Some(factor) = q.scale {
            mark.power += power(factor);
        }
        Some(mark)
    });
    let end = number.offset + number.raw.len();
    let suffix = row.excerpt[end..]
        .split(['\t', '\n', '\r', '|'])
        .next()
        .and_then(|s| scale(s, false));
    let heading = column
        .and_then(|c| c.text.rsplit([',', '(', '[', ':']).next())
        .and_then(|s| scale(s, false));
    if let Some(mark) = column.and_then(|c| row_scale(row, c, rows, selection.offset)) {
        let dollars =
            number.raw.contains('$') || row.excerpt[..number.offset].trim_end().ends_with('$');
        if dollars
            && !matches!(
                mark.unit.as_str(),
                "dollars" | "usd" | "cad" | "aud" | "nzd"
            )
            || (quantity.is_some() && typed.is_none())
            || [typed, suffix, heading]
                .into_iter()
                .flatten()
                .any(|s| s != mark)
        {
            return Err(());
        }
        return Ok(Some(mark));
    }
    Ok(if quantity.is_some() {
        typed
    } else {
        suffix.or(heading)
    })
}

fn power(c: Constant) -> i16 {
    match c {
        Constant::Hundred => 2,
        Constant::Thousand => 3,
        Constant::Million => 6,
        Constant::Billion => 9,
        _ => 0,
    }
}

pub(super) fn compatible(plan: &Specification, rows: &[KnowledgeHit]) -> bool {
    let columns = Column::for_suggestion(&plan.inputs, rows);
    let aligned = table::dimensions(rows);
    let inputs = plan
        .inputs
        .iter()
        .enumerate()
        .map(|(i, s)| source(s, columns.get(&i), rows, &aligned))
        .collect::<Result<Vec<_>, _>>();
    inputs.and_then(|marks| trace(plan, &marks)).is_ok()
}

pub(super) fn dollar_power(plan: &Specification, powers: Vec<i16>) -> Result<Option<i16>, ()> {
    let inputs = powers
        .into_iter()
        .map(|power| {
            Some(Scale {
                unit: "$".into(),
                power,
            })
        })
        .collect::<Vec<_>>();
    trace(plan, &inputs).map(|scale| scale.map(|s| s.power))
}

fn trace(plan: &Specification, inputs: &[Option<Scale>]) -> Result<Option<Scale>, ()> {
    use Operator::*;
    let mut derived: Vec<Option<Scale>> = Vec::new();
    for (index, step) in plan.formula.steps.iter().enumerate() {
        let get = |arg: &Operand| match arg {
            Operand::Input(i) => inputs.get(*i)?.clone(),
            Operand::Step(i) => derived.get(*i)?.clone(),
            Operand::Constant(_) => None,
        };
        // A bare quotient can be a price per item. An explicit ratio must
        // compare like amounts, with a final conversion only for percent.
        let share = match plan.output_unit {
            Some(OutputUnit::Percent) => index + 2 == plan.formula.steps.len(),
            Some(OutputUnit::Ratio) => index + 1 == plan.formula.steps.len(),
            _ => false,
        };
        let result = match (step.operator, step.arguments.as_slice()) {
            (Absolute, [value]) => get(value),
            (Multiply | Divide, [value, Operand::Constant(c)])
            | (Multiply, [Operand::Constant(c), value]) => get(value).map(|mut s| {
                s.power += if step.operator == Divide {
                    power(*c)
                } else {
                    -power(*c)
                };
                s
            }),
            (op, args)
                if share
                    || matches!(
                        op,
                        Add | Subtract
                            | Sum
                            | Average
                            | Maximum
                            | Minimum
                            | Equal
                            | Greater
                            | RelativeChange
                            | PercentageChange
                    ) =>
            {
                let mut known = args.iter().filter_map(get);
                if let Some(first) = known.next()
                    && known.any(|mark| mark != first)
                {
                    return Err(());
                }
                let first = args.first().and_then(get);
                first.filter(|s| args.iter().all(|arg| get(arg).as_ref() == Some(s)))
            }
            _ => None,
        };
        derived.push(result);
    }
    Ok(derived.pop().flatten())
}

// A top-left scale belongs to one authenticated statement. It is not a
// licence to infer dollar units for a different document or a local exception.
pub(super) fn caption(text: &str) -> Option<i16> {
    let text = text.trim();
    let text = text
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(text);
    match text.trim().to_ascii_lowercase().as_str() {
        "dollars in thousands" | "thousands of dollars" => Some(3),
        "dollars in millions" | "millions of dollars" => Some(6),
        "dollars in billions" | "billions of dollars" => Some(9),
        _ => None,
    }
}

pub(super) fn valid_record(row: &KnowledgeHit) -> bool {
    row.authority == "record"
        && row.precedence.is_none()
        && !annual::proposed(&row.title.to_ascii_lowercase())
        && !display::qualified(row)
        && !row.title.split(|c: char| !c.is_alphabetic()).any(|word| {
            matches!(
                word.to_ascii_lowercase().trim_end_matches('s'),
                "thousand" | "million" | "billion" | "eur" | "euro" | "gbp" | "jpy" | "yen"
            )
        })
}

struct Amount {
    selection: Selection,
    power: i16,
    positive: bool,
}

enum Observation {
    Unique(Amount),
    Conflicting,
}

enum RowClaim {
    Unrelated,
    Exact(Amount),
}

fn observation(name: &str, period: &str, rows: &[KnowledgeHit]) -> Option<Observation> {
    use openemployee_domain::calculation::table_cells;
    let claim = |row: &KnowledgeHit| -> Option<RowClaim> {
        let (number, power) = if let Some(fields) = table_cells(&row.locator, &row.excerpt) {
            if !fields[0].value.trim().eq_ignore_ascii_case(name) {
                return Some(RowClaim::Unrelated);
            }
            let label = Selection {
                citation_id: row.citation_id,
                offset: fields[0].offset,
            };
            let column = Column::for_suggestion(&[label], rows).remove(&0)?;
            let header = rows.iter().find(|r| r.citation_id == column.citation_id)?;
            let labels = table_cells(&header.locator, &header.excerpt)?;
            let Some(i) = labels.iter().position(|c| c.value.trim() == period) else {
                return Some(RowClaim::Unrelated);
            };
            if !valid_record(header) || !table::annual_matrix(&labels) || i == 0 {
                return None;
            }
            let cell = fields.get(i)?;
            let mut n = cell_amount(cell.value)?;
            if cell.value.trim() != n.raw || n.raw.contains(['%', '\u{066a}']) {
                return None;
            }
            n.offset += cell.offset;
            (n, caption(labels[0].value)?)
        } else {
            let text = row.excerpt.strip_suffix('.').unwrap_or(&row.excerpt);
            let lower = text.to_ascii_lowercase();
            if !lower.contains(name) || !lower.contains(period) {
                return Some(RowClaim::Unrelated);
            }
            let (n, p) =
                complete_numbers(text).find_map(|n| display::printed(text, &n).map(|p| (n, p)))?;
            // Bind a whole reported statement, not a year in the next
            // sentence or an adjacent amount's currency or scale.
            let before = lower[..n.offset].trim_end();
            let subject = before.strip_suffix('$').unwrap_or(before).trim_end();
            let subject = [
                " was",
                " were",
                " totaled",
                " totalled",
                " amounted to",
                ":",
            ]
            .into_iter()
            .find_map(|ending| subject.strip_suffix(ending))?;
            let scale = match p {
                3 => "thousand",
                6 => "million",
                9 => "billion",
                _ => return None,
            };
            let suffix = lower[n.offset + n.raw.len()..]
                .strip_prefix(' ')?
                .strip_prefix(scale)?;
            let (metric, date) = match subject.strip_prefix("in ") {
                Some(prefix) if suffix.is_empty() => {
                    let (date, metric) = prefix.split_once(", ")?;
                    (metric, date)
                }
                None => (subject, suffix.strip_prefix(" in ")?),
                _ => return None,
            };
            if date != period {
                // Do not accept a double statement as a single date.
                table::annual_heading(date)?;
                return Some(RowClaim::Unrelated);
            }
            if metric != name {
                return Some(RowClaim::Unrelated);
            }
            (n, p)
        };
        if !valid_record(row) {
            return None;
        }
        Some(RowClaim::Exact(Amount {
            selection: Selection {
                citation_id: row.citation_id,
                offset: number.offset,
            },
            power,
            positive: number.numerator != "0" && !number.numerator.starts_with('-'),
        }))
    };
    let mut found = None;
    let mut unresolved = false;
    for row in rows {
        match claim(row) {
            Some(RowClaim::Unrelated) => (),
            Some(RowClaim::Exact(_)) if found.is_some() => return Some(Observation::Conflicting),
            Some(RowClaim::Exact(amount)) => found = Some(Observation::Unique(amount)),
            // An unclear mention still prevents a unique match. Continue
            // looking for a second definite claim regardless of row order.
            None => unresolved = true,
        }
    }
    if unresolved { None } else { found }
}

// A proposal may already have converted either input. Follow only a single
// named conversion immediately on the original occurrence, in either order.
fn operand_scale(arg: Operand, amount: &Amount, plan: &Specification) -> Option<i16> {
    use Operand::{Constant as Factor, Input, Step};
    let (index, shift) = match arg {
        Input(i) => (i, 0),
        Step(i) => {
            let s = plan.formula.steps.get(i)?;
            let (idx, factor, sign) = match (s.operator, s.arguments.as_slice()) {
                (Operator::Multiply, [Input(k), Factor(c)] | [Factor(c), Input(k)]) => (*k, *c, -1),
                (Operator::Divide, [Input(k), Factor(c)]) => (*k, *c, 1),
                _ => return None,
            };
            if power(factor) < 3 {
                return None;
            }
            (idx, sign * power(factor))
        }
        _ => return None,
    };
    (plan.inputs.get(index)? == &amount.selection).then_some(amount.power + shift)
}

/// Two separately published reports can use different dollar powers. For a
/// named direct comparison require the two original observations and make any
/// missing scale step visible in the draft before approval. A bare quotient
/// is never silently converted into a ratio or an amount.
pub(super) fn monetary_comparison(
    question: &str,
    plan: &mut Specification,
    rows: &[KnowledgeHit],
) -> bool {
    use openemployee_domain::calculation::table_cells;
    let text = question.to_ascii_lowercase();
    let (part, total, when, base, unit) = if let Some((a, b, date, unit)) =
        lookup::share_request(&text)
    {
        (a, b, date, date, Some(unit))
    } else if let Some((measure, from, to, Operator::PercentageChange)) = annual::request(&text) {
        (measure, measure, to, from, None)
    } else {
        return true;
    };
    // Scope comes from the supplied reports, not just the model's proposed
    // inputs. Repeating one amount must not bypass a distinct reported base.
    let mut sources = rows.iter().map(|r| (r.collection_id, r.object_id));
    let Some(first) = sources.next() else {
        return true;
    };
    if sources.all(|s| s == first) {
        return true;
    }
    let document = |s: &Selection| {
        rows.iter()
            .find(|r| r.citation_id == s.citation_id)
            .map(|r| (r.collection_id, r.object_id))
    };
    // A second reported value is a conflict, not missing context. Never let
    // a proposal bypass it by switching to two cells in a single report.
    let pair = (
        observation(part, when, rows),
        observation(total, base, rows),
    );
    if matches!(
        pair,
        (Some(Observation::Conflicting), _) | (_, Some(Observation::Conflicting))
    ) {
        return false;
    }
    let (Some(Observation::Unique(left)), Some(Observation::Unique(right))) = pair else {
        // Only withhold an unresolved pair when a cross-document proposal
        // actually relies on a monetary statement or a printed dollar scale.
        let Some(origin) = plan.inputs.first().and_then(document) else {
            return true;
        };
        if plan.inputs.iter().all(|s| document(s) == Some(origin)) {
            return true;
        }
        let columns = Column::for_suggestion(&plan.inputs, rows);
        return !plan.inputs.iter().any(|s| {
            rows.iter().any(|row| {
                row.citation_id == s.citation_id
                    && table_cells(&row.locator, &row.excerpt).is_none()
                    && complete_numbers(&row.excerpt).any(|n| {
                        n.offset == s.offset && display::printed(&row.excerpt, &n).is_some()
                    })
            })
        }) && !columns.values().any(|c| {
            rows.iter()
                .find(|r| r.citation_id == c.citation_id)
                .and_then(|r| table_cells(&r.locator, &r.excerpt))
                .and_then(|fields| caption(fields[0].value))
                .is_some()
        });
    };
    if document(&left.selection) == document(&right.selection) {
        return true;
    }
    if unit != plan.output_unit || annual::proposed(part) || annual::proposed(total) {
        return false;
    }
    if !right.positive || plan.inputs.len() != 2 || left.selection == right.selection {
        return false;
    }
    let Some(last) = plan
        .formula
        .steps
        .len()
        .checked_sub(if unit == Some(OutputUnit::Percent) {
            2
        } else {
            1
        })
    else {
        return false;
    };
    let op = &plan.formula.steps[last];
    if op.operator != unit.map_or(Operator::PercentageChange, OutputUnit::operation) {
        return false;
    }
    let &[l, r] = op.arguments.as_slice() else {
        return false;
    };
    let (Some(lp), Some(rp)) = (
        operand_scale(l, &left, plan),
        operand_scale(r, &right, plan),
    ) else {
        return false;
    };
    if last != 0 || lp == rp {
        return lp == rp;
    }
    let factor = match (lp - rp).abs() {
        3 => Constant::Thousand,
        6 => Constant::Million,
        _ => return false,
    };
    let index = usize::from(lp < rp);
    let steps = &mut plan.formula.steps;
    let input = steps[0].arguments[index];
    steps[0].arguments[index] = Operand::Step(0);
    steps.insert(
        0,
        Step {
            operator: Operator::Multiply,
            arguments: vec![input, Operand::Constant(factor)],
        },
    );
    if let Some(conversion) = unit.and_then(|u| u.conversion(1)) {
        steps[2] = conversion;
    }
    true
}
