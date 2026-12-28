//! Column context is a search hint, never text or a new citation.
//! Older files keep their original index until a fresh, approved import
//! of the same bytes and metadata. Replaying an approval only reads its receipt.
use super::*;
use openemployee_domain::calculation::{cell_amount, table_cells};
use std::collections::BTreeSet;

fn missing(value: &str) -> bool {
    matches!(value, "" | "-" | "\u{2013}" | "\u{2014}" | "N/A")
}

enum Reading<'a> {
    Bare,
    Symbol,
    Currency(&'a str),
}

fn reading(value: &str) -> Option<Reading<'_>> {
    let number = cell_amount(value)?;
    if number.raw == value {
        return Some(if number.has_unit_mark() {
            Reading::Symbol
        } else {
            Reading::Bare
        });
    }
    // Never promote a code ("Ref 125"), a sentence or an incomplete amount.
    // Match the currency codes supported by local table lookup.
    let prefix = value.strip_suffix(&number.raw)?.trim_end();
    (!number.has_unit_mark()
        && matches!(
            prefix,
            "USD" | "EUR" | "GBP" | "CAD" | "AUD" | "NZD" | "JPY" | "CNY" | "INR" | "AED" | "CHF"
        ))
    .then_some(Reading::Currency(prefix))
}

pub(super) fn terms(format: &str, staged: &Extraction) -> Option<Vec<String>> {
    if !matches!(format, "csv" | "tsv") || !staged.warnings.is_empty() {
        return None;
    }
    let mut rows = vec![];
    for (i, row) in staged.records.iter().enumerate() {
        if row.method != Method::Table || super::super::publish::passage_spans(&row.text).len() != 1
        {
            return None;
        }
        let fields = table_cells(&row.locator, row.text.trim())?;
        if !(2..=32).contains(&fields.len()) || fields[0].address != format!("A{}", i + 1) {
            return None;
        }
        rows.push(fields);
    }
    let (header, rest) = rows.split_first()?;
    if rest.iter().any(|row| row.len() != header.len()) {
        return None;
    }
    let label = |s: &str| {
        s.len() <= 96
            && !s.chars().any(char::is_control)
            && s.chars().any(char::is_alphabetic)
            && cell_amount(s).is_none_or(|number| number.offset != 0 && reading(s).is_none())
    };
    let unit_marker = |s: &str| s.eq_ignore_ascii_case("unit") || s.eq_ignore_ascii_case("units");
    let units = unit_marker(rest.first()?[0].value.trim());
    let has_units = units || header.iter().any(|field| unit_marker(field.value.trim()));
    let year =
        |s: &str| s.len() == 4 && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit());
    // A run of numbers alone could be the first observation. Require a
    // declared year axis and at least two distinct periods on that axis.
    let annual = header.len() >= 3
        && ["year", "calendar year", "fiscal year"]
            .iter()
            .any(|label| header[0].value.trim().eq_ignore_ascii_case(label))
        && header[1..].iter().all(|cell| year(cell.value.trim()));
    let mut names = BTreeSet::new();
    for (column, cell) in header.iter().enumerate() {
        let name = cell.value.trim();
        let period = (has_units || annual) && column > 0 && year(name);
        if !(period || label(name)) || !names.insert(name.to_lowercase()) {
            return None;
        }
    }
    let start = 1 + usize::from(units);
    let data = &rows[start..];
    let mut hints = vec![String::new(); rows.len()];
    'columns: for (column, heading) in header.iter().enumerate() {
        // Do not assume every first row is a header. A value column must
        // change from a text label to complete quantities, allowing blanks.
        let mut populated = Vec::new();
        for (index, row) in data.iter().enumerate() {
            let value = row[column].value.trim();
            if !missing(value) {
                let Some(amount) = reading(value) else {
                    continue 'columns;
                };
                populated.push((start + index, amount));
            }
        }
        let unit = if units && column > 0 {
            rest[0][column].value.trim()
        } else {
            ""
        };
        if !unit.is_empty() && !label(unit) {
            continue;
        }
        for (index, amount) in populated {
            let hint = &mut hints[index];
            hint.push(' ');
            hint.push_str(heading.value.trim());
            // A printed currency or symbol may contradict the unit row.
            let compatible = match amount {
                Reading::Bare => true,
                Reading::Currency(code) => code.eq_ignore_ascii_case(unit),
                Reading::Symbol => false,
            };
            if compatible && !unit.is_empty() {
                hint.push(' ');
                hint.push_str(unit);
            }
            // At most 1 MiB of context across the 2,048-record limit.
            if hint.len() > 512 {
                return None;
            }
        }
    }
    hints.iter().any(|s| !s.is_empty()).then_some(hints)
}

pub(super) async fn index(
    tx: &mut Tx<'_>,
    file: &Publication,
    doc: &KnowledgeDocument,
    terms: &[String],
) -> Result<(), Error> {
    // Rebuild from the same approved text as publication. Appending terms
    // to the old index would leave a superseded unit searchable forever.
    sqlx::query(concat!(
        "WITH hints AS MATERIALIZED (
            SELECT n-1 AS ordinal,locator,body,",
        include_str!("../passage_lexemes.sql"),
        " || strip(knowledge_terms(to_tsvector('simple',hint),'','',hint)) AS refreshed
            FROM unnest($3::text[],$4::text[],$5::text[]) WITH ORDINALITY r(locator,body,hint,n))
         UPDATE knowledge_passages p SET lexemes=h.refreshed FROM hints h
         WHERE p.object_id=$1 AND p.revision=$2 AND p.ordinal=h.ordinal
           AND p.locator=h.locator AND p.content=h.body AND p.lexemes <> h.refreshed"
    ))
    .bind(file.object_id)
    .bind(file.revision)
    .bind(
        doc.records
            .iter()
            .map(|r| r.locator.as_str())
            .collect::<Vec<_>>(),
    )
    .bind(
        doc.records
            .iter()
            .map(|r| r.text.trim())
            .collect::<Vec<_>>(),
    )
    .bind(terms)
    .bind(&doc.title)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
