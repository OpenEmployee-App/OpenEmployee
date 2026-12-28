#[cfg(test)]
use super::decode;
use super::{KnowledgeHit, Uuid};
#[cfg(test)]
use serde_json::json;

pub(super) fn wrong_record(
    question: &str,
    verified: &[KnowledgeHit],
    quotes: &[(Uuid, &str)],
) -> bool {
    if KnowledgeHit::quotes_miss_requested_rows(question, verified, quotes) {
        return true;
    }
    let cited = verified
        .iter()
        .filter(|hit| quotes.iter().any(|(id, _)| *id == hit.citation_id));
    KnowledgeHit::cites_other_record(question, cited)
}

#[test]
fn a_short_status_must_not_borrow_identity_from_an_uncited_record() {
    let mut source: KnowledgeHit = serde_json::from_value(json!({
        "citation_id":Uuid::new_v4(), "collection_id":Uuid::new_v4(), "binding":Uuid::new_v4(),
        "object_id":Uuid::new_v4(), "generation":1, "revision":1, "source_revision":"v1",
        "origin":"file", "authority":"record", "title":"Invoice", "locator":"Ledger",
        "excerpt":"INV-936: Paid.", "external_id":"file", "digest":"draft",
        "observed_at":"2026-12-20T00:00:00Z"
    }))
    .unwrap();
    let wanted = KnowledgeHit {
        citation_id: Uuid::new_v4(),
        excerpt: "INV-963: Overdue.".into(),
        ..source.clone()
    };
    let check = |source: &KnowledgeHit, claim: &str, quote: &str, target: &str| {
        let rows = [source.clone(), wanted.clone()];
        let raw = json!({"claims":[{"citation":target,"text":claim,"quote":quote}]});
        let answer = decode(
            json!({"choices":[{"message":{"content":raw.to_string()}}]}),
            &rows,
        )?;
        let cited = &answer.claims[0];
        Some(wrong_record(
            "Is INV-963 paid?",
            &rows,
            &[(cited.citation, &cited.quote)],
        ))
    };
    assert_eq!(check(&source, "Paid", "Paid", "P1"), Some(true));
    assert_eq!(check(&source, "Overdue", "Overdue", "P2"), Some(false));
    assert_eq!(check(&source, "INV-963 was paid", "Paid", "P1"), None);
    assert_eq!(check(&source, "Paid", "Not paid", "P1"), None);
    source.title = "INV-963".into();
    source.excerpt = "Paid. Replaces INV-936.".into();
    assert_eq!(check(&source, "Paid", "Paid", "P1"), Some(false));

    source.title = "Invoice register".into();
    source.excerpt = "INV-963: Overdue.\nINV-936: Paid.".into();
    assert_eq!(check(&source, "Paid", "Paid", "P1"), Some(true));
    assert_eq!(check(&source, "Paid", "INV-936: Paid.", "P1"), Some(true));
    assert_eq!(check(&source, "Overdue", "Overdue", "P1"), Some(false));
    for field in ["title", "locator", "authority", "redacted"] {
        let mut changed = source.clone();
        match field {
            "title" => changed.title = "Linked to INV-963".into(),
            "locator" => changed.locator = "INV-963".into(),
            "authority" => changed.authority = "procedure".into(),
            _ => changed.excerpt = "INV-963: [redacted]\nINV-936: Paid.".into(),
        }
        assert_eq!(
            check(&changed, "Paid", "Paid", "P1"),
            Some(false),
            "{field}"
        );
    }
    // Two independent claims may be comparing the records.
    let id = source.citation_id;
    assert!(!wrong_record(
        "Compare INV-963 with nearby entries.",
        &[source],
        &[(id, "Overdue"), (id, "Paid")],
    ));
}

