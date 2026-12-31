use super::KnowledgeHit;
use openemployee_domain::calculation::complete_numbers;
use unicode_segmentation::UnicodeSegmentation;

impl KnowledgeHit {
    /// Check the exact excerpt the model received, without normalizing or
    /// expanding what may be sent to a separate quote reviewer.
    pub fn contains_quote(&self, quote: &str) -> bool {
        contains_quote(&self.excerpt, quote)
    }

    /// The reviewer sees only this quotation, not adjacent claims or records.
    pub fn matches_claim_quote(&self, claim: &str, quote: &str) -> bool {
        self.contains_quote(quote) && super::record_keys::supported(claim, [quote])
    }

    /// Only a visible, unambiguous row can narrow the passage-level check.
    pub fn quote_is_on_other_row(&self, question: &str, quote: &str) -> bool {
        self.authority == "record"
            && super::record_keys::other_visible_row(
                question,
                &self.title,
                &self.locator,
                &self.excerpt,
                quote,
            )
    }

    /// Open comparisons can include a neighbor along with the requested
    /// entry. When several entries of one kind are explicitly named, a
    /// quote uniquely belonging to a third row is always outside that set.
    pub fn quotes_miss_requested_rows(
        question: &str,
        verified: &[Self],
        quotes: &[(uuid::Uuid, &str)],
    ) -> bool {
        let comparison = super::record_keys::open_comparison(question);
        quotes.iter().any(|(id, quote)| {
            verified.iter().any(|hit| {
                hit.citation_id == *id
                    && hit.quote_is_on_other_row(question, quote)
                    && !comparison.is_some_and(|key| {
                        quotes.iter().any(|(peer, value)| {
                            peer == id
                                && super::record_keys::quotes_selected_value(
                                    key,
                                    &hit.excerpt,
                                    value,
                                )
                        })
                    })
            })
        })
    }

    /// A draft may answer with just a status and omit the question's ID.
    /// Check only the cited, visible records, never an uncited search result.
    pub fn cites_other_record<'a>(
        question: &str,
        cited: impl IntoIterator<Item = &'a Self>,
    ) -> bool {
        super::record_keys::other_record(
            question,
            cited.into_iter().flat_map(|hit| {
                [
                    hit.title.as_str(),
                    hit.locator.as_str(),
                    hit.excerpt.as_str(),
                ]
            }),
        )
    }
}

fn contains_quote(text: &str, quote: &str) -> bool {
    quote.len() <= 1024 && intact_occurrence(text, quote, |_| true)
}

// Field values and quotations have different limits and word rules. Test
// all requirements at one occurrence, never against two separate matches.
pub(super) fn intact_occurrence(text: &str, quote: &str, accept: impl Fn(usize) -> bool) -> bool {
    if quote.trim().is_empty() || !text.contains(quote) {
        return false;
    }
    // A verbatim substring can invert meaning ("eligible" in "ineligible").
    // Check every occurrence, including one that overlaps an earlier match.
    let intact = super::record_keys::intact_edge(text);
    let mut edges: Vec<_> = text
        .split_word_bound_indices()
        .map(|(index, _)| index)
        .filter(|&index| intact(index))
        .chain([text.len()])
        .collect();
    if text.contains('$') {
        // Word breaks around a currency mark can discard an accounting
        // sign. Check each source occurrence before accepting either edge.
        let mut amounts = complete_numbers(text)
            .filter(|n| n.raw.contains('$'))
            .peekable();
        edges.retain(|&edge| {
            while amounts
                .peek()
                .is_some_and(|n| n.offset + n.raw.len() <= edge)
            {
                amounts.next();
            }
            amounts.peek().is_none_or(|n| n.offset >= edge)
        });
    }
    edges.iter().any(|&start| {
        let end = start + quote.len();
        text[start..].starts_with(quote)
            && edges.binary_search(&end).is_ok()
            && !splits_token(&text[..start], &text[start..])
            && !splits_token(&text[..end], &text[end..])
            && accept(start)
    })
}

fn percent(c: char) -> bool {
    matches!(c, '%' | '\u{066a}' | '\u{2030}' | '\u{2031}' | '\u{ff05}')
}

fn connects(a: char, separator: char, b: char) -> bool {
    match separator {
        '-' | '\u{2010}' | '\u{2011}' | '\u{ff0d}' => a.is_alphanumeric() && b.is_alphanumeric(),
        // Dates, times and fractions, not ordinary labels or "and/or".
        '/' | ':' | '\u{2044}' | '\u{2215}' | '\u{ff0f}' | '\u{ff1a}' => {
            a.is_numeric() && b.is_numeric()
        }
        _ => false,
    }
}

