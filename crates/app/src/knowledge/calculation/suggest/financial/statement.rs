//! A single dollar statement can put the denomination in the caption
//! instead of in a Unit column. The caption does not apply to the notes.
use super::*;
use openemployee_domain::calculation::{Number, table_cells};

fn exact<'a>(label: &'a str, field: &Field<'_>) -> Option<&'a str> {
    field
        .names
        .iter()
        .any(|name| label.eq_ignore_ascii_case(name))
        .then_some(label)
}

fn amount(text: &str, field: &Field<'_>) -> Result<Option<(Number, Constant, String)>, ()> {
    let text = text.strip_suffix('.').unwrap_or(text);
    let lower = text.to_ascii_lowercase();
    if !field.names.iter().any(|name| evidence::words(name, &lower)) {
        return Ok(None);
    }
    let (report, date) = if let Some(initial) = lower.strip_prefix("in ") {
        let (date, claim) = initial.split_once(", ").ok_or(())?;
        (claim, date)
    } else {
        lower.rsplit_once(" in ").ok_or(())?
    };
    if !matches!(table::annual_heading(date), Some((_, None))) {
        return Err(());
    }
    if date != field.year {
        // A closing date cannot disqualify an earlier observation on the
        // same line. A compound line cannot establish a unique claim.
        if lower.contains(field.year) {
            return Err(());
        }
        return Ok(None);
    }
    let (subject, value) = [
        " was ",
        " were ",
        " totaled ",
        " totalled ",
        " amounted to ",
        ": ",
    ]
    .into_iter()
    .find_map(|s| report.split_once(s))
    .ok_or(())?;
    if exact(subject, field).is_none() {
        // Distinct fully named accounts such as cost of sales and sales
        // must not match merely because one contains the other's name.
        if subject
            .split_ascii_whitespace()
            .any(|w| matches!(w, "or" | "and" | "excluding" | "except"))
            || annual::proposed(subject)
            || !subject
                .chars()
                .all(|ch| ch.is_alphabetic() || matches!(ch, ' ' | '-'))
            || field.names.iter().any(|name| evidence::words(name, value))
        {
            return Err(());
        }
        return Ok(None);
    }
    let start = lower.find(value).ok_or(())?;
    let mut tokens =
        complete_numbers(text).filter(|n| n.offset >= start && n.offset < start + value.len());
    let n = tokens.next().ok_or(())?;
    if tokens.next().is_some() || n.raw.contains(['%', '\u{066a}']) {
        return Err(());
    }
    let before = &lower[start..n.offset];
    if !matches!(before.trim(), "" | "$") {
        return Err(());
    }
    let scale = match (
        &lower[n.offset + n.raw.len()..start + value.len()],
        display::printed(text, &n),
    ) {
        (" thousand", Some(3)) => Constant::Thousand,
        (" million", Some(6)) => Constant::Million,
        (" billion", Some(9)) => Constant::Billion,
        _ => return Err(()),
    };
    Ok(Some((n, scale, subject.to_owned())))
}

struct Statement {
    axis: usize,
    columns: Vec<String>,
    scale: Constant,
    dollar_caption: bool,
}

impl Statement {
    fn locate<'a>(
        &self,
        field: &Field<'_>,
        rows: &[KnowledgeHit],
        choices: &'a Choices,
    ) -> Option<ValueRef<'a>> {
        let mut found = None;
        for (i, row) in rows.iter().enumerate() {
            if i == self.axis {
                continue;
            }
            let mut record = |offset: usize, measure: &str, scale, narrative| {
                if found.is_some() {
                    return None;
                }
                let (tag, _) = choices
                    .iter()
                    .find(|(_, s)| s.citation_id == row.citation_id && s.offset == offset)?;
                let number = complete_numbers(&row.excerpt).find(|n| n.offset == offset)?;
                found = Some(ValueRef {
                    row: i,
                    tag,
                    unit: "$".into(),
                    rate: None,
                    scale,
                    number,
                    measure: measure.to_owned(),
                    period: field.year.to_owned(),
                    narrative,
                    cost: measure.to_ascii_lowercase().starts_with("cost of "),
                });
                Some(())
            };
            if let Some(cells) = table_cells(&row.locator, &row.excerpt) {
                let Some(measure) = exact(cells[0].value.trim(), field) else {
                    continue;
                };
                let Some(index) = self.columns.iter().position(|year| year == field.year) else {
                    continue;
                };
                let cell = cells.get(index + 1)?;
                let n = cell_amount(cell.value)?;
                let prefix = cell.value[..n.offset].trim();
                let marked = n.raw.contains('$') || prefix == "$";
                if !cell.value[n.offset + n.raw.len()..].trim().is_empty()
                    || !matches!(prefix, "" | "$")
                    || (prefix == "$" && n.raw.contains('$'))
                    || n.raw.contains(['%', '\u{066a}'])
                    || !self.dollar_caption && !marked
                {
                    return None;
                }
                record(cell.offset + n.offset, measure, self.scale, false)?;
            } else {
                let mut base = 0;
                for piece in row.excerpt.split_inclusive('\n') {
                    let segment = piece.trim();
                    if let Some((n, scale, measure)) = amount(segment, field).ok()? {
                        let at = base + piece.len() - piece.trim_start().len() + n.offset;
                        record(at, &measure, scale, true)?;
                    }
                    base += piece.len();
                }
            }
        }
        found
    }
}

