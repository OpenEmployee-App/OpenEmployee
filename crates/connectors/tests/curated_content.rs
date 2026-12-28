mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn gitbook_does_not_expand_hidden_content_or_mix_revisions() {
    let space = "/v1/spaces/A";
    let index = "/v1/spaces/A/content/pages";
    let doc = "/v1/spaces/A/content/page/P?format=markdown&dereferenced=false&evaluated=false";
    let current = || {
        reply(
            space,
            json!({"id":"A","object":"space","title":"Handbook","revision":"R1"}),
        )
    };
    let pages = || {
        reply(
            index,
            json!({"pages":[
        {"type":"group","pages":[{"type":"document","id":"P"}]},
        {"type":"group","hidden":true,"pages":[{"type":"document","id":"hidden"}]},
        {"type":"document","condition":"employees only","id":"private"},
        {"type":"document","noIndex":true,"id":"excluded"}]}),
        )
    };
    let page = || {
        reply(
            doc,
            json!({"id":"P","type":"document","title":"Terms","markdown":"## Renewal"}),
        )
    };
    let f = fixture(vec![
        current(),
        current(),
        pages(),
        page(),
        current(),
        current(),
        pages(),
        page(),
        current(),
        current(),
        pages(),
        current(),
        pages(),
        page(),
        reply(space, json!({"id":"A","object":"space","revision":"R2"})),
    ])
    .await;
    let c = Client::new("gitbook", &format!("{}{space}", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "A");
    let p = c.scan("A", None).await.unwrap();
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.items[0].text, "## Renewal");
    assert_eq!(c.read("A", "P").await.unwrap(), p.items[0]);
    assert_eq!(c.read("A", "hidden").await, Err(Error::Denied));
    assert_eq!(c.read("A", "P").await, Err(Error::CursorExpired));
}

#[tokio::test]
async fn drupal_uses_processed_published_content_only() {
    let fields = "fields%5Bnode--wiki_page%5D=title%2Cbody%2Cstatus%2Cchanged";
    let item = json!({"type":"node--wiki_page","id":"A","attributes":{"status":true,"title":"Ops","body":{"processed":"<p>Review.</p>","value":"private editor source"},"changed":"2026-04-10T11:30:00Z"}});
    let mut unpublished = item.clone();
    unpublished["attributes"]["status"] = false.into();
    let f=fixture(vec![
        reply("/jsonapi",json!({"links":{"node--wiki_page":{},"user--user":{}}})),
        reply(&format!("/jsonapi/node/wiki_page?filter%5Bstatus%5D=1&page%5Blimit%5D=25&page%5Boffset%5D=0&{fields}"),json!({"data":[item]})),
        reply(&format!("/jsonapi/node/wiki_page/A?{fields}"),json!({"data":item})),
        reply(&format!("/jsonapi/node/wiki_page/A?{fields}"),json!({"data":unpublished})),
    ]).await;
    let c = Client::new("drupal", &format!("{}/jsonapi", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items.len(), 1);
    let page = c.scan("wiki_page", None).await.unwrap();
    assert_eq!(page.items[0].text, "Review.");
    assert_eq!(c.read("wiki_page", "A").await.unwrap(), page.items[0]);
    assert_eq!(c.read("wiki_page", "A").await, Err(Error::Denied));
}

#[tokio::test]
async fn braintrust_rechecks_current_rows_without_returning_trace_metadata() {
    let row = json!({"id":"E","dataset_id":"D","input":{"task":"Review"},"expected":"signed","_xact_id":"x1",
        "created":"2026-04-15T10:30:00Z","metadata":{"private":"test"}});
    let mut other = row.clone();
    other["dataset_id"] = "other".into();
    let fetch = "/dataset/D/fetch";
    let f = fixture(vec![
        reply(
            "/dataset?limit=50",
            json!({"objects":[{"id":"D","name":"Handbook tests"}]}),
        ),
        reply(fetch, json!({"events":[row]})).post(json!({"limit":50})),
        reply(fetch, json!({"events":[],"cursor":"c"})).post(json!({"limit":50})),
        reply(fetch, json!({"events":[row]})).post(json!({"limit":50,"cursor":"c"})),
        reply(fetch, json!({"events":[other]})).post(json!({"limit":50})),
    ])
    .await;
    let c = Client::new("braintrust", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "D");
    let p = c.scan("D", None).await.unwrap();
    assert!(!p.items[0].text.contains("private"));
    assert_eq!(c.read("D", "E").await.unwrap(), p.items[0]);
    assert_eq!(c.read("D", "E").await, Err(Error::Denied));
}
