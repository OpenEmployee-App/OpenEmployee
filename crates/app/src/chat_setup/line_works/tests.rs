use super::*;
use clap::Parser;

mod provider;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    args: Args,
}

fn sample() -> Target {
    let cli = Cli::try_parse_from([
        "line-works",
        "preview",
        "--domain-id",
        "12345678",
        "--operator-id",
        "admin-42",
        "--bot-name",
        "Queue Desk",
        "--description",
        "Private requests",
        "--photo-url",
        "https://desk.example.org/bot.png",
    ])
    .unwrap();
    let Operation::Preview(plan) = cli.args.operation else {
        unreachable!()
    };
    Target { plan, bot_id: None }
}

#[test]
fn tenant_registration_and_one_domain_have_separate_reviews() {
    let mut target = sample();
    let tenant = target.review().unwrap();
    let bot = &tenant["review"]["request"];
    assert_eq!(bot["enableGroupJoin"], false);
    assert_eq!(bot["enableCallback"], false);
    assert!(bot.get("callbackUrl").is_none());
    assert_eq!(bot["administrators"], json!(["admin-42"]));
    assert_eq!(bot["allowDomains"], json!([12345678]));
    target.bot_id = Some(2000001);
    let domain = target.review().unwrap();
    assert_eq!(
        domain["review"]["url"],
        "https://www.worksapis.com/v1.0/bots/2000001/domains/12345678"
    );
    assert_eq!(
        domain["review"]["request"],
        json!({"visible":false,"allowToSelectedMember":true})
    );
    assert_eq!(&domain["review"]["required_bot"], bot);
    assert_ne!(domain["sha256"], tenant["sha256"]);
    target.bot_id = Some(2000002);
    assert_ne!(domain["sha256"], target.review().unwrap()["sha256"]);
}

#[test]
fn callback_is_explicit_text_only_and_rejects_secrets_in_urls() {
    let mut target = sample();
    let without = target.review().unwrap();
    target.plan.callback_url = Some("https://desk.example.org/events".into());
    let with = target.review().unwrap();
    assert_ne!(without["sha256"], with["sha256"]);
    let body = &with["review"]["request"];
    assert_eq!(body["enableCallback"], true);
    assert_eq!(body["channelEvents"], json!(["message"]));
    assert_eq!(body["callbackEvents"], json!(["text"]));
    for raw in [
        "http://desk.example.org/",
        "https://name:private@desk.example.org/",
        "https://desk.example.org/?token=private",
        "https://127.0.0.1/",
    ] {
        target.plan.callback_url = Some(raw.into());
        assert!(!target.review().unwrap_err().to_string().contains("private"));
    }
}
