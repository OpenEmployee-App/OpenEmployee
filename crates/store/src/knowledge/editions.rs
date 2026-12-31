//! Search relevance only. A publication can disclaim its own applicability,
//! but it cannot confer precedence on itself or any other source.
use super::KnowledgeHit;
use std::collections::BTreeMap;

const LABELS: &[&[&str]] = &[
    &[
        "draft",
        "archived",
        "withdrawn",
        "superseded",
        "obsolete",
        "proposal",
        "retired",
        "pending approval",
        "not in force",
        "no longer in force",
        "not yet in force",
        "not yet approved",
        "not for operational use",
        "for discussion only",
    ],
    &["borrador", "archivado", "retirado"],
    &["brouillon", "archivé", "retiré"],
    &["entwurf", "archiviert", "zurückgezogen"],
    &["rascunho", "arquivado"],
    &["草案", "草稿", "已归档", "已撤回"],
    &["下書き", "アーカイブ済み", "撤回済み"],
    &["초안", "보관됨", "철회됨"],
    &["مسودة", "مؤرشف", "مسحوب"],
    &["मसौदा", "संग्रहीत", "वापस लिया गया"],
];

// Keep the subject separate so an explicit search for the status preserves
// ordinary ranking. A notice about a previous or different version is not
// a withdrawal of the current one.
const WITHDRAWALS: &[(&str, &str)] = &[
    ("este procedimiento ", "ya no está en vigor"),
    ("cette procédure ", "n’est plus en vigueur"),
    ("cette procédure ", "n'est plus en vigueur"),
    ("dieses verfahren ist ", "nicht mehr gültig"),
    ("este procedimento ", "não está mais em vigor"),
    ("本规程", "已失效"),
    ("この手順は", "失効しました"),
    ("이 절차는 ", "더 이상 유효하지 않습니다"),
    ("هذا الإجراء ", "لم يعد ساريًا"),
    ("هذا الإجراء ", "لم يعد ساريا"),
    ("यह प्रक्रिया ", "अब लागू नहीं है"),
];

fn contains_term(text: &str, term: &str) -> bool {
    // Han and kana commonly lack word boundaries. For other scripts,
    // "prior" in "priority" and "9" in "19" are different requests.
    if term
        .chars()
        .any(|c| matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}'))
    {
        return text.contains(term);
    }
    text.match_indices(term).any(|(start, value)| {
        !text[..start].ends_with(char::is_alphanumeric)
            && !text[start + value.len()..].starts_with(char::is_alphanumeric)
    })
}

fn disclaimer(text: &str) -> bool {
    let line = text.trim();
    if line.len() > 96 {
        return false;
    }
    let folded = line.to_lowercase();
    let value = match folded.split_once([':', '：']) {
        Some((key, value))
            if matches!(
                key.trim(),
                "status"
                    | "state"
                    | "estado"
                    | "statut"
                    | "状态"
                    | "ステータス"
                    | "상태"
                    | "الحالة"
                    | "स्थिति"
            ) =>
        {
            // A structured status can be followed by a separate sentence.
            // Do not apply this to free prose such as "Draft contracts ...".
            value
                .split(['.', '。', '؛', ';'])
                .next()
                .unwrap_or_default()
                .trim()
        }
        _ => &folded,
    };
    LABELS.iter().any(|labels| labels.contains(&value))
}

fn opening_notice(text: &str) -> bool {
    if disclaimer(text) {
        return true;
    }
    // Some exports flatten a withdrawal notice and the obsolete instructions
    // onto one line. Match only a complete self-description, never a quotation
    // or a status of another document, shipment or employee.
    let sentence = text
        .split(['.', '。', '؛', ';', '।'])
        .next()
        .unwrap_or_default()
        .trim();
    if sentence.len() > 160 {
        return false;
    }
    let sentence = sentence.to_lowercase();
    if WITHDRAWALS
        .iter()
        .any(|&(subject, status)| sentence.strip_prefix(subject) == Some(status))
    {
        return true;
    }
    [
        "this document is ",
        "this procedure is ",
        "this policy is ",
        "this notice is ",
        "this version is ",
        "this edition is ",
    ]
    .iter()
    .any(|prefix| {
        sentence
            .strip_prefix(prefix)
            .is_some_and(|status| LABELS[0].contains(&status))
    })
}

