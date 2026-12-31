//! A literal transcription can be contradicted without another model call.
//! Never use this comparison to fill a field or confer support on a draft.
use super::*;
use openemployee_domain::calculation::{cell_amount, source_number};

#[cfg(test)]
mod tests;

fn key(label: &str) -> String {
    label.to_ascii_lowercase().replace(['-', '_'], " ")
}

pub(super) struct CopyFields<'a> {
    id: &'a str,
    names: BTreeMap<String, &'a str>,
}

impl<'a> CopyFields<'a> {
    // Match the whole instruction, not a substring in a question about a
    // different operation. Leave descriptions and declared proofs to their
    // own checks. Never infer a label from an example or from model output.
    pub(super) fn requested(request: &'a Request) -> Option<Self> {
        let question = request
            .question
            .strip_suffix('.')
            .unwrap_or(&request.question);
        let id = references::reference(question)?;
        let command = question
            .strip_suffix(id)?
            .strip_suffix(' ')?
            .to_ascii_lowercase();
        let (fields, source) = command.rsplit_once(" from")?;
        if !matches!(source, "" | " record" | " the record") {
            return None;
        }
        let fields = fields
            .strip_prefix("copy ")
            .or_else(|| fields.strip_prefix("transcribe "))?;
        let fields = fields.strip_prefix("the ").unwrap_or(fields);
        let mut names: BTreeMap<_, _> = request
            .fields
            .iter()
            .map(|f| (key(f), f.as_str()))
            .collect();
        if names.len() != request.fields.len() {
            return None;
        }
        if !matches!(fields, "requested fields" | "requested values") {
            let listed = fields
                .split(',')
                .flat_map(|s| s.trim().split(" and "))
                .map(|s| key(s.strip_prefix("and ").unwrap_or(s)))
                .collect::<BTreeSet<_>>();
            if !names.keys().eq(listed.iter()) {
                return None;
            }
        }
        names.retain(|_, name| {
            request
                .field_specs
                .get(*name)
                .is_none_or(|s| s.support.is_none() && s.description.is_none())
        });
        (!names.is_empty()).then_some(Self { id, names })
    }

    pub(super) fn check(&self, finding: &mut Finding, records: &[Record]) {
        let forms: Vec<_> = records
            .iter()
            .filter(|r| r.hit.authority == "record")
            .filter_map(|r| form(&r.hit.excerpt, self.id).map(|f| (r.position.is_some(), f)))
            .collect();
        for (label, name) in &self.names {
            let Some(fact) = finding.facts.get_mut(*name) else {
                continue;
            };
            if fact.is_null() {
                continue;
            }
            // Another record shown on the same call can dispute a value,
            // but only a cited record can supply one.
            let mut cited = false;
            let mut unit = None;
            let consistent = forms.iter().all(|(selected, cells)| {
                let Some(cell) = cells.get(label) else {
                    return true;
                };
                cited |= selected;
                cell.is_some_and(|text| agrees(text, fact, &mut unit))
            });
            if !cited || !consistent {
                *fact = Value::Null;
                finding.decision = Decision::Escalate;
            }
        }
    }
}

fn form<'a>(text: &'a str, id: &str) -> Option<BTreeMap<String, Option<&'a str>>> {
    let first = text.lines().next()?;
    if let Some((name, _)) = first.split_once(['|', '\t'])
        && matches!(key(name.trim_end()).as_str(), "id" | "record id" | "record")
    {
        return register(text, id);
    }
    // A repeated ordinary label invalidates that cell, not the rest of the record.
    let mut cells = BTreeMap::new();
    let mut identified = false;
    for line in text.lines() {
        if line.starts_with(char::is_whitespace) || line.contains(['\r', '\u{2028}', '\u{2029}']) {
            return None;
        }
        let (label, value) = line.split_once(':')?;
        let (label, value) = (
            label.trim_end_matches([' ', '\t']),
            value.trim_matches([' ', '\t']),
        );
        if !valid_label(label) {
            return None;
        }
        let label = key(label);
        if matches!(label.as_str(), "id" | "record id" | "record") {
            if identified || value != id {
                return None;
            }
            identified = true;
        }
        cells
            .entry(label)
            .and_modify(|v| *v = None)
            .or_insert(Some(value));
    }
    identified.then_some(cells)
}

// A flat, unquoted register needs one explicit ID column and a single
// matching row. Validate every row before relying on a cell: a malformed
// trailing line could be a continuation or another copy of the same ID.
fn register<'a>(text: &'a str, id: &str) -> Option<BTreeMap<String, Option<&'a str>>> {
    let mut lines = text.lines();
    let header = lines.next()?;
    let separator = if header.contains('|') { '|' } else { '\t' };
    let mixed = if separator == '|' { '\t' } else { '|' };
    if text.contains([mixed, '"', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let labels: Vec<_> = header
        .split(separator)
        .map(|s| key(s.trim_matches(' ')))
        .collect();
    if !(2..=64).contains(&labels.len())
        || labels.iter().any(|label| !valid_label(label))
        || labels
            .iter()
            .skip(1)
            .any(|label| matches!(label.as_str(), "id" | "record id" | "record"))
        || labels.iter().collect::<BTreeSet<_>>().len() != labels.len()
    {
        return None;
    }
    let mut ids = BTreeSet::new();
    let mut selected = None;
    for line in lines {
        if line.contains('\r') || ids.len() >= 128 {
            return None;
        }
        let fields: Vec<_> = line.split(separator).map(|s| s.trim_matches(' ')).collect();
        let record = fields[0];
        if fields.len() != labels.len()
            || references::reference(record) != Some(record)
            || !ids.insert(record)
        {
            return None;
        }
        if record == id {
            selected = Some(fields);
        }
    }
    Some(
        labels
            .into_iter()
            .zip(selected?.into_iter().map(Some))
            .collect(),
    )
}

fn agrees(text: &str, fact: &Value, unit: &mut Option<(bool, bool)>) -> bool {
    match fact {
        Value::String(s) => text == s,
        Value::Bool(flag) => match text.to_ascii_lowercase().as_str() {
            "yes" | "true" => *flag,
            "no" | "false" => !flag,
            _ => false,
        },
        Value::Number(n) => {
            let Some(token) = cell_amount(text) else {
                return false;
            };
            let marks = (
                token.raw.contains('$'),
                token.raw.contains(['%', '\u{066a}']),
            );
            token.offset == 0
                && token.raw == text
                && *unit.get_or_insert(marks) == marks
                && source_number(text, n).is_some()
        }
        _ => false,
    }
}
