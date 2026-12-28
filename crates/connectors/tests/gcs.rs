mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::{Value, json};

#[tokio::test]
async fn reject_ambiguous_gcs_empty_page() {
    let path = "/storage/v1/b/demo/o?maxResults=4&fields=nextPageToken%2Citems%28bucket%2Cname%2Cgeneration%2Cupdated%2CcontentType%29";
    let f = fixture(vec![reply(path, json!({"error":{"code":403}}))]).await;
    let c = Client::new(
        "google.cloud_storage",
        &format!("{}/storage/v1/b/demo", f.url),
        TOKEN,
    )
    .unwrap();
    assert_eq!(c.scan("demo", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn gcs_requires_one_matching_generation_and_checks_metadata_before_download() {
    let list = "/storage/v1/b/demo/o?maxResults=4&fields=nextPageToken%2Citems%28bucket%2Cname%2Cgeneration%2Cupdated%2CcontentType%29";
    let get = "/storage/v1/b/demo/o/report?alt=media&ifGenerationMatch=300";
    let row = json!({"name":"report","generation":"300","bucket":"demo","updated":"2026-12-03T11:00:00Z","contentType":"TEXT/PLAIN"});
    let page = || reply(list, json!({"items":[row]}));
    let content = || reply(get, Value::Null).text("Correct body");
    let f = fixture(vec![
        reply(list, json!({"items":[row,row]})),
        reply(
            list,
            json!({"items":[row,{"bucket":"other","name":"private"}]}),
        ),
        page(),
        content(),
        page(),
        content()
            .header("x-goog-generation", "300")
            .header("x-goog-generation", "300"),
        page(),
        content().header("x-goog-generation", "301"),
        page(),
        content().header("x-goog-generation", "300"),
    ])
    .await;
    let c = Client::new(
        "google.cloud_storage",
        &format!("{}/storage/v1/b/demo", f.url),
        TOKEN,
    )
    .unwrap();
    for reason in [
        Error::Malformed,
        Error::Denied,
        Error::Malformed,
        Error::Malformed,
        Error::Unavailable,
    ] {
        assert_eq!(c.scan("demo", None).await, Err(reason));
    }
    assert_eq!(
        c.scan("demo", None).await.unwrap().items[0].text,
        "Correct body"
    );
}

#[tokio::test]
async fn gcs_keys_remain_one_segment_and_generation_replacements_lose_the_read() {
    let row = json!({"bucket":"demo","name":"docs/quarter #2.txt","generation":"321","updated":"2026-03-01T12:00:00Z","contentType":"text/plain; charset=utf-8"});
    let list = "/storage/v1/b/demo/o?maxResults=4&fields=nextPageToken%2Citems%28bucket%2Cname%2Cgeneration%2Cupdated%2CcontentType%29";
    let content = "/storage/v1/b/demo/o/docs%2Fquarter%20%232.txt?alt=media&ifGenerationMatch=321";
    let metadata = "/storage/v1/b/demo/o/docs%2Fquarter%20%232.txt?fields=bucket%2Cname%2Cgeneration%2Cupdated%2CcontentType";
    let f = fixture(vec![
        reply("/storage/v1/b/demo?fields=name", json!({"name":"demo"})),
        reply(
            list,
            json!({"items":[row,{"name":"skip","bucket":"demo","generation":"322","updated":"2026-03-01T12:00:00Z","contentType":"image/jpeg"}]}),
        ),
        reply(content, Value::Null).text("Reconcile in Q2").header("x-goog-generation","321"),
        reply(metadata, row.clone()),
        reply(content, Value::Null).text("Reconcile in Q2").header("x-goog-generation","321"),
        reply(metadata, row),
        reply(content, Value::Null).status(412),
    ])
    .await;
    let c = Client::new(
        "google.cloud_storage",
        &format!("{}/storage/v1/b/demo", f.url),
        TOKEN,
    )
    .unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "demo");
    assert_eq!(c.scan("other", None).await, Err(Error::Denied));
    let items = c.scan("demo", None).await.unwrap().items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "Reconcile in Q2");
    assert_eq!(c.read("demo", &items[0].id).await.unwrap(), items[0]);
    assert_eq!(c.read("demo", &items[0].id).await, Err(Error::Unavailable));
}