// Require a labelled edition, not a passing mention of a draft in prose.
fn edition(hit: &KnowledgeHit) -> Option<&str> {
    if hit.authority != "procedure" || hit.precedence.is_some() {
        return None;
    }
    let title = hit.title.as_str();
    for divider in [" — ", " – ", " - ", " | "] {
        if let Some((label, rest)) = title.split_once(divider)
            && disclaimer(label)
            && !rest.trim().is_empty()
        {
            return Some(rest.trim());
        }
        if let Some((rest, label)) = title.rsplit_once(divider)
            && disclaimer(label)
            && !rest.trim().is_empty()
        {
            return Some(rest.trim());
        }
    }
    if let Some((label, rest)) = title.split_once([':', '：'])
        && disclaimer(label)
        && !rest.trim().is_empty()
    {
        return Some(rest.trim());
    }
    for (open, close) in [('[', ']'), ('(', ')'), ('【', '】')] {
        if let Some((label, rest)) = title.strip_prefix(open).and_then(|s| s.split_once(close))
            && disclaimer(label)
            && !rest.trim().is_empty()
        {
            return Some(rest.trim());
        }
        if let Some((rest, label)) = title.strip_suffix(close).and_then(|s| s.rsplit_once(open))
            && disclaimer(label)
            && !rest.trim().is_empty()
        {
            return Some(rest.trim());
        }
    }
    hit.excerpt
        .lines()
        .next()
        .is_some_and(opening_notice)
        .then_some(title)
}

fn historical(query: &str) -> bool {
    const OTHER: &[&[&str]] = &[
        &[
            "history",
            "historical",
            "previous",
            "earlier",
            "former",
            "prior",
            "old",
            "compare",
            "original",
            "before",
        ],
        &[
            "anterior",
            "histórico",
            "précédent",
            "historique",
            "vorherig",
            "früher",
            "antigo",
        ],
        &[
            "历史",
            "以前",
            "過去",
            "旧",
            "이전",
            "과거",
            "السابق",
            "تاريخ",
            "पिछला",
            "पुराना",
        ],
    ];
    LABELS
        .iter()
        .chain(OTHER)
        .any(|labels| labels.iter().any(|word| contains_term(query, word)))
        || WITHDRAWALS
            .iter()
            .any(|&(_, status)| contains_term(query, status))
}

// Keep requested details such as branch names and dates. A nearby document
// with a similar heading but without them should not replace the better hit.
fn retains_terms(query: &str, before: &KnowledgeHit, after: &KnowledgeHit) -> bool {
    let text = |hit: &KnowledgeHit| {
        format!(
            "{}\n{}\n{}\n{}",
            hit.external_id, hit.title, hit.locator, hit.excerpt
        )
        .to_lowercase()
    };
    let before = text(before);
    let after = text(after);
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .all(|term| !contains_term(&before, term) || contains_term(&after, term))
}

// A record can have an order status, a shipment status, and so on. Only
// explicit document metadata can disclaim applicability inside a form.
struct Form<'a> {
    pending: bool,
    values: BTreeMap<&'a str, &'a str>,
}

