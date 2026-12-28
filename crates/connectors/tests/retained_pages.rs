mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn bookstack_refuses_to_complete_a_partial_book_listing() {
    let f = fixture(vec![
        reply(
            "/pages?filter%5Bbook_id%5D=42&count=8&offset=0",
            json!({"data":[],"total":0,"error":"no access"}),
        )
        .authorization(format!("Token reader:{TOKEN}")),
    ])
    .await;
    let c = Client::new("bookstack", &f.url, &format!("reader:{TOKEN}")).unwrap();
    assert_eq!(c.scan("42", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn coda_does_not_silently_skip_pages_with_unavailable_visibility() {
    let f=fixture(vec![reply("/docs/D/pages?limit=4",json!({"items":[{"id":"P","contentType":"canvas","isHidden":false,"updatedAt":"2026-12-16T10:00:00Z"}]}))]).await;
    let c = Client::new("coda", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("D", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn bookstack_binds_body_to_the_listing_and_requires_another_book_for_a_move() {
    let call = |path, v| reply(path, v).authorization(format!("Token reader:{TOKEN}"));
    let path = "/pages/123";
    let f=fixture(vec![
        call("/pages?filter%5Bbook_id%5D=42&count=8&offset=0",json!({"total":1,"data":[{"id":123,"book_id":42,"updated_at":"2026-12-01T10:00:00Z"}]})),
        call(path,json!({"id":123,"book_id":42,"name":"Guide","markdown":"Revised","updated_at":"2026-12-01T10:00:01Z","revision_count":8})),
        call(path,json!({"id":123,"book_id":42})),
        call(path,json!({"id":123,"book_id":44,"draft":true})),
        call(path,json!({"id":123,"book_id":null})),
        call(path,json!({"id":124,"book_id":44})),
        call(path,json!({"id":123,"book_id":44})),
    ]).await;
    let c = Client::new("bookstack", &f.url, &format!("reader:{TOKEN}")).unwrap();
    assert_eq!(c.scan("42", None).await, Err(Error::Unavailable));
    for e in [
        Error::CursorExpired,
        Error::Denied,
        Error::Malformed,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("42", "123").await, Err(e));
    }
    c.verify_record_departure("42", "123").await.unwrap();
}

#[tokio::test]
async fn coda_distinguishes_a_content_type_change_from_hidden_or_masked_pages() {
    let info = |id, kind, hidden, effective| {
        reply(
            "/docs/D/pages/P",
            json!({"id":id,"contentType":kind,"isHidden":hidden,"isEffectivelyHidden":effective,"updatedAt":"2026-12-01T12:00:00Z"}),
        )
    };
    let f = fixture(vec![
        info("P", "canvas", false, false),
        info("P", "canvas", false, true),
        info("P", "embed", true, true),
        info("P", "unknown", false, false),
        info("Q", "embed", false, false),
        info("P", "embed", false, false),
    ])
    .await;
    let c = Client::new("coda", &f.url, TOKEN).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Denied,
        Error::Denied,
        Error::Malformed,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("D", "P").await, Err(e));
    }
    c.verify_record_departure("D", "P").await.unwrap();
}
