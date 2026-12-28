use super::*;
use clap::Parser;

mod provider;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    args: Args,
}

fn example() -> Plan {
    let command = Cli::try_parse_from([
        "cliq",
        "preview",
        "--region",
        "us",
        "--organization-id",
        "671001",
        "--operator-id",
        "1234567",
        "--operator-subject",
        "537.782",
        "--name",
        "Queue Helper",
        "--description",
        "Private setup",
    ])
    .unwrap();
    match command.args.operation {
        Operation::Preview(plan) => plan,
        _ => unreachable!(),
    }
}

#[test]
fn review_is_creator_only_and_bound_to_operator_and_region() {
    let mut plan = example();
    let us = plan.review().unwrap();
    assert_eq!(
        us["review"]["request"],
        json!({
            "name":"Queue Helper","description":"Private setup","scope":"personal",
            "channel_participation":[],"calls":"disabled","execution_type":"deluge",
        })
    );
    assert_eq!(us["review"]["url"], "https://cliq.zoho.com/api/v3/bots");
    plan.region = Region::Ca;
    let ca = plan.review().unwrap();
    assert_eq!(
        ca["review"]["operator_url"],
        "https://accounts.zohocloud.ca/oauth/v2/userinfo"
    );
    assert_ne!(us["sha256"], ca["sha256"]);
    plan.operator_id = "1234568".into();
    let different = plan.review().unwrap();
    assert_ne!(ca["sha256"], different["sha256"]);
    plan.organization_id = "671002".into();
    assert_ne!(different["sha256"], plan.review().unwrap()["sha256"]);
}

#[test]
fn malformed_identifiers_and_names_are_not_usable_as_api_paths() {
    for value in ["../users", "0", "01", "123@example.org", "123?user=other"] {
        let mut plan = example();
        plan.operator_id = value.into();
        assert!(plan.review().is_err());
    }
    let mut plan = example();
    plan.name = "A".repeat(21);
    assert!(plan.review().is_err());
}
