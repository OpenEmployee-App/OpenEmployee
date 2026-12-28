//! Exact, scoped disagreements. Neither search rank nor a model's claim
//! establishes which of two current procedures the business follows.
use super::*;
use openemployee_domain::calculation::cell_amount;
use precedence::{AnswerHold, Status};
use std::ops::Range;

pub(super) fn same_scope(a: &KnowledgeHit, b: &KnowledgeHit) -> bool {
    a.object_id != b.object_id
        && a.collection_id == b.collection_id
        && a.generation == b.generation
        && a.binding == b.binding
        && a.authority == b.authority
        && a.title == b.title
        && a.locator == b.locator
        && a.effective_from == b.effective_from
        && a.effective_until == b.effective_until
}

fn same_amount(a: &str, b: &str) -> bool {
    let (Some(x), Some(y)) = (cell_amount(a), cell_amount(b)) else {
        return false;
    };
    x.numerator == y.numerator
        && x.denominator == y.denominator
        && x.raw.contains('$') == y.raw.contains('$')
        && x.raw.contains(['%', '\u{066a}']) == y.raw.contains(['%', '\u{066a}'])
        && a[..x.offset] == b[..y.offset]
        && a[x.offset + x.raw.len()..] == b[y.offset + y.raw.len()..]
}

// Match one unique change, including forms with reordered fields.
// Preserve the original byte positions on both sides for quotation checks.
fn differing_values(a: &str, b: &str) -> Option<[Range<usize>; 2]> {
    let left = precedence::changed_field(a, b)?;
    let right = precedence::changed_field(b, a)?;
    if left.label != right.label
        || !valid_label(left.label)
        || !valid(left.value, 2048)
        || !valid(right.value, 2048)
        || same_amount(left.value, right.value)
    {
        return None;
    }
    Some([
        left.offset..left.offset + left.value.len(),
        right.offset..right.offset + right.value.len(),
    ])
}

// Only a quote uniquely covering this value identifies the disputed field.
// A quote from a shared line does not count as presenting the other value.
fn quotes_field(hit: &KnowledgeHit, span: &Range<usize>, quotes: &[(Uuid, &str)]) -> bool {
    quotes
        .iter()
        .any(|&(id, quote)| id == hit.citation_id && covers(&hit.excerpt, span, quote))
}

fn covers(text: &str, span: &Range<usize>, quote: &str) -> bool {
    let Some(first) = quote.chars().next() else {
        return false;
    };
    let Some(start) = text.find(quote) else {
        return false;
    };
    start <= span.start
        && span.end <= start + quote.len()
        && !text[start + first.len_utf8()..].contains(quote)
}

fn governing_peer(row: &KnowledgeHit) -> Option<Uuid> {
    let marker = row.precedence.as_ref()?;
    (marker.status == Status::Superseded).then_some(marker.peer)
}

pub(in crate::knowledge) async fn one_sided(
    tx: &mut Tx<'_>,
    human: &Human,
    hits: &[KnowledgeHit],
    quotes: &[(Uuid, &str)],
) -> Result<Option<AnswerHold>, Error> {
    if quotes.is_empty() {
        return Ok(None);
    }
    if let Some(current) = precedence::missing_governing(hits, quotes.iter().map(|&(id, _)| id)) {
        return Ok(Some(AnswerHold::MissingCurrent(current)));
    }
    let mut rules: Vec<_> = hits.iter().filter(|p| p.authority == "procedure").collect();
    let cited = |hit: &KnowledgeHit| quotes.iter().any(|(id, _)| *id == hit.citation_id);
    if !rules.iter().any(|a| {
        cited(a)
            && rules.iter().any(|b| {
                (same_scope(a, b) || governing_peer(a) == Some(b.citation_id))
                    && a.excerpt != b.excerpt
            })
    }) {
        return Ok(None);
    }
    let ids: Vec<_> = rules.iter().map(|h| h.citation_id).collect();
    let whole = whole_records(tx, &ids).await?;
    // The completeness query can wait. Recheck every input, not just the
    // conflicting pair, before returning a decision or either citation.
    current_human(tx, human).await?;
    crate::query_history::require_current(tx, human.id, hits).await?;
    rules.retain(|h| whole.contains(&h.citation_id));
    Ok(compare(rules, quotes))
}

