use super::*;
use clap::Parser;

mod provider;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    args: Args,
}

fn plan() -> Plan {
    let cli = Cli::try_parse_from([
        "zoom",
        "preview",
        "--account-id",
        "account_123",
        "--operator-id",
        "user-456",
        "--app-name",
        "Queue Desk",
        "--company-name",
        "Acme Inc.",
        "--contact-name",
        "Ops Team",
        "--contact-email",
        "chat@example.org",
        "--command",
        "queue",
        "--customer-bot-endpoint",
        "https://chat.example.org/zoom/bot",
        "--oauth-redirect-uri",
        "https://chat.example.org/zoom/oauth",
    ])
    .unwrap();
    let Operation::Preview(plan) = cli.args.operation else {
        unreachable!()
    };
    plan
}

#[test]
fn upload_and_review_describe_only_the_customer_operated_bot() {
    let plan = plan();
    let preview = plan.preview().unwrap();
    let request = &preview["review"]["request"];
    let manifest = plan.app.manifest().unwrap();
    assert_eq!(request["manifest"], manifest);
    assert_eq!(request["app_type"], "general");
    assert!(request.get("active").is_none() && request.get("publish").is_none());
    assert_eq!(manifest["features"]["products"], json!(["ZOOM_CHAT"]));
    assert_eq!(
        manifest["oauth_information"]["scopes"],
        json!([{"scope":"imchat:bot","optional":false}])
    );
    assert_eq!(manifest["oauth_information"]["strict_mode"], true);
    assert_eq!(
        manifest["oauth_information"]["oauth_allow_list"],
        json!(["https://chat.example.org/zoom/oauth"])
    );
    let command = &manifest["features"]["team_chat_subscription"]["slash_command"];
    assert_eq!(
        command["development_message_url"],
        "https://chat.example.org/zoom/bot"
    );
    assert_eq!(command["command"], "queue");
    assert_eq!(command["sender_type"], "own");
    assert_eq!(command["enable_mention"], false);
    assert!(!manifest.to_string().contains("production"));
    assert!(!manifest.to_string().contains("user-456"));
    assert!(
        preview["review"]["handler"]
            .as_str()
            .unwrap()
            .contains("Customer-operated")
    );
}

#[test]
fn review_covers_the_operator_account_and_exact_request() {
    let mut plan = plan();
    let initial = plan.preview().unwrap();
    assert_eq!(initial, plan.preview().unwrap());
    plan.operator_id = "other".into();
    let changed = plan.preview().unwrap();
    assert_ne!(changed["sha256"], initial["sha256"]);
    plan.account_id = "other".into();
    let other = plan.preview().unwrap();
    assert_ne!(changed["sha256"], other["sha256"]);
    plan.app.command = "oncall".into();
    assert_ne!(other["sha256"], plan.preview().unwrap()["sha256"]);
}

#[test]
fn rejects_unsafe_endpoints_and_malformed_operator_fields_without_echo() {
    for invalid in [
        "http://chat.example.org/zoom/bot",
        "https://wrong.example.org/zoom/bot",
        "https://127.0.0.1/zoom/bot",
        "https://name:private@chat.example.org/bot",
        "https://chat.example.org/zoom/bot?token=private",
        "https://chat.example.org/%2fprivate",
        "https://chat.example.org/zoom/oauth/",
        "https://chat.example.org/bot#private",
    ] {
        let mut plan = plan();
        plan.app.customer_bot_endpoint = invalid.into();
        assert!(!plan.preview().unwrap_err().to_string().contains("private"));
    }
    let mut plan = plan();
    plan.app.command = "/x".into();
    assert!(plan.preview().is_err());
    plan.app.command = "team".into();
    plan.operator_id = "somebody@example.org".into();
    assert!(plan.preview().is_err());
    plan.operator_id = "id".into();
    plan.app.contact_email = "invalid".into();
    assert!(plan.preview().is_err());
}
