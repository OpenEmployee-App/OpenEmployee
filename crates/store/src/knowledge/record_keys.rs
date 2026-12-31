//! Literal record references in otherwise free-form answers.
use std::collections::BTreeSet;
use unicode_segmentation::UnicodeSegmentation;
mod periods;

// Han, kana and Hangul can touch ASCII invoice or issue keys without
// spaces. Keep the same script boundaries as knowledge_pairs (0073).
fn prose(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
        | '\u{3041}'..='\u{309f}' | '\u{30a1}'..='\u{30ff}' | '\u{ac00}'..='\u{d7a3}')
}

// Reserve automatic checking for explicit keys such as INV-0048, TX-145.3
// or OPS-7-A. Do not interpret dates, plain numbers or prose as keys.
fn keys(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0;
    text.grapheme_indices(true)
        .filter(|(_, g)| {
            !g.starts_with(|c: char| c.is_alphanumeric() && !prose(c))
                && !matches!(
                    *g,
                    "_" | "." | "/" | "-" | "\u{2010}" | "\u{2011}" | "\u{ff0d}"
                )
        })
        .chain([(text.len(), "")])
        .filter_map(move |(end, separator)| {
            let offset = start;
            let key = text[start..end].trim_end_matches('.');
            start = end + separator.len();
            let (prefix, number) = key.split_once('-')?;
            (prefix.len() >= 2
                && prefix.starts_with(|c: char| c.is_ascii_uppercase())
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && number.starts_with(|c: char| c.is_ascii_digit()))
            .then_some((offset, key))
        })
}

// Test the edges of this occurrence. Another standalone copy of the
// identifier does not validate a phrase clipped inside a different key.
pub(super) fn intact_edge(text: &str) -> impl Fn(usize) -> bool {
    let ranges: Vec<_> = keys(text).map(|(p, key)| p..p + key.len()).collect();
    move |position| {
        let next = ranges.partition_point(|r| r.end <= position);
        ranges.get(next).is_none_or(|r| position <= r.start)
    }
}

pub(super) fn present(draft: &str) -> bool {
    keys(draft).next().is_some()
}

// Reopening a saved finding must consider the same period selectors as
// the original check, including a year under an explicit year heading.
pub(super) fn selects_row(question: &str) -> bool {
    present(question)
        || periods::requested(question, false).is_some()
        || periods::requested(question, true).is_some()
}

fn subject(question: &str) -> Option<&str> {
    let mut requested = keys(question).map(|(_, key)| key);
    let first = requested.next()?;
    requested.all(|key| key == first).then_some(first)
}

// A short answer can omit the ID in the question. Detect a competing
// record of the same kind, not a reference to a linked order or payment.
// Comparisons and evidence with no recognizable ID still need review.
pub(super) fn other_record<'a>(question: &str, cited: impl IntoIterator<Item = &'a str>) -> bool {
    let Some(subject) = subject(question) else {
        return false;
    };
    let prefix = subject.split_once('-').unwrap().0;
    let mut competitor = false;
    for (_, key) in cited.into_iter().flat_map(keys) {
        if key == subject {
            return false;
        }
        competitor |= key.split_once('-').is_some_and(|(kind, _)| kind == prefix);
    }
    competitor
}

// A title or location naming an item can narrow the scope of the whole
// passage. Do not infer row ownership from a redacted projection either.
pub(super) fn other_visible_row(
    question: &str,
    title: &str,
    location: &str,
    text: &str,
    quote: &str,
) -> bool {
    !present(title)
        && !present(location)
        && ![title, location, text]
            .iter()
            .any(|s| s.contains("[redacted]"))
        && (other_row(question, text, quote)
            || periods::wrong_row(question, title, location, text, quote))
}

// Different prefixes can identify a linked order and shipment, not a list
// of orders. Only distinct keys of one kind define an explicit selection.
fn same_kind_selection(wanted: &BTreeSet<&str>) -> bool {
    let mut kinds = wanted.iter().map(|key| key.split_once('-').unwrap().0);
    let Some(first) = kinds.next() else {
        return false;
    };
    wanted.len() > 1 && kinds.all(|kind| kind == first)
}

