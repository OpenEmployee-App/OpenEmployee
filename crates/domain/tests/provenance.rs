use openemployee_domain::provenance::{SourceProvenance, SourceTrust};
use uuid::Uuid;

fn source(trust: SourceTrust, introduced_destination: bool) -> SourceProvenance {
    SourceProvenance {
        source_id: Uuid::new_v4(),
        revision: "rev-4".into(),
        trust,
        introduced_destination,
    }
}

#[test]
fn untrusted_or_destination_changing_sources_require_review() {
    assert!(!source(SourceTrust::Direct, false).requires_review());
    assert!(!source(SourceTrust::Authorized, false).requires_review());
    assert!(source(SourceTrust::Untrusted, false).requires_review());
    assert!(source(SourceTrust::Authorized, true).requires_review());
}

#[test]
fn provenance_requires_a_source_and_revision() {
    let mut value = source(SourceTrust::Direct, false);
    assert!(value.valid());
    value.source_id = Uuid::nil();
    assert!(!value.valid());
    value.source_id = Uuid::new_v4();
    value.revision.clear();
    assert!(!value.valid());
}
