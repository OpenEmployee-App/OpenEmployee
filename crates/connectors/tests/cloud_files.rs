mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::{Value, json};

#[tokio::test]
async fn only_an_explicit_dropbox_cursor_reset_restarts_a_listing() {
    let folder = || {
        reply(
            "/2/files/get_metadata",
            json!({"id":"id:root",".tag":"folder","path_lower":"/billing"}),
        )
        .post(json!({"path":"id:root"}))
    };
    let retry = |error: &str| {
        reply(
            "/2/files/list_folder/continue",
            json!({"error":{".tag":error}}),
        )
        .status(409)
        .post(json!({"cursor":"abc+"}))
    };
    let f = fixture(vec![
        folder(),
        reply(
            "/2/files/list_folder",
            json!({"entries":[],"cursor":"abc+","has_more":true}),
        )
        .post(json!({"path":"id:root","recursive":false,"limit":4})),
        folder(),
        folder(),
        retry("path"),
        folder(),
        retry("reset"),
    ])
    .await;
    let c = Client::new("dropbox", &format!("{}/2", f.url), TOKEN).unwrap();
    let page = c.scan("id:root", None).await.unwrap();
    assert!(page.next.is_some());
    assert_eq!(
        c.scan("id:root", page.next.as_deref()).await,
        Err(Error::Malformed)
    );
    assert_eq!(
        c.scan("id:root", page.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn box_rechecks_active_files_and_requires_the_exact_id_even_for_trash() {
    let path = "/files/27?fields=id%2Cname%2Ctype%2Cetag%2Cmodified_at%2Cparent%2Citem_status%2Cfile_version";
    let f=fixture(vec![
        reply(path,json!({"id":"27","type":"file","item_status":"active","name":"terms.txt","parent":{"id":"7"}})),
        reply(path,json!({"id":"27","type":"file","item_status":"active","name":"terms.txt"})),
        reply(path,json!({"id":"28","type":"file","item_status":"trashed"})),
        reply(path,json!({"id":"27","type":"file","item_status":"trashed"})),
        reply(path,json!({"id":"27","type":"file","item_status":"active","name":"terms.txt","parent":{"id":"8"}})),
    ]).await;
    let c = Client::new("box", &f.url, TOKEN).unwrap();
    let check = || c.verify_shared_file_departure("7", "27");
    assert_eq!(check().await, Err(Error::CursorExpired));
    assert_eq!(check().await, Err(Error::Malformed));
    assert_eq!(check().await, Err(Error::Malformed));
    assert_eq!(check().await, Ok(()));
    assert_eq!(check().await, Ok(()));
}

#[tokio::test]
async fn dropbox_partial_discovery_is_not_an_empty_folder() {
    let f = fixture(vec![
        reply(
            "/2/files/list_folder",
            json!({"entries":[],"has_more":false,"error":{".tag":"path"}}),
        )
        .post(json!({"path":"","recursive":false,"limit":100})),
    ])
    .await;
    let c = Client::new("dropbox", &format!("{}/2", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn box_error_cannot_complete_a_partially_listed_folder() {
    let f = fixture(vec![reply(
        "/folders/0/items?usemarker=true&limit=50&fields=id%2Cname%2Ctype",
        json!({"entries":[],"type":"error","code":"forbidden"}),
    )])
    .await;
    let c = Client::new("box", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn dropbox_checks_folder_identity_and_file_revision_after_the_transfer() {
    let folder = json!({".tag":"folder","id":"id:root","name":"Billing","path_lower":"/billing"});
    let item = json!({".tag":"file","id":"id:file","path_lower":"/billing/terms.txt","name":"Terms.txt","rev":"v1",
        "is_downloadable":true,"server_modified":"2026-03-22T08:01:23Z"});
    let mut changed = item.clone();
    changed["rev"] = "v2".into();
    let load = |id: &str, v: Value| reply("/2/files/get_metadata", v).post(json!({"path":id}));
    let root = || load("id:root", folder.clone());
    let content = || {
        reply("/2/files/download", Value::Null)
            .text("New terms")
            .post(Value::Null)
            .expect_header("dropbox-api-arg", r#"{"path":"id:file"}"#)
    };
    let f = fixture(vec![
        reply(
            "/2/files/list_folder",
            json!({"entries":[folder],"has_more":false}),
        )
        .post(json!({"path":"","recursive":false,"limit":100})),
        root(),
        reply(
            "/2/files/list_folder",
            json!({"entries":[item],"has_more":false}),
        )
        .post(json!({"path":"id:root","recursive":false,"limit":4})),
        content(),
        load("id:file", item.clone()),
        root(),
        root(),
        load("id:file", item.clone()),
        content(),
        load("id:file", item.clone()),
        root(),
        root(),
        load("id:file", item),
        content(),
        load("id:file", changed),
    ])
    .await;
    let c = Client::new("dropbox", &format!("{}/2", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "id:root");
    let page = c.scan("id:root", None).await.unwrap();
    assert_eq!(page.items[0].text, "New terms");
    assert_eq!(c.read("id:root", "id:file").await.unwrap(), page.items[0]);
    assert_eq!(c.read("id:root", "id:file").await, Err(Error::Unavailable));
}

#[tokio::test]
async fn box_version_downloads_are_anonymous_and_cross_origin_redirects_are_rejected() {
    let fields = "id%2Cname%2Ctype%2Cetag%2Cmodified_at%2Cparent%2Citem_status%2Cfile_version";
    let item = json!({"type":"file","id":"27","name":"terms.md","parent":{"id":"5"},"etag":"202","file_version":{"id":"912"},
        "item_status":"active","modified_at":"2026-06-25T12:00:00Z"});
    let load = || reply(&format!("/files/27?fields={fields}"), item.clone());
    let download = "/files/27/content?version=912";
    let f = fixture(vec![
        reply(
            "/folders/0/items?usemarker=true&limit=50&fields=id%2Cname%2Ctype",
            json!({"entries":[{"type":"folder","id":"5","name":"Billing"}]}),
        ),
        reply(
            &format!("/folders/5/items?usemarker=true&limit=4&fields={fields}"),
            json!({"entries":[item]}),
        ),
        reply(download, Value::Null)
            .status(302)
            .header("location", "/download/temporary"),
        reply("/download/temporary", Value::Null)
            .text("# Offer")
            .anonymous(),
        load(),
        load(),
        reply(download, Value::Null)
            .status(302)
            .header("location", "/download/fresh"),
        reply("/download/fresh", Value::Null)
            .text("# Offer")
            .anonymous(),
        load(),
        load(),
        reply(download, Value::Null)
            .status(302)
            .header("location", "https://dl.boxcloud.com.other.invalid/d"),
    ])
    .await;
    let c = Client::new("box", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[1].id, "5");
    let page = c.scan("5", None).await.unwrap();
    assert_eq!(page.items[0].text, "# Offer");
    assert_eq!(c.read("5", "27").await.unwrap(), page.items[0]);
    assert_eq!(c.read("5", "27").await, Err(Error::Denied));
}
