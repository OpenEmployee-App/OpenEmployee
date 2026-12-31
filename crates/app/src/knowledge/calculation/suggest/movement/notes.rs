//! Select explicit annual amounts from a single reported statement.
use super::*;

fn dated_amounts(text: &str, measure: &str) -> Option<BTreeMap<String, usize>> {
    let body = text.strip_prefix(measure)?;
    let series = [
        " were ",
        " was ",
        " totaled ",
        " totalled ",
        " amounted to ",
        ": ",
    ]
    .into_iter()
    .find_map(|prefix| body.strip_prefix(prefix))?;
    let mut positions = BTreeMap::new();
    let mut units = None;
    let mut rest = series;
    loop {
        let (amount, after) = rest.split_once(" in ")?;
        let mut tokens = complete_numbers(amount);
        let n = tokens.next()?;
        let mark = &amount[..n.offset];
        let suffix = &amount[n.offset + n.raw.len()..];
        let currency = mark == "$ " || n.raw.contains('$');
        if tokens.next().is_some()
            || !matches!(mark, "" | "$ ")
            || (mark == "$ " && n.has_unit_mark())
            || n.raw.contains(['%', '\u{066a}'])
            || !matches!(
                suffix,
                "" | " thousand"
                    | " million"
                    | " billion"
                    | " units"
                    | " hours"
                    | " kg"
                    | " items"
                    | " shares"
            )
            || (currency && !matches!(suffix, "" | " thousand" | " million" | " billion"))
            || *units.get_or_insert((currency, suffix)) != (currency, suffix)
        {
            return None;
        }
        let year = after.get(..4)?;
        table::annual_heading(year)?;
        if positions.len() >= 8
            || positions
                .insert(year.to_owned(), text.len() - rest.len() + n.offset)
                .is_some()
        {
            return None;
        }
        let tail = &after[4..];
        if tail.is_empty() {
            break;
        }
        rest = [
            ", and ",
            " and ",
            ", compared with ",
            ", compared to ",
            " compared with ",
            " compared to ",
            ", ",
        ]
        .into_iter()
        .find_map(|s| tail.strip_prefix(s))?;
    }
    (positions.len() >= 2).then_some(positions)
}

pub(super) struct Source {
    pub(super) row: usize,
    pub(super) periods: BTreeMap<String, String>,
}

pub(super) fn pair<'a>(
    measure: &str,
    from: &str,
    to: &str,
    rows: &[KnowledgeHit],
    choices: &'a Choices,
) -> Option<(Source, &'a str, &'a str)> {
    let mut found = None;
    if annual::proposed(measure) {
        return None;
    }
    for (index, row) in rows.iter().enumerate() {
        if row.precedence.is_some() {
            return None;
        }
        let text = row.excerpt.to_ascii_lowercase();
        if !text.contains(measure) {
            continue;
        }
        if let Some(fields) = table_cells(&row.locator, &row.excerpt) {
            let label = fields[0].value.trim().to_ascii_lowercase();
            let (qualifier, subject) = label.split_once(' ')?;
            if !annual::proposed(qualifier)
                || subject != measure
                || fields[1..]
                    .iter()
                    .any(|v| v.value.to_ascii_lowercase().contains(measure))
            {
                return None;
            }
            continue;
        }
        if found.is_some()
            || row.authority != "record"
            || annual::proposed(&row.title.to_ascii_lowercase())
            || text.matches(measure).count() != 1
        {
            return None;
        }
        let offset = text.find(measure)?;
        let prefix = text[..offset].trim_end_matches([' ', '\t']);
        if !prefix.is_empty() && !prefix.ends_with(['.', '!', '?', '\n']) {
            return None;
        }
        let tail = &text[offset..];
        let end = tail
            .char_indices()
            .find_map(|(i, c)| {
                (c == '\n' || (c == '.' && tail[i + 1..].starts_with(char::is_whitespace)))
                    .then_some(i)
            })
            .unwrap_or(tail.len());
        let clause = tail[..end]
            .trim_end()
            .strip_suffix('.')
            .unwrap_or(tail[..end].trim_end());
        let list = annual::series(clause, measure, Operator::PercentageChange)
            .or_else(|| dated_amounts(clause, measure))?;
        let pick = |year: &str| {
            let at = offset + *list.get(year)?;
            choices
                .iter()
                .find(|(_, s)| s.citation_id == row.citation_id && s.offset == at)
                .map(|(k, _)| k.as_str())
        };
        // The map is a reading aid. A third, unselectable observation must
        // neither become an input nor hide two complete requested amounts.
        let periods = list
            .keys()
            .filter_map(|year| Some((year.clone(), pick(year)?.to_owned())))
            .collect();
        found = Some((
            Source {
                row: index,
                periods,
            },
            pick(from)?,
            pick(to)?,
        ));
    }
    found
}
