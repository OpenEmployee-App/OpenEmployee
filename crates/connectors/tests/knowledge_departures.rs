mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn guru_distinguishes_private_and_multi_board_cards_from_verified_moves() {
    let creds = format!("reader@example.org:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let card = |state, boards| {
        auth(reply(
            "/cards/C",
            json!({"id":"C","shareStatus":state,"boards":boards,"archived":false}),
        ))
    };
    let moved = || card("TEAM", json!([{"id":"B"}]));
    let f = fixture(vec![
        card("PRIVATE", json!([{"id":"B"}])),
        card("TEAM", json!([{"id":"B"},{"id":"F"}])),
        card("TEAM", json!([{"id":"B"},{}])),
        moved(),
        auth(reply("/folders/F", json!({})).status(404)),
        moved(),
        auth(reply("/folders/F", json!({"id":"F"}))),
    ])
    .await;
    let c = Client::new("guru", &f.url, &creds).unwrap();
    for e in [
        Error::Denied,
        Error::CursorExpired,
        Error::Malformed,
        Error::Denied,
    ] {
        assert_eq!(c.verify_record_departure("F", "C").await, Err(e));
    }
    c.verify_record_departure("F", "C").await.unwrap();
}

#[tokio::test]
async fn lumapps_never_withdraws_a_translation_on_fallback_or_draft() {
    let row = |v| reply("/content/get?uid=A&lang=fr", v);
    let f=fixture(vec![
        row(json!({"uid":"A","instance":"HQ","status":"ARCHIVED","title":{"en":"Hello"}})),
        row(json!({"uid":"A","instance":"HQ","status":"ARCHIVED","title":"Hello","lang":"en"})),
        row(json!({"uid":"A","instance":"HQ","status":"DRAFT","title":{"fr":"Bonjour"}})),
        row(json!({"uid":"A","instance":"HQ","status":"LIVE","title":{"fr":"Bonjour"}})),
        row(json!({"uid":"B","instance":"HQ","status":"ARCHIVED","title":{"fr":"Bonjour"}})),
        row(json!({"uid":"A","instance":"HQ","status":"ARCHIVED","title":{"fr":"Bonjour"}})),
        row(json!({"uid":"A","instance":"HQ","lang":"fr","status":"LIVE","title":"Bonjour","updatedAt":"2026-12-16T01:00:00Z","template":{"body":"Exemple"}})),
    ]).await;
    let c = Client::new("lumapps", &f.url, TOKEN).unwrap();
    for e in [
        Error::Missing,
        Error::Missing,
        Error::Denied,
        Error::CursorExpired,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("HQ|fr", "A").await, Err(e));
    }
    c.verify_record_departure("HQ|fr", "A").await.unwrap();
    assert_eq!(c.read("HQ|fr", "A").await.unwrap().text, "Exemple");
}

#[tokio::test]
async fn axero_never_treats_a_draft_or_different_entity_as_a_transfer() {
    let item = |v| {
        reply("/content/42?LogView=false", json!({"ResponseData":v}))
            .anonymous()
            .expect_header("rest-api-key", TOKEN)
    };
    let f = fixture(vec![
        item(json!({"ContentID":42,"EntityType":9,"StatusID":1,"SpaceID":7})),
        item(json!({"ContentID":42,"EntityType":9,"StatusID":1,"SpaceID":8,"IsDraft":true})),
        item(json!({"ContentID":42,"EntityType":3,"StatusID":1,"SpaceID":8})),
        item(json!({"ContentID":43,"EntityType":9,"StatusID":1,"SpaceID":8})),
        item(json!({"ContentID":42,"EntityType":9,"StatusID":1,"SpaceID":8})),
        item(json!({"ContentID":42,"EntityType":9,"SpaceID":7,"IsDeleted":true})),
    ])
    .await;
    let c = Client::new("axero", &f.url, TOKEN).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Denied,
        Error::Denied,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("7", "42").await, Err(e));
    }
    for _ in 0..2 {
        c.verify_record_departure("7", "42").await.unwrap();
    }
}

#[tokio::test]
async fn drupal_rechecks_only_publication_for_the_matching_bundle_and_node() {
    let item = |kind, id, status| {
        reply(
            "/node/article/A?fields%5Bnode--article%5D=status%2Cchanged",
            json!({"data":{"id":id,"type":kind,"attributes":{"status":status,"changed":"2026-12-16T07:30:00Z"}}}),
        )
    };
    let f = fixture(vec![
        item("node--article", "A", true),
        item("node--page", "A", false),
        item("node--article", "B", false),
        item("node--article", "A", false),
    ])
    .await;
    let c = Client::new("drupal", &f.url, TOKEN).unwrap();
    for e in [Error::CursorExpired, Error::Denied, Error::Malformed] {
        assert_eq!(c.verify_record_departure("article", "A").await, Err(e));
    }
    c.verify_record_departure("article", "A").await.unwrap();
}

const AXERO: &str = "/content/list?EntityType=9&SortColumn=DateUpdated&SortOrder=1&StartPage=1&PageLength=25&WithComments=false&LogView=false&SpaceID=7";
const DRUPAL: &str = "/node/article?filter%5Bstatus%5D=1&page%5Blimit%5D=25&page%5Boffset%5D=0&fields%5Bnode--article%5D=title%2Cbody%2Cstatus%2Cchanged";

#[tokio::test]
async fn axero_refuses_a_truncated_final_result() {
    let f = fixture(vec![
        reply(AXERO, json!({"ResponseData":[],"TotalRecords":2}))
            .anonymous()
            .expect_header("rest-api-key", TOKEN),
    ])
    .await;
    let c = Client::new("axero", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("7", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn drupal_refuses_errors_alongside_an_empty_result() {
    let f = fixture(vec![reply(
        DRUPAL,
        json!({"data":[],"errors":[{"status":"403"}]}),
    )])
    .await;
    let c = Client::new("drupal", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("article", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn guru_refuses_an_untyped_archive_flag_instead_of_skipping_a_card() {
    let creds = format!("reader@example.org:{TOKEN}");
    let f = fixture(vec![
        reply(
            "/folders/F/items?cardDetail=FULL",
            json!([{"type":"card","id":"C","shareStatus":"TEAM","archived":"false"}]),
        )
        .authorization(format!("Basic {}", STANDARD.encode(&creds))),
    ])
    .await;
    let c = Client::new("guru", &f.url, &creds).unwrap();
    assert_eq!(c.scan("F", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn lumapps_refuses_a_hidden_widget_with_an_ambiguous_visibility_marker() {
    let f=fixture(vec![reply("/content/get?uid=A&lang=en",json!({"uid":"A","instance":"HQ","status":"LIVE","title":{"en":"FAQ"},"updatedAt":"2026-12-16T07:30:00Z","template":{"widgets":[{"hidden":"true","text":{"en":"internal"}}]}}))]).await;
    let c = Client::new("lumapps", &f.url, TOKEN).unwrap();
    assert_eq!(c.read("HQ|en", "A").await, Err(Error::Malformed));
}
