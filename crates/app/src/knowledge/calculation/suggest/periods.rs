//! Preserve the requested order for explicit year-to-year signed differences.
use super::*;

/// A clause ending in "in 2025, 2024 and 2023, respectively" labels
/// preceding amounts. Never let the model select those dates as amounts.
pub(super) fn parallel_years(text: &str) -> BTreeSet<usize> {
    let mut labels = BTreeSet::new();
    let lower = text.to_ascii_lowercase();
    for (end, _) in lower.match_indices("respectively") {
        let after = &lower[end + "respectively".len()..];
        if !after.is_empty() && !after.starts_with([' ', ',', '.', ';', '\r', '\n']) {
            continue;
        }
        let before = lower[..end].trim_end_matches([' ', ',']);
        if before.len() == end {
            continue;
        }
        let mut rest = before;
        let mut years = Vec::new();
        let mut conjunction = false;
        while years.len() < 8 {
            let Some(start) = rest.len().checked_sub(4) else {
                break;
            };
            let Some(year) = rest.get(start..) else { break };
            if !year
                .parse::<u16>()
                .is_ok_and(|n| (1900..=2199).contains(&n))
                || !rest[..start].ends_with([' ', ','])
            {
                break;
            }
            years.push(start);
            let tail = rest[..start].trim_end_matches(' ');
            if [
                "in",
                "for",
                "in fiscal years",
                "for fiscal years",
                "for the years",
            ]
            .iter()
            .any(|label| {
                tail.strip_suffix(label)
                    .is_some_and(|s| s.is_empty() || s.ends_with(' '))
            }) {
                if conjunction && years.len() >= 2 {
                    labels.extend(years);
                }
                break;
            }
            if years.len() == 1
                && let Some(prefix) = tail.strip_suffix("and")
                && prefix.ends_with([' ', ','])
            {
                conjunction = true;
                rest = prefix.trim_end_matches([' ', ',']);
            } else if let Some(prefix) = tail.strip_suffix(',') {
                rest = prefix.trim_end_matches(' ');
            } else {
                break;
            }
        }
    }
    labels
}

pub(super) fn annual_inputs<'a>(
    group: &[(&'a String, Column)],
) -> Option<BTreeMap<String, &'a String>> {
    let mut names = BTreeMap::new();
    let mut basis = None;
    for (name, column) in group {
        let (year, Some(day)) = table::annual_heading(&column.text)? else {
            return None;
        };
        if basis.get_or_insert(day) != &day || names.insert(year.to_string(), *name).is_some() {
            return None;
        }
    }
    Some(names)
}

pub(super) fn signed_range(question: &str) -> Option<(&str, &str)> {
    requested_range(question, false)
}

pub(super) fn comparison_range(question: &str) -> Option<(&str, &str)> {
    requested_range(question, true)
}

fn requested_range(question: &str, include_relative: bool) -> Option<(&str, &str)> {
    let words = question
        .split_ascii_whitespace()
        .map(|w| w.trim_end_matches(['?', '.', ',']))
        .collect::<Vec<_>>();
    if !words.windows(2).any(|pair| {
        let matches =
            |a: &str, b: &str| pair[0].eq_ignore_ascii_case(a) && pair[1].eq_ignore_ascii_case(b);
        matches("signed", "change")
            || matches("signed", "difference")
            || (include_relative
                && (matches("percent", "change")
                    || matches("percentage", "change")
                    || matches("growth", "rate")
                    || matches("relative", "change")))
    }) {
        return None;
    }
    let years = words
        .iter()
        .enumerate()
        .filter(|(_, word)| word.len() == 4 && word.bytes().all(|b| b.is_ascii_digit()))
        .collect::<Vec<_>>();
    let [(a, start), (b, end)] = years.as_slice() else {
        return None;
    };
    if start == end || !words.get(a.checked_sub(1)?)?.eq_ignore_ascii_case("from") {
        return None;
    }
    match &words[a + 1..*b] {
        [to] if to.eq_ignore_ascii_case("to") => Some((start, end)),
        [back, to] if back.eq_ignore_ascii_case("back") && to.eq_ignore_ascii_case("to") => {
            Some((start, end))
        }
        _ => None,
    }
}

