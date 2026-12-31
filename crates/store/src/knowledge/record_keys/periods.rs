//! A reporting period can identify a row even when the account is unchanged.
use chrono::NaiveDate;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Period {
    Day,
    Month,
    Quarter,
    Year,
}

fn heading(line: &str) -> Option<Period> {
    let (key, _) = line.split_once(['|', '\t'])?;
    match key.trim().to_lowercase().as_str() {
        "year" | "año" | "année" | "jahr" | "ano" | "年" | "年度" | "연도" | "السنة" | "वर्ष" => {
            Some(Period::Year)
        }
        "month" | "mes" | "mois" | "monat" | "mês" | "月份" | "月" | "월" | "الشهر" | "महीना" => {
            Some(Period::Month)
        }
        "date" | "day" | "fecha" | "datum" | "data" | "日期" | "日付" | "날짜" | "التاريخ"
        | "तारीख" => Some(Period::Day),
        "quarter" | "trimestre" | "quartal" | "季度" | "四半期" | "분기" | "الربع" | "तिमाही" => {
            Some(Period::Quarter)
        }
        _ => None,
    }
}

fn kind(value: &str, years: bool) -> Option<Period> {
    // Four digits alone may be an amount or a stock number. Only a year
    // column establishes their meaning; don't change normal month lookups.
    if years && value.len() == 4 && value != "0000" && value.bytes().all(|b| b.is_ascii_digit()) {
        return Some(Period::Year);
    }
    let (year, part) = value.split_once('-')?;
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match part.as_bytes() {
        [b'Q', b'1'..=b'4'] => Some(Period::Quarter),
        [b'0', b'1'..=b'9'] | [b'1', b'0'..=b'2'] => Some(Period::Month),
        [_, _, b'-', _, _] => NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .ok()
            .map(|_| Period::Day),
        _ => None,
    }
}

fn periods(text: &str, years: bool) -> impl Iterator<Item = &str> {
    text.split(|c: char| {
        (!c.is_alphanumeric() || super::prose(c)) && !matches!(c, '-' | '_' | '/' | '.')
    })
    .map(|token| token.trim_end_matches('.'))
    .filter(move |token| kind(token, years).is_some())
}

pub(super) fn requested(question: &str, years: bool) -> Option<&str> {
    let mut keys = periods(question, years);
    let target = keys.next()?;
    if keys.next().is_some() || question.matches(target).count() != 1 {
        return None;
    }
    // A boundary ("before March") is not itself a request for March's row.
    let (prefix, suffix) = question.split_once(target)?;
    let qualifier = prefix
        .split_whitespace()
        .next_back()
        .unwrap_or_default()
        .to_lowercase();
    let at_end = suffix
        .trim_matches(|c: char| c.is_whitespace() || ".?!؟。？！".contains(c))
        .is_empty();
    ((at_end
        && matches!(
            qualifier.as_str(),
            "for" | "in" | "on" | "during" | "en" | "para" | "pour" | "für" | "im" | "em" | "في"
        ))
        || suffix.starts_with(['の', '的']))
    .then_some(target)
}

