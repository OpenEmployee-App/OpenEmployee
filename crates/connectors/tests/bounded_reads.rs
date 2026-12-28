mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn airtable_requires_the_same_text_column_around_every_exact_read() {
    let req = format!("{TABLE}&filterByFormula=RECORD_ID%28%29%3D%27recA%27");
    let row = || {
        reply(
            &req,
            json!({"records":[{"id":"recA","fields":{"fldC":"A"}}]}),
        )
    };
    let f = fixture(vec![
        schema("singleLineText"),
        row(),
        schema("formula"),
        schema("singleLineText"),
        reply(&req, json!({"records":[{"id":"recA","fields":{}}]})),
        schema("singleLineText"),
        schema("singleLineText"),
        row(),
        schema("singleLineText"),
    ])
    .await;
    let c = Client::new("airtable", &f.url, TOKEN).unwrap();
    for error in [Error::Denied, Error::Missing, Error::CursorExpired] {
        assert_eq!(c.verify_record_departure(COLUMN, "recA").await, Err(error));
    }
}

#[tokio::test]
async fn a_verification_limit_cannot_prove_a_missing_dataset_row_or_library_entry() {
    let mut dataset = vec![];
    let mut library = vec![];
    for n in 1..=10 {
        let mut args = json!({"limit":50});
        if n > 1 {
            args["cursor"] = format!("p{n}").into();
        }
        dataset.push(
            reply(
                "/dataset/D/fetch",
                json!({"events":[],"cursor":format!("p{}",n+1)}),
            )
            .post(args),
        );
        library.push(reply(&stack(n),json!({"totalPages":11,"items":[{"id":n,"location":{"stack":{"id":3}},
            "questions":[{"text":"When?"}],"answer":{"text":"Today"},"lastUpdatedDate":"2026-12-14T12:00:00Z"}]})));
    }
    for (provider, collection, requests) in [("braintrust", "D", dataset), ("loopio", "3", library)]
    {
        let f = fixture(requests).await;
        let client = Client::new(provider, &f.url, TOKEN).unwrap();
        assert_eq!(
            client.verify_record_departure(collection, "11").await,
            Err(Error::ResponseTooLarge)
        );
    }
}

#[tokio::test]
async fn highspot_requires_download_rights_and_current_membership_without_loading_content() {
    let creds = format!("client:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let list = |found| {
        auth(reply(
            "/items?spot=A&start=0&limit=50",
            json!({"collection":if found{json!([{"id":"i"}])}else{json!([])}}),
        ))
    };
    let item = |allowed, name| {
        auth(reply(
            "/items/i",
            json!({"id":"i","can_download":allowed,"content_name":name,"content_type":"File","date_updated":"2026-12-14T12:00:00Z"}),
        ))
    };
    let f = fixture(vec![
        list(true),
        item(true, "a.md"),
        list(true),
        list(true),
        item(false, "a.pdf"),
        list(true),
        list(true),
        item(true, "a.pdf"),
        list(false),
        list(true),
        item(true, "a.pdf"),
        list(true),
    ])
    .await;
    let c = Client::new("highspot", &f.url, &creds).unwrap();
    for err in [Error::CursorExpired, Error::Denied, Error::Denied] {
        assert_eq!(c.verify_record_departure("A", "i").await, Err(err));
    }
    c.verify_record_departure("A", "i").await.unwrap();
}

const BASE: &str = "/meta/bases/appA/tables";
const COLUMN: &str = "appA|tblB|fldC";
const TABLE: &str = "/appA/tblB?fields%5B%5D=fldC&returnFieldsByFieldId=true&pageSize=50";
fn schema(kind: &str) -> Exchange {
    reply(
        BASE,
        json!({"tables":[{"id":"tblB","name":"Plans","fields":[{"id":"fldC","type":kind,"name":"Terms"}]}]}),
    )
}
fn stack(page: usize) -> String {
    format!(
        "/libraryEntries?pageSize=50&page={page}&filter=%7B%22locations%22%3A%5B%7B%22stackID%22%3A3%7D%5D%7D"
    )
}

#[tokio::test]
async fn airtable_rejects_a_partial_table_response() {
    let f = fixture(vec![
        schema("singleLineText"),
        reply(TABLE, json!({"error":"forbidden","records":[]})),
    ])
    .await;
    let c = Client::new("airtable", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan(COLUMN, None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn braintrust_rejects_a_partial_dataset_response() {
    let f = fixture(vec![
        reply("/dataset/D/fetch", json!({"errors":["denied"],"events":[]}))
            .post(json!({"limit":50})),
    ])
    .await;
    let c = Client::new("braintrust", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("D", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn loopio_rejects_a_partial_stack_response() {
    let f = fixture(vec![reply(
        &stack(1),
        json!({"errors":["denied"],"items":[],"totalPages":1}),
    )])
    .await;
    let c = Client::new("loopio", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("3", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn highspot_rejects_a_partial_spot_response() {
    let creds = format!("client:{TOKEN}");
    let f = fixture(vec![
        reply(
            "/spots?right=view&start=0&limit=50",
            json!({"errors":["denied"],"collection":[]}),
        )
        .authorization(format!("Basic {}", STANDARD.encode(&creds))),
    ])
    .await;
    let c = Client::new("highspot", &f.url, &creds).unwrap();
    assert_eq!(c.discover(None).await, Err(Error::Malformed));
}