fn inline_space(c: char) -> bool {
    matches!(c, ' ' | '\u{a0}' | '\u{2007}' | '\u{2009}' | '\u{202f}')
}

// Recognize a single printed thousands gap, never a tab, line break or
// run of column padding. Stop after four digits on either side.
fn grouped(left: &str, right: &str) -> bool {
    fn width(chars: impl Iterator<Item = char>) -> usize {
        chars.take(4).take_while(|c| c.is_numeric()).count()
    }
    let leading = width(left.chars().rev());
    if !matches!(leading, 1..=3) || width(right.chars()) != 3 {
        return false;
    }
    // A separate amount can follow a date, decimal, time or numbered
    // identifier ("OPS-04 750 seats"). Don't absorb its first group.
    let mut prefix = left.chars().rev().skip(leading);
    match prefix.next() {
        Some(c) if c.is_alphanumeric() || c == '_' => false,
        Some('.' | ',' | '\u{66b}' | '\u{ff0e}' | '\u{ff0c}') => {
            !prefix.next().is_some_and(char::is_numeric)
        }
        Some(c) => !prefix.next().is_some_and(|p| connects(p, c, '0')),
        None => true,
    }
}

fn splits_token(left: &str, right: &str) -> bool {
    // The last code point may be an accent, not the letter before a hyphen.
    let mut before = left.graphemes(true).rev().filter_map(|g| g.chars().next());
    let mut after = right.chars();
    let (Some(a), Some(b)) = (before.next(), after.next()) else {
        return false;
    };
    if before.next().is_some_and(|prev| connects(prev, a, b))
        || after.next().is_some_and(|next| connects(a, b, next))
    {
        return true;
    }
    // Check both edges of the same gap, including a quotation that
    // itself starts or ends in a space. An ASCII "- " can be a list item.
    let (left, right, gap) = if let Some(stripped) = left.strip_suffix(inline_space) {
        (stripped, right, left.chars().next_back())
    } else if let Some(stripped) = right.strip_prefix(inline_space) {
        (left, stripped, Some(b))
    } else {
        (left, right, None)
    };
    (left.ends_with(char::is_numeric) && right.starts_with(percent))
        || (right.starts_with(char::is_numeric)
            && (left.ends_with(['\u{2212}', '\u{ff0d}', '\u{ff0b}'])
                || (gap != Some(' ') && left.ends_with(['+', '-']))
                || (gap.is_none() && left.ends_with(percent))
                || (gap.is_some() && grouped(left, right))))
}

#[cfg(test)]
mod tests {
    use super::contains_quote;

    #[test]
    fn an_exact_substring_can_reverse_a_decision_or_change_a_quantity() {
        for (excerpt, fragment) in [
            ("Still ineligible", "eligible"),
            ("Due in 130 days", "30 days"),
            ("Adjustment: -125.50%", "125.50%"),
            ("Adjustment: -125.50%", "-125.50"),
            ("Allocation: 1,234.56", "234.56"),
            ("Use OPS-1234", "1234"),
            ("Use OPS-1234", "OPS"),
            ("Paid INV-459/A. Declined INV-459.", "Paid INV-459"),
            ("Client: Jose\u{301}", "Jose"),
            ("Rate: \u{2212}2.5%", "2.5%"),
        ] {
            assert!(!contains_quote(excerpt, fragment), "{excerpt}: {fragment}");
            assert!(contains_quote(excerpt, excerpt));
        }
    }

    #[test]
    fn a_dollar_debit_cannot_be_quoted_as_a_credit() {
        for (source, clipped) in [
            ("Adjustment: -$85", "$85"),
            ("Adjustment: -$85", "85"),
            ("Rent: ($85)", "$85"),
            ("A: Rent\tB: ( $ 85 )", "85"),
            ("A: Rent\tB: ( $ 85 )", "( $ 85"),
            ("A: Rent\tB: ( $ 85 )", "$ 85 )"),
            ("A: Rent\tB: (\u{a0}$\u{202f}85\u{a0})", "85"),
        ] {
            assert!(!contains_quote(source, clipped), "{source}: {clipped}");
            assert!(contains_quote(source, source));
        }
        for (source, quote) in [
            ("Adjustment: -$85; payment $85", "$85"),
            ("A: Rent\tB: ( $ 85 )", "( $ 85 )"),
            ("Rent: ($85)", "($85)"),
            ("Annual report (2025)", "2025"),
            ("A: $85\tB: 85", "85"),
        ] {
            assert!(contains_quote(source, quote), "{source}: {quote}");
        }
    }

