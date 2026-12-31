//! Exact, two-role comparisons on a named stage axis. Never use the numeric
//! value as a lookup key: different observations may have identical amounts.
use super::*;
use openemployee_domain::calculation::{Cell, table_cells};

#[derive(Clone, Copy)]
enum Stages {
    Rows,
    Columns,
}

fn layout(header: &[Cell<'_>], req: &request::Request<'_>) -> Option<Stages> {
    match header[0].value.trim().to_ascii_lowercase().as_str() {
        "stage" | "reporting stage" | "phase" | "checkpoint" | "milestone" => Some(Stages::Rows),
        "measure" | "metric" | "account"
            if header[1..].iter().any(|c| {
                [req.first.year, req.second.year]
                    .iter()
                    .any(|stage| c.value.trim().eq_ignore_ascii_case(stage))
            }) =>
        {
            Some(Stages::Columns)
        }
        _ => None,
    }
}

fn label(s: &str) -> Option<String> {
    let value = s.trim().to_ascii_lowercase();
    (!value.is_empty()
        && value.len() <= 96
        && value.contains(char::is_alphabetic)
        && value
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, ' ' | '-'))
        && !annual::proposed(&value)
        && !matches!(
            value.as_str(),
            "unit" | "units" | "scale" | "currency" | "multiplier" | "denomination"
        ))
    .then_some(value)
}

fn pair<'a>(
    req: &request::Request<'_>,
    rows: &[KnowledgeHit],
    choices: &'a Choices,
    header: &KnowledgeHit,
    labels: &[Cell<'_>],
    stages: Stages,
) -> Option<Pair<'a>> {
    let mut observations = BTreeMap::new();
    let mut row_keys = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if row.precedence.is_some()
            || row.authority != "record"
            || row.title != header.title
            || annual::proposed(&row.title.to_ascii_lowercase())
        {
            return None;
        }
        if row.citation_id == header.citation_id {
            continue;
        }
        let fields = table_cells(&row.locator, &row.excerpt)?;
        if fields.len() != labels.len() || fields[0].address == "A1" {
            return None;
        }
        row_keys.push(Selection {
            citation_id: row.citation_id,
            offset: fields[0].offset,
        });
        let leading = fields[0].value;
        for (cell, column) in fields.into_iter().zip(labels).skip(1) {
            let (measure, stage) = match stages {
                Stages::Rows => (column.value, leading),
                Stages::Columns => (leading, column.value),
            };
            let (name, unit) = measure.trim().strip_suffix(')')?.rsplit_once(" (")?;
            let key = (label(name)?, label(stage)?);
            if observations
                .insert(key, (i, cell, unit.to_ascii_lowercase()))
                .is_some()
            {
                return None;
            }
        }
    }
    // Resolve through the reviewer's column mapping so a header from a
    // different source revision, binding or grant cannot supply an axis.
    let columns = Column::for_suggestion(&row_keys, rows);
    if columns.len() != row_keys.len()
        || columns
            .values()
            .any(|c| c.citation_id != header.citation_id || c.address != "A1")
    {
        return None;
    }
    let locate = |field: &Field<'_>| {
        let key = (field.names[0].to_owned(), field.year.to_owned());
        let (i, cell, unit) = observations.get(&key)?;
        let n = cell_amount(cell.value)?;
        let (tag, selected) = choices.get_key_value(&cell.address)?;
        if selected.citation_id != rows[*i].citation_id
            || selected.offset != cell.offset + n.offset
            || n.raw != cell.value.trim()
        {
            return None;
        }
        let rate = match unit.as_str() {
            "percent" | "percentage" | "%" if !n.raw.contains('$') => {
                Some(if n.raw.contains(['%', '\u{066a}']) {
                    table::Rate::PrintedPercent
                } else {
                    table::Rate::BarePercent
                })
            }
            "fraction" if !n.has_unit_mark() => Some(table::Rate::Fraction),
            amount if lookup::amount_unit(amount) && !n.has_unit_mark() => None,
            _ => return None,
        };
        Some(ValueRef {
            row: *i,
            tag,
            measure: key.0,
            period: key.1,
            unit: unit.clone(),
            scale: Constant::One,
            rate,
            number: n,
            cost: false,
            narrative: false,
        })
    };
    Some(Pair {
        first: locate(&req.first)?,
        second: locate(&req.second)?,
        operation: req.operation,
        staged: true,
    })
}

pub(super) fn find<'a>(q: &str, rows: &[KnowledgeHit], choices: &'a Choices) -> Intent<'a> {
    let Some(req) = request::stages(q) else {
        return Intent::Open;
    };
    let Some((header, labels, orientation)) = rows.iter().find_map(|row| {
        let cells = table_cells(&row.locator, &row.excerpt)?;
        if cells[0].address != "A1" {
            return None;
        }
        let orientation = layout(&cells, &req)?;
        Some((row, cells, orientation))
    }) else {
        return Intent::Open;
    };
    // A stage label alone is not a typed measurement. Leave ordinary
    // unannotated tables on the existing formula path.
    let typed = |s: &str| s.trim().ends_with(')') && s.contains(" (");
    let declared = match orientation {
        Stages::Rows => labels.iter().skip(1).any(|c| typed(c.value)),
        Stages::Columns => rows.iter().any(|r| {
            table_cells(&r.locator, &r.excerpt).is_some_and(|cells| typed(cells[0].value))
        }),
    };
    if !declared {
        return Intent::Open;
    }
    pair(&req, rows, choices, header, &labels, orientation)
        .map_or(Intent::Unresolved, Intent::checked)
}