impl<'a> Form<'a> {
    fn read(text: &'a str) -> Option<Self> {
        let mut values = BTreeMap::new();
        let mut status = None;
        for line in text.lines() {
            if line.starts_with(char::is_whitespace) {
                return None;
            }
            let (key, value) = line.split_once([':', '：', '='])?;
            let (key, value) = (key.trim(), value.trim());
            if key.is_empty() || value.is_empty() {
                return None;
            }
            if matches!(
                key.to_lowercase().as_str(),
                "document status"
                    | "publication status"
                    | "estado del documento"
                    | "statut du document"
                    | "dokumentstatus"
                    | "estado do documento"
                    | "文档状态"
                    | "文書の状態"
                    | "문서 상태"
                    | "حالة المستند"
                    | "दस्तावेज़ की स्थिति"
            ) {
                if status.replace(value).is_some() {
                    return None;
                }
            } else if values.insert(key, value).is_some() {
                return None;
            }
        }
        (values.len() >= 2).then(|| Self {
            pending: status.is_some_and(|s| {
                let folded = s.to_lowercase();
                LABELS
                    .iter()
                    .any(|labels| labels.contains(&folded.as_str()))
            }),
            values,
        })
    }

    // All other fields must agree. A second difference might be another
    // branch, customer or reporting period; the title alone is not enough.
    fn same_subject(&self, other: &KnowledgeHit, query: &str) -> bool {
        let Some(other) = Form::read(&other.excerpt) else {
            return false;
        };
        if other.pending || !self.values.keys().eq(other.values.keys()) {
            return false;
        }
        let mut changed = self.values.iter().filter(|(k, v)| other.values[*k] != **v);
        changed
            .next()
            .is_some_and(|(label, _)| contains_term(query, &label.to_lowercase()))
            && changed.next().is_none()
    }
}

fn pending_form(hit: &KnowledgeHit) -> Option<Form<'_>> {
    if hit.authority != "procedure" || hit.precedence.is_some() || !hit.excerpt.contains('\n') {
        return None;
    }
    Form::read(&hit.excerpt).filter(|f| f.pending)
}

pub(super) fn needs_neighbor(hit: &KnowledgeHit) -> bool {
    edition(hit).is_some() || pending_form(hit).is_some()
}

fn comparable(a: &KnowledgeHit, b: &KnowledgeHit) -> bool {
    a.object_id != b.object_id
        && a.collection_id == b.collection_id
        && a.generation == b.generation
        && a.binding == b.binding
        && a.authority == "procedure"
        && b.authority == "procedure"
        && a.precedence.is_none()
        && b.precedence.is_none()
        && a.title == b.title
        && a.locator == b.locator
        && a.effective_from == b.effective_from
        && a.effective_until == b.effective_until
}

// A close semantic match for unit P470 is not a match for unit P47.
// Only trade slots within the same section when the question explicitly
// names a unique compact code, preserving every other requested detail.
fn subject_match(rows: &[KnowledgeHit], query: &str) -> Option<usize> {
    let first = rows.first()?;
    let separator = |c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_');
    let mut codes = query.split(separator).filter(|word| {
        word.len() >= 3
            && word.contains(char::is_alphabetic)
            && word.contains(|c: char| c.is_ascii_digit())
    });
    let code = codes.next()?;
    let contains_code = |s: &str| s.to_lowercase().split(separator).any(|token| token == code);
    if codes.next().is_some()
        || query.trim_matches(|c: char| !c.is_alphanumeric()) == code
        || code.contains(['-', '_'])
        || query.contains("://")
        || historical(query)
        || first.authority != "procedure"
        || first.precedence.is_some()
        || needs_neighbor(first)
        || contains_term(query, &first.external_id.to_lowercase())
        || contains_code(&first.title)
        || contains_code(&first.locator)
        || contains_code(&first.excerpt)
    {
        return None;
    }
    rows.iter()
        .enumerate()
        .skip(1)
        .take_while(|(_, other)| other.precedence.is_none())
        .find(|(_, other)| {
            comparable(first, other)
                && !needs_neighbor(other)
                && contains_code(&other.excerpt)
                && retains_terms(query, first, other)
        })
        .map(|(index, _)| index)
}

fn copy_of_any(item: &KnowledgeHit, shown: &[KnowledgeHit]) -> bool {
    item.authority == "procedure"
        && item.excerpt.contains([':', '：', '='])
        && shown
            .iter()
            .any(|h| h.excerpt == item.excerpt && comparable(item, h))
}