pub(super) fn qualification(text: &str) -> bool {
    text.split(|c: char| !c.is_alphabetic()).any(|w| {
        matches!(
            w.to_ascii_lowercase().as_str(),
            "restated"
                | "adjusted"
                | "revised"
                | "corrected"
                | "correction"
                | "amended"
                | "superseded"
                | "withdrawn"
                | "retracted"
        )
    })
}

// A standalone numeric line for a different named account is not a
// qualification of the whole statement. Headers and prose stay in scope.
fn other_account(
    cells: &[openemployee_domain::calculation::Cell<'_>],
    request: &request::Request<'_>,
) -> bool {
    let label = cells[0].value.trim().to_ascii_lowercase();
    !label.is_empty()
        && !annual::proposed(&label)
        && label
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, ' ' | '-'))
        && !label.split_whitespace().any(|w| {
            matches!(
                w,
                "all"
                    | "statement"
                    | "report"
                    | "correction"
                    | "revised"
                    | "restated"
                    | "withdrawn"
                    | "retracted"
                    | "amended"
                    | "superseded"
                    | "corrected"
            )
        })
        && !request
            .first
            .names
            .iter()
            .chain(&request.second.names)
            .any(|n| evidence::words(n, &label))
        && cells
            .iter()
            .skip(1)
            .all(|c| cell_amount(c.value).is_some() && !qualification(c.value))
}

pub(super) fn find<'a>(
    request: &request::Request<'_>,
    rows: &[KnowledgeHit],
    choices: &'a Choices,
) -> Intent<'a> {
    let tabular = |r: &KnowledgeHit| table_cells(&r.locator, &r.excerpt).is_some();
    if rows.iter().all(tabular) || matches!(request.operation, Operation::Points(_)) {
        return Intent::Open;
    }
    let Some(axis) = rows
        .iter()
        .position(|r| tabular(r) && r.locator.starts_with("Row 1 / "))
    else {
        return Intent::Open;
    };
    let header = &rows[axis];
    let Some(labels) = table_cells(&header.locator, &header.excerpt) else {
        return Intent::Open;
    };
    if table::unit_axis(&labels) || !table::interval_axis(&labels) {
        return Intent::Open;
    }
    let dollar_caption = scales::caption(labels[0].value).is_some();
    let mut seen = BTreeSet::new();
    let mut relevant = false;
    let mut valid = true;
    for (i, row) in rows.iter().enumerate() {
        valid &=
            row.authority == "record" && row.precedence.is_none() && !qualification(&row.title);
        let Some(fields) = table_cells(&row.locator, &row.excerpt) else {
            valid &= scales::valid_record(row) && !qualification(&row.excerpt);
            continue;
        };
        if i == axis || !other_account(&fields, request) {
            valid &= scales::valid_record(row) && !qualification(&row.excerpt);
        }
        valid &= fields.len() == labels.len()
            && seen.insert(fields[0].address.clone())
            && row.object_id == header.object_id
            && row.title == header.title
            && row.collection_id == header.collection_id
            && row.revision == header.revision
            && row.source_revision == header.source_revision
            && row.generation == header.generation
            && row.binding == header.binding;
        let label = fields[0].value.trim();
        if (exact(label, &request.first).is_some() || exact(label, &request.second).is_some())
            && (dollar_caption || fields.iter().skip(1).any(|c| c.value.contains('$')))
        {
            relevant = true;
        }
    }
    if !relevant {
        return Intent::Open;
    }
    let Some(scale) = table::interval_scale(&labels).filter(|_| valid) else {
        return Intent::Unresolved;
    };
    let statement = Statement {
        axis,
        scale,
        dollar_caption,
        columns: labels
            .iter()
            .skip(1)
            .filter_map(|c| table::annual_heading(c.value).map(|(year, _)| year.to_string()))
            .collect(),
    };
    if statement.columns.len() + 1 != labels.len() {
        return Intent::Unresolved;
    }
    let (Some(first), Some(second)) = (
        statement.locate(&request.first, rows, choices),
        statement.locate(&request.second, rows, choices),
    ) else {
        return Intent::Unresolved;
    };
    Intent::bound(request, first, second)
}