fn compare(mut rules: Vec<&KnowledgeHit>, quotes: &[(Uuid, &str)]) -> Option<AnswerHold> {
    let cited = |hit: &KnowledgeHit| quotes.iter().any(|(id, _)| *id == hit.citation_id);
    // The owner chose the pair, so matching titles are unnecessary here.
    // Citing a shared line (the hall) cannot validate obsolete advice
    // about the line that changed (the delivery desk).
    for &old in &rules {
        if let Some(id) = governing_peer(old)
            && cited(old)
            && let Some(current) = rules.iter().find(|p| p.citation_id == id)
            && let Some([older, newer]) = differing_values(&old.excerpt, &current.excerpt)
            && quotes_field(old, &older, quotes)
            && !quotes_field(current, &newer, quotes)
        {
            return Some(AnswerHold::MissingCurrent(id));
        }
    }
    rules.retain(|h| governing_peer(h).is_none());
    for &a in &rules {
        if !cited(a) {
            continue;
        }
        for &b in &rules {
            if !same_scope(a, b) {
                continue;
            }
            let Some([left, right]) = differing_values(&a.excerpt, &b.excerpt) else {
                continue;
            };
            if quotes_field(a, &left, quotes)
                && !rules.iter().any(|other| {
                    // A duplicate is not a third independent instruction.
                    same_scope(a, other)
                        && b.excerpt == other.excerpt
                        && quotes_field(other, &right, quotes)
                })
            {
                return Some(AnswerHold::Conflict([a.citation_id, b.citation_id]));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::precedence::Marker;
    use chrono::Utc;

    fn disputed(a: &str, b: &str, quote: &str) -> bool {
        differing_values(a, b).is_some_and(|[span, _]| covers(a, &span, quote))
    }

    fn conflict(hits: &[KnowledgeHit], quotes: &[(Uuid, &str)]) -> Option<[Uuid; 2]> {
        let rules = hits.iter().filter(|h| h.authority == "procedure").collect();
        match compare(rules, quotes) {
            Some(AnswerHold::Conflict(pair)) => Some(pair),
            _ => None,
        }
    }

    #[test]
    fn compare_only_the_disputed_field_in_an_otherwise_matching_passage() {
        let a = "営業所：札幌\n出発：午後二時\n改札：北";
        let b = a.replace("午後二時", "午後一時");
        assert!(disputed(a, &b, "午後二時"));
        assert!(disputed(a, &b, a));
        assert!(!disputed(a, &b, "改札：北"));
        assert!(!disputed(a, &b.replace("札幌", "横浜"), "午後二時"));
        assert!(!disputed(a, &b.replace("出発", "到着"), "午後二時"));
        assert!(!disputed(a, &b.replace("午後一時", ""), "午後二時"));
        assert!(!disputed(a, &format!("{b}\n備考：臨時"), "午後二時"));
        assert!(!disputed("A=9\nA=7", "A=9\nA=11", "7"));
        assert!(!disputed("Cost: $20.00", "Cost: $20", "$20.00"));
        assert!(disputed("Cost: 2", "Cost: 20", "2"));
        assert!(!disputed(
            "Route: 2\r\nCost: 2",
            "Route: 2\r\nCost: 20",
            "Route: 2"
        ));
        assert!(disputed("Fee: 20%", "Fee: 0.2", "20%"));
        assert!(disputed("Mass: 2 kg", "Mass: 2 g", "2 kg"));
    }

    #[test]
    fn reordered_fields_can_disagree_without_changing_the_quoted_source() {
        let depot = "Dépôt : Québec\r\nDépart : 14 h\r\nQuai : Est";
        let update = "Quai : Est\nDépôt : Québec\nDépart : 18 h";
        assert!(disputed(depot, update, "Départ : 14 h"));
        assert!(disputed(update, depot, "18 h"));
        assert!(disputed(depot, update, "14 h\r\nQuai : Est"));
        assert!(!disputed(depot, update, "Quai : Est"));
        for other in [
            update.replace("Québec", "Laval"),
            update.replace("Quai", "Direction"),
            format!("{update}\nQuai : Est"),
            update.replace("Quai : Est", "Dépôt : Québec"),
            update.replace("18 h", "14 h"),
        ] {
            assert!(!disputed(depot, &other, "14 h"));
        }
        assert!(!disputed(
            "Section A\nLimit: 120\nSection B\nLimit: 100",
            "Section B\nLimit: 100\nSection A\nLimit: 150",
            "120"
        ));
    }

    #[test]
    fn owner_precedence_resolves_only_its_own_pair() {
        let a = KnowledgeHit {
            citation_id: Uuid::new_v4(),
            collection_id: Uuid::new_v4(),
            generation: 3,
            binding: Uuid::new_v4(),
            origin: "published".into(),
            object_id: Uuid::new_v4(),
            external_id: "annex".into(),
            revision: 1,
            source_revision: "v1".into(),
            title: "Rotterdam".into(),
            excerpt: "Kade: K12".into(),
            locator: "Noord".into(),
            authority: "procedure".into(),
            digest: "0".repeat(64),
            url: None,
            observed_at: Utc::now(),
            effective_from: None,
            effective_until: None,
            precedence: None,
        };
        let b = KnowledgeHit {
            citation_id: Uuid::new_v4(),
            object_id: Uuid::new_v4(),
            excerpt: "Kade: K4".into(),
            ..a.clone()
        };
        let claims = [(a.citation_id, "K12")];
        let pair = [a.citation_id, b.citation_id];
        assert_eq!(conflict(&[b.clone(), a.clone()], &claims), Some(pair));
        let comparison = [(a.citation_id, "K12"), (b.citation_id, "K4")];
        assert_eq!(conflict(&[b.clone(), a.clone()], &comparison), None);
        for unrelated in [
            KnowledgeHit {
                title: "Utrecht".into(),
                ..b.clone()
            },
            KnowledgeHit {
                locator: "Zuid".into(),
                ..b.clone()
            },
            KnowledgeHit {
                object_id: a.object_id,
                ..b.clone()
            },
            KnowledgeHit {
                binding: Uuid::new_v4(),
                ..b.clone()
            },
            KnowledgeHit {
                effective_from: Some(Utc::now()),
                ..b.clone()
            },
            KnowledgeHit {
                authority: "communication".into(),
                ..b.clone()
            },
        ] {
            assert_eq!(conflict(&[a.clone(), unrelated], &claims), None);
        }
        let marker = Marker {
            decision_id: Uuid::new_v4(),
            status: Status::Governing,
            peer: b.citation_id,
            confirmed_at: Utc::now(),
            valid_until: None,
        };
        let third = KnowledgeHit {
            citation_id: Uuid::new_v4(),
            object_id: Uuid::new_v4(),
            ..b.clone()
        };
        let mut inputs = vec![a, b];
        inputs[0].precedence = Some(sqlx::types::Json(marker.clone()));
        inputs[1].precedence = Some(sqlx::types::Json(Marker {
            status: Status::Superseded,
            peer: pair[0],
            ..marker
        }));
        assert_eq!(conflict(&inputs, &claims), None);
        let third_id = third.citation_id;
        inputs.push(third);
        assert_eq!(conflict(&inputs, &claims), Some([pair[0], third_id]));
    }
}