// Follow only an exact two-input change, never a sum, a rate gap or an
// unrelated quotient. This recognizes the operations, not the numeric result.
pub(super) fn expanded_change(plan: &Specification) -> Option<(usize, usize, usize)> {
    use Operand::{Constant as Factor, Input, Step as Prior};
    use Operator::{Divide, Multiply, Subtract};
    let [first, second, tail @ ..] = plan.formula.steps.as_slice() else {
        return None;
    };
    match tail {
        [] if plan.output_unit.is_none() || plan.output_unit == Some(OutputUnit::Ratio) => {}
        [scale]
            if scale.operator == Multiply
                && matches!(
                    scale.arguments.as_slice(),
                    [Prior(1), Factor(Constant::Hundred)] | [Factor(Constant::Hundred), Prior(1)]
                )
                && matches!(plan.output_unit, None | Some(OutputUnit::Percent)) => {}
        _ => return None,
    }
    let [Input(end), Input(start)] = first.arguments.as_slice() else {
        return None;
    };
    match (first.operator, second.operator, second.arguments.as_slice()) {
        (Subtract, Divide, [Prior(0), Input(base)]) => Some((*end, *start, *base)),
        (Divide, Subtract, [Prior(0), Factor(Constant::One)]) => Some((*end, *start, *start)),
        _ => None,
    }
}

fn year(column: &Column) -> Option<(&str, Option<(u32, u32)>)> {
    let heading = column.text.trim();
    if heading.len() == 4 && heading.bytes().all(|b| b.is_ascii_digit()) {
        return Some((heading, None));
    }
    let (_, day) = table::annual_heading(heading)?;
    Some((&heading[heading.len() - 4..], day))
}

fn wrong_matrix_row(
    header: Uuid,
    measure: &str,
    rows: &[KnowledgeHit],
    endpoints: [Uuid; 2],
) -> bool {
    use openemployee_domain::calculation::table_cells;
    let Some(labels) = rows
        .iter()
        .find(|row| row.citation_id == header)
        .and_then(|row| table_cells(&row.locator, &row.excerpt))
    else {
        return false;
    };
    if !table::annual_matrix(&labels) {
        return false;
    }
    // Resolve labels against the same authenticated header as the operands.
    // They are not selectable quantities, and another grant cannot add a match.
    let labels: Vec<_> = rows
        .iter()
        .filter_map(|row| {
            let fields = table_cells(&row.locator, &row.excerpt)?;
            let label = &fields[0];
            label
                .value
                .trim()
                .eq_ignore_ascii_case(measure)
                .then_some(Selection {
                    citation_id: row.citation_id,
                    offset: label.offset,
                })
        })
        .collect();
    let bound = Column::for_suggestion(&labels, rows);
    let mut names = bound
        .iter()
        .filter_map(|(i, column)| (column.citation_id == header).then_some(labels[*i].citation_id));
    let Some(name) = names.next() else {
        return false;
    };
    names.next().is_some() || endpoints != [name, name]
}