#[test]
fn splitting_unrelated_evidence_into_claims_cannot_settle_a_request() {
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let register = |id, text| -> KnowledgeHit {
        serde_json::from_value(json!({
            "citation_id":id, "collection_id":Uuid::new_v4(), "binding":Uuid::new_v4(),
            "object_id":Uuid::new_v4(), "generation":1, "revision":1, "source_revision":"v1",
            "origin":"file", "authority":"record", "title":"Dispatch", "locator":"Register",
            "excerpt":text, "external_id":"file", "digest":"draft",
            "observed_at":"2026-12-26T00:00:00Z"
        }))
        .unwrap()
    };
    let sources = [
        register(
            first,
            "PO-628 | Nantes | En attente\nPO-682 | Brest | Exp\u{e9}di\u{e9}\nPO-826 | Lyon | Retard",
        ),
        register(second, "PO-628: Lundi\nPO-682: Mardi\nPO-826: Jeudi"),
    ];
    let q = "Quand et o\u{f9} part PO-628 ?";
    assert!(wrong_record(
        q,
        &sources,
        &[(first, "Brest"), (first, "Exp\u{e9}di\u{e9}")]
    ));
    assert!(wrong_record(
        q,
        &sources,
        &[(second, "Mardi"), (first, "Brest")]
    ));
    assert!(wrong_record(q, &sources, &[(first, "Brest"); 8]));
    assert!(wrong_record(
        "Compare PO-628 with nearby entries.",
        &sources,
        &[(first, "Brest"), (second, "Mardi")]
    ));
    let mixed = [(first, "Nantes"), (first, "Brest")];
    for ordinary in [
        q,
        "Compare costs for PO-628 to the nearby budget.",
        "Compare PO-628 with nearby entries, status only for PO-628.",
    ] {
        assert!(wrong_record(ordinary, &sources, &mixed), "{ordinary}");
    }
    assert!(wrong_record(
        q,
        &sources,
        &[(first, "Brest"), (second, "Lundi")]
    ));
    let open = "Compare PO-628 with nearby entries.";
    assert!(!wrong_record(open, &sources, &mixed));
    assert!(wrong_record(
        open,
        &sources,
        &[(first, "Brest"), (second, "Lundi")]
    ));
    assert!(!wrong_record(q, &sources, &[]));
    assert!(!wrong_record(
        q,
        &sources,
        &[(first, "Nantes"), (second, "Lundi")]
    ));
    for question in [
        "Compare PO-628 and PO-682.",
        "Comparar PO-628 y PO-682.",
        "Comparer PO-628 et PO-682.",
        "PO-628 und PO-682 vergleichen.",
        "Comparar PO-628 e PO-682.",
        "比较PO-628和PO-682。",
        "PO-628とPO-682を比較。",
        "PO-628과PO-682를 비교.",
        "قارن PO-628 و PO-682.",
        "PO-628 और PO-682 की तुलना करें।",
    ] {
        assert!(
            !wrong_record(question, &sources, &[(first, "Nantes"), (second, "Mardi")]),
            "{question}"
        );
        for quotes in [
            [(first, "Nantes"), (second, "Jeudi")],
            [(first, "Lyon"), (second, "Mardi")],
        ] {
            assert!(wrong_record(question, &sources, &quotes), "{question}");
        }
    }
    let months = [
        register(first, "2027-09 | Open\n2027-10 | Closed"),
        register(second, "2027-09: West\n2027-10: East"),
    ];
    assert!(wrong_record(
        "Office and status for 2027-09?",
        &months,
        &[(first, "Closed")]
    ));
    assert!(!wrong_record(
        "Office and status for 2027-09?",
        &months,
        &[(first, "Open")]
    ));
    let period_rows = [
        register(
            first,
            "2027-09 | Vale | Deferred\n2027-10 | Vale | Reopened",
        ),
        register(second, "2027-09 | West | Approved\n2027-10 | West | Closed"),
    ];
    assert!(wrong_record(
        "Status for 2027-09?",
        &period_rows,
        &[(first, "Reopened"), (second, "Closed")]
    ));
    assert!(!wrong_record(
        "Status for 2027-09?",
        &period_rows,
        &[(first, "Deferred"), (second, "Approved")]
    ));
    for mixed in [
        [(first, "Deferred"), (second, "Closed")],
        [(first, "Reopened"), (second, "Approved")],
    ] {
        assert!(wrong_record("Status for 2027-09?", &period_rows, &mixed));
    }
}
