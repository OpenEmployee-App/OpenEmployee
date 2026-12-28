mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

const LIST: &str = "/wiki/api/v2/spaces/7/pages?status=current&limit=25&body-format=storage";

#[tokio::test]
async fn overlapping_batches_are_distinct_from_a_duplicate_within_one_response() {
    let row = json!({"id":"17","spaceId":"7","status":"current","title":"Stock",
        "version":{"number":2,"createdAt":"2026-05-01T19:00:00Z"},
        "body":{"storage":{"value":"Current stock."}}});
    let f = fixture(vec![
        reply(LIST, json!({"results":[row]}))
            .header("link", "</wiki/api/v2/spaces/7/pages?cursor=b>; rel=next"),
        reply(&format!("{LIST}&cursor=b"), json!({"results":[row]})),
        reply(LIST, json!({"results":[row, row]})),
    ])
    .await;
    let client = Client::new("confluence", &format!("{}/wiki/api/v2", f.url), TOKEN).unwrap();
    let first = client.scan("7", None).await.unwrap();
    let last = client.scan("7", first.next.as_deref()).await.unwrap();
    assert_eq!(first.items, last.items);
    assert!(last.next.is_none());
    assert_eq!(client.scan("7", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn one_continuation_can_span_link_fields_without_hiding_a_conflict() {
    let prev = "</wiki/api/v2/spaces/7/pages?cursor=old>; rel=prev";
    let next = "</wiki/api/v2/spaces/7/pages?cursor=n%2B>; rel=next";
    let other = "</wiki/api/v2/spaces/7/pages?cursor=other>; rel=next";
    let trailing = "</wiki/api/v2/spaces/7/pages?cursor=n%2B>; rel=next, ";
    let batch = || reply(LIST, json!({"results":[]}));
    let f = fixture(vec![
        batch().header("link", prev).header("link", next),
        batch().header("link", next).header("link", prev),
        batch().header("link", trailing),
        batch().header("link", next).header("link", other),
        batch().header("link", next).header("link", next),
        batch().header("link", prev).header("link", "broken"),
        batch().header("link", ","),
        reply(LIST, json!({"results":[],"_links":{"next":"?cursor=x"}}))
            .header("link", prev)
            .header("link", next),
    ])
    .await;
    let client = Client::new("confluence", &format!("{}/wiki/api/v2", f.url), TOKEN).unwrap();
    for _ in 0..3 {
        assert_eq!(
            client.scan("7", None).await.unwrap().next.as_deref(),
            Some("n+")
        );
    }
    for _ in 0..5 {
        assert_eq!(client.scan("7", None).await, Err(Error::Malformed));
    }
}

#[tokio::test]
async fn cloud_space_selects_current_pages_and_refuses_wrong_space_or_cursor() {
    let scan = LIST;
    let read = "/wiki/api/v2/pages/8?body-format=storage";
    let row = json!({"id":"8","spaceId":"7","status":"current","title":"Expenses",
        "version":{"number":3,"createdAt":"2026-05-01T19:00:00Z"},
        "body":{"storage":{"value":"<h1>Travel</h1><p>Attach receipts.</p><script>no</script>"}}});
    let mut moved = row.clone();
    moved["spaceId"] = "9".into();
    let f=fixture(vec![
        reply("/wiki/api/v2/spaces?status=current&limit=25",json!({"results":[{"id":"7","name":"Finance","status":"current"}]})),
        reply(scan,json!({"results":[row],"_links":{"next":"/wiki/api/v2/spaces/7/pages?limit=25&cursor=c%2B"}})),
        reply(&format!("{scan}&cursor=c%2B"),json!({"results":[],"_links":{"next":"/wiki/api/v2/spaces/9/pages?cursor=b"}})),
        reply(read,row),reply(read,moved)
    ]).await;
    let c = Client::new("confluence", &format!("{}/wiki/api/v2", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "7");
    let page = c.scan("7", None).await.unwrap();
    assert_eq!(page.items[0].text, "Travel Attach receipts.");
    assert_eq!(
        c.scan("7", page.next.as_deref()).await,
        Err(Error::Malformed)
    );
    assert_eq!(c.read("7", "8").await.unwrap(), page.items[0]);
    assert_eq!(c.read("7", "8").await, Err(Error::Denied));
}

#[tokio::test]
async fn only_one_consistent_space_continuation_can_advance() {
    let body = json!({"results":[],"_links":{"next":"/wiki/api/v2/spaces/7/pages?cursor=c%2B"}});
    let accepted = "</wiki/api/v2/spaces/7/pages?cursor=start>; rel=\"prev\", </wiki/api/v2/spaces/7/pages?limit=25&cursor=c%2B>; rel=\"next\"";
    let conflicting = "</wiki/api/v2/spaces/7/pages?cursor=other>; rel=\"next\"";
    let f=fixture(vec![
        reply(LIST,body.clone()).header("link",accepted),
        reply(&format!("{LIST}&cursor=c%2B"),body.clone()),
        reply(LIST,body).header("link",conflicting),
        reply(LIST,json!({"results":[]})).header("link","</wiki/api/v2/spaces/9/pages?cursor=other>; rel=next"),
        reply(LIST,json!({"results":[]})).header("link","<https://other.invalid/wiki/api/v2/spaces/7/pages?cursor=c>; rel=next"),
        reply(LIST,json!({"results":[],"_links":"truncated"})),
        reply(LIST,json!({"results":[],"errors":[{"title":"Incomplete"}]})),
        reply(LIST,json!({"results":[]})).header("link","</wiki/api/v2/spaces/7/pages?cursor=first>; rel=next, </wiki/api/v2/spaces/7/pages?cursor=second>; rel=next"),
        reply(LIST,json!({"results":[]})).header("link","</wiki/api/v2/spaces/7/pages?cursor=first>; rel=prev"),
    ]).await;
    let client = Client::new("confluence", &format!("{}/wiki/api/v2", f.url), TOKEN).unwrap();
    let first = client.scan("7", None).await.unwrap();
    assert_eq!(first.next.as_deref(), Some("c+"));
    assert_eq!(
        client.scan("7", first.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
    for _ in 0..6 {
        assert_eq!(client.scan("7", None).await, Err(Error::Malformed));
    }
    assert!(client.scan("7", None).await.unwrap().next.is_none());
}

#[tokio::test]
async fn a_terminal_space_response_can_echo_the_requested_cursor() {
    let path = format!("{LIST}&cursor=tail");
    let previous = "</wiki/api/v2/spaces/7/pages?cursor=tail>; rel=prev";
    let f = fixture(vec![
        reply(&path, json!({"results":[], "cursor":"tail"})),
        reply(&path, json!({"results":[], "_links":{"next":null}})).header("link", previous),
        reply(&path, json!({"results":[]})).header(
            "link",
            "</wiki/api/v2/spaces/7/pages?cursor=tail>; rel=next",
        ),
    ])
    .await;
    let client = Client::new("confluence", &format!("{}/wiki/api/v2", f.url), TOKEN).unwrap();
    for _ in 0..2 {
        let last = client.scan("7", Some("tail")).await.unwrap();
        assert!(last.next.is_none() && last.items.is_empty());
    }
    assert_eq!(
        client.scan("7", Some("tail")).await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn an_unlisted_page_needs_positive_current_metadata_before_removal() {
    let check = |row| reply("/wiki/api/v2/pages/8", row);
    for (row, expected) in [
        (
            json!({"id":"8","spaceId":"7","status":"current"}),
            Err(Error::CursorExpired),
        ),
        (json!({"id":"8","spaceId":"9","status":"current"}), Ok(())),
        (json!({"id":"8","spaceId":"7","status":"archived"}), Ok(())),
        (json!({"id":"8","spaceId":"7","status":"trashed"}), Ok(())),
        (
            json!({"id":"8","spaceId":"7","status":"draft"}),
            Err(Error::Malformed),
        ),
        (
            json!({"id":"9","spaceId":"9","status":"current"}),
            Err(Error::Malformed),
        ),
        (
            json!({"id":"8","spaceId":"07","status":"current"}),
            Err(Error::Malformed),
        ),
        (json!({"id":"8","status":"archived"}), Err(Error::Malformed)),
        (
            json!({"id":"8","spaceId":"9","status":"current","errors":["partial"]}),
            Err(Error::Malformed),
        ),
    ] {
        let f = fixture(vec![check(row)]).await;
        let client = Client::new("confluence", &format!("{}/wiki/api/v2", f.url), TOKEN).unwrap();
        assert_eq!(client.verify_confluence_departure("7", "8").await, expected);
    }
}
