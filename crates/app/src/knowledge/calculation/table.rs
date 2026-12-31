//! Recognize explicitly labeled measurements, without assuming that the
//! first row of every delimited file is a header.
use super::KnowledgeHit;
use openemployee_domain::calculation::{Cell, Constant, cell_amount, table_cells};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Serialize)]
pub(super) struct Quantity<'a> {
    pub measure: &'a str,
    pub unit: &'a str,
    pub period: &'a str,
    #[serde(skip)]
    pub scale: Option<Constant>,
    #[serde(skip)]
    pub offset: usize,
    #[serde(skip)]
    pub marked: bool,
    #[serde(skip)]
    pub rate: Option<Rate>,
    #[serde(skip)]
    pub positive: bool,
}

#[derive(Clone, Copy)]
pub(super) enum Rate {
    PrintedPercent,
    BarePercent,
    Fraction,
}

fn rate(header: &str, unit: &str, scale: Option<Constant>, raw: &str) -> Option<Rate> {
    if !named(header, &["unit", "units"])
        || !matches!(scale, None | Some(Constant::One))
        || raw.contains('$')
    {
        return None;
    }
    let printed = raw.contains(['%', '\u{066a}']);
    if named(unit, &["percent", "percentage", "%", "\u{066a}"]) {
        Some(if printed {
            Rate::PrintedPercent
        } else {
            Rate::BarePercent
        })
    } else if !printed && named(unit, &["fraction"]) {
        Some(Rate::Fraction)
    } else {
        None
    }
}

pub(super) type Alignment<'a> = BTreeMap<Uuid, BTreeMap<String, Quantity<'a>>>;

enum Layout {
    Series,
    Observations { period: usize, value: usize },
}

struct Header {
    unit: usize,
    scale: Option<usize>,
    layout: Layout,
}

fn named(value: &str, labels: &[&str]) -> bool {
    labels
        .iter()
        .any(|label| label.eq_ignore_ascii_case(value.trim()))
}

pub(super) fn period_label(value: &str) -> bool {
    let year = |s: &str| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit());
    let text = value.trim();
    year(text)
        || text.strip_prefix("FY").is_some_and(year)
        || text.split_once('-').is_some_and(|(y, m)| {
            year(y)
                && m.len() == 2
                && m.bytes().all(|b| b.is_ascii_digit())
                && matches!(m.parse::<u8>(), Ok(1..=12))
        })
        || text
            .split_once(' ')
            .is_some_and(|(q, y)| year(y) && matches!(q, "Q1" | "Q2" | "Q3" | "Q4"))
}