pub(super) fn wrong_comparison(
    question: &str,
    plan: &Specification,
    rows: &[KnowledgeHit],
) -> bool {
    let Some(range) = comparison_range(question) else {
        return false;
    };
    if wrong_endpoints(range, plan, rows) {
        return true;
    }
    let (end, start, base) = match plan.formula.steps.as_slice() {
        [step] if step.operator == Operator::PercentageChange => {
            let [Operand::Input(end), Operand::Input(start)] = step.arguments.as_slice() else {
                return false;
            };
            (*end, *start, None)
        }
        _ => {
            let Some((end, start, base)) = expanded_change(plan) else {
                return false;
            };
            (end, start, Some(base))
        }
    };
    let lower = question.to_ascii_lowercase();
    let Some((measure, from, to, Operator::PercentageChange)) = annual::request(&lower) else {
        return false;
    };
    // A direct change in one named row must use its actual starting
    // occurrence, even when another row prints exactly the same amount.
    let columns = Column::for_suggestion(&plan.inputs, rows);
    let (Some(first), Some(last)) = (columns.get(&start), columns.get(&end)) else {
        return false;
    };
    if first.citation_id != last.citation_id {
        return false;
    }
    let (Some((a, day_a)), Some((b, day_b))) = (year(first), year(last)) else {
        return false;
    };
    if day_a != day_b {
        return false;
    }
    if wrong_matrix_row(
        first.citation_id,
        measure,
        rows,
        [plan.inputs[start].citation_id, plan.inputs[end].citation_id],
    ) {
        return true;
    }
    // CHANGE already checks the positive base in the arithmetic engine.
    let Some(base) = base else {
        return false;
    };
    let named = |i: usize| {
        rows.iter().find(|row| {
            row.citation_id == plan.inputs[i].citation_id
                && openemployee_domain::calculation::table_cells(&row.locator, &row.excerpt)
                    .is_some_and(|cells| cells[0].value.trim().eq_ignore_ascii_case(measure))
        })
    };
    let (first, last) = (named(start), named(end));
    match (first, last) {
        (None, None) => false,
        (Some(source), Some(_)) => {
            a != from
                || b != to
                || plan.inputs[base] != plan.inputs[start]
                || complete_numbers(&source.excerpt)
                    .find(|n| n.offset == plan.inputs[start].offset)
                    .is_none_or(|n| n.numerator == "0" || n.numerator.starts_with('-'))
        }
        _ => true,
    }
}

pub(super) fn wrong_endpoints(
    (start, end): (&str, &str),
    plan: &Specification,
    rows: &[KnowledgeHit],
) -> bool {
    let steps = plan.formula.steps.as_slice();
    let steps = if matches!(
        plan.output_unit,
        Some(OutputUnit::Percent | OutputUnit::PercentagePoints)
    ) {
        // The final display conversion is validated by OutputUnit::check.
        steps.split_last().map_or(&[][..], |(_, prior)| prior)
    } else {
        steps
    };
    let Some(last) = steps.last() else {
        return false;
    };
    let (left, right, base) = match (last.operator, last.arguments.as_slice()) {
        (Operator::Subtract | Operator::PercentageChange, [left, right]) => (left, right, None),
        (Operator::Divide, [Operand::Step(i), base]) => {
            let Some(difference) = steps.get(*i) else {
                return false;
            };
            let (Operator::Subtract, [left, right]) =
                (difference.operator, difference.arguments.as_slice())
            else {
                return false;
            };
            (left, right, Some(base))
        }
        _ => return false,
    };
    // Only follow unit conversions, never an aggregate or a separate metric.
    let input = |operand: &Operand| match operand {
        Operand::Input(i) => Some(*i),
        Operand::Step(i) => {
            let step = steps.get(*i)?;
            match (step.operator, step.arguments.as_slice()) {
                (
                    Operator::Multiply | Operator::Divide,
                    [Operand::Input(k), Operand::Constant(_)],
                ) => Some(*k),
                _ => None,
            }
        }
        _ => None,
    };
    let (Some(left), Some(right)) = (input(left), input(right)) else {
        return false;
    };
    // Never treat amounts that look like years as dates. Use only the
    // authenticated, revision-matched headings on the same source row.
    if plan.inputs[left].citation_id != plan.inputs[right].citation_id {
        return false;
    }
    let columns = Column::for_suggestion(&plan.inputs, rows);
    let period = |index| columns.get(&index).and_then(year);
    let (Some((a, day_a)), Some((b, day_b))) = (period(left), period(right)) else {
        return false;
    };
    if day_a != day_b {
        return false;
    }
    if a != end || b != start {
        return true;
    }
    base.and_then(input).is_some_and(|i| {
        plan.inputs[i].citation_id == plan.inputs[right].citation_id
            && period(i).is_some_and(|(c, day_c)| day_c == day_b && c != b)
    })
}
