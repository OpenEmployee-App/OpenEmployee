//! Offline production-readiness gate.
//!
//! This command makes the distinction between passing local checks and having
//! the external evidence required for release explicit. It never authorizes a
//! deployment, contacts a provider, or reads credentials.

use anyhow::{Context, Result, bail};
use chrono::DateTime;
use clap::Args as ClapArgs;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::PathBuf};

const FORMAT: &str = "openemployee.release-gate.v1";
const MAX_TIMESTAMP_LEN: usize = 128;

const REQUIRED_GATES: &[(&str, &str)] = &[
    (
        "signed_enterprise_distribution",
        "official signed Enterprise executable and image with independently authenticated provenance",
    ),
    (
        "production_issuer",
        "production entitlement issuer qualification, rotation, loss, recovery and rollback",
    ),
    (
        "live_integrations",
        "authorized live connector, model and identity-provider qualification",
    ),
    (
        "knowledge_qualification",
        "knowledge retrieval, citation, uncertainty and independent job-comprehension gates",
    ),
    (
        "whole_job_observation",
        "a real seat observed through a representative complete job cycle",
    ),
    (
        "vm_isolation",
        "real KVM/libvirt isolation, durable disks, reclaim and host recovery",
    ),
    (
        "distribution_delivery",
        "final notices, SBOM/provenance, source delivery and cold-install recovery",
    ),
    (
        "explicit_release_authorization",
        "separate human authorization for this exact reviewed release",
    ),
];

