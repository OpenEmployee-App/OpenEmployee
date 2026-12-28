mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn document360_explicit_published_translation_rejects_drafts_and_fallbacks() {
    let auth = |r: Exchange| r.anonymous().expect_header("api_token", TOKEN);
    let discovery = || {
        auth(reply(
            "/ProjectVersions",
            json!({"success":true,"data":[{"id":"V1","is_public":true,"is_deprecated":false,"version_code_name":"handbook",
        "language_versions":[{"code":"en","hidden":false,"site_protection_level":0},{"code":"fr","hidden":true,"site_protection_level":0}]}]}),
        ))
    };
    let article = "/Articles/A/en?is_published=true&is_for_display=false&append_sas_token=false";
    let content = json!({"success":true,"data":{"id":"A","project_version_id":"V1","title":"Billing","version_number":4,"public_version":4,"latest_version":5,
        "hidden":false,"is_fall_back_content":false,"security_visibility":0,"html_content":"<p>Published</p>","modified_at":"2026-01-01T00:00:00"}});
    let mut draft = content.clone();
    draft["data"]["version_number"] = 5.into();
    let mut wrong_lang = content.clone();
    wrong_lang["data"]["is_fall_back_content"] = true.into();
    let f=fixture(vec![discovery(),discovery(),
        auth(reply("/ProjectVersions/V1/articles?lang_code=en&page=0&hits_per_page=4&security_visibility=0",json!({"success":true,"pagination":{"page":0,"has_more":false},"data":[{"hidden":false,"public_version":4,"id":"A"}]}))),
        auth(reply(article,content.clone())),discovery(),discovery(),auth(reply(article,content)),discovery(),
        discovery(),auth(reply(article,draft)),discovery(),auth(reply(article,wrong_lang))]).await;
    let c = Client::new("document360", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items.len(), 1);
    let page = c.scan("V1|en", None).await.unwrap();
    assert_eq!(page.items[0].text, "Published");
    assert_eq!(c.read("V1|en", "A").await.unwrap(), page.items[0]);
    assert_eq!(c.read("V1|en", "A").await, Err(Error::Denied));
    assert_eq!(c.read("V1|en", "A").await, Err(Error::Denied));
}

#[tokio::test]
async fn guru_verifies_card_folder_membership_and_rejects_link_scope_changes() {
    let creds = format!("reader@example.org:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let card = json!({"id":"C","type":"card","shareStatus":"TEAM","archived":false,"preferredPhrase":"Policy",
        "content":"<p>Travel policy</p>","boards":[{"id":"F"}],"lastModified":"2026-04-05T08:00:00Z"});
    let mut moved = card.clone();
    moved["boards"] = json!([{"id":"other"}]);
    let f = fixture(vec![
        auth(reply("/folders", json!([{"id":"F","title":"Travel"}]))),
        auth(reply(
            "/folders/F/items?cardDetail=FULL",
            json!([card,{"type":"folder","id":"child"}]),
        )),
        auth(reply("/cards/C", card)),
        auth(reply("/cards/C", moved)),
        auth(reply("/folders/F/items?cardDetail=FULL", json!([])).header(
            "link",
            "<https://other.invalid/folders/F/items?token=n>; rel=\"next-page\"",
        )),
    ])
    .await;
    let c = Client::new("guru", &f.url, &creds).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "F");
    let page = c.scan("F", None).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].text, "Travel policy");
    assert_eq!(c.read("F", "C").await.unwrap(), page.items[0]);
    assert_eq!(c.read("F", "C").await, Err(Error::Denied));
    assert_eq!(c.scan("F", None).await, Err(Error::Malformed));
}
