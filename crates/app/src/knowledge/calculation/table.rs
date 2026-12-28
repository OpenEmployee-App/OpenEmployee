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

fn period_label(value: &str) -> bool {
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

fn header(fields: &[Cell<'_>], local_lookup: bool) -> Option<Header> {
    if fields.len() < 3
        || !named(
            fields[0].value,
            &[
                "measure", "metric", "item", "account", "category", "product", "service",
            ],
        )
    {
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
    align_rows(rows, false)
}

fn align_rows(rows: &[KnowledgeHit], local_lookup: bool) -> Alignment<'_> {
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
    for table in tables.values() {
        let Some((first, labels)) = table.iter().find(|(_, cells)| cells[0].address == "A1") else {
            continue;
        };
        let Some(header) = header(labels, local_lookup) else {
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
    aligned
}

/// A lookup claims one match in one table, so even an unparseable second
/// observation could invalidate that claim. Suggestions can be less strict.
pub(super) fn complete(rows: &[KnowledgeHit]) -> Option<Alignment<'_>> {
    let first = rows.first()?;
    // A title may signal a multiplier but cannot establish its scope or
    // override a row. Leave that choice to the person reviewing the file.
    if first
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
    {
        return None;
    }
    let labels = table_cells(&first.locator, &first.excerpt)?;
    let header = header(&labels, true)?;
    let expected = match header.layout {
        Layout::Series => labels.len() - 2 - usize::from(header.scale.is_some()),
        Layout::Observations { .. } => 1,
    };
    let aligned = align_rows(rows, true);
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
