mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn outline_collection_binding_and_published_state_survive_search_and_reread() {
    let pagination = json!({"offset":0,"limit":25,"total":1});
    let row = json!({"id":"D","collectionId":"C","title":"Budget","text":"# Fiscal year","revision":19,
        "updatedAt":"2026-08-03T09:00:00Z","publishedAt":"2026-06-01T08:00:00Z","path":"//other.example.com/test"});
    let mut archived = row.clone();
    archived["archivedAt"] = "2026-08-10T09:00:00Z".into();
    let mut moved = row.clone();
    moved["collectionId"] = "OTHER".into();
    let f=fixture(vec![
        reply("/api/collections.list",json!({"pagination":pagination,"data":[{"id":"C","name":"Finance"}]})).post(json!({"offset":0,"limit":25})),
        reply("/api/documents.list",json!({"pagination":pagination,"data":[row]})).post(json!({"offset":0,"limit":25,"collectionId":"C","statusFilter":["published"]})),
        reply("/api/documents.search",json!({"pagination":pagination,"data":[{"document":row}]})).post(json!({"offset":0,"limit":25,"collectionId":"C","statusFilter":["published"],"query":"budget"})),
        reply("/api/documents.info",json!({"data":row})).post(json!({"id":"D"})),
        reply("/api/documents.info",json!({"data":archived})).post(json!({"id":"D"})),
        reply("/api/documents.info",json!({"data":moved})).post(json!({"id":"D"})),
    ]).await;
    let c = Client::new("outline", &format!("{}/api", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "C");
    let p = c.scan("C", None).await.unwrap();
    assert_eq!(p, c.search("C", "budget", None).await.unwrap());
    assert!(p.items[0].url.is_none());
    assert_eq!(c.read("C", "D").await.unwrap(), p.items[0]);
    assert_eq!(c.read("C", "D").await, Err(Error::Denied));
    assert_eq!(c.read("C", "D").await, Err(Error::Denied));
}

#[tokio::test]
async fn outline_next_path_is_computed_even_on_terminal_pages() {
    let page = |offset, total, data| {
        reply(
            "/api/collections.list",
            json!({"pagination": {"offset":offset, "limit":25, "total":total,
                "nextPath":format!("/api/collections.list?limit=25&offset={}",offset+25)},
                "data":data}),
        )
        .post(json!({"offset":offset,"limit":25}))
    };
    let rows = (1..=25)
        .map(|id| json!({"id":id.to_string(),"name":"Published"}))
        .collect::<Vec<_>>();
    let f = fixture(vec![
        page(0, 26, json!(rows)),
        page(25, 26, json!([{"id":"26","name":"Last"}])),
        page(0, 0, json!([])),
        page(0, 25, json!(rows)),
        page(0, 24, json!(rows)),
        page(0, 1, json!([])),
    ])
    .await;
    let client = Client::new("outline", &format!("{}/api", f.url), TOKEN).unwrap();
    let first = client.discover(None).await.unwrap();
    assert_eq!(first.next.as_deref(), Some("25"));
    let last = client.discover(first.next.as_deref()).await.unwrap();
    assert_eq!(last.items[0].id, "26");
    assert!(last.next.is_none());
    let empty = client.discover(None).await.unwrap();
    assert!(empty.items.is_empty() && empty.next.is_none());
    assert!(client.discover(None).await.unwrap().next.is_none());
    assert_eq!(client.discover(None).await, Err(Error::Malformed));
    assert_eq!(client.discover(None).await, Err(Error::Malformed));
}
