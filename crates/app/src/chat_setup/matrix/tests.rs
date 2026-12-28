use super::*;
use clap::Parser;

mod files;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    args: Args,
}

fn sample() -> Plan {
    let cli = Cli::try_parse_from([
        "matrix",
        "preview",
        "--server-name",
        "example.org:8448",
        "--sender-localpart",
        "_oe_queue",
        "--service-id",
        "queue",
        "--service-url",
        "https://receiver.example.org/matrix",
        "--output-dir",
        "/private/setup/queue",
    ])
    .unwrap();
    match cli.args.operation {
        Operation::Preview(plan) => plan,
        _ => unreachable!(),
    }
}

#[test]
fn review_covers_every_target_without_granting_extra_namespaces() {
    let mut plan = sample();
    let first = plan.review().unwrap();
    let body = &first["review"]["registration"];
    assert_eq!(first["review"]["sender"], "@_oe_queue:example.org:8448");
    assert_eq!(
        body["namespaces"],
        json!({"users":[],"aliases":[],"rooms":[]})
    );
    assert_eq!(body["receive_ephemeral"], false);
    assert_eq!(body["rate_limited"], true);
    assert!(body.get("as_token").is_none() && body.get("hs_token").is_none());
    let mut digest = first["sha256"].clone();
    for i in 0..5 {
        match i {
            0 => plan.service_id = "operations".into(),
            1 => plan.output_dir = "/private/setup/second".into(),
            2 => plan.server_name = "elsewhere.example.org".into(),
            3 => plan.sender_localpart = "_oe_operations".into(),
            _ => plan.service_url = "https://receiver.example.org/second".into(),
        }
        let changed = plan.review().unwrap();
        assert_ne!(digest, changed["sha256"]);
        digest = changed["sha256"].clone();
    }
}

#[test]
fn reject_ambiguous_endpoints_and_overbroad_identities() {
    for raw in [
        "https://matrix.example.org",
        "example.org:0",
        "ExAmple.org",
        "example.org/path",
        "example.org:08448",
    ] {
        let mut plan = sample();
        plan.server_name = raw.into();
        assert!(plan.review().is_err());
    }
    for local in ["alice", "_service.*", "_all:other.example", "_User", "_"] {
        let mut plan = sample();
        plan.sender_localpart = local.into();
        assert!(plan.review().is_err());
    }
    for url in [
        "http://service.example.org",
        "https://user:private@service.example.org",
        "https://service.example.org/private?key=x",
        "https://service.example.org/x/../y",
        "https://service.example.org/redirect#x",
    ] {
        let mut plan = sample();
        plan.service_url = url.into();
        assert!(!plan.review().unwrap_err().to_string().contains("private"));
    }
    for dir in [
        "../output",
        "/tmp/../else",
        "/one//two",
        "/one/./two",
        "/one/",
    ] {
        let mut plan = sample();
        plan.output_dir = dir.into();
        assert!(plan.review().is_err());
    }
}
