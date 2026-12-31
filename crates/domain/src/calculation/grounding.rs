//! Direct extraction is narrower than manual selection of calculation inputs.
use super::{Number, Ratio, ResultValue, numbers};
use serde_json::Number as Claim;

// Compare the actual JSON fact that will be stored and rendered. Never round
// an exact source operand to a float to decide whether a claim matches.
fn decimal(claim: &Claim) -> Option<Ratio> {
    let text = if claim.is_f64() {
        claim.as_f64()?.to_string()
    } else {
        claim.to_string()
    };
    let value = Ratio::decimal(&text).ok()?;
    // All clients, including the browser, must be able to read a whole value.
    (value.n.magnitude() <= (&value.d * 9_007_199_254_740_991_i64).magnitude()).then_some(value)
}

fn space(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\t' | '\n' | '\r')
}

fn currency(c: char) -> bool {
    matches!(c, '$' | '\u{00a2}'..='\u{00a5}' | '\u{20a0}'..='\u{20cf}')
}

fn has_decimal(token: &Number) -> bool {
    let raw = token
        .raw
        .trim_start_matches(['(', '+', '-', '$'])
        .trim_end_matches([')', '%', '\u{066a}']);
    raw.split_once('.')
        .is_some_and(|(_, fraction)| !fraction.is_empty())
}

// A period directly after a complete decimal can terminate a sentence. It
// must not make a separated fragment such as 12. 75 look like a quantity.
fn sentence_period_before(left: &str) -> bool {
    let Some(prefix) = left.strip_suffix('.') else {
        return false;
    };
    let prefix = prefix.trim_end_matches(space);
    numbers(prefix)
        .into_iter()
        .last()
        .is_some_and(|token| token.offset + token.raw.len() == prefix.len() && has_decimal(&token))
}

fn sentence_punctuation_after(token: &Number, after: &str) -> bool {
    let after = after.trim_start_matches(space);
    if after.starts_with(['?', '!']) {
        return after[1..].is_empty() || after[1..].starts_with(char::is_whitespace);
    }
    let Some(rest) = after.strip_prefix('.') else {
        return false;
    };
    let rest = rest.trim_start_matches(space);
    has_decimal(token) && (rest.is_empty() || !rest.starts_with(char::is_numeric))
}

// A sign can precede both a code and a symbol ("- USD $ 12"). Stop at
// cell and line boundaries; the charge may be next to another amount.
fn before_mark(mut left: &str) -> &str {
    loop {
        let bare = left.trim_end_matches(currency);
        let prefix = bare.trim_end_matches(|c: char| c.is_ascii_uppercase());
        let rest = match bare.len() - prefix.len() {
            3 => prefix,                                 // USD
            1..=2 if bare.len() != left.len() => prefix, // C$, US$
            _ => bare,
        };
        if rest.len() == left.len() {
            return left;
        }
        left = rest.trim_end_matches(space);
    }
}

// A tax basis following a scaled dollar amount inside running prose
// distinguishes an explanatory aside from an accounting debit.
fn tax_aside(before: &str, token: &Number, after: &str) -> bool {
    let before = if token.raw.starts_with('$') {
        before
    } else if let Some(left) = before.strip_suffix(space).and_then(|s| s.strip_suffix('$')) {
        left
    } else {
        return false;
    };
    let Some(prefix) = before.trim_end_matches(space).strip_suffix('(') else {
        return false;
    };
    if !prefix.ends_with(space)
        || !prefix
            .trim_end_matches(space)
            .ends_with(char::is_alphabetic)
        || token.raw.contains(['%', '+', '-', '(', ')'])
    {
        return false;
    }
    let Some((description, rest)) = after.split_once(')') else {
        return false;
    };
    if description.len() > 48
        || description.contains(['\n', '\r', '\t'])
        || !(rest.is_empty() || rest.starts_with([' ', '.', ',', ';', '\n', '\r']))
    {
        return false;
    }
    let mut words = description.split_whitespace();
    matches!(
        words.next(),
        Some("thousand" | "million" | "billion" | "trillion")
    ) && matches!(
        words.next(),
        Some("pre-tax" | "before-tax" | "after-tax" | "post-tax" | "tax-effected")
    ) && words.next().is_none()
}

