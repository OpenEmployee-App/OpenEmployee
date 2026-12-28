mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::{Value, json};

#[tokio::test]
async fn reject_ambiguous_azure_empty_page() {
    let path = "/docs?resource=filesystem&recursive=true&maxResults=4";
    let f = fixture(vec![reply(
        path,
        json!({"paths":[],"error":{"code":"AuthorizationFailure"}}),
    )])
    .await;
    let c = Client::new("azure.datalake", &format!("{}/docs", f.url), TOKEN).unwrap();
    assert_eq!(c.scan("docs", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn azure_requires_a_single_etag_and_an_unambiguous_file_kind() {
    let list = "/docs?resource=filesystem&recursive=true&maxResults=4";
    let row = json!({"name":"terms.txt","etag":"a1"});
    let page = || reply(list, json!({"paths":[row]}));
    let read = || {
        reply("/docs/terms.txt", Value::Null)
            .text("Report")
            .expect_header("if-match", "\"a1\"")
    };
    let f = fixture(vec![
        reply(list, json!({"paths":[row,row]})),
        reply(
            list,
            json!({"paths":[row,{"name":"unknown","isDirectory":"unknown"}]}),
        ),
        page(),
        read(),
        page(),
        read().header("etag", "\"a1\"").header("etag", "\"a1\""),
        page(),
        read().header("etag", "\"a2\""),
    ])
    .await;
    let c = Client::new("azure.datalake", &format!("{}/docs", f.url), TOKEN).unwrap();
    for _ in 0..4 {
        assert_eq!(c.scan("docs", None).await, Err(Error::Malformed));
    }
    assert_eq!(c.scan("docs", None).await, Err(Error::Unavailable));
}

#[tokio::test]
async fn egnyte_partial_discovery_must_not_prove_an_empty_folder() {
    let f=fixture(vec![reply("/fs/Shared?list_content=true&count=100&offset=0",
        json!({"folder_id":"R","path":"/Shared","is_folder":true,"folders":[],"files":[],"error":"restricted"}))]).await;
    let c = Client::new("egnyte", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn azure_follows_the_header_cursor_and_rejects_a_replaced_object() {
    let data = json!({"paths":[{"name":"ops/terms.txt","etag":"0x12"},{"name":"ops","isDirectory":"true"},{"name":"page.jpg","etag":"0x24"}]});
    let list = "/docs?resource=filesystem&recursive=true&maxResults=4";
    let req = |r: Exchange| r.expect_header("x-ms-version", "2023-11-03");
    let content = || {
        req(reply("/docs/ops/terms.txt", Value::Null)
            .text("Handbook")
            .header("etag", "\"0x12\"")
            .header("last-modified", "Tue, 10 Nov 2026 18:00:00 GMT"))
    };
    let f = fixture(vec![
        req(reply(
            "/docs?resource=filesystem&recursive=true&maxResults=1",
            json!({"paths":[]}),
        )),
        req(reply(list, data.clone()).header("x-ms-continuation", "abc+z/=")),
        content().expect_header("if-match", "\"0x12\""),
        req(reply(
            &format!("{list}&continuation=abc%2Bz%2F%3D"),
            json!({"paths":[]}),
        )),
        req(reply(list, data.clone()).header("x-ms-continuation", "abc+z/=")),
        content(),
        req(reply(list, data)),
        req(reply("/docs/ops/terms.txt", Value::Null).status(412)),
    ])
    .await;
    let c = Client::new("azure.datalake", &format!("{}/docs", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "docs");
    let p = c.scan("docs", None).await.unwrap();
    assert_eq!(p.items.len(), 1);
    assert!(
        c.scan("docs", p.next.as_deref())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(c.read("docs", &p.items[0].id).await.unwrap(), p.items[0]);
    assert_eq!(c.scan("docs", None).await, Err(Error::Unavailable));
}

#[tokio::test]
async fn egnyte_uses_group_id_for_identity_and_rejects_changed_entry_ids() {
    let item = json!({"group_id":"G","entry_id":"V1","name":"Terms.md","path":"/Shared/Finance/Terms.md","last_modified":"Tue, 10 Nov 2026 18:00:00 GMT"});
    let folder = json!({"folder_id":"F","is_folder":true,"path":"/Shared/Finance","folders":[],"files":[item]});
    let mut changed = item.clone();
    changed["entry_id"] = "V2".into();
    let root = "/fs/ids/folder/F?list_content=false";
    let f=fixture(vec![
        reply("/fs/Shared?list_content=true&count=100&offset=0",json!({"folder_id":"R","path":"/Shared","is_folder":true,"folders":[{"folder_id":"F","name":"Finance"}],"files":[]})),
        reply(root,folder.clone()),
        reply("/fs/ids/folder/F?list_content=true&count=4&offset=0",folder.clone()),
        reply("/fs-content/ids/file/G",Value::Null).text("Public terms"),
        reply("/fs/ids/file/G",item.clone()),reply(root,folder.clone()),
        reply(root,folder.clone()),reply("/fs/ids/file/G",item.clone()),
        reply("/fs-content/ids/file/G",Value::Null).text("Public terms"),
        reply("/fs/ids/file/G",item.clone()),reply(root,folder.clone()),
        reply(root,folder),reply("/fs/ids/file/G",item),
        reply("/fs-content/ids/file/G",Value::Null).text("Changed terms"),reply("/fs/ids/file/G",changed),
    ]).await;
    let c = Client::new("egnyte", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[1].id, "F");
    let p = c.scan("F", None).await.unwrap();
    assert_eq!(p.items[0].id, "G");
    assert_eq!(p.items[0].text, "Public terms");
    assert_eq!(c.read("F", "G").await.unwrap(), p.items[0]);
    assert_eq!(c.read("F", "G").await, Err(Error::Unavailable));
}