pub(super) fn has_copies(rows: &[KnowledgeHit]) -> bool {
    rows.iter()
        .enumerate()
        .any(|(i, item)| copy_of_any(item, &rows[..i]))
}

// Keep the first result and offer one differing answer to the requested
// field. Never infer a dispute from prose, or promote copies of either side.
pub(super) fn disputed_neighbor(rows: &[KnowledgeHit], query: &str) -> Option<usize> {
    let first = rows.first()?;
    if rows.len() < 3
        || first.authority != "procedure"
        || first.precedence.is_some()
        || !first.excerpt.contains([':', '：', '='])
        || needs_neighbor(first)
    {
        return None;
    }
    let query = query.to_lowercase();
    if historical(&query) || contains_term(&query, &first.external_id.to_lowercase()) {
        return None;
    }
    // Stop at an owner decision or an already adjacent disagreement. Moving
    // more than one alternative can crowd out other applicable scopes.
    rows.iter()
        .enumerate()
        .skip(1)
        .take_while(|(_, h)| h.precedence.is_none())
        .find(|(_, other)| {
            comparable(first, other)
                && !needs_neighbor(other)
                && !contains_term(&query, &other.external_id.to_lowercase())
                && super::precedence::changed_field(&first.excerpt, &other.excerpt)
                    .is_some_and(|field| contains_term(&query, &field.label.to_lowercase()))
                && retains_terms(&query, first, other)
        })
        .map(|(index, _)| index)
        .filter(|&index| index > 1)
}

// Keep the first result and all original citations. A second verbatim copy
// should not crowd out disagreement about the exact field being requested.
pub(super) fn include_disputes(rows: &mut [KnowledgeHit], query: &str) {
    let query = query.to_lowercase();
    for i in 1..rows.len().saturating_sub(1) {
        let item = &rows[i];
        if !copy_of_any(item, &rows[..i]) || needs_neighbor(item) {
            continue;
        }
        if let Some(j) = (i + 1..rows.len()).find(|&j| {
            let other = &rows[j];
            comparable(item, other)
                && item.excerpt != other.excerpt
                && !copy_of_any(other, &rows[..i])
                && !needs_neighbor(other)
                && super::precedence::changed_field(&item.excerpt, &other.excerpt)
                    .is_some_and(|field| contains_term(&query, &field.label.to_lowercase()))
                && retains_terms(&query, item, other)
        }) {
            rows.swap(i, j);
        }
    }
}