fn standalone(text: &str, token: &Number, allow_sentence: bool) -> bool {
    let before = &text[..token.offset];
    let after = &text[token.offset + token.raw.len()..];
    let boundary = |c: char| c.is_whitespace() || "[]{};=|\"'".contains(c);
    let aside = allow_sentence && tax_aside(before, token, after);
    if !aside && before.ends_with(|c: char| !boundary(c) && c != ':') {
        return false;
    }
    if allow_sentence && sentence_period_before(before.trim_end_matches(space)) {
        return false;
    }
    // Keep cells and lines separate. Within one cell, spaces can be part
    // of a grouped amount, a sign, a clock time, a fraction or a percent.
    let digit = |c: char| c.is_numeric();
    let left = before.trim_end_matches(space);
    let prefix = before_mark(left);
    let right = after.trim_start_matches(space);
    let separators = [':', '\'', '\u{2019}', '.', ','];
    let joins = [
        '/', '\u{2044}', '-', '\u{2212}', '\u{2013}', '\u{2014}', '+', '\u{066b}', '\u{066c}',
    ];
    if token.raw.contains(['%', '\u{066a}'])
        && (token.raw.contains('$') || left.ends_with(currency))
        || left.ends_with(digit)
        || right.starts_with(digit)
        || prefix.ends_with(joins)
        || right.starts_with(joins)
        || prefix.ends_with(['#', '\u{066a}'])
        || (prefix.ends_with('(') && !aside)
        || right.starts_with(['%', '\u{066a}', '\u{2030}', ')'])
        || left.strip_suffix(separators).is_some_and(|s| {
            s.trim_end_matches(space)
                .trim_end_matches([')', '%', '\u{066a}'])
                .ends_with(digit)
                && (!allow_sentence || !sentence_period_before(left))
        })
        || right.strip_prefix(separators).is_some_and(|s| {
            s.trim_start_matches(space).starts_with(digit)
                && (!allow_sentence || !sentence_punctuation_after(token, right))
        })
    {
        return false;
    }
    // A thousands group may not begin with zero. In particular, never
    // turn the unsupported decimal comma in 0,125 into 125.
    let units = super::dollar_debit(&token.raw)
        .unwrap_or_else(|| token.raw.trim_start_matches(['+', '-', '(', '$']));
    if units
        .strip_prefix(['0', '\u{0660}', '\u{06f0}'])
        .is_some_and(|s| s.starts_with(digit) || s.starts_with([',', '\u{066c}']))
    {
        return false;
    }
    // Do not take a year, date component, fraction, time, range endpoint,
    // identifier fragment or a malformed decimal as an independent quantity.
    if let Some(rest) = after.strip_prefix(['.', ',']) {
        if allow_sentence && sentence_punctuation_after(token, after) {
            return true;
        }
        return rest.is_empty() || rest.starts_with(boundary);
    }
    after.is_empty()
        || after.starts_with(boundary)
        || (allow_sentence && sentence_punctuation_after(token, after))
}

// A detached percent sign can also be an operator. Accept one typographic
// gap only when the mark closes the cell or statement, and bind the entire
// visible span to a fraction. The historical tokenizer remains unchanged.
fn with_rate_suffix(text: &str, mut token: Number) -> Number {
    if !token.raw.is_ascii() || token.has_unit_mark() || token.raw.ends_with(')') {
        return token;
    }
    let tail = &text[token.offset + token.raw.len()..];
    let Some(rest) = tail
        .strip_prefix([' ', '\u{a0}', '\u{202f}'])
        .and_then(|s| s.strip_prefix('%'))
    else {
        return token;
    };
    let next = rest.trim_start_matches(space);
    if !next.is_empty() && !next.starts_with(['\t', '\r', '\n', ';', '|']) && next != "." {
        return token;
    }
    let raw = &text[token.offset..text.len() - rest.len()];
    let Ok(rate) = Ratio::decimal(raw) else {
        return token;
    };
    token.raw = raw.to_owned();
    token.numerator = rate.n.to_string();
    token.denominator = rate.d.to_string();
    token
}

