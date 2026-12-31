//! Bind typed observations to the exact byte offsets already in the selection.
use super::*;
use openemployee_domain::calculation::{Number, table_cells};

pub(super) struct ValueRef<'a> {
    pub row: usize,
    pub tag: &'a str,
    pub measure: String,
    pub period: String,
    pub narrative: bool,
    pub unit: String,
    pub scale: Constant,
    pub rate: Option<table::Rate>,
    pub number: Number,
    pub cost: bool,
}

pub(super) fn words(name: &str, text: &str) -> bool {
    text.match_indices(name).any(|(start, _)| {
        !text[..start].ends_with(char::is_alphabetic)
            && !text[start + name.len()..].starts_with(char::is_alphabetic)
    })
}

// Read exactly one dated statement with an explicit denomination. A
// caption from another source cannot give an unlabeled note a unit.
struct Report {
    measure: String,
    offset: usize,
    unit: String,
    scale: Constant,
}

// Delimiter extraction can put adjacent paragraphs in one passage. Only
// complete, separately dated claims may be read independently. Keep the
// offset in the original passage, including any repeated matching figure.
fn note(row: &KnowledgeHit, field: &Field<'_>) -> Result<Option<Report>, ()> {
    let text = row.excerpt.to_ascii_lowercase();
    if !field.names.iter().any(|name| words(name, &text)) {
        return Ok(None);
    }
    let mut found = None;
    let mut base = 0;
    for piece in text.split_inclusive('\n') {
        let line = piece.trim();
        if !line.is_empty()
            && let Some(mut report) = claim(line, field)?
        {
            if found.is_some() {
                return Err(());
            }
            report.offset += base + piece.len() - piece.trim_start().len();
            found = Some(report);
        }
        base += piece.len();
    }
    Ok(found)
}

fn claim(line: &str, field: &Field<'_>) -> Result<Option<Report>, ()> {
    let body = line.strip_suffix('.').unwrap_or(line);
    let (report, year) = if let Some(prefix) = body.strip_prefix("in ") {
        let (year, claim) = prefix.split_once(", ").ok_or(())?;
        (claim, year)
    } else {
        body.rsplit_once(" in ").ok_or(())?
    };
    if !year.is_ascii() || year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    let (name, amount) = [
        " was ",
        " were ",
        " totaled ",
        " totalled ",
        " amounted to ",
        ": ",
    ]
    .into_iter()
    .find_map(|verb| report.split_once(verb))
    .ok_or(())?;
    if name.trim().is_empty()
        || !name
            .chars()
            .all(|ch| ch.is_alphabetic() || matches!(ch, ' ' | '-'))
        || annual::proposed(name)
        || name
            .split_whitespace()
            .any(|w| matches!(w, "and" | "or" | "not" | "excluding" | "except"))
    {
        return Err(());
    }
    let mut tokens = complete_numbers(amount);
    let number = tokens.next().ok_or(())?;
    if number.offset != 0 || number.has_unit_mark() || tokens.next().is_some() {
        return Err(());
    }
    let suffix = amount[number.raw.len()..].strip_prefix(' ').ok_or(())?;
    let (scale, unit) = match suffix.split_once(' ') {
        None => (Constant::One, suffix),
        Some(("thousand", unit)) => (Constant::Thousand, unit),
        Some(("million", unit)) => (Constant::Million, unit),
        Some(("billion", unit)) => (Constant::Billion, unit),
        _ => return Err(()),
    };
    if !unit.bytes().all(|b| b.is_ascii_alphabetic()) || unit.is_empty() {
        return Err(());
    }
    if year != field.year || !field.names.contains(&name) {
        // A distinct account or period cannot donate a date or unit.
        return Ok(None);
    }
    let offset = body.find(amount).ok_or(())?;
    Ok(Some(Report {
        measure: name.to_owned(),
        offset,
        unit: unit.to_owned(),
        scale,
    }))
}

pub(super) fn locate<'a>(
    field: &Field<'_>,
    rows: &[KnowledgeHit],
    table: &table::Alignment<'_>,
    choices: &'a Choices,
) -> Option<ValueRef<'a>> {
    let mut found = None;
    for (i, row) in rows.iter().enumerate() {
        let mut accept = |offset, unit: String, scale, rate, measure: &str, narrative| {
            let (name, _) = choices
                .iter()
                .find(|(_, s)| s.citation_id == row.citation_id && s.offset == offset)?;
            let number = complete_numbers(&row.excerpt).find(|n| n.offset == offset)?;
            if found.is_some()
                || (number.has_unit_mark() && !matches!(rate, Some(table::Rate::PrintedPercent)))
            {
                return None;
            }
            found = Some(ValueRef {
                row: i,
                tag: name.as_str(),
                measure: measure.to_owned(),
                period: field.year.to_owned(),
                narrative,
                unit,
                scale,
                rate,
                number,
                cost: measure.to_ascii_lowercase().starts_with("cost of "),
            });
            Some(())
        };
        if let Some(quantities) = table.get(&row.citation_id) {
            for q in quantities.values().filter(|v| {
                v.period == field.year
                    && field
                        .names
                        .iter()
                        .any(|name| v.measure.eq_ignore_ascii_case(name))
            }) {
                accept(
                    q.offset,
                    q.unit.to_ascii_lowercase(),
                    q.scale.unwrap_or(Constant::One),
                    q.rate,
                    q.measure,
                    false,
                )?;
            }
        } else if let Some(report) = note(row, field).ok()? {
            accept(
                report.offset,
                report.unit,
                report.scale,
                None,
                &report.measure,
                true,
            )?;
        }
    }
    found
}

pub(super) fn reports(rows: &[KnowledgeHit]) -> Option<Vec<KnowledgeHit>> {
    let mut grid = rows
        .iter()
        .filter(|r| table_cells(&r.locator, &r.excerpt).is_some())
        .cloned()
        .collect::<Vec<_>>();
    if grid.is_empty() || grid.len() == rows.len() {
        return None;
    }
    grid.sort_by_key(|row| {
        row.locator
            .strip_prefix("Row ")
            .and_then(|s| s.split_once(' '))
            .and_then(|(n, _)| n.parse::<usize>().ok())
    });
    let labels = table_cells(&grid.first()?.locator, &grid.first()?.excerpt)?;
    table::unit_axis(&labels).then_some(grid)
}