#[derive(ClapArgs)]
pub struct Args {
    /// Reviewed gate manifest. Omit it to print the conservative default state.
    #[arg(long)]
    pub evidence: Option<PathBuf>,
    /// Emit machine-readable JSON instead of the concise human view.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    reviewed_revision: String,
    reviewed_at: String,
    reviewer: String,
    #[serde(default)]
    provenance: Option<ProvenanceSummary>,
    #[serde(default)]
    authorization: Option<AuthorizationSummary>,
    #[serde(default)]
    gates: BTreeMap<String, Gate>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProvenanceSummary {
    product_revision: String,
    signature_verified: bool,
    installed_notice_snapshot_checked: bool,
    #[serde(default)]
    executable_sha256: String,
    #[serde(default)]
    runtime_image: String,
    #[serde(default)]
    verifier_key_id: String,
    #[serde(default)]
    attestation_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorizationSummary {
    product_revision: String,
    authorized_at: String,
    approver: String,
    scope: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Gate {
    status: String,
    reference: String,
}

fn default_gates() -> BTreeMap<String, Gate> {
    REQUIRED_GATES
        .iter()
        .map(|(id, _)| {
            (
                (*id).to_owned(),
                Gate {
                    status: "open".to_owned(),
                    reference: "No reviewed evidence supplied".to_owned(),
                },
            )
        })
        .collect()
}

fn lowercase_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_text(value: &str, limit: usize) -> bool {
    !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
}

fn parse_manifest(bytes: &[u8]) -> serde_json::Result<Manifest> {
    // A map would silently keep only the last decision for a repeated gate.
    let crate::unique_json::Unique(value) = serde_json::from_slice(bytes)?;
    serde_json::from_value(value)
}

fn evaluate(manifest: Option<Manifest>) -> Result<Value> {
    let (revision, reviewed_at, reviewer, gates) = match manifest {
        None => (None, None, None, default_gates()),
        Some(manifest) => {
            if manifest.format != FORMAT {
                bail!("unsupported release gate format")
            }
            if !matches!(manifest.reviewed_revision.len(), 40)
                || !manifest
                    .reviewed_revision
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                || DateTime::parse_from_rfc3339(manifest.reviewed_at.trim()).is_err()
                || manifest.reviewed_at.len() > MAX_TIMESTAMP_LEN
                || !valid_text(&manifest.reviewer, 200)
            {
                bail!("release gate review metadata is incomplete")
            }
            let expected: BTreeMap<_, _> = REQUIRED_GATES
                .iter()
                .map(|(id, _)| ((*id).to_owned(), ()))
                .collect();
            if manifest.gates.keys().collect::<Vec<_>>() != expected.keys().collect::<Vec<_>>() {
                bail!("release gate manifest must list exactly the required gates")
            }
            for gate in manifest.gates.values() {
                if !matches!(gate.status.as_str(), "open" | "verified")
                    || !valid_text(&gate.reference, 4096)
                {
                    bail!("release gate entries need status and reference")
                }
                if gate.status == "verified"
                    && !gate
                        .reference
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .any(|token| token == manifest.reviewed_revision)
                {
                    bail!("verified release gate references must bind the reviewed revision")
                }
            }
            if manifest
                .gates
                .get("signed_enterprise_distribution")
                .is_some_and(|gate| gate.status == "verified")
                && !manifest.provenance.as_ref().is_some_and(|proof| {
                    proof.product_revision == manifest.reviewed_revision
                        && proof.signature_verified
                        && proof.installed_notice_snapshot_checked
                        && lowercase_hex(&proof.executable_sha256, 64)
                        && proof.runtime_image.starts_with("sha256:")
                        && lowercase_hex(&proof.runtime_image[7..], 64)
                        && valid_text(&proof.verifier_key_id, 4096)
                        && lowercase_hex(&proof.attestation_sha256, 64)
                })
            {
                bail!(
                    "signed Enterprise distribution requires exact artifact digests, verifier identity, detached provenance and installed-notice verification"
                )
            }
            if manifest
                .gates
                .get("explicit_release_authorization")
                .is_some_and(|gate| gate.status == "verified")
                && !manifest
                    .authorization
                    .as_ref()
                    .is_some_and(|authorization| {
                        authorization.product_revision == manifest.reviewed_revision
                            && DateTime::parse_from_rfc3339(authorization.authorized_at.trim())
                                .is_ok()
                            && authorization.authorized_at.len() <= MAX_TIMESTAMP_LEN
                            && valid_text(&authorization.approver, 200)
                            && valid_text(&authorization.scope, 4096)
                    })
            {
                bail!(
                    "explicit release authorization requires a revision-bound approver, timestamp and scope"
                )
            }
            (
                Some(manifest.reviewed_revision),
                Some(manifest.reviewed_at),
                Some(manifest.reviewer),
                manifest.gates,
            )
        }
    };

    let mut open = Vec::new();
    let mut verified = Vec::new();
    for (id, _) in REQUIRED_GATES {
        if gates.get(*id).expect("required gate exists").status == "verified" {
            verified.push(*id);
        } else {
            open.push(*id);
        }
    }
    Ok(json!({
        "format": FORMAT,
        "reviewed_revision": revision,
        "reviewed_at": reviewed_at,
        "reviewer": reviewer,
        "release_qualified": open.is_empty(),
        "production_authorized": open.is_empty(),
        "open_gates": open,
        "verified_gates": verified,
        "claims": REQUIRED_GATES.iter().map(|(id, description)| json!({
            "id": id,
            "description": description,
            "status": gates.get(*id).expect("required gate exists").status,
            "reference": gates.get(*id).expect("required gate exists").reference,
        })).collect::<Vec<_>>(),
        "note": "This report does not execute or authorize a release; references must be independently reviewed.",
    }))
}

pub fn run(args: Args) -> Result<()> {
    let manifest = args
        .evidence
        .as_deref()
        .map(|path| {
            parse_manifest(
                &fs::read(path)
                    .with_context(|| format!("read release gate manifest {}", path.display()))?,
            )
            .context("parse release gate manifest")
        })
        .transpose()?;
    let report = evaluate(manifest)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report["release_qualified"].as_bool() == Some(true) {
        println!("Release gate complete for {}.", report["reviewed_revision"]);
    } else {
        let count = report["open_gates"].as_array().map_or(0, Vec::len);
        println!("Release gate open: {count} required gates remain unresolved.");
        println!("Use --json for the exact gate list and reviewed references.");
    }
    Ok(())
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod tests {
    use super::*;

    #[test]
    fn repeated_gate_names_cannot_overwrite_an_open_decision() {
        let raw = br#"{
            "format":"openemployee.release-gate.v1",
            "reviewed_revision":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "reviewed_at":"2026-12-23T00:00:00Z","reviewer":"operator",
            "gates":{
                "vm_isolation":{"status":"open","reference":"no evidence"},
                "vm\u005fisolation":{"status":"verified","reference":"later claim"}
            }
        }"#;
        assert!(
            parse_manifest(raw)
                .unwrap_err()
                .to_string()
                .contains("duplicate field")
        );
    }

    #[test]
    fn a_longer_digest_is_not_a_revision_reference() {
        let revision = "a".repeat(40);
        let review = |reference| {
            let mut gates = default_gates();
            gates.insert(
                "vm_isolation".into(),
                Gate {
                    status: "verified".into(),
                    reference,
                },
            );
            evaluate(Some(Manifest {
                format: FORMAT.into(),
                reviewed_revision: revision.clone(),
                reviewed_at: "2026-12-23T00:00:00Z".into(),
                reviewer: "operator".into(),
                provenance: None,
                authorization: None,
                gates,
            }))
        };
        assert!(review(format!("reviewed_revision={revision}; artifact=other")).is_ok());
        assert!(review(format!("artifact={revision}{}", "b".repeat(24))).is_err());
        assert!(review(format!("artifact=b{revision}")).is_err());
    }

    #[test]
    fn signed_distribution_requires_a_single_bounded_verifier_name() {
        let revision = "a".repeat(40);
        for name in ["issuer\nother".into(), "k".repeat(4097)] {
            let mut gates = default_gates();
            gates.insert(
                "signed_enterprise_distribution".into(),
                Gate {
                    status: "verified".into(),
                    reference: format!("verified/{revision}"),
                },
            );
            let result = evaluate(Some(Manifest {
                format: FORMAT.into(),
                reviewed_revision: revision.clone(),
                reviewed_at: "2026-12-23T00:00:00Z".into(),
                reviewer: "operator".into(),
                provenance: Some(ProvenanceSummary {
                    product_revision: revision.clone(),
                    signature_verified: true,
                    installed_notice_snapshot_checked: true,
                    executable_sha256: "b".repeat(64),
                    runtime_image: format!("sha256:{}", "c".repeat(64)),
                    verifier_key_id: name,
                    attestation_sha256: "d".repeat(64),
                }),
                authorization: None,
                gates,
            }));
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("verifier identity")
            );
        }
    }

    #[test]
    fn default_state_is_conservative() {
        let report = evaluate(None).unwrap();
        assert_eq!(report["release_qualified"], false);
        assert_eq!(report["production_authorized"], false);
        assert_eq!(
            report["open_gates"].as_array().unwrap().len(),
            REQUIRED_GATES.len()
        );
    }

    #[test]
    fn a_complete_manifest_is_explicit_but_still_reviewable() {
        let gates = REQUIRED_GATES
            .iter()
            .map(|(id, _)| {
                (
                    (*id).to_owned(),
                    Gate {
                        status: "verified".into(),
                        reference: format!("evidence/{id}/{}", "a".repeat(40)),
                    },
                )
            })
            .collect();
        let report = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "release-reviewer".into(),
            provenance: Some(ProvenanceSummary {
                product_revision: "a".repeat(40),
                signature_verified: true,
                installed_notice_snapshot_checked: true,
                executable_sha256: "b".repeat(64),
                runtime_image: format!("sha256:{}", "c".repeat(64)),
                verifier_key_id: "release-key-2026".into(),
                attestation_sha256: "d".repeat(64),
            }),
            authorization: Some(AuthorizationSummary {
                product_revision: "a".repeat(40),
                authorized_at: "2026-12-23T00:05:00Z".into(),
                approver: "release-owner".into(),
                scope: "OpenEmployee Enterprise candidate aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    .into(),
            }),
            gates,
        }))
        .unwrap();
        assert_eq!(report["release_qualified"], true);
        assert_eq!(report["production_authorized"], true);
    }

    #[test]
    fn missing_or_extra_gate_is_rejected() {
        let mut gates = default_gates();
        gates.remove("vm_isolation");
        gates.insert(
            "unexpected".into(),
            Gate {
                status: "open".into(),
                reference: "x".into(),
            },
        );
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: None,
            authorization: None,
            gates,
        }))
        .unwrap_err();
        assert!(error.to_string().contains("exactly"));
    }

    #[test]
    fn uppercase_revision_is_rejected() {
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "A".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: None,
            authorization: None,
            gates: default_gates(),
        }))
        .unwrap_err();
        assert!(error.to_string().contains("metadata"));
    }

    #[test]
    fn signed_distribution_needs_detached_provenance_summary() {
        let mut gates = default_gates();
        gates
            .get_mut("signed_enterprise_distribution")
            .unwrap()
            .status = "verified".into();
        gates
            .get_mut("signed_enterprise_distribution")
            .unwrap()
            .reference = format!("evidence/signed/{}", "a".repeat(40));
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: None,
            authorization: None,
            gates,
        }))
        .unwrap_err();
        assert!(error.to_string().contains("detached provenance"));
    }

    #[test]
    fn provenance_must_match_the_reviewed_revision() {
        let mut gates = default_gates();
        gates
            .get_mut("signed_enterprise_distribution")
            .unwrap()
            .status = "verified".into();
        gates
            .get_mut("signed_enterprise_distribution")
            .unwrap()
            .reference = format!("evidence/signed/{}", "a".repeat(40));
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: Some(ProvenanceSummary {
                product_revision: "b".repeat(40),
                signature_verified: true,
                installed_notice_snapshot_checked: true,
                executable_sha256: "b".repeat(64),
                runtime_image: format!("sha256:{}", "c".repeat(64)),
                verifier_key_id: "release-key-2026".into(),
                attestation_sha256: "d".repeat(64),
            }),
            authorization: None,
            gates,
        }))
        .unwrap_err();
        assert!(error.to_string().contains("detached provenance"));
    }

    #[test]
    fn signed_distribution_rejects_non_specific_artifact_identity() {
        let mut gates = default_gates();
        gates
            .get_mut("signed_enterprise_distribution")
            .unwrap()
            .status = "verified".into();
        gates
            .get_mut("signed_enterprise_distribution")
            .unwrap()
            .reference = format!("evidence/signed/{}", "a".repeat(40));
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: Some(ProvenanceSummary {
                product_revision: "a".repeat(40),
                signature_verified: true,
                installed_notice_snapshot_checked: true,
                executable_sha256: "not-a-digest".into(),
                runtime_image: "sha256:bad".into(),
                verifier_key_id: "release-key-2026".into(),
                attestation_sha256: "also-not-a-digest".into(),
            }),
            authorization: None,
            gates,
        }))
        .unwrap_err();
        assert!(error.to_string().contains("exact artifact digests"));
    }

    #[test]
    fn explicit_authorization_needs_revision_bound_approval() {
        let mut gates = default_gates();
        gates
            .get_mut("explicit_release_authorization")
            .unwrap()
            .status = "verified".into();
        gates
            .get_mut("explicit_release_authorization")
            .unwrap()
            .reference = format!("evidence/authorization/{}", "a".repeat(40));
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: None,
            authorization: None,
            gates,
        }))
        .unwrap_err();
        assert!(error.to_string().contains("revision-bound approver"));
    }

    #[test]
    fn gate_references_reject_control_characters() {
        let mut gates = default_gates();
        gates.get_mut("vm_isolation").unwrap().reference = "ok\nspoofed".into();
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: None,
            authorization: None,
            gates,
        }))
        .unwrap_err();
        assert!(error.to_string().contains("status and reference"));
    }

    #[test]
    fn gate_references_reject_whitespace_only_values() {
        let mut gates = default_gates();
        gates.get_mut("vm_isolation").unwrap().reference = "   ".into();
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: None,
            authorization: None,
            gates,
        }))
        .unwrap_err();
        assert!(error.to_string().contains("status and reference"));
    }

    #[test]
    fn verified_gate_references_bind_the_reviewed_revision() {
        let mut gates = default_gates();
        gates.get_mut("vm_isolation").unwrap().status = "verified".into();
        gates.get_mut("vm_isolation").unwrap().reference = "evidence/vm".into();
        let error = evaluate(Some(Manifest {
            format: FORMAT.into(),
            reviewed_revision: "a".repeat(40),
            reviewed_at: "2026-12-23T00:00:00Z".into(),
            reviewer: "reviewer".into(),
            provenance: None,
            authorization: None,
            gates,
        }))
        .unwrap_err();
        assert!(error.to_string().contains("bind the reviewed revision"));
    }

    #[test]
    fn older_open_manifest_remains_readable() {
        let gates = default_gates()
            .into_iter()
            .map(|(id, gate)| {
                (
                    id,
                    json!({"status": gate.status, "reference": gate.reference}),
                )
            })
            .collect::<serde_json::Map<_, _>>();
        let manifest: Manifest = serde_json::from_value(json!({
            "format": FORMAT,
            "reviewed_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "reviewed_at": "2026-12-23T00:00:00Z",
            "reviewer": "reviewer",
            "provenance": {
                "product_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "signature_verified": false,
                "installed_notice_snapshot_checked": false
            },
            "gates": gates
        }))
        .unwrap();
        let report = evaluate(Some(manifest)).unwrap();
        assert_eq!(report["release_qualified"], false);
        assert!(
            report["open_gates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|id| id == "signed_enterprise_distribution")
        );
    }

    #[test]
    fn review_metadata_requires_rfc3339_time_and_safe_reviewer() {
        let manifest: Manifest = serde_json::from_value(json!({
            "format": FORMAT,
            "reviewed_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "reviewed_at": "not-a-time",
            "reviewer": "reviewer",
            "gates": default_gates()
                .into_iter()
                .map(|(id, gate)| (id, json!({"status": gate.status, "reference": gate.reference})))
                .collect::<serde_json::Map<_, _>>()
        }))
        .unwrap();
        assert!(evaluate(Some(manifest)).is_err());

        let manifest: Manifest = serde_json::from_value(json!({
            "format": FORMAT,
            "reviewed_revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "reviewed_at": "2026-12-23T00:00:00Z",
            "reviewer": "reviewer\nspoofed",
            "gates": default_gates()
                .into_iter()
                .map(|(id, gate)| (id, json!({"status": gate.status, "reference": gate.reference})))
                .collect::<serde_json::Map<_, _>>()
        }))
        .unwrap();
        assert!(evaluate(Some(manifest)).is_err());
    }
}