// Spaced parentheses in prose can be explanatory. Require a dollar mark
// and a complete field (including the delimiter reader's "B: " prefix).
fn debit_field(text: &str, token: &Number) -> Option<Number> {
    const BOUNDARY: [char; 5] = ['\t', '\r', '\n', ';', '|'];
    let before = text[..token.offset].trim_end_matches(space);
    let prefix = if token.raw.starts_with('$') {
        before
    } else {
        before.strip_suffix('$')?.trim_end_matches(space)
    };
    let left = prefix.strip_suffix('(')?;
    let after = text[token.offset + token.raw.len()..]
        .trim_start_matches(space)
        .strip_prefix(')')?;
    let rest = after.trim_start_matches(space);
    if !rest.is_empty() && !rest.starts_with(BOUNDARY) {
        return None;
    }
    let field = left.rsplit(BOUNDARY).next()?.trim();
    if !field.is_empty()
        && !field.strip_suffix(':').is_some_and(|label| {
            (1..=3).contains(&label.len()) && label.bytes().all(|b| b.is_ascii_uppercase())
        })
    {
        return None;
    }
    let raw = &text[left.len()..text.len() - after.len()];
    super::dollar_debit(raw)?;
    let value = Ratio::decimal(raw).ok()?;
    Some(Number {
        offset: left.len(),
        raw: raw.to_owned(),
        numerator: value.n.to_string(),
        denominator: value.d.to_string(),
    })
}

fn with_unit_marks(text: &str, token: Number) -> Number {
    debit_field(text, &token).unwrap_or_else(|| with_rate_suffix(text, token))
}

/// A cell address may stand for one whole quantity, including a currency
/// separated by a space or a trailing unit. Never guess between two tokens.
pub fn cell_amount(text: &str) -> Option<Number> {
    let mut tokens = numbers(text).into_iter();
    let token = with_unit_marks(text, tokens.next()?);
    (tokens.next().is_none() && standalone(text, &token, false)).then_some(token)
}

/// Only whole quantities may receive a model-selectable reference. A cell
/// that fails the single-value check must not expose fragments as tags.
pub fn complete_numbers(text: &str) -> impl Iterator<Item = Number> + '_ {
    numbers(text)
        .into_iter()
        .map(move |token| with_unit_marks(text, token))
        .filter(|token| standalone(text, token, true))
}

/// Locate a unique complete quantity in one visible passage. Repeated values
/// cannot be attributed to a particular occurrence from a passage label alone.
pub fn source_number(text: &str, claim: &Claim) -> Option<Number> {
    let value = decimal(claim)?;
    let (n, d) = (value.n.to_string(), value.d.to_string());
    let mut matches =
        complete_numbers(text).filter(|token| token.numerator == n && token.denominator == d);
    let number = matches.next()?;
    matches.next().is_none().then_some(number)
}

