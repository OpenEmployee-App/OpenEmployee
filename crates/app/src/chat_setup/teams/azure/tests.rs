use super::super::tests::{Temp, sample};
use super::*;
use std::fs;

fn args(dir: &Path) -> Template {
    let package = sample(dir);
    let (path, bot_id, connection, origin) = (
        package.output.clone(),
        package.bot_id,
        package.connection,
        package.origin.clone(),
    );
    let report = super::super::generate(package).unwrap();
    Template {
        package: path,
        approve_sha256: report["sha256"].as_str().unwrap().to_owned(),
        bot_id,
        connection,
        origin,
        tenant_id: Uuid::from_u128(4),
        subscription_id: Uuid::from_u128(5),
        resource_group: "Operations-North".into(),
        bot_name: "Ops.North_1".into(),
        sku: Sku::F0,
        output: dir.join("azure.json"),
    }
}

#[test]
fn azure_template_keeps_the_reviewed_tenant_bot_and_messaging_target() {
    let dir = Temp::new();
    let args = args(&dir.0);
    let path = args.output.clone();
    let report = generate(args).unwrap();
    let bytes = fs::read(path).unwrap();
    assert_eq!(report["template_sha256"], digest(&bytes));
    let doc: Value = serde_json::from_slice(&bytes).unwrap();
    let resources = doc["resources"].as_array().unwrap();
    assert_eq!(resources.len(), 1);
    let bot = &resources[0];
    let fields = &bot["properties"];
    assert_eq!(fields["msaAppType"], "SingleTenant");
    assert_eq!(fields["msaAppId"], Uuid::from_u128(3).to_string());
    assert_eq!(fields["msaAppTenantId"], Uuid::from_u128(4).to_string());
    assert_eq!(
        fields["endpoint"],
        format!(
            "https://desk.example.org/api/v1/ingress/teams/{}",
            Uuid::from_u128(1)
        )
    );
    assert_eq!(
        doc["metadata"]["packageSha256"],
        digest(&fs::read(dir.0.join("company.zip")).unwrap())
    );
    let condition = doc["variables"]["targetMatches"].as_str().unwrap();
    assert!(condition.contains(&Uuid::from_u128(4).to_string()));
    assert!(condition.contains(&format!(
        "/subscriptions/{}/resourcegroups/operations-north",
        Uuid::from_u128(5)
    )));
    assert_eq!(bot["condition"], "[variables('targetMatches')]");
    let children = bot["resources"].as_array().unwrap();
    assert_eq!(children.len(), 1);
    let channel = &children[0];
    assert_eq!(channel["condition"], bot["condition"]);
    assert_eq!(channel["name"], "MsTeamsChannel");
    let terms = &doc["parameters"]["teamsTermsAccepted"];
    assert!(terms.get("defaultValue").is_none());
    assert_eq!(terms["allowedValues"], json!([true]));
    let settings = &doc["variables"]["teamsChannel"]["properties"];
    assert_eq!(
        settings["acceptedTerms"],
        "[parameters('teamsTermsAccepted')]"
    );
    assert_eq!(settings["isEnabled"], true);
    assert_eq!(settings["enableCalling"], false);
}

#[test]
fn invalid_or_mismatched_registration_cannot_produce_a_template() {
    let dir = Temp::new();
    let mut input = args(&dir.0);
    let path = input.output.clone();
    input.bot_id = Uuid::from_u128(17);
    assert!(generate(input).is_err());
    assert!(!path.exists());
    for name in ["a", "-start", "slash/child", "a')]", "not a bot"] {
        let dir = Temp::new();
        let mut input = args(&dir.0);
        input.bot_name = name.into();
        assert!(generate(input).is_err());
    }
    let dir = Temp::new();
    let mut input = args(&dir.0);
    input.resource_group = "invalid]".into();
    assert!(generate(input).is_err());
    let dir = Temp::new();
    let mut input = args(&dir.0);
    input.approve_sha256 = "0".repeat(64);
    assert!(generate(input).is_err());
    let dir = Temp::new();
    let input = args(&dir.0);
    fs::write(&input.output, b"reviewed").unwrap();
    assert!(generate(input).is_err());
    assert_eq!(fs::read(dir.0.join("azure.json")).unwrap(), b"reviewed");
}