// Match the entire request, not a word that also occurs in ordinary lookups.
pub(super) fn open_comparison(question: &str) -> Option<&str> {
    let key = subject(question)?;
    let (verb, rest) = question.trim().split_once(key)?;
    let relation = rest
        .trim()
        .trim_end_matches(['.', '?'])
        .to_ascii_lowercase();
    (verb.trim().eq_ignore_ascii_case("compare")
        && matches!(
            relation.split_whitespace().collect::<Vec<_>>().as_slice(),
            [
                "with" | "against" | "to",
                "nearby" | "other" | "neighboring",
                "entries" | "records" | "rows"
            ]
        ))
    .then_some(key)
}

// The caller has already established a complete, uniform register for this
// citation. Only a unique quoted value, never a bare key, anchors a comparison.
pub(super) fn quotes_selected_value(key: &str, text: &str, quote: &str) -> bool {
    if quote.trim().is_empty() {
        return false;
    }
    if text.find(quote) != text.rfind(quote) {
        return unique_cell(text, quote).is_some_and(|row| keys(row).any(|(_, id)| id == key));
    }
    text.lines().any(|row| {
        keys(row).any(|(_, id)| id == key)
            && row
                .split(['|', '\t', ':'])
                .any(|cell| !present(cell) && cell.contains(quote))
    })
}

// Skip a heading only when it explicitly declares the ID columns. Check
// those positions against every row; a caption is not a table schema.
fn register_heading(line: &str) -> Option<(u8, usize, Vec<usize>)> {
    let (first, _) = line.split_once(['|', '\t'])?;
    let delimiter = line.as_bytes()[first.len()];
    let mut labels = BTreeSet::new();
    let mut ids = Vec::new();
    for (column, field) in line.split(char::from(delimiter)).enumerate() {
        let label = field
            .trim_matches(' ')
            .to_ascii_lowercase()
            .replace(['-', '_'], " ");
        if label == "id" || label == "record" || label.ends_with(" id") {
            ids.push(column);
        }
        if column >= 64 || label.trim().is_empty() || present(field) || !labels.insert(label) {
            return None;
        }
    }
    (ids.first() == Some(&0) && ids.len() < labels.len()).then_some((delimiter, labels.len(), ids))
}

// A quantity can also occur inside a key (43 in FB-432). Ignore duplicates
// in declared ID columns only for a single complete value cell. The caller
// separately requires all row shapes and key positions to agree.
fn unique_cell<'a>(text: &'a str, quote: &str) -> Option<&'a str> {
    let mut rows = text.lines().filter(|line| !line.trim().is_empty());
    let header = rows.next()?;
    let (delimiter, _, ids) = register_heading(header)?;
    if header.contains(quote) {
        return None;
    }
    let mut selected = None;
    for row in rows {
        for (column, cell) in row.split(char::from(delimiter)).enumerate() {
            if !ids.contains(&column)
                && cell.contains(quote)
                && (cell.trim_matches(' ') != quote || selected.replace(row).is_some())
            {
                return None;
            }
        }
    }
    selected
}

