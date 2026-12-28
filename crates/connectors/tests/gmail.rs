mod common;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use common::*;
use openemployee_connectors::{Access, Client, Error};
use serde_json::{Value, json};

fn part(mime: &str, text: &str) -> Value {
    json!({"mimeType":mime,"filename":"","body":{"data":URL_SAFE_NO_PAD.encode(text),"size":text.len()}})
}

fn mail(payload: Value) -> Value {
    json!({"id":"ID1","labelIds":["INBOX"],"historyId":"328912","internalDate":"1730000000123","payload":payload})
}

#[tokio::test]
async fn gmail_rechecks_mailbox_and_extracts_one_visible_inline_body() {
    let url = "/gmail/v1/users/me/messages/ID1?format=full";
    let mut attachment = part("text/plain", "private file");
    attachment["filename"] = "private.txt".into();
    let message = mail(
        json!({"mimeType":"multipart/mixed","headers":[{"name":"subject","value":"Renewal"}],"parts":[
        {"mimeType":"multipart/alternative","parts":[part("text/plain","plain email"),part("text/html","<b>duplicate</b>")]},
        attachment, {"mimeType":"image/png","body":{"attachmentId":"file1"}}]}),
    );
    let html = mail(part(
        "text/html",
        "<p>Terms &amp; dates</p><img src='https://other.invalid'><script>forbidden</script><p hidden>hidden</p>",
    ));
    let mut moved = message.clone();
    moved["labelIds"] = json!(["Other"]);
    let f = fixture(vec![
        reply(
            "/gmail/v1/users/me/labels",
            json!({"labels":[{"id":"INBOX","name":"Inbox"}]}),
        ),
        reply(
            "/gmail/v1/users/me/messages?labelIds=INBOX&maxResults=8",
            json!({"messages":[{"id":"ID1"}]}),
        ),
        reply(url, message.clone()),
        reply(
            "/gmail/v1/users/me/messages?labelIds=INBOX&maxResults=8&q=%22terms%22",
            json!({"messages":[{"id":"ID1"}],"nextPageToken":"next"}),
        ),
        reply(url, message),
        reply(
            "/gmail/v1/users/me/messages?labelIds=INBOX&maxResults=8&q=%22terms%22&pageToken=next",
            json!({"resultSizeEstimate":0}),
        ),
        reply(url, html),
        reply(url, moved),
        reply(url, mail(part("text/plain", TOKEN))),
    ])
    .await;
    let c = Client::new("google.gmail", &format!("{}/gmail/v1", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "INBOX");
    let scanned = c.scan("INBOX", None).await.unwrap();
    assert!(scanned.next.is_none());
    let page = c.search("INBOX", "terms", None).await.unwrap();
    assert_eq!(scanned.items, page.items);
    assert_eq!(page.items[0].text, "plain email");
    assert_eq!(page.items[0].title, "Renewal");
    assert_eq!(page.items[0].access, Access::Revalidate);
    assert!(
        c.search("INBOX", "terms", page.next.as_deref())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(c.read("INBOX", "ID1").await.unwrap().text, "Terms & dates");
    assert_eq!(c.read("INBOX", "ID1").await, Err(Error::Denied));
    assert_eq!(c.read("INBOX", "ID1").await, Err(Error::Malformed));
}

#[tokio::test]
async fn only_rejected_gmail_continuations_reset_the_cursor() {
    let first = "/users/me/messages?labelIds=INBOX&maxResults=8";
    let next = format!("{first}&pageToken=next%2B%2F");
    let invalid = |field: &str| {
        json!({"error":{"code":400,"errors":[
            {"reason":"invalid","locationType":"parameter","location":field}
        ]}})
    };
    let f = fixture(vec![
        reply(first, invalid("pageToken")).status(400),
        reply(&next, invalid("labelIds")).status(400),
        reply(
            &next,
            json!({"error":{"code":400,"message":"invalid pageToken"}}),
        )
        .status(400),
        reply(&next, invalid("pageToken")).status(403),
        reply(&next, invalid("pageToken")).status(400),
        reply(
            &next,
            json!({"error":{"code":400,"errors":[{"reason":"invalidPageToken"}]}}),
        )
        .status(400),
        reply(&next, json!({"messages":[],"nextPageToken":"next+/"})),
        reply(&next, json!({"messages":[{"id":"M1"},{"id":"M1"}]})),
        reply(&next, json!({})).status(410),
    ])
    .await;
    let c = Client::new("google.gmail", &f.url, TOKEN).unwrap();
    let next = || c.scan("INBOX", Some("next+/"));
    assert_eq!(c.scan("INBOX", None).await, Err(Error::Malformed));
    assert_eq!(next().await, Err(Error::Malformed));
    assert_eq!(next().await, Err(Error::Malformed));
    assert_eq!(next().await, Err(Error::Denied));
    for _ in 0..5 {
        assert_eq!(next().await, Err(Error::CursorExpired));
    }
}

#[tokio::test]
async fn reject_partial_or_duplicate_gmail_pages_before_fetching_bodies() {
    let path = "/users/me/messages?labelIds=INBOX&maxResults=8";
    let responses = [
        json!({"resultSizeEstimate":0,"error":{"code":503}}),
        json!({"messages":[{"id":"M1"}],"errors":[]}),
        json!({"messages":[{"id":"M1"},{"id":"M1"}]}),
        json!({"messages":[{"id":"M1"},{"id":"M2","error":{"code":403}}]}),
        json!({"messages":[{"id":"M1"},{"id":"../M2"}]}),
        json!({"messages":[{"id":"M1"}],"nextPageToken":false}),
    ];
    let f = fixture(responses.iter().map(|r| reply(path, r.clone())).collect()).await;
    let c = Client::new("google.gmail", &f.url, TOKEN).unwrap();
    for _ in 0..responses.len() {
        assert_eq!(c.scan("INBOX", None).await, Err(Error::Malformed));
    }
}

#[tokio::test]
async fn only_explicit_labels_on_the_exact_message_prove_a_gmail_move() {
    let path = "/users/me/messages/M1?format=minimal&fields=id%2ClabelIds";
    let ambiguous = [
        json!({"id":"M2","labelIds":["STARRED"]}),
        json!({"id":"M1"}),
        json!({"id":"M1","labelIds":null}),
        json!({"id":"M1","labelIds":["STARRED",null]}),
        json!({"id":"M1","labelIds":["INBOX "]}),
        json!({"id":"M1","labelIds":["STARRED","STARRED"]}),
        json!({"id":"M1","labelIds":["STARRED"],"error":{"code":403}}),
    ];
    let mut rows = ambiguous
        .iter()
        .map(|v| reply(path, v.clone()))
        .collect::<Vec<_>>();
    rows.extend([
        reply(path, json!({})).status(404),
        reply(path, json!({})).status(403),
        reply(path, json!({"id":"M1","labelIds":["INBOX","STARRED"]})),
        reply(path, json!({"id":"M1","labelIds":["STARRED"]})),
        reply(path, json!({"id":"M1","labelIds":[]})),
        reply(path, json!({"id":"M1","labelIds":["INBOX","TRASH"]})),
    ]);
    let f = fixture(rows).await;
    let c = Client::new("google.gmail", &f.url, TOKEN).unwrap();
    assert_eq!(
        c.verify_gmail_departure("INBOX", "../M1").await,
        Err(Error::InvalidInput)
    );
    let check = || c.verify_gmail_departure("INBOX", "M1");
    for _ in 0..ambiguous.len() {
        assert_eq!(check().await, Err(Error::Malformed));
    }
    assert_eq!(check().await, Err(Error::Missing));
    assert_eq!(check().await, Err(Error::Denied));
    assert_eq!(check().await, Err(Error::CursorExpired));
    for _ in 0..3 {
        assert_eq!(check().await, Ok(()));
    }
}

#[tokio::test]
async fn ordinary_labels_exclude_spam_and_trash_on_both_scan_and_direct_read() {
    for excluded in ["SPAM", "TRASH"] {
        let path = "/users/me/messages/ID1?format=full";
        let mut msg = mail(part("text/plain", "restricted"));
        msg["labelIds"] = json!(["Label_1", excluded]);
        let f = fixture(vec![
            reply(
                "/users/me/messages?labelIds=Label_1&maxResults=8",
                json!({"messages":[{"id":"ID1"}]}),
            ),
            reply(path, msg.clone()),
            reply(path, msg.clone()),
            reply(
                &format!(
                    "/users/me/messages?labelIds={excluded}&maxResults=8&includeSpamTrash=true"
                ),
                json!({"messages":[{"id":"ID1"}]}),
            ),
            reply(path, msg),
        ])
        .await;
        let c = Client::new("google.gmail", &f.url, TOKEN).unwrap();
        assert_eq!(c.scan("Label_1", None).await, Err(Error::Denied));
        assert_eq!(c.read("Label_1", "ID1").await, Err(Error::Denied));
        assert_eq!(
            c.scan(excluded, None).await.unwrap().items[0].collection,
            excluded
        );
    }
}
