mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn zendesk_refuses_a_partial_ticket_list() {
    let f = fixture(vec![reply(
        "/organizations/7/tickets?page%5Bsize%5D=50",
        json!({"tickets":[],"meta":{"has_more":false},"error":"Forbidden"}),
    )])
    .await;
    let c = Client::new("zendesk", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("7", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn zendesk_tickets_must_still_belong_to_the_configured_customer() {
    let t = json!({"id":43,"organization_id":7,"subject":"Invoice","description":"Missing tax ID","status":"open","updated_at":"2026-08-21T00:30:00Z"});
    let mut changed = t.clone();
    changed["organization_id"] = 8.into();
    let f = fixture(vec![
        reply(
            "/organizations?page%5Bsize%5D=50",
            json!({"organizations":[{"id":7,"name":"Northstar"}],"meta":{"has_more":false}}),
        ),
        reply(
            "/organizations/7/tickets?page%5Bsize%5D=50",
            json!({"tickets":[t],"meta":{"has_more":true,"after_cursor":"N/+"}}),
        ),
        reply(
            "/organizations/7/tickets?page%5Bsize%5D=50&page%5Bafter%5D=N%2F%2B",
            json!({"tickets":[],"meta":{"has_more":false}}),
        ),
        reply(
            "/organizations/7/tickets?page%5Bsize%5D=50",
            json!({"tickets":[t],"meta":{"has_more":true,"after_cursor":"N/+"}}),
        ),
        reply("/tickets/43", json!({"ticket":t})),
        reply("/tickets/43", json!({"ticket":changed})),
    ])
    .await;
    let c = Client::new("zendesk", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].name, "Northstar");
    let page = c.scan("7", None).await.unwrap();
    assert!(
        c.scan("7", page.next.as_deref())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(c.read("7", "43").await.unwrap(), page.items[0]);
    assert_eq!(c.read("7", "43").await, Err(Error::Denied));
}

#[tokio::test]
async fn zendesk_requires_the_same_ticket_and_an_explicit_org_or_deletion() {
    let ticket = |v| reply("/tickets/43", json!({"ticket":v}));
    let f = fixture(vec![
        ticket(json!({"id":43,"organization_id":7,"status":"closed"})),
        ticket(json!({"id":43,"organization_id":null,"status":"open"})),
        ticket(json!({"id":44,"organization_id":8,"status":"open"})),
        ticket(json!({"id":43,"organization_id":8})),
        ticket(json!({"id":43,"organization_id":8,"status":"open"})),
        ticket(json!({"id":43,"organization_id":7,"status":"deleted"})),
    ])
    .await;
    let c = Client::new("zendesk", &f.url, TOKEN).unwrap();
    for err in [
        Error::CursorExpired,
        Error::Malformed,
        Error::Malformed,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("7", "43").await, Err(err));
    }
    c.verify_record_departure("7", "43").await.unwrap();
    c.verify_record_departure("7", "43").await.unwrap();
}

#[tokio::test]
async fn zendesk_only_resets_a_rejected_cursor_on_the_selected_organization() {
    let path = "/organizations/7/tickets?page%5Bsize%5D=50";
    let next = format!("{path}&page%5Bafter%5D=opaque");
    let t = json!({"id":43,"organization_id":7,"description":"Invoice","status":"open","updated_at":"2026-12-01T11:00:00Z"});
    let f = fixture(vec![
        reply(
            path,
            json!({"tickets":[t],"meta":{"has_more":true,"after_cursor":"opaque"}}),
        ),
        reply(&next, json!({"error":"Denied"})).status(400),
        reply(&next, json!({"error":"InvalidCursor"})).status(400),
    ])
    .await;
    let c = Client::new("zendesk", &f.url, TOKEN).unwrap();
    let p = c.scan("7", None).await.unwrap();
    assert_eq!(
        c.scan("8", p.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(c.scan("7", p.next.as_deref()).await, Err(Error::Malformed));
    assert_eq!(
        c.scan("7", p.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn canvas_numeric_slug_cannot_override_page_id_or_locked_state() {
    let page = json!({"page_id":8,"published":true,"title":"Lecture","updated_at":"2026-03-01T00:00:00Z",
        "html_url":"https://school.example.org/courses/11/pages/7","body":"<h1>Readings</h1><iframe>skip</iframe>"});
    let mut locked = page.clone();
    locked["locked_for_user"] = true.into();
    let f = fixture(vec![
        reply(
            "/courses?enrollment_state=active&per_page=25&page=1",
            json!([{"id":11,"name":"Policies"}]),
        ),
        reply(
            "/courses/11/pages?published=true&include%5B%5D=body&per_page=25&page=1",
            json!([page]),
        ),
        reply("/courses/11/pages/page_id:8", page),
        reply("/courses/11/pages/page_id:8", locked),
    ])
    .await;
    let c = Client::new("canvas", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "11");
    let items = c.scan("11", None).await.unwrap().items;
    assert_eq!(items[0].text, "Readings");
    assert_eq!(c.read("11", "8").await.unwrap(), items[0]);
    assert_eq!(c.read("11", "8").await, Err(Error::Denied));
}

#[tokio::test]
async fn coda_rechecks_visible_pages_and_rejects_partial_content() {
    let row = json!({"id":"P","name":"Cutover","contentType":"canvas","isHidden":false,"isEffectivelyHidden":false,
        "updatedAt":"2026-04-05T03:00:00Z","browserLink":"https://coda.io/d/D/P"});
    let mut hidden = row.clone();
    hidden["isEffectivelyHidden"] = true.into();
    let mut edited = row.clone();
    edited["updatedAt"] = "2026-04-05T04:00:00Z".into();
    let content = "/docs/D/pages/P/content?limit=500&contentFormat=plainText";
    let body = json!({"items":[{"id":"I1","type":"line","itemContent":{"content":"Confirm owner","format":"plainText","style":"paragraph"}}]});
    let page = "/docs/D/pages/P";
    let f = fixture(vec![
        reply(
            "/docs?limit=50",
            json!({"items":[{"id":"D","name":"Handbook"}]}),
        ),
        reply("/docs/D/pages?limit=4", json!({"items":[row,{"id":"H","name":"Private","contentType":"canvas","isHidden":true,"isEffectivelyHidden":true,"updatedAt":"2026-04-05T03:00:00Z"}]})),
        reply(content, body.clone()),
        reply(page, row.clone()),
        reply(page, row.clone()),
        reply(content, body.clone()),
        reply(page, row.clone()),
        reply(page, row.clone()),
        reply(content, body.clone()),
        reply(page, edited),
        reply(page, hidden),
        reply(page, row),
        reply(content, json!({"items":[],"nextPageToken":"more"})),
    ])
    .await;
    let c = Client::new("coda", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "D");
    let items = c.scan("D", None).await.unwrap().items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "Confirm owner");
    assert_eq!(c.read("D", "P").await.unwrap(), items[0]);
    assert_eq!(c.read("D", "P").await, Err(Error::Unavailable));
    assert_eq!(c.read("D", "P").await, Err(Error::Denied));
    assert_eq!(c.read("D", "P").await, Err(Error::ResponseTooLarge));
}