// A linked order and shipment can identify one row when each ID occupies
// a distinct, consistent column. Never infer a link from narrative text.
fn other_row(question: &str, text: &str, quote: &str) -> bool {
    if !text.contains('\n') || quote.trim().is_empty() || !text.contains(quote) {
        return false;
    }
    let wanted: BTreeSet<_> = keys(question).map(|(_, key)| key).collect();
    if wanted.is_empty() {
        return false;
    }
    let mut shape = None;
    let mut ids = BTreeSet::new();
    let mut matched = false;
    let mut wrong = false;
    let mut rows = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .peekable();
    let heading = rows.peek().and_then(|row| register_heading(row));
    let single_cell = if text.find(quote) != text.rfind(quote) {
        let Some(row) = unique_cell(text, quote) else {
            return false;
        };
        Some(row)
    } else {
        None
    };
    if let Some((delimiter, _, _)) = &heading {
        let alternate = if *delimiter == b'|' { '\t' } else { '|' };
        if text.contains([alternate, '"', '\u{2028}', '\u{2029}']) {
            return false;
        }
        if rows.next().is_some_and(|row| row.contains(quote)) {
            return false;
        }
    }
    for row in rows {
        let Some((first, rest)) = row.split_once([':', '\t', '|']) else {
            return false;
        };
        let delimiter = row.as_bytes()[first.len()];
        let width = row.bytes().filter(|&b| b == delimiter).count();
        if rest.trim().is_empty() {
            return false;
        }
        let mut columns = Vec::new();
        let mut kinds = BTreeSet::new();
        let mut matches = 0;
        let mut quoted_field = false;
        for (column, cell) in row.split(char::from(delimiter)).enumerate() {
            let value = cell.trim_matches(' ');
            if heading.is_some() && (value.is_empty() || value.contains('\r')) {
                return false;
            }
            let Some((_, key)) = keys(value).next() else {
                if column == 0 {
                    return false;
                }
                quoted_field |= cell.contains(quote);
                continue;
            };
            let kind = key.split_once('-').unwrap().0;
            if key != value
                || (column != 0 && delimiter == b':')
                || !kinds.insert(kind)
                || !ids.insert(key)
            {
                return false;
            }
            columns.push((column, kind));
            matches += usize::from(wanted.contains(key));
        }
        if let Some((sep, count, positions)) = &heading
            && (*sep != delimiter
                || *count != width + 1
                || columns.iter().map(|(col, _)| col).ne(positions))
        {
            return false;
        }
        let linked = columns.len() > 1;
        let current = (delimiter, width, columns);
        if shape.as_ref().is_some_and(|expected| *expected != current) {
            return false;
        }
        shape = Some(current);
        matched |= matches == wanted.len();
        if let Some(selected) = single_cell {
            if row == selected {
                wrong = matches == 0;
            }
        } else if let Some(start) = row.find(quote) {
            // A bare key can itself be the answer to a lookup. Require
            // actual quoted content after the key and field separator.
            let value_start = start.max(first.len() + 1);
            wrong = matches == 0
                && (!linked || quoted_field)
                && row
                    .get(value_start..start + quote.len())
                    .is_some_and(|s| !s.trim().is_empty());
        }
    }
    // Only infer exclusion from a comparison when the register accounts
    // for every named key. The same-kind keys necessarily occupy distinct
    // rows because the shape and key checks above forbid duplicates.
    wrong && (matched || (same_kind_selection(&wanted) && wanted.is_subset(&ids)))
}

