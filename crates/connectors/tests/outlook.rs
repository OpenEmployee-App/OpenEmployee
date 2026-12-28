mod common;
use common::*;
use openemployee_connectors::{Access, Client, Error};
use serde_json::json;

const PREFER: &str = "IdType=\"ImmutableId\", outlook.body-content-type=\"text\"";
const FOLDERS: &str = "/v1.0/me/mailFolders?%24select=id%2CdisplayName&%24top=25";
const MESSAGES: &str = "/v1.0/me/mailFolders/renewals/messages?%24select=id%2CparentFolderId%2Csubject%2Cbody%2ClastModifiedDateTime%2CchangeKey%2CwebLink&%24top=25";
const MESSAGE: &str = "/v1.0/me/mailFolders/renewals/messages/ID1?%24select=id%2CparentFolderId%2Csubject%2Cbody%2ClastModifiedDateTime%2CchangeKey%2CwebLink";

#[tokio::test]
async fn immutable_mail_identity_and_exact_folder_are_required() {
    let message = json!({"id":"ID1","parentFolderId":"renewals","subject":"Terms","body":{"contentType":"text","content":"Approved by legal."},
        "changeKey":"ck1","lastModifiedDateTime":"2026-08-12T01:00:00Z","webLink":"https://outlook.example.com/ID1"});
    let mut moved = message.clone();
    moved["parentFolderId"] = "personal".into();
    let f = fixture(vec![
        reply(FOLDERS,json!({"value":[{"id":"renewals","displayName":"Renewals"}]})).expect_header("prefer",PREFER),
        reply(MESSAGES,json!({"value":[message],"@odata.nextLink":"{{origin}}/v1.0/me/mailFolders/renewals/messages?$skip=42&$top=25"})).expect_header("prefer",PREFER),
        reply(&format!("{MESSAGES}&%24skip=42"),json!({"value":[]})).expect_header("prefer",PREFER),
        reply(MESSAGES,json!({"value":[message],"@odata.nextLink":"{{origin}}/v1.0/me/mailFolders/renewals/messages?$skip=42&$top=25"})).expect_header("prefer",PREFER),
        reply(MESSAGE,message.clone()).expect_header("prefer",PREFER),
        reply(MESSAGE,moved),
    ]).await;
    let c = Client::new("microsoft.graph", &format!("{}/v1.0", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "renewals");
    let page = c.scan("renewals", None).await.unwrap();
    let saved = page.next.as_deref().unwrap();
    assert!(saved.starts_with("outlook:1:") && !saved.contains("ID1") && !saved.contains("Terms"));
    assert_eq!(
        c.scan("renewals", Some("42")).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(
        c.scan("elsewhere", Some(saved)).await,
        Err(Error::CursorExpired)
    );
    assert!(
        c.scan("renewals", page.next.as_deref())
            .await
            .unwrap()
            .next
            .is_none()
    );
    let current = c.read("renewals", "ID1").await.unwrap();
    assert_eq!(page.items[0], current);
    assert_eq!(current.text, "Approved by legal.");
    assert_eq!(current.access, Access::Revalidate);
    assert_eq!(c.read("renewals", "ID1").await, Err(Error::Denied));
}

#[tokio::test]
async fn pagination_cannot_change_credential_destination_or_scope() {
    let links = [
        "https://other.invalid/v1.0/me/mailFolders?$skip=25",
        "{{origin}}/v1.0/me/messages?$skip=25",
        "{{origin}}/v1.0/me/mailFolders?$skip=25&$expand=messages",
        "{{origin}}/v1.0/me/mailFolders?$skip=25&$skip=50",
        "{{origin}}/v1.0/me/mailFolders?$skip=0",
    ];
    let f = fixture(
        links
            .iter()
            .map(|u| reply(FOLDERS, json!({"value":[],"@odata.nextLink":u})))
            .collect(),
    )
    .await;
    let c = Client::new("microsoft.graph", &format!("{}/v1.0", f.url), TOKEN).unwrap();
    for _ in links {
        assert_eq!(c.discover(None).await, Err(Error::Malformed));
    }
}

#[tokio::test]
async fn changed_or_repeated_messages_do_not_complete_the_next_page() {
    let row = |id: &str, version: &str| {
        json!({"id":id,"parentFolderId":"renewals","subject":"Terms",
        "body":{"contentType":"text","content":"Approved by legal."},
        "changeKey":version,"lastModifiedDateTime":"2026-08-12T01:00:00Z"})
    };
    let front = |key: &str| {
        reply(
            MESSAGES,
            json!({"value":[row("ID1",key)],
        "@odata.nextLink":"{{origin}}/v1.0/me/mailFolders/renewals/messages?$skip=42&$top=25"}),
        )
    };
    let back = |data| reply(&format!("{MESSAGES}&%24skip=42"), data);
    let f=fixture(vec![
        front("ck1"),
        back(json!({"value":[row("ID2","ck2")]})),front("changed"),
        back(json!({"value":[row("ID1","ck1")]})),front("ck1"),
        back(json!({"value":[],"@odata.nextLink":"{{origin}}/v1.0/me/mailFolders/renewals/messages?$skip=42"})),
        back(json!({"value":[],"error":{"message":"incomplete"}})),
        reply(MESSAGES,json!({"value":[row("ID1","a"),row("ID1","b")]})),
        reply(MESSAGES,json!({"value":[],"@odata.nextLink":"{{origin}}/v1.0/me/mailFolders/renewals/messages?$skip=25&$top=25&$top=25"})),
    ]).await;
    let c = Client::new("microsoft.graph", &format!("{}/v1.0", f.url), TOKEN).unwrap();
    let cursor = c.scan("renewals", None).await.unwrap().next.unwrap();
    for _ in 0..3 {
        assert_eq!(
            c.scan("renewals", Some(&cursor)).await,
            Err(Error::CursorExpired)
        );
    }
    assert_eq!(
        c.scan("renewals", Some(&cursor)).await,
        Err(Error::Malformed)
    );
    for _ in 0..2 {
        assert_eq!(c.scan("renewals", None).await, Err(Error::Malformed));
    }
}

#[tokio::test]
async fn a_departure_needs_the_requested_message_in_a_different_named_folder() {
    const METADATA: &str = "/v1.0/me/messages/ID1?%24select=id%2CparentFolderId";
    let item = |data| reply(METADATA, data).expect_header("prefer", PREFER);
    let moved = json!({"id":"ID1","parentFolderId":"archive"});
    let f = fixture(vec![
        item(moved.clone()),
        item(json!({"id":"ID1","parentFolderId":"renewals"})),
        item(json!({"id":"ID2","parentFolderId":"archive"})),
        item(json!({"id":"ID1"})),
        item(json!({"id":"ID1","parentFolderId":"archive","error":{}})),
        item(moved.clone()).status(403),
        item(moved.clone()).status(404),
        item(moved.clone()).status(206),
        item(moved).status(429).header("Retry-After", "180"),
    ])
    .await;
    let c = Client::new("microsoft.graph", &format!("{}/v1.0", f.url), TOKEN).unwrap();
    let check = || c.verify_outlook_departure("renewals", "ID1");
    check().await.unwrap();
    for error in [
        Error::CursorExpired,
        Error::Malformed,
        Error::Malformed,
        Error::Malformed,
        Error::Denied,
        Error::Missing,
        Error::Malformed,
        Error::Throttled {
            retry_after_seconds: Some(180),
        },
    ] {
        assert_eq!(check().await, Err(error));
    }
}
