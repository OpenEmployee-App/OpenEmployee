use std::collections::BTreeMap;

fn field(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once([':', '\u{ff1a}', '='])?;
    let (key, value) = (key.trim(), value.trim());
    (key.chars().any(char::is_alphabetic) && !value.is_empty()).then_some((key, value))
}

// Only flat records with exactly the same set of unique labels can be
// aligned. Keep prose, section boundaries and repeated labels in place.
fn align<'a>(source: &str, peer: &'a str) -> Option<Vec<&'a str>> {
    fn label(line: &str) -> Option<&str> {
        if line.starts_with(char::is_whitespace) || line.contains(['\r', '\u{2028}', '\u{2029}']) {
            return None;
        }
        Some(field(line)?.0)
    }
    let mut by_name = BTreeMap::new();
    for line in peer.lines() {
        if by_name.insert(label(line)?, line).is_some() {
            return None;
        }
    }
    let rows = source
        .lines()
        .map(|row| by_name.remove(label(row)?))
        .collect::<Option<Vec<_>>>()?;
    by_name.is_empty().then_some(rows)
}

pub struct ChangedField<'a> {
    pub label: &'a str,
    pub value: &'a str,
    pub alternative: &'a str,
    pub offset: usize,
}

/// One field differs in otherwise matching context. Callers must check
/// scope, access, owner decisions and the meaning of units separately.
/// The byte offset always refers to the unmodified first passage.
pub fn changed_field<'a>(source: &'a str, peer: &'a str) -> Option<ChangedField<'a>> {
    let mut changed = None;
    let mut other = align(source, peer)
        .unwrap_or_else(|| peer.lines().collect())
        .into_iter();
    let mut start = 0;
    for line in source.split_inclusive('\n') {
        let row = line.trim_end_matches(['\r', '\n']);
        let end = start + row.trim_end().len();
        start += line.len();
        let peer = other.next()?;
        if row == peer {
            continue;
        }
        let (label, value) = field(row)?;
        let (key, alternative) = field(peer)?;
        if label != key || changed.is_some() || value == alternative {
            return None;
        }
        changed = Some(ChangedField {
            label,
            value,
            alternative,
            offset: end - value.len(),
        });
    }
    let changed = changed?;
    (other.next().is_none()
        && source
            .lines()
            .filter_map(field)
            .filter(|(key, _)| *key == changed.label)
            .count()
            == 1)
        .then_some(changed)
}
