use super::*;
use std::{
    fs,
    io::{Cursor, Read},
    path::Path,
};
use zip::ZipArchive;

pub(super) struct Temp(pub(super) PathBuf);
impl Temp {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(format!("oe-teams-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn sample(dir: &Path) -> Package {
    Package {
        output: dir.join("company.zip"),
        origin: "https://desk.example.org".into(),
        connection: Uuid::from_u128(1),
        app_id: Uuid::from_u128(2),
        bot_id: Uuid::from_u128(3),
        app_version: "1.0.0".into(),
        developer: package::Developer {
            name: "Operations".into(),
            website_url: "https://example.org".into(),
            privacy_url: "https://example.org/privacy".into(),
            terms_of_use_url: "https://example.org/terms".into(),
        },
    }
}

#[test]
fn package_matches_existing_personal_bot_actions_and_callback() {
    let dir = Temp::new();
    let args = sample(&dir.0);
    let (path, app, bot, connection) = (
        args.output.clone(),
        args.app_id,
        args.bot_id,
        args.connection,
    );
    let report = generate(args).unwrap();
    assert_eq!(
        report["messaging_endpoint"],
        format!("https://desk.example.org/api/v1/ingress/teams/{connection}")
    );
    let bytes = fs::read(&path).unwrap();
    assert_eq!(report["sha256"], digest(&bytes));
    assert!(generate(sample(&dir.0)).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let mut duplicate = sample(&dir.0);
    duplicate.output = dir.0.join("other.zip");
    assert_eq!(generate(duplicate).unwrap(), report);

    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(zip.len(), 3);
    let mut text = String::new();
    zip.by_name("manifest.json")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert!(!text.contains("desk.example.org") && !text.contains(&connection.to_string()));
    let manifest: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(manifest["id"], app.to_string());
    assert_eq!(manifest["bots"][0]["botId"], bot.to_string());
    assert_eq!(manifest["bots"][0]["scopes"], json!(["personal"]));
    let ext = &manifest["composeExtensions"][0];
    assert_eq!(ext["botId"], bot.to_string());
    let commands = ext["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 4);
    for id in [
        "openemployee_inbox",
        "openemployee_connection",
        "openemployee_rounds",
        "openemployee_verify",
    ] {
        assert!(commands.iter().any(|c| c["id"] == id
            && c["fetchTask"] == true
            && c["type"] == "action"
            && c["context"] == json!(["compose"])));
    }
    for (key, size) in [("color", 192), ("outline", 32)] {
        let name = manifest["icons"][key].as_str().unwrap();
        let mut icon = Vec::new();
        zip.by_name(name).unwrap().read_to_end(&mut icon).unwrap();
        let reader = png::Decoder::new(Cursor::new(icon)).read_info().unwrap();
        assert_eq!(reader.info().size(), (size, size));
    }
}

#[test]
fn rejects_missing_identity_or_private_url_material_before_writing() {
    let dir = Temp::new();
    for raw in [
        "http://a.org",
        "https://user@example.org",
        "https://desk.example.org/api/v1",
        "https://example.org/?code=sample",
        "https://example.org/#fragment",
    ] {
        let mut args = sample(&dir.0);
        args.origin = raw.to_owned();
        assert!(generate(args).is_err());
    }
    let mut args = sample(&dir.0);
    args.bot_id = Uuid::nil();
    assert!(generate(args).is_err());
    let mut args = sample(&dir.0);
    args.app_version = "01.0.0".into();
    assert!(generate(args).is_err());
    let mut args = sample(&dir.0);
    args.developer.privacy_url = "https://example.org/?private=fixture".into();
    assert!(generate(args).is_err());
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
}
