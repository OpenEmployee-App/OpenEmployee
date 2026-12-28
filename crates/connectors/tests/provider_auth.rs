mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn freshdesk_refuses_a_short_final_search_page() {
    let basic = STANDARD.encode(format!("{TOKEN}:X"));
    let f = fixture(vec![
        reply(
            "/search/tickets?query=%22group_id%3A7%22&page=1",
            json!({"total":2,"results":[]}),
        )
        .authorization(format!("Basic {basic}")),
    ])
    .await;
    let c = Client::new("freshdesk", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("7", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn freshdesk_validates_the_exact_id_group_and_exclusion_flags() {
    let basic = STANDARD.encode(format!("{TOKEN}:X"));
    let ticket = |v| reply("/tickets/8", v).authorization(format!("Basic {basic}"));
    let f = fixture(vec![
        ticket(json!({"id":8,"group_id":7,"spam":false})),
        ticket(json!({"id":8,"group_id":null})),
        ticket(json!({"id":9,"group_id":6})),
        ticket(json!({"id":8,"group_id":6,"spam":"true"})),
        ticket(json!({"id":8,"group_id":7,"spam":true,"deleted":null})),
        ticket(json!({"id":8,"group_id":6})),
        ticket(json!({"id":8,"group_id":7,"spam":true})),
        ticket(json!({"id":8,"group_id":7,"deleted":true})),
    ])
    .await;
    let c = Client::new("freshdesk", &f.url, TOKEN).unwrap();
    for err in [
        Error::CursorExpired,
        Error::Malformed,
        Error::Malformed,
        Error::Malformed,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("7", "8").await, Err(err));
    }
    for _ in 0..3 {
        c.verify_record_departure("7", "8").await.unwrap();
    }
}

#[tokio::test]
async fn freshdesk_restarts_when_the_total_changes_after_the_first_page() {
    let basic = STANDARD.encode(format!("{TOKEN}:X"));
    let list = |n, v| {
        reply(
            &format!("/search/tickets?query=%22group_id%3A7%22&page={n}"),
            v,
        )
        .authorization(format!("Basic {basic}"))
    };
    let rows=(1..=30).map(|n|json!({"id":n,"group_id":7,"subject":"Question","description_text":"Reason","updated_at":"2026-12-01T11:00:00Z"})).collect::<Vec<_>>();
    let f = fixture(vec![
        list(1, json!({"results":rows,"total":31})),
        list(2, json!({"results":[],"total":30})),
    ])
    .await;
    let c = Client::new("freshdesk", &f.url, TOKEN).unwrap();
    let page = c.scan("7", None).await.unwrap();
    assert_eq!(
        c.scan("7", page.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn freshdesk_authorization_is_local_and_a_capped_group_is_not_a_complete_scan() {
    let basic = STANDARD.encode(format!("{TOKEN}:X"));
    let row = json!({"id":8,"group_id":7,"subject":"Billing","description_text":"Invoice question","updated_at":"2026-03-01T12:30:00Z"});
    let req = |r: Exchange| r.authorization(format!("Basic {basic}"));
    let path = "/api/v2/search/tickets?query=%22group_id%3A7%22&page=1";
    let mut moved = row.clone();
    moved["group_id"] = 9.into();
    let f = fixture(vec![
        req(reply(
            "/api/v2/groups?per_page=100&page=1",
            json!([{"id":7,"name":"Billing"}]),
        )),
        req(reply(path, json!({"total":1,"results":[row]}))),
        req(reply("/api/v2/tickets/8", row)),
        req(reply("/api/v2/tickets/8", moved)),
        req(reply(path, json!({"total":301,"results":[]}))),
        req(reply("/api/v2/tickets/8", json!({"reflected":basic}))),
        req(reply("/api/v2/tickets/8", json!({"reflected":TOKEN}))),
    ])
    .await;
    let c = Client::new("freshdesk", &format!("{}/api/v2", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "7");
    let items = c.scan("7", None).await.unwrap().items;
    assert_eq!(c.read("7", "8").await.unwrap(), items[0]);
    assert_eq!(c.read("7", "8").await, Err(Error::Denied));
    assert_eq!(c.scan("7", None).await, Err(Error::ResponseTooLarge));
    assert_eq!(c.read("7", "8").await, Err(Error::Malformed));
    assert_eq!(c.read("7", "8").await, Err(Error::Malformed));
}

#[tokio::test]
async fn bookstack_uses_page_source_without_following_cross_book_includes() {
    let raw = format!("sample-id:{TOKEN}");
    let row = json!({
        "id":23,"book_id":4,"name":"SOP","revision_count":3,
        "markdown":"","updated_at":"2026-02-16T12:00:00Z",
        "raw_html":"<p>Local guide</p><p>{{@17}}</p><img alt=\"Image bytes\">",
        "html":"<p>Local guide</p><p>Content from another book</p>"
    });
    let mut edited_include = row.clone();
    edited_include["html"] = "<p>Local guide</p><p>Updated external text</p>".into();
    let mut rendered_only = row.clone();
    rendered_only.as_object_mut().unwrap().remove("raw_html");
    let f = fixture(
        [row, edited_include, rendered_only]
            .into_iter()
            .map(|data| reply("/api/pages/23", data).authorization(format!("Token {raw}")))
            .collect(),
    )
    .await;
    let c = Client::new("bookstack", &format!("{}/api", f.url), &raw).unwrap();
    let page = c.read("4", "23").await.unwrap();
    assert_eq!(page.text, "Local guide {{@17}}");
    assert_eq!(c.read("4", "23").await.unwrap(), page);
    assert_eq!(c.read("4", "23").await, Err(Error::Malformed));
}

#[tokio::test]
async fn bookstack_filters_before_loading_markdown_and_never_returns_the_token_secret() {
    let raw = format!("sample-id:{TOKEN}");
    let req = |r: Exchange| r.authorization(format!("Token {raw}"));
    let row = json!({"id":23,"book_id":4,"name":"SOP","revision_count":3,"markdown":"# Steps","updated_at":"2026-02-16T12:00:00Z"});
    let mut moved = row.clone();
    moved["book_id"] = 7.into();
    let mut reflected = row.clone();
    reflected["markdown"] = TOKEN.into();
    let f = fixture(vec![
        req(reply(
            "/api/books?count=50&offset=0",
            json!({"total":1,"data":[{"id":4,"name":"Billing"}]}),
        )),
        req(reply(
            "/api/pages?filter%5Bbook_id%5D=4&count=8&offset=0",
            json!({"total":1,"data":[{"id":23,"book_id":4,"updated_at":"2026-02-16T12:00:00Z"}]}),
        )),
        req(reply("/api/pages/23", row.clone())),
        req(reply("/api/pages/23", row)),
        req(reply("/api/pages/23", moved)),
        req(reply("/api/pages/23", reflected)),
    ])
    .await;
    let c = Client::new("bookstack", &format!("{}/api", f.url), &raw).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "4");
    let page = c.scan("4", None).await.unwrap();
    assert_eq!(page.items[0].text, "# Steps");
    assert_eq!(c.read("4", "23").await.unwrap(), page.items[0]);
    assert_eq!(c.read("4", "23").await, Err(Error::Denied));
    assert_eq!(c.read("4", "23").await, Err(Error::Malformed));
}