pub(crate) fn supported<'a>(draft: &str, texts: impl IntoIterator<Item = &'a str>) -> bool {
    let mut needed: BTreeSet<_> = keys(draft).map(|(_, key)| key).collect();
    if needed.is_empty() {
        return true;
    }
    for text in texts {
        for (_, key) in keys(text) {
            needed.remove(key);
        }
        if needed.is_empty() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{other_record, other_row, other_visible_row, supported};

    #[test]
    fn repeated_digits_in_declared_id_columns_are_not_separate_quantities() {
        let table = "ID|Count\nFB-324|18\nFB-432|43\nFB-243|51";
        assert!(other_row("FB-324", table, "43"));
        assert!(!other_row("FB-432", table, "43"));
        assert!(super::quotes_selected_value("FB-432", table, "43"));
        assert!(!super::quotes_selected_value("FB-243", table, "43"));
        for ambiguous in [
            table.replace("|51", "|43"),
            table.replace("|51", "|143"),
            table.replace("|43", "|43 kg"),
            table.replace("Count", "Count 43"),
            table.replace("|43", "|51"),
        ] {
            assert!(!other_row("FB-324", &ambiguous, "43"), "{ambiguous}");
            assert!(!super::quotes_selected_value("FB-432", &ambiguous, "43"));
        }
    }

    #[test]
    fn a_heading_must_describe_every_key_column_in_the_register() {
        let rows = "Order ID | Shipment ID | Port\r\nPO-65 | SH-61 | West\r\nPO-56 | SH-16 | East";
        for table in [rows.into(), rows.replace(" | ", "\t")] {
            for question in ["PO-65", "SH-61", "SH-61 under PO-65"] {
                assert!(other_row(question, &table, "East"));
                assert!(!other_row(question, &table, "West"));
                assert!(!other_row(question, &table, "SH-16"));
            }
            assert!(!other_row("PO-65 under SH-16", &table, "West"));
        }
        for ambiguous in [
            rows.replace("Order ID", "Notes"),
            rows.replace("Shipment ID", "Other order"),
            rows.replace("Shipment ID", "order_id"),
            rows.replace("Port", ""),
            rows.replace(" | Port", ""),
            rows.replace(" | Port", "\tPort"),
            rows.replace("West", "\"West\""),
            rows.replace("West", ""),
            rows.replace("SH-16", "SH-61"),
            rows.replace("SH-16", "TX-16"),
            rows.replace("SH-16", "See SH-16"),
            format!("{rows}\r\nPO-91 | SH-91"),
        ] {
            assert!(!other_row("PO-65", &ambiguous, "East"), "{ambiguous}");
        }
    }

    #[test]
    fn exclude_other_rows_only_when_each_selected_key_has_a_distinct_row() {
        let question = "SH-17 and SH-23";
        let table = "PO-1|SH-17|New\nPO-2|SH-23|Ready\nPO-3|SH-29|Missing";
        assert!(other_row(question, table, "Missing"));
        for value in ["New", "Ready", "SH-29"] {
            assert!(!other_row(question, table, value));
        }
        for uncertain in [
            table.replace("SH-23", "SH-24"),
            table.replace("SH-23", "SH-17"),
            table.replace("SH-23", "IX-23"),
            table.replace("Ready", "Missing"),
            table.replace("SH-23", "[redacted]"),
            format!("{table}\nNote: missing package"),
        ] {
            assert!(!other_visible_row(
                question, "Freight", "Log", &uncertain, "Missing"
            ));
        }
        assert!(!other_row("SH-17 and PO-2", table, "Missing"));
        assert!(!other_visible_row(
            question, "SH-17", "Log", table, "Missing"
        ));
        assert!(!other_visible_row(
            question, "Freight", "SH-23", table, "Missing"
        ));
    }

    #[test]
    fn a_linked_identifier_only_narrows_a_unique_uniform_register() {
        for register in [
            "PO-217 | SH-91 | Waiting\nPO-271 | SH-97 | Delivered",
            "SH-91\tPO-217\tWaiting\r\nSH-97\tPO-271\tDelivered",
            "PO-217|Waiting|SH-91|TX-81\nPO-271|Delivered|SH-97|TX-88",
        ] {
            for requested in [
                "PO-217",
                "SH-91",
                "SH-91 for PO-217",
                "PO-217 / SH-91 / PO-217",
            ] {
                assert!(
                    other_row(requested, register, "Delivered"),
                    "{requested}: {register}"
                );
                assert!(!other_row(requested, register, "Waiting"));
            }
            // A lookup can ask for an identifier itself, and a comparison
            // or a missing link cannot pick out a single target row.
            assert!(!other_row("PO-217", register, "SH-97"));
            for comparison in ["PO-217 or PO-271", "PO-217 and SH-97", "PO-217 and TX-99"] {
                assert!(!other_row(comparison, register, "Delivered"));
            }
            assert!(!other_visible_row(
                "PO-217",
                "PO-217",
                "Log",
                register,
                "Delivered"
            ));
            assert!(!other_visible_row(
                "PO-217",
                "Orders",
                "[redacted]",
                register,
                "Delivered"
            ));
        }
        for register in [
            "PO-217 | SH-91 | Waiting\nPO-271 | SH-91 | Delivered",
            "PO-217 | SH-91 | Waiting\nPO-271 | TX-97 | Delivered",
            "PO-217 | SH-91 | Waiting\nPO-271 | Delivered | SH-97",
            "PO-217 | SH-91 | Delivered\nPO-271 | SH-97 | Delivered",
            "PO-217 | PO-91 | Waiting\nPO-271 | PO-97 | Delivered",
            "PO-217 | SH-91 | Waiting\nPO-271 | See SH-97 | Delivered",
            "PO-217 | SH-91 | Waiting\nPO-271 | SH-97 | Delivered for PO-217",
            "PO-217: SH-91: Waiting\nPO-271: SH-97: Delivered",
        ] {
            assert!(!other_row("PO-217", register, "Delivered"), "{register}");
        }
    }

    #[test]
    fn only_a_unique_value_in_a_uniform_register_identifies_a_different_row() {
        for table in [
            "INV-10: Due.\nINV-11: Settled.",
            " INV-10 | USD | Due.\r\n INV-11 | USD | Settled.",
            "INV-10\tDue.\nINV-11\tSettled.",
            "INV-10: Due.\nINV-11-A: Settled.\nINV-12: Pending.",
        ] {
            assert!(other_row("INV-10?", table, "Settled"), "{table}");
            assert!(!other_row("INV-10?", table, "Due"));
            assert!(!other_row("INV-10 or INV-11?", table, "Settled"));
            assert!(!other_row("Which?", table, "Settled"));
            assert!(!other_row("INV-10?", table, "INV-11"));
        }
        for table in [
            "INV-10: Settled.\nINV-11: Settled.",
            "INV-10: Due.\nINV-11: Settled.\nINV-11: Pending.",
            "INV-10: Replaced by INV-11.\nINV-11: Settled.",
            "INV-10: Due.\nINV-11: Settled for INV-10.",
            "INV-10: Due.\nTX-11: Settled.",
            "INV-10: Due.\nINV-11\tSettled.",
            "INV-10 | Due.\nINV-11 | Closed | Settled.",
            "The account is INV-10.\nINV-11: Settled.",
            "INV-10: Due.\n\nRelated entries\nINV-11: Settled.",
            "INV-10: Due.\nINV-11: Settled through TX-39.",
        ] {
            assert!(!other_row("INV-10?", table, "Settled"), "{table}");
        }
        assert!(!other_row("INV-10?", "INV-10: Due.\nINV-11: xxxxx", "xxx"));
        assert!(!other_row(
            "INV-10?",
            "INV-10: Due.\nINV-11: Paid.",
            "INV-11: "
        ));
        assert!(!other_row(
            "INV-10?",
            "INV-10: Due.\nINV-11: Paid.",
            "Due.\nINV-11: Paid."
        ));
    }

    #[test]
    fn a_different_record_is_not_evidence_for_the_named_subject() {
        for question in [
            "Check INV-0048",
            "INV-0048 / INV-0048?",
            "\u{78ba}\u{8a8d}INV-0048\u{306e}",
        ] {
            for wrong in ["INV-48", "INV-0048-A", "INV-0048/2", "INV-0047"] {
                assert!(other_record(question, ["Settled", wrong]));
                assert!(!other_record(question, [wrong, "INV-0048"]));
            }
            for linked in ["TX-0048", "INV2-0048", "Due 2028-02-28", "Settled"] {
                assert!(!other_record(question, [linked]));
            }
        }
        assert!(!other_record("INV-0048 or INV-0047?", ["INV-0047"]));
        assert!(!other_record("What is due?", ["INV-0047"]));
    }

    #[test]
    fn each_record_reference_needs_its_own_complete_match() {
        let sources = ["Receipt:INV-0048.", "Task: TX-145.3, item OPS-7-A"];
        assert!(supported("Use (INV-0048), TX-145.3 and OPS-7-A.", sources));
        assert!(supported("INV-0048 and INV-0048", sources));
        for mismatch in [
            "INV-48",
            "INV-004",
            "INV-0048.7",
            "TX-145",
            "OPS-7",
            "OPS-7-B",
            "INV-0048 and TX-245.3",
            "INV-0048,INV-0049",
        ] {
            assert!(!supported(mismatch, sources), "{mismatch}");
        }
        for text in [
            "INV-0048/5",
            "INV-0048\u{2011}5",
            "INV-0048_A",
            "INV-0048\u{301}",
        ] {
            assert!(!supported("INV-0048", [text]), "{text}");
        }
    }

    #[test]
    fn no_space_is_needed_between_prose_and_an_ascii_key() {
        for (source, answer) in [
            (
                "\u{53d1}\u{7968}INV-459\u{5df2}\u{7ed3}\u{6e05}",
                "INV-459\u{5df2}\u{652f}\u{4ed8}",
            ),
            ("\u{8acb}\u{6c42}\u{66f8}INV-459\u{306f}", "INV-459\u{304c}"),
            ("\u{ccad}\u{ad6c}\u{c11c} INV-459", "INV-459\u{c774}"),
        ] {
            assert!(supported(answer, [source]));
            assert!(!supported(&answer.replace("459", "495"), [source]));
            assert!(!supported(&source.replace("459", "495"), [source]));
        }
    }

    #[test]
    fn prose_dates_and_paraphrases_need_no_invented_record_key() {
        for text in [
            "The week after 2027-01-20.",
            "30-day net terms",
            "ETA: 09:12",
            "non-refundable",
        ] {
            assert!(supported(text, ["Estimated time of arrival"]), "{text}");
        }
    }
}