pub(super) fn wrong_row(
    question: &str,
    title: &str,
    location: &str,
    text: &str,
    quote: &str,
) -> bool {
    let mut rows = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .peekable();
    let header = rows.peek().and_then(|row| heading(row));
    let years = header == Some(Period::Year);
    let Some(target) = requested(question, years) else {
        return false;
    };
    let target_kind = kind(target, years);
    if (header.is_some() && header != target_kind)
        || periods(title, years).next().is_some()
        || periods(location, years).next().is_some()
        || text.find(quote) != text.rfind(quote)
        || quote.trim().is_empty()
    {
        return false;
    }
    let mut shape = None;
    let mut seen = BTreeSet::new();
    let mut requested = None;
    let mut quoted = None;
    for (index, row) in rows.enumerate() {
        let Some((key, cells)) = row.split_once(['|', '\t', ':']) else {
            return false;
        };
        let delim = char::from(row.as_bytes()[key.len()]);
        let key = key.trim();
        if periods(cells, years).next().is_some() {
            return false;
        }
        let cells = cells.split(delim).map(str::trim).collect::<Vec<_>>();
        let layout = (delim, cells.len());
        if cells.iter().any(|s| s.is_empty()) || shape.replace(layout).is_some_and(|p| p != layout)
        {
            return false;
        }
        if index == 0 && header.is_some() {
            let labels = row
                .split(delim)
                .map(|s| s.trim().to_lowercase())
                .collect::<BTreeSet<_>>();
            if labels.len() != cells.len() + 1 {
                return false;
            }
            continue;
        }
        if kind(key, years) != target_kind || !seen.insert(key) {
            return false;
        }
        if key == target {
            requested = Some(cells);
        } else if row.contains(quote) {
            quoted = Some((cells, row.trim() == quote.trim()));
        }
    }
    let (Some(requested), Some((quoted, whole_row))) = (requested, quoted) else {
        return false;
    };
    // A different branch, item or account is not a comparable reporting row.
    let mut changes = requested.into_iter().zip(quoted).filter(|(a, b)| a != b);
    changes
        .next()
        .is_some_and(|(_, b)| whole_row || b == quote.trim())
        && changes.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::super::other_visible_row;

    fn held(question: &str, register: &str, quote: &str) -> bool {
        other_visible_row(question, "Payments", "Ledger", register, quote)
    }

    #[test]
    fn a_period_heading_keeps_the_value_with_its_row() {
        for (q, rows) in [
            (
                "Status in 2023?",
                "Year | Port | Status\n2022 | East | Blocked\n2023 | East | Ready",
            ),
            (
                "Estado en 2023?",
                "Año\tPuerto\tEstado\n2023\tEast\tReady\n2022\tEast\tBlocked",
            ),
            (
                "Status in 2025-10?",
                "Month | Status\n2025-10 | Ready\n2025-09 | Blocked",
            ),
            (
                "Status for 2025-Q4?",
                "Quarter | Status\n2025-Q3 | Blocked\n2025-Q4 | Ready",
            ),
            (
                "Status on 2025-10-11?",
                "Date\tStatus\n2025-10-10\tBlocked\n2025-10-11\tReady",
            ),
        ] {
            assert!(held(q, rows, "Blocked"), "{q}");
            assert!(!held(q, rows, "Ready"));
        }
        let register = "Year | Port | Status\n2022 | East | Blocked\n2023 | East | Ready";
        for ambiguous in [
            register.replace("Year", "Order"),
            register.replace("Year", "Month"),
            register.replace("Port | Status", "Port | Port"),
            register.replace("Port | Status", "Status"),
            register.replace("2023 | East", "2023 | West"),
            register.replace("2023 | East", "2023 | 2024"),
            register.replace("2023 | East", "2023 | [redacted]"),
            register.lines().skip(1).collect::<Vec<_>>().join("\n"),
        ] {
            assert!(
                !held("Status in 2023?", &ambiguous, "Blocked"),
                "{ambiguous}"
            );
        }
        for question in [
            "Status before 2023?",
            "Compare 2022 with 2023?",
            "Status in 2023-Q1?",
        ] {
            assert!(!held(question, register, "Blocked"));
        }
        assert!(held(
            "Amount for 2025-03?",
            "2025-03 | 1200\n2025-04 | 3300",
            "3300"
        ));
    }

    #[test]
    fn a_unique_value_in_a_different_reporting_period_is_not_support() {
        for (question, register, incorrect, correct) in [
            (
                "Status for 2026-08?",
                "2026-08 | Vale | Deferred\r\n2026-09 | Vale | Reopened",
                "Reopened",
                "Deferred",
            ),
            (
                "Status für 2026-Q4?",
                "2027-Q1\tPR-53\tAngehalten\n2026-Q4\tPR-53\tBestätigt",
                "Angehalten",
                "Bestätigt",
            ),
            (
                "Statut pour 2028-02-29 ?",
                "2028-02-28: Clos\n2028-02-29: Ouvert",
                "Clos",
                "Ouvert",
            ),
            (
                "2026-09の納品状況は？",
                "2026-08 | 配送中\n2026-09 | 完了",
                "配送中",
                "完了",
            ),
            (
                "Estado en 2026-04",
                "2026-04 | Sur | En espera\n2026-05 | Sur | Pagado",
                "Pagado",
                "En espera",
            ),
        ] {
            assert!(held(question, register, incorrect), "{question}");
            assert!(!held(question, register, correct), "{question}");
        }
    }

    #[test]
    fn comparisons_and_ambiguous_rows_do_not_acquire_an_inferred_period() {
        let table = "2026-08 | Vale | Deferred\n2026-09 | Vale | Reopened";
        for q in [
            "Status before 2026-08?",
            "Compare status for 2026-08 and 2026-09",
            "Status for 2026-08 compared to last month?",
            "Status for 2026-08-01?",
            "Status for FY-2026-08?",
            "Status for 2026-07?",
            "Status for 2026-08/2?",
        ] {
            assert!(!held(q, table, "Reopened"), "{q}");
        }
        let q = "Status for 2026-08?";
        assert!(held(q, table, "2026-09 | Vale | Reopened"));
        for other in [
            table.replace("09 | Vale", "09 | West"),
            table.replace("2026-09", "2026-13"),
            table.replace("Reopened", "Reopened | Today"),
            table.replace("2026-09", "2026-Q3"),
            table.replace("Deferred", "[redacted]"),
            table.replace("Deferred", "Reopened"),
            format!("{table}\n2026-08 | Vale | Closing"),
            format!("Comment\n{table}"),
        ] {
            assert!(!held(q, &other, "Reopened"));
        }
        assert!(!held(q, table, "2026-09"));
        assert!(!held(q, table, "open"));
        assert!(!held(q, table, "Deferred\n2026-09 | Vale | Reopened"));
        assert!(!held(
            "Status on 2026-02-28",
            "2026-02-28: Open\n2026-02-29: Closed",
            "Closed"
        ));
        for (title, locator) in [
            ("2026-08", "Item"),
            ("Sheet", "2026-09"),
            ("[redacted]", "Log"),
        ] {
            assert!(!other_visible_row(q, title, locator, table, "Reopened"));
        }
    }
}