impl ResultValue {
    /// A rounded display can be copied as text, but it is not the exact
    /// numeric result of a calculation such as 1 / 3.
    pub fn matches_number(&self, claim: &Claim) -> bool {
        let Self::Decimal {
            numerator,
            denominator,
            display,
        } = self
        else {
            return false;
        };
        decimal(claim).is_some_and(|v| {
            v.n.to_string() == *numerator
                && v.d.to_string() == *denominator
                && Ratio::decimal(display).is_ok_and(|shown| shown == v)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cell_is_only_an_operand_when_it_means_one_complete_quantity() {
        for (cell, expected) in [
            ("USD  1,700.25 million", "1,700.25"),
            ("$  (1,200)", "(1,200)"),
            (" 13.5% ", "13.5%"),
            ("12 %", "12 %"),
            ("~ 25 units", "25"),
        ] {
            let amount = cell_amount(cell).unwrap();
            assert_eq!(amount.raw, expected);
            assert_eq!(amount.offset, cell.find(expected).unwrap());
        }
        for cell in [
            "12 % 3",
            "12 500",
            "( 40 )",
            "12+45",
            "12 - 13",
            "2024-06-12",
            "12:45",
            "AB-123",
            "Ship 4 of 5",
            "5 and 5",
            "1/4",
        ] {
            assert!(cell_amount(cell).is_none(), "{cell}");
        }
    }

    #[test]
    fn source_numbers_retain_exact_visible_spans_and_units() {
        let text = "Café: $1,025.50; discount 5%, credit (10.25). Count:32";
        for (fact, expected) in [
            (json!(1025.5), "$1,025.50"),
            (json!(0.05), "5%"),
            (json!(-10.25), "(10.25)"),
            (json!(32), "32"),
        ] {
            let token = source_number(text, fact.as_number().unwrap()).unwrap();
            assert_eq!(token.raw, expected);
            assert_eq!(token.offset, text.find(expected).unwrap());
        }
        for wrong in [json!(5), json!(10.25), json!(25.5)] {
            assert!(source_number(text, wrong.as_number().unwrap()).is_none());
        }
    }

    #[test]
    fn reject_fragments_ambiguous_sources_and_lossy_values() {
        for text in [
            "2027-12-02",
            "12-15",
            "1/12",
            "12/24",
            "12:15",
            "10:12",
            "12.2.5",
            "Order#12",
            "INV-12",
            "12-AB",
            "SKU.12",
            "12kg",
            "訂12",
            "12個",
            "12_34",
            "12,34",
            "12.00 and $12",
            "12 + 12",
            "12.0000000000000001",
            "−12",
            "12–24",
            "12%",
            "($12)",
            "1.2e12",
        ] {
            assert!(source_number(text, &12.into()).is_none(), "{text}");
        }
        let too_big = 9_007_199_254_740_993_u64;
        assert!(source_number(&too_big.to_string(), &too_big.into()).is_none());
    }

    #[test]
    fn spaced_notation_cannot_supply_a_partial_operand() {
        for text in [
            "Total: 12 500",
            "Total: 12\u{202f}500",
            "Total: 1\u{a0}012",
            "Price: 12'500",
            "Price: 1'012",
            "Fee: 12 %",
            "Fee: 12\u{a0}\u{2030}",
            "Change: - 12",
            "Charge: ( 12 )",
            "Offset: \u{2212} 12",
            "Range: 12 - 17",
            "Range: 9 \u{2013} 12",
            "Time 08: 12",
            "Time 12 : 45",
            "Weight: 12 1/4",
            "Fraction: 1 / 12",
            "3 / 12",
            "Lot # 12",
            "Item 0012",
            "Reference: 12 / 44",
        ] {
            assert!(source_number(text, &12.into()).is_none(), "{text}");
        }
        for text in [
            "Total: 12 units",
            "Available: 12, reserved: 13",
            "3\t12\t500",
            "10\r\n12\n22",
            "Slot 9: count 12.",
            "Count = 12",
            "Count: '12'",
        ] {
            assert!(source_number(text, &12.into()).is_some(), "{text}");
        }
    }

    #[test]
    fn separated_percent_is_one_complete_rate_or_no_operand() {
        for separator in [" ", "\u{a0}", "\u{202f}"] {
            let raw = format!("7.5{separator}%");
            let text = format!("Café: {raw}; next");
            let rate = complete_numbers(&text).next().unwrap();
            assert_eq!(rate.raw, raw);
            assert_eq!(rate.offset, text.find("7.5").unwrap());
            assert_eq!(
                (rate.numerator.as_str(), rate.denominator.as_str()),
                ("3", "40")
            );
            assert!(rate.has_unit_mark());
            assert!(source_number(&text, json!(7.5).as_number().unwrap()).is_none());
            assert_eq!(
                source_number(&text, json!(0.075).as_number().unwrap()),
                Some(rate)
            );
        }
        for text in [
            "12 % 5",
            "12 % + 8",
            "$12 %",
            "12  %",
            "12 %%",
            "12 %/yr",
            "0,125 %",
            "12 %3",
            "( 12 % )",
            "12 % of 30",
            "12 % - 15 %",
        ] {
            assert!(
                !complete_numbers(text).any(|n| n.raw.starts_with("12")),
                "{text}"
            );
        }
    }

    #[test]
    fn isolated_accounting_debits_keep_the_currency_sign_and_both_parentheses() {
        for raw in [
            "( $ 2,100.75 )",
            "($ 2,100.75)",
            "( $2,100.75 )",
            "(\u{a0}$\u{202f}2,100.75\u{a0})",
        ] {
            let text = format!("A: Débit\tB: {raw}\tC: 3");
            let debit = source_number(&text, json!(-2100.75).as_number().unwrap()).unwrap();
            assert_eq!(debit.raw, raw);
            assert_eq!(debit.offset, text.find(raw).unwrap());
            assert_eq!((&*debit.numerator, &*debit.denominator), ("-8403", "4"));
            assert!(debit.has_unit_mark());
            assert!(source_number(&text, json!(2100.75).as_number().unwrap()).is_none());
            let cell = cell_amount(raw).unwrap();
            assert_eq!(cell.offset, 0);
            assert_eq!(cell.raw, debit.raw);
        }
        for text in [
            "( 85 )",
            "( $ 0,125 )",
            "( $ 085 )",
            "( $ -85 )",
            "( $ 85% )",
            "( $ 85 % )",
            "( $  85 )",
            "($\t85 )",
            "( $ 8 5 )",
            "( $ 85 ) 100",
            "( $ 85 ) %",
            "- ( $ 85 )",
            "(( $ 85 ))",
            "Budget ( $ 85 )",
            "Loss: -85 ( $ 85 )",
            "( $ 85 ) other",
            "( $ 85",
            "($ 85).5",
        ] {
            assert!(
                !complete_numbers(text).any(|n| n.numerator == "85" || n.raw.contains('$')),
                "{text}"
            );
            assert!(cell_amount(text).is_none(), "{text}");
        }
    }

    #[test]
    fn arabic_amounts_retain_the_original_occurrence_and_exact_rate() {
        let text = "الرسوم: (١٬٢٣٤٫٥٠); رقم: ۵۶۷٫۸۹; rate: ٤٫٢٥٪";
        for (claim, raw, n, d) in [
            (json!(-1234.5), "(١٬٢٣٤٫٥٠)", "-2469", "2"),
            (json!(567.89), "۵۶۷٫۸۹", "56789", "100"),
            (json!(0.0425), "٤٫٢٥٪", "17", "400"),
        ] {
            let value = source_number(text, claim.as_number().unwrap()).unwrap();
            assert_eq!(value.offset, text.find(raw).unwrap());
            assert_eq!(value.raw, raw);
            assert_eq!(value.numerator, n);
            assert_eq!(value.denominator, d);
        }
        for rate in ["١٢٪", "۱۲%"] {
            let number = cell_amount(rate).unwrap();
            assert!(number.has_unit_mark());
            assert_eq!(number.numerator, "3");
            assert_eq!(number.denominator, "25");
        }
        assert!(source_number("١٢ and 12", &12.into()).is_none());
    }

    #[test]
    fn mixed_digits_and_unclear_separators_cannot_supply_a_fragment() {
        for text in [
            "١۲",
            "٤5",
            "9۶",
            "١٬٢",
            "١٢٣٤٬٥٦٧",
            "١٫٢٫٣",
            "١٬٢٣٤٫",
            "١.٢٣٤,٥٠",
            "١٢,٣٤",
            "١٢ ٥٠٠",
            "١٢ ٪",
            "٪ ١٢",
            "١٢ ٫ ٣٤",
            "١٢ ٬ ٥٠٠",
            "٠٬١٢٣",
            "12٪",
            "12 ٪",
            "٠١٢",
            "۰۰۱۲",
            "٢٠٢٦-١٢-١٥",
            "- ١٢",
            "٢٣:٤٥",
            "INV-۱۲",
            "١٬٢٣٤%٪",
            "١٢/١٣",
            "١٢٫3",
            "٠١٫٥٠",
        ] {
            assert!(complete_numbers(text).next().is_none(), "{text}");
        }
    }

    #[test]
    fn a_zero_group_cannot_turn_a_decimal_comma_into_a_whole_amount() {
        for text in [
            "0,125",
            "-0,125",
            "(0,125)",
            "+0,125",
            "$0,125",
            "(0,125%)",
            "0,125,000",
        ] {
            assert!(cell_amount(text).is_none(), "{text}");
            assert!(complete_numbers(text).next().is_none(), "{text}");
        }
        assert!(source_number("Credit: 0,125", &125.into()).is_none());
        for (raw, n, d) in [
            ("0.125", "1", "8"),
            ("(1,125)", "-1125", "1"),
            ("10,125.50", "20251", "2"),
        ] {
            let amount = cell_amount(raw).unwrap();
            assert_eq!(
                (amount.numerator.as_str(), amount.denominator.as_str()),
                (n, d)
            );
        }
    }

    #[test]
    fn split_punctuation_never_creates_two_operands() {
        for text in [
            "Paid: 12 . 75",
            "Paid: 12. 75",
            "Paid: 12 .75",
            "Paid: 12 , 500",
            "Paid: 12,\u{202f}500",
            "Paid: 12 ,500",
            "Paid: 12 ' 500",
            "Paid: 12 \u{2019} 500",
            "Paid: ١٢ . ٧٥",
            "Paid: 12 , 500.75",
            "Paid: (12) . 75",
        ] {
            assert!(complete_numbers(text).next().is_none(), "{text}");
        }
        let text = "Café: 12 . 75; approved: 12.75, reserved: 4.\t8\n9";
        let amounts = complete_numbers(text)
            .map(|n| (n.offset, n.raw))
            .collect::<Vec<_>>();
        let expected = ["12.75", "4", "8", "9"].map(|s| (text.find(s).unwrap(), s.to_owned()));
        assert_eq!(amounts, expected);
    }

    #[test]
    fn mixed_amount_and_rate_marks_do_not_supply_a_quantity() {
        for text in ["$12%", "-$12%", "($12%)", "$١٢٪", "$ 12%", "US$ 12%"] {
            assert!(complete_numbers(text).next().is_none(), "{text}");
            assert!(cell_amount(text).is_none(), "{text}");
        }
        let text = "Tax on $12; rate 12%.";
        assert_eq!(complete_numbers(text).count(), 2);
    }

    #[test]
    fn narrative_sentence_boundaries_keep_complete_decimals_and_reject_fragments() {
        for (text, expected) in [
            (
                "Duty: 5.5. The next duty is 18.6 percent.",
                vec!["5.5", "18.6"],
            ),
            ("Total: 8.25? Confirm! Another 3.00.", vec!["8.25", "3.00"]),
            (
                "Current: 13.2. The company grew by 4.5%.",
                vec!["13.2", "4.5%"],
            ),
        ] {
            assert_eq!(
                complete_numbers(text).map(|n| n.raw).collect::<Vec<_>>(),
                expected
            );
            for raw in expected {
                let mut claim = raw
                    .trim_matches(['%', '$', '(', ')'])
                    .parse::<f64>()
                    .unwrap();
                if raw.ends_with('%') {
                    claim /= 100.0;
                }
                assert!(
                    source_number(text, &serde_json::Number::from_f64(claim).unwrap()).is_some()
                );
            }
        }
        for text in [
            "Paid: 12 . 75",
            "Paid: 12. 75",
            "Paid: 12 .75",
            "Paid: 5.5. 75",
            "Amount: 5.5.75",
            "Year ended 2026 , 1.40 per worker.",
        ] {
            assert!(
                complete_numbers(text).next().is_none(),
                "fragment or grouped value: {text}"
            );
        }
        assert!(cell_amount("Total: 8.25? Confirm!").is_none());
    }

    #[test]
    fn tax_basis_in_prose_does_not_change_the_sign_of_an_accounting_field() {
        for text in [
            "The settlement cost three million ($2.5 million after-tax).",
            "Reported net ( $2.5 billion pre-tax ) in the accounts.",
            "Estimated total ( $ 2.5 million tax-effected ) after closing.",
        ] {
            let amount = source_number(text, json!(2.5).as_number().unwrap()).unwrap();
            let raw = if text.contains("$ ") { "2.5" } else { "$2.5" };
            assert_eq!(amount.raw, raw);
            assert_eq!(amount.offset, text.find(raw).unwrap());
            assert!(cell_amount(text).is_none());
        }
        for text in [
            "Balance: ($2.5 million after-tax)",
            "Reported net ( $2.5 million )",
            "Reported net ( $2.5 million after-tax adjustment )",
            "Reported net ( $2.5 million after-tax",
            "Reported net ( $2.5 million\nafter-tax )",
            "Reported net ( $2.5 million after-tax )%",
            "Reported net ( $2.5% million after-tax )",
            "Reported net ( $  2.5 billion pre-tax )",
            "Reported net ( 2.5 million after-tax )",
        ] {
            assert!(
                source_number(text, json!(2.5).as_number().unwrap()).is_none(),
                "{text}"
            );
        }
        assert_eq!(cell_amount("($2.5)").unwrap().numerator, "-5");
    }

    #[test]
    fn signed_accounting_text_does_not_expose_the_restatement_as_a_value() {
        for (text, expected) in [
            ("Loss: $ -4.8 ( 4.8 )", vec!["-4.8"]),
            ("Rate: 4.8% ( 4.8 % )", vec!["4.8%"]),
            ("Rate: -4.8% ( 4.8 % )", vec!["-4.8%"]),
            ("Loss: $ -4.8 ( 5.8 )", vec!["-4.8"]),
        ] {
            assert_eq!(
                complete_numbers(text).map(|n| n.raw).collect::<Vec<_>>(),
                expected
            );
            assert!(cell_amount(text).is_none());
        }
        for (text, claim) in [
            ("Loss: $ -4.8 ( 4.8 )", -4.8),
            ("Rate: 4.8% ( 4.8 % )", 0.048),
            ("Rate: -4.8% ( 4.8 % )", -0.048),
        ] {
            let number = source_number(text, &serde_json::Number::from_f64(claim).unwrap());
            assert!(number.is_some(), "{text}");
        }
        assert!(
            source_number(
                "Loss: $ -4.8 ( 4.8 )",
                serde_json::json!(4.8).as_number().unwrap()
            )
            .is_none()
        );
        assert!(
            source_number(
                "Loss: $ -4.8 ( 5.8 )",
                serde_json::json!(5.8).as_number().unwrap()
            )
            .is_none()
        );
    }

    #[test]
    fn a_currency_mark_cannot_hide_a_separated_sign() {
        for raw in [
            "-$ 12",
            "- $ 12",
            "-USD 12",
            "-C$ 12",
            "- US$ 12",
            "- EUR 12",
            "-\u{20b9}\u{202f}12",
            "+ $ 12",
            "\u{2212}\u{a0}\u{20ac}\u{a0}12",
            "-\u{a3} 12",
            "- $ ١٢",
            "- USD $ 12",
            "- USD $12",
            "- USD US$ 12",
            "- EUR \u{20ac} 12",
            "+ EUR \u{20ac} 12",
            "\u{2212} CAD C$ ١٢",
        ] {
            assert!(source_number(raw, &12.into()).is_none(), "{raw}");
            assert!(cell_amount(raw).is_none(), "{raw}");
        }
        for (raw, expected) in [
            ("-$12", "-12"),
            ("$ (12)", "-12"),
            ("USD 12", "12"),
            ("Balance:\t-$ 8\t12", "12"),
            ("Cash -\nUSD 12", "12"),
        ] {
            let amount = complete_numbers(raw).next().unwrap();
            assert_eq!(amount.numerator, expected, "{raw}");
        }
    }

    #[test]
    fn derived_values_need_the_exact_final_ratio_and_display() {
        let result = |n: &str, d: &str, display: &str| ResultValue::Decimal {
            numerator: n.into(),
            denominator: d.into(),
            display: display.into(),
        };
        let matched =
            |value: ResultValue, n: f64| value.matches_number(json!(n).as_number().unwrap());
        assert!(matched(result("10251", "100", "102.5100"), 102.51));
        assert!(!matched(result("1", "3", "0.33"), 0.33));
        assert!(!matched(result("1", "8", "0.12"), 0.125));
        assert!(!matched(ResultValue::Boolean { value: true }, 1.0));
    }
}