    #[test]
    fn whole_matches_do_not_need_ascii_spaces_or_the_first_occurrence() {
        for (excerpt, quote) in [
            ("Not pre-approved; approved today.", "approved"),
            ("Count 130, then 30 days.", "30 days"),
            ("Adjustment: -125.50%.", "-125.50%"),
            ("Ticket (OPS-1234).", "OPS-1234"),
            ("Paid INV-459/A. Declined INV-459.", "INV-459"),
            ("Une dur\u{e9}e de trente jours.", "trente jours"),
            ("\u{81ea}\u{660e}\u{5929}\u{8d77}", "\u{660e}\u{5929}"),
        ] {
            assert!(contains_quote(excerpt, quote), "{excerpt}: {quote}");
        }
    }

    #[test]
    fn locale_formatting_cannot_turn_part_of_a_quantity_into_another_amount() {
        for (amount, clipped) in [
            ("12\u{00a0}500,25", "500,25"),
            ("12\u{2009}500,25", "12"),
            ("12\u{202f}500,25", "500,25"),
            ("12 500 000", "12 500"),
            ("12 500 000", "500 000"),
            ("9,75\u{00a0}%", "9,75"),
            ("7,5 %", "7,5"),
            ("7,5 %", "7,5 "),
            ("\u{2212} 8,60", "8,60"),
            ("%15,4", "15,4"),
            (
                "\u{661}\u{66c}\u{662}\u{663}\u{664}\u{66b}\u{665}",
                "\u{662}\u{663}\u{664}\u{66b}\u{665}",
            ),
            ("\u{661}\u{662}\u{00a0}\u{66a}", "\u{661}\u{662}"),
            (
                "\u{ff0b}\u{ff13}\u{ff0e}\u{ff15}\u{ff05}",
                "\u{ff13}\u{ff0e}\u{ff15}",
            ),
        ] {
            let excerpt = format!("Amount: {amount}.");
            assert!(!contains_quote(&excerpt, clipped), "{excerpt}: {clipped}");
            assert!(contains_quote(&excerpt, amount), "{excerpt}: {amount}");
        }
    }

    #[test]
    fn keep_dates_times_and_decomposed_identifiers_intact() {
        for (token, part) in [
            ("27/04/2027", "2027"),
            ("27/04/2027", "27/04"),
            ("19:45", "19"),
            ("3\u{2044}8", "8"),
            (
                "\u{ff12}\u{ff17}\u{ff0f}\u{ff10}\u{ff14}",
                "\u{ff10}\u{ff14}",
            ),
            ("REF\u{ff0d}\u{ff11}\u{ff12}", "REF"),
            ("CAFE\u{301}-41", "CAFE\u{301}"),
            ("CAFE\u{301}-41", "41"),
        ] {
            let excerpt = format!("({token})");
            assert!(!contains_quote(&excerpt, part), "{excerpt}: {part}");
            assert!(contains_quote(&excerpt, token), "{excerpt}: {token}");
        }
    }

    #[test]
    fn keep_columns_prose_and_independent_occurrences_separate() {
        for (excerpt, quote) in [
            ("12\t500", "500"),
            ("12\n500", "12"),
            ("12  500", "500"),
            ("13 14 15", "14"),
            ("Year 2027 300 seats", "300 seats"),
            ("Batch KE12 300 seats", "300 seats"),
            ("OPS-04 750 seats", "750 seats"),
            ("2027/05/03 425 orders", "425 orders"),
            ("09:30 650 arrivals", "650 arrivals"),
            ("12,75 150", "150"),
            ("30 May 2026", "30"),
            ("Total:12", "12"),
            ("- 12 seats", "12 seats"),
            ("yes/no", "yes"),
            ("25 % was offered; 25 approved.", "25"),
            ("800\u{00a0}125,30 then 125,30", "125,30"),
            ("Cafe\u{301}-07, then Cafe\u{301}.", "Cafe\u{301}"),
        ] {
            assert!(contains_quote(excerpt, quote), "{excerpt}: {quote}");
        }
        assert!(!contains_quote("Cafe\u{301}", "Caf\u{e9}"));
    }
}