pub(super) fn unit_axis(fields: &[Cell<'_>]) -> bool {
    measure_axis(fields)
        && fields[1..]
            .iter()
            .any(|f| named(f.value, &["unit", "units", "currency"]))
}

pub(super) fn measure_axis(fields: &[Cell<'_>]) -> bool {
    fields.len() >= 3
        && named(
            fields[0].value,
            &[
                "measure", "metric", "item", "account", "category", "product", "service",
            ],
        )
}

// Financial statements often print the scale in the top-left cell and
// the periods across the rest of the row. This is a reason to withhold
// those labels from arithmetic, not permission to infer a unit or amount.
fn statement_axis(labels: &[Cell<'_>]) -> bool {
    if labels.len() < 3 {
        return false;
    }
    let caption = labels[0].value.trim();
    let caption = caption
        .strip_prefix('(')
        .and_then(|c| c.strip_suffix(')'))
        .unwrap_or(caption);
    let lower = caption.trim().to_ascii_lowercase();
    // In "Years ended June 30 | 2031 | 2032", the day is shared.
    // Every column must be a distinct bare year with a real closing date.
    if let Some(date) = statement_date(&lower) {
        let Some((month, day)) = date.split_once(' ') else {
            return false;
        };
        let (Ok(month), Ok(number)) = (month.parse::<chrono::Month>(), day.parse::<u32>()) else {
            return false;
        };
        let mut years = BTreeSet::new();
        return day.len() <= 2
            && day.bytes().all(|b| b.is_ascii_digit())
            && labels[1..].iter().all(|cell| {
                let Some((year, None)) = annual_heading(cell.value) else {
                    return false;
                };
                years.insert(year)
                    && chrono::NaiveDate::from_ymd_opt(year, month.number_from_month(), number)
                        .is_some()
            });
    }
    statement_factor(&lower).is_some() && distinct_years(labels[1..].iter().map(|cell| cell.value))
}

fn statement_factor(caption: &str) -> Option<Constant> {
    match caption {
        "" => Some(Constant::One),
        "in thousands" | "dollars in thousands" | "thousands of dollars" => {
            Some(Constant::Thousand)
        }
        "in millions" | "dollars in millions" | "millions of dollars" => Some(Constant::Million),
        "in billions" | "dollars in billions" | "billions of dollars" => Some(Constant::Billion),
        _ => None,
    }
}

fn distinct_years<'a>(mut labels: impl Iterator<Item = &'a str>) -> bool {
    let mut years = BTreeSet::new();
    let mut basis = None;
    labels.all(|field| {
        let Some((year, day)) = annual_heading(field) else {
            return false;
        };
        basis.get_or_insert(day) == &day && years.insert(year)
    }) && years.len() >= 2
}

pub(super) fn annual_matrix(labels: &[Cell<'_>]) -> bool {
    if !measure_axis(labels) {
        return statement_axis(labels);
    }
    let typed = header(labels, true).filter(|h| matches!(h.layout, Layout::Series));
    distinct_years(labels.iter().enumerate().skip(1).filter_map(|(i, cell)| {
        (!typed
            .as_ref()
            .is_some_and(|h| i == h.unit || Some(i) == h.scale))
        .then_some(cell.value)
    }))
}

// Recognize the reporting layout separately from validating its contents:
// a duplicate date or missing amount must not turn off interval validation.
pub(super) fn interval_axis(labels: &[Cell<'_>]) -> bool {
    if header(labels, true).is_some() || annual_matrix(labels) {
        return true;
    }
    let caption = labels[0]
        .value
        .trim_matches([' ', '(', ')'])
        .to_ascii_lowercase();
    if !measure_axis(labels)
        && statement_factor(&caption).is_none()
        && statement_date(&caption).is_none()
    {
        return false;
    }
    let mut dates = labels[1..]
        .iter()
        .filter(|cell| !named(cell.value, &["unit", "units", "currency", "scale"]));
    dates.clone().count() >= 2 && dates.all(|cell| annual_heading(cell.value).is_some())
}

pub(super) fn interval_scale(labels: &[Cell<'_>]) -> Option<Constant> {
    if !annual_matrix(labels) || header(labels, true).is_some() {
        return None;
    }
    // Only a validated financial caption can supply a multiplier.
    let caption = labels[0]
        .value
        .trim_matches([' ', '(', ')'])
        .to_ascii_lowercase();
    Some(statement_factor(&caption).unwrap_or(Constant::One))
}

// Only normalize an intact annual heading. A matching year inside an
// account name, footnote, interval or "actual vs forecast" is insufficient.
pub(super) fn annual_heading(value: &str) -> Option<(i32, Option<(u32, u32)>)> {
    let field = value.trim();
    let prefix = field.get(..field.len().checked_sub(4)?)?;
    let year = field[prefix.len()..]
        .parse::<i32>()
        .ok()
        .filter(|y| (1900..=2199).contains(y))?;
    if prefix.is_empty() {
        return Some((year, None));
    }
    let date = field.to_ascii_lowercase();
    let raw = statement_date(&date).unwrap_or(&date);
    let date = chrono::NaiveDate::parse_from_str(&raw.replace(',', " "), "%B %e %Y").ok()?;
    (chrono::Datelike::year(&date) == year).then_some((
        year,
        Some((chrono::Datelike::month(&date), chrono::Datelike::day(&date))),
    ))
}

fn statement_date(date: &str) -> Option<&str> {
    [
        "for the years ended ",
        "for the year ended ",
        "years ended ",
        "year ended ",
        "as of ",
    ]
    .into_iter()
    .find_map(|p| date.strip_prefix(p))
}

fn header(fields: &[Cell<'_>], local_lookup: bool) -> Option<Header> {
    if !measure_axis(fields) {
        return None;
    }
    let column = |labels: &[&str]| {
        let mut hits = fields
            .iter()
            .enumerate()
            .filter(|(_, f)| named(f.value, labels));
        let index = hits.next()?.0;
        hits.next().is_none().then_some(index)
    };
    let unit = column(&["unit", "units", "currency"])?;
    let scale = if local_lookup {
        column(&["scale"])
    } else {
        None
    };
    let width = fields.len() - usize::from(scale.is_some());
    if width < 3 {
        return None;
    }
    let layout = if width == 4
        && let Some(period) = column(&["period", "year", "month", "quarter"])
        && let Some(value) = column(&["amount", "value", "quantity"])
    {
        Layout::Observations { period, value }
    } else {
        let mut periods = BTreeSet::new();
        for (index, field) in fields.iter().enumerate().skip(1) {
            if index != unit
                && Some(index) != scale
                && !(period_label(field.value) && periods.insert(field.value.trim()))
            {
                return None;
            }
        }
        Layout::Series
    };
    Some(Header {
        unit,
        scale,
        layout,
    })
}

fn scale_factor(value: &str) -> Option<Constant> {
    match value.trim().to_ascii_lowercase().as_str() {
        "one" | "ones" | "1" => Some(Constant::One),
        "hundred" | "hundreds" | "100" => Some(Constant::Hundred),
        "thousand" | "thousands" | "1000" => Some(Constant::Thousand),
        "million" | "millions" | "1000000" => Some(Constant::Million),
        "billion" | "billions" | "1000000000" => Some(Constant::Billion),
        _ => None,
    }
}

fn label(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty() && value.len() <= 128 && !value.chars().any(char::is_control))
        .then_some(value)
}

/// Empty maps are intentional: a recognized header has no operands. All
/// contributing rows must have been supplied under the same reader grant.
pub(super) fn align(rows: &[KnowledgeHit]) -> Alignment<'_> {
    // The suggestion protocol does not apply conversion factors itself.
    suggestion_layout(rows).0
}

pub(super) fn suggestion_layout(rows: &[KnowledgeHit]) -> (Alignment<'_>, BTreeSet<Uuid>) {
    align_rows(rows, false)
}

// Read explicit Scale fields for validation. They never multiply an
// operand implicitly or give the model a new selectable input.
pub(super) fn dimensions(rows: &[KnowledgeHit]) -> Alignment<'_> {
    align_rows(rows, true).0
}

// An explicit "and thereafter" bucket can identify the year column of
// a headerless schedule. Consecutive numbers alone do not establish dates.
fn annual_schedule(table: &[(Uuid, Vec<Cell<'_>>)]) -> bool {
    if table.len() < 3 || table[0].1.len() != 2 {
        return false;
    }
    let mut labels = BTreeMap::new();
    for (_, fields) in table {
        let Some(row) = fields[0].address[1..].parse::<usize>().ok() else {
            return false;
        };
        if cell_amount(fields[1].value).is_none() {
            return false;
        }
        labels.insert(row, fields[0].value.trim().to_ascii_lowercase());
    }
    if labels.keys().copied().ne(1..=table.len()) {
        return false;
    }
    if labels.last_key_value().is_some_and(|(_, s)| s == "total") {
        labels.pop_last();
    }
    if labels.len() < 3 {
        return false;
    }
    let Some(last) = labels.get(&labels.len()).and_then(|s| {
        s.strip_suffix(" and thereafter")
            .or_else(|| s.strip_suffix(" and later"))
    }) else {
        return false;
    };
    let Ok(year @ 1900..=2199) = last.parse::<usize>() else {
        return false;
    };
    last.len() == 4
        && labels.iter().all(|(&index, label)| {
            index == labels.len()
                || (label.len() == 4
                    && label.parse::<usize>().is_ok_and(|n| {
                        (1900..=2199).contains(&n) && n + labels.len() == year + index
                    }))
        })
}

fn align_rows(rows: &[KnowledgeHit], local_lookup: bool) -> (Alignment<'_>, BTreeSet<Uuid>) {
    let mut tables = BTreeMap::new();
    for row in rows {
        if let Some(fields) = table_cells(&row.locator, &row.excerpt) {
            tables
                .entry((
                    row.collection_id,
                    row.object_id,
                    row.revision,
                    &row.source_revision,
                    &row.origin,
                    row.binding,
                    row.generation,
                ))
                .or_insert_with(Vec::new)
                .push((row.citation_id, fields));
        }
    }
    let mut aligned = BTreeMap::new();
    let mut schedules = BTreeSet::new();
    for table in tables.values() {
        let Some((first, labels)) = table.iter().find(|(_, cells)| cells[0].address == "A1") else {
            continue;
        };
        let mut coordinates = BTreeSet::new();
        if table.len() < 2
            || table.iter().any(|(_, cells)| {
                cells.len() != labels.len() || !coordinates.insert(&cells[0].address)
            })
        {
            continue;
        }
        let Some(header) = header(labels, local_lookup) else {
            if !local_lookup && annual_schedule(table) {
                schedules.extend(table.iter().map(|(id, _)| *id));
                continue;
            }
            // With no units column we cannot infer the scale or authorize a
            // local lookup. Still keep a named period axis out of model math.
            let mut periods = BTreeSet::new();
            if !local_lookup
                && ((measure_axis(labels)
                    && labels[1..]
                        .iter()
                        .all(|cell| period_label(cell.value) && periods.insert(cell.value.trim())))
                    || (statement_axis(labels)
                        && table.iter().all(|(id, fields)| {
                            id == first || fields[0].value.contains(char::is_alphabetic)
                        })))
            {
                aligned.insert(*first, BTreeMap::new());
            }
            continue;
        };
        aligned.insert(*first, BTreeMap::new());
        for (id, fields) in table {
            if id == first {
                continue;
            }
            let entries = aligned.entry(*id).or_default();
            let (Some(measure), Some(unit)) =
                (label(fields[0].value), label(fields[header.unit].value))
            else {
                continue;
            };
            let scale = if let Some(index) = header.scale {
                // Don't combine a scale with an already qualified or marked
                // unit such as "USD millions" or "%".
                if !unit.bytes().all(|b| b.is_ascii_alphabetic()) || scale_factor(unit).is_some() {
                    continue;
                }
                let Some(factor) = scale_factor(fields[index].value) else {
                    continue;
                };
                Some(factor)
            } else {
                None
            };
            for (index, cell) in fields.iter().enumerate().skip(1) {
                let period = match header.layout {
                    Layout::Series if index != header.unit && Some(index) != header.scale => {
                        labels[index].value.trim()
                    }
                    Layout::Observations { period, value } if index == value => {
                        let Some(name) = label(fields[period].value) else {
                            continue;
                        };
                        name
                    }
                    _ => continue,
                };
                let Some(token) = cell_amount(cell.value) else {
                    continue;
                };
                if cell.value.trim() != token.raw {
                    continue;
                }
                entries.insert(
                    cell.address.clone(),
                    Quantity {
                        measure,
                        unit,
                        period,
                        scale,
                        offset: cell.offset + token.offset,
                        marked: token.has_unit_mark(),
                        rate: rate(labels[header.unit].value, unit, scale, &token.raw),
                        positive: token.numerator != "0" && !token.numerator.starts_with('-'),
                    },
                );
            }
        }
    }
    (aligned, schedules)
}

pub(super) fn scaled_title(first: &KnowledgeHit) -> bool {
    // A title may signal a multiplier but cannot establish its scope or
    // override a row. Leave that choice to the person reviewing the file.
    first
        .title
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| {
            matches!(
                word.to_ascii_lowercase().as_str(),
                "hundred"
                    | "hundreds"
                    | "thousand"
                    | "thousands"
                    | "million"
                    | "millions"
                    | "billion"
                    | "billions"
                    | "trillion"
                    | "trillions"
                    | "000s"
            )
        })
}

/// A lookup claims one match in one table, so even an unparseable second
/// observation could invalidate that claim. Suggestions can be less strict.
pub(super) fn complete(rows: &[KnowledgeHit]) -> Option<Alignment<'_>> {
    let first = rows.first()?;
    if scaled_title(first) {
        return None;
    }
    let labels = table_cells(&first.locator, &first.excerpt)?;
    let header = header(&labels, true)?;
    let expected = match header.layout {
        Layout::Series => labels.len() - 2 - usize::from(header.scale.is_some()),
        Layout::Observations { .. } => 1,
    };
    let aligned = dimensions(rows);
    for (index, row) in rows.iter().enumerate() {
        if row.precedence.is_some()
            || !row.locator.starts_with(&format!("Row {} / ", index + 1))
            || aligned.get(&row.citation_id)?.len() != if index == 0 { 0 } else { expected }
        {
            return None;
        }
    }
    Some(aligned)
}