/// Swap only two editions of the same section; leave interleaved matches
/// in their original slots. Each ordinary edition can move at most once.
pub(super) fn swaps(rows: &[KnowledgeHit], query: &str) -> Vec<(usize, usize)> {
    let mut result = Vec::new();
    let mut taken = vec![false; rows.len()];
    let query = query.to_lowercase();
    if let Some(index) = subject_match(rows, &query) {
        result.push((0, index));
        taken[index] = true;
    }
    for (index, before) in rows.iter().enumerate() {
        let form = pending_form(before);
        let Some(title) = edition(before).or_else(|| form.as_ref().map(|_| before.title.as_str()))
        else {
            continue;
        };
        if historical(&query) {
            return result;
        }
        if contains_term(&query, &before.external_id.to_lowercase()) {
            continue;
        }
        let title = super::graph::fold(title);
        let mut provisional = index;
        for (j, after) in rows.iter().enumerate().skip(index + 1) {
            if !taken[j]
                && before.collection_id == after.collection_id
                && before.object_id != after.object_id
                && before.locator == after.locator
                && before.binding == after.binding
                && before.generation == after.generation
                && before.effective_from == after.effective_from
                && before.effective_until == after.effective_until
                && after.authority == "procedure"
                && after.precedence.is_none()
                && title == super::graph::fold(&after.title)
                && edition(after).is_none()
                && form.as_ref().map_or_else(
                    || pending_form(after).is_none(),
                    |f| f.same_subject(after, &query),
                )
                && retains_terms(&query, before, after)
            {
                result.push((provisional, j));
                taken[j] = true;
                // A pending form must also leave room for a second
                // applicable answer. Keep their relative order and move
                // only through slots matching the same requested field.
                if form.is_none() {
                    break;
                }
                provisional = j;
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use uuid::Uuid;

    fn hit(id: u128, text: &str) -> KnowledgeHit {
        KnowledgeHit {
            citation_id: Uuid::from_u128(id),
            collection_id: Uuid::from_u128(100),
            generation: 2,
            binding: Uuid::from_u128(101),
            origin: "published".into(),
            object_id: Uuid::from_u128(id + 1000),
            external_id: format!("P-{id}"),
            revision: 1,
            source_revision: "r1".into(),
            title: "Warehouse dispatch".into(),
            excerpt: text.into(),
            locator: "Day shift".into(),
            authority: "procedure".into(),
            digest: format!("d-{id}"),
            url: None,
            observed_at: Utc::now(),
            effective_from: None,
            effective_until: None,
            precedence: None,
        }
    }

    #[test]
    fn unresolved_pair_is_adjacent_without_selecting_a_governing_side() {
        let rows = vec![
            hit(1, "Site: North\nDesk: Indigo"),
            hit(2, "Site: East\nDesk: Jade"),
            hit(3, "Site: North\nDesk: Coral"),
        ];
        assert_eq!(
            disputed_neighbor(&rows, "warehouse dispatch site desk"),
            Some(2)
        );
        for query in [
            "warehouse dispatch site",
            "desk Indigo",
            "P-1 desk",
            "P-3 desk",
        ] {
            assert_eq!(disputed_neighbor(&rows, query), None, "{query}");
        }
    }

    #[test]
    fn historical_query_does_not_reorder_unresolved_pair() {
        let rows = vec![
            hit(1, "Site: North\nDesk: Indigo"),
            hit(2, "Site: East\nDesk: Jade"),
            hit(3, "Site: North\nDesk: Coral"),
        ];
        assert_eq!(
            disputed_neighbor(&rows, "Historical warehouse dispatch desk"),
            None
        );
    }

    #[test]
    fn an_opening_withdrawal_is_local_to_its_own_edition() {
        for (notice, status) in [
            (
                "This procedure is no longer in force.",
                "no longer in force",
            ),
            (
                "Este procedimiento ya no está en vigor.",
                "ya no está en vigor",
            ),
            (
                "Cette procédure n’est plus en vigueur.",
                "n’est plus en vigueur",
            ),
            (
                "Dieses Verfahren ist nicht mehr gültig.",
                "nicht mehr gültig",
            ),
            (
                "Este procedimento não está mais em vigor.",
                "não está mais em vigor",
            ),
            ("本规程已失效。", "已失效"),
            ("この手順は失効しました。", "失効しました"),
            (
                "이 절차는 더 이상 유효하지 않습니다.",
                "더 이상 유효하지 않습니다",
            ),
            ("هذا الإجراء لم يعد ساريًا.", "لم يعد ساريًا"),
            ("यह प्रक्रिया अब लागू नहीं है।", "अब लागू नहीं है"),
        ] {
            let old = hit(1, &format!("{notice} Dispatch at the blue gate."));
            let other = hit(2, "Dispatch at the green gate.");
            let mut pair = [old, other];
            assert_eq!(swaps(&pair, "Dispatch"), [(0, 1)], "{notice}");
            assert!(swaps(&pair, &format!("Dispatch {status}")).is_empty());
            assert!(swaps(&pair, "Dispatch blue").is_empty());
            pair[1].binding = Uuid::new_v4();
            assert!(swaps(&pair, "Dispatch").is_empty());
            assert!(!opening_notice(&format!("“{notice}”")));
        }
        for text in [
            "This procedure is no longer in force for evening shifts.",
            "Cette procédure est désormais approuvée.",
            "El procedimiento anterior ya no está en vigor.",
            "この手順は失効しましたか？",
        ] {
            assert!(!opening_notice(text), "{text}");
        }
    }
}
