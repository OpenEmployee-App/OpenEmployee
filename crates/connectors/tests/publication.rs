mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

const COURSE: &str = "/courses/11/pages?published=true&include%5B%5D=body&per_page=25&page=1";
const BACKLOG: &str = "/entities?type%5B%5D=feature&archived=false&fields%5B%5D=name&fields%5B%5D=description&fields%5B%5D=archived";

#[tokio::test]
async fn canvas_refuses_ambiguous_user_lock_in_listing() {
    let row = json!({"page_id":8,"published":true,"locked_for_user":"true","title":"Lecture","updated_at":"2026-03-01T00:00:00Z","html_url":"https://school.example.org/courses/11/pages/topic","body":"Reading"});
    let f = fixture(vec![reply(COURSE, json!([row]))]).await;
    let c = Client::new("canvas", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("11", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn outline_refuses_mixed_collection_errors() {
    let req = json!({"offset":0,"limit":25,"collectionId":"C","statusFilter":["published"]});
    let f = fixture(vec![
        reply(
            "/documents.list",
            json!({"data":[],"error":"permission_denied","pagination":{"total":0,"offset":0}}),
        )
        .post(req),
    ])
    .await;
    let c = Client::new("outline", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("C", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn productboard_refuses_mixed_entity_errors() {
    let f = fixture(vec![reply(
        BACKLOG,
        json!({"data":[],"errors":[{"code":"denied"}],"links":{"next":null}}),
    )])
    .await;
    let c = Client::new("productboard", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("feature", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn canvas_requires_unpublication_not_a_user_lock_or_another_courses_page() {
    let path = "/courses/11/pages/page_id:8";
    let mut hidden = json!({"page_id":8,"published":false,"html_url":"https://school.example.org/courses/11/pages/7"});
    let make = |v| reply(path, v);
    let mut replies = vec![make(hidden.clone())];
    hidden["locked_for_user"] = true.into();
    replies.push(make(hidden.clone()));
    hidden["locked_for_user"] = false.into();
    hidden["hide_from_students"] = true.into();
    replies.push(make(hidden.clone()));
    hidden["hide_from_students"] = false.into();
    hidden["published"] = true.into();
    replies.push(make(hidden.clone()));
    hidden["page_id"] = 7.into();
    replies.push(make(hidden.clone()));
    hidden["page_id"] = 8.into();
    hidden["published"] = false.into();
    hidden["html_url"] = "https://school.example.org/courses/12/pages/7".into();
    replies.push(make(hidden));
    let f = fixture(replies).await;
    let c = Client::new("canvas", &f.url, TOKEN).unwrap();
    c.verify_record_departure("11", "8").await.unwrap();
    for e in [
        Error::Denied,
        Error::Denied,
        Error::CursorExpired,
        Error::Malformed,
        Error::Denied,
    ] {
        assert_eq!(c.verify_record_departure("11", "8").await, Err(e));
    }
}

#[tokio::test]
async fn outline_checks_document_identity_collection_and_actual_archive_times() {
    let info = |v| reply("/documents.info", json!({"ok":true,"data":v})).post(json!({"id":"D"}));
    let date = "2026-12-01T12:00:00Z";
    let f = fixture(vec![
        info(json!({"id":"D","collectionId":"C","publishedAt":date})),
        info(json!({"id":"D","collectionId":"C","publishedAt":null})),
        info(json!({"id":"D","collectionId":"C","archivedAt":"unknown"})),
        info(json!({"id":"X","collectionId":"C","archivedAt":date})),
        info(json!({"id":"D","collectionId":"C","archivedAt":date})),
        info(json!({"id":"D","collectionId":"C","deletedAt":date})),
        info(json!({"id":"D","collectionId":"A","publishedAt":date})),
    ])
    .await;
    let c = Client::new("outline", &f.url, TOKEN).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Denied,
        Error::Malformed,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("C", "D").await, Err(e));
    }
    for _ in 0..3 {
        c.verify_record_departure("C", "D").await.unwrap();
    }
}

#[tokio::test]
async fn productboard_probes_only_the_archive_flag_for_the_expected_type() {
    let info = |v| reply("/entities/F?fields%5B%5D=archived", json!({"data":v}));
    let f = fixture(vec![
        info(json!({"id":"F","type":"feature","fields":{"archived":false}})),
        info(json!({"id":"F","type":"initiative","fields":{"archived":true}})),
        info(json!({"id":"X","type":"feature","fields":{"archived":true}})),
        info(json!({"id":"F","type":"feature","fields":{"archived":"true"}})),
        info(json!({"id":"F","type":"feature","fields":{"archived":true}})),
    ])
    .await;
    let c = Client::new("productboard", &f.url, TOKEN).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Denied,
        Error::Malformed,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("feature", "F").await, Err(e));
    }
    c.verify_record_departure("feature", "F").await.unwrap();
}
