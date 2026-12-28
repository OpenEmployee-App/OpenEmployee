mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

const COLLECTION: &str = "T1|19:c@thread.tacv2";
const CHANNELS: &str = "/v1.0/teams/T1/channels?%24select=id%2CdisplayName";
const JOINED: &str = "/v1.0/me/joinedTeams";
const ROOTS: &str = "/v1.0/teams/T1/channels/19:c@thread.tacv2/messages?%24top=25";
const READ: &str = "/v1.0/teams/T1/channels/19:c@thread.tacv2/messages/123";

fn joined() -> [Exchange; 2] {
    [
        reply(JOINED, json!({"value":[{"id":"T1","displayName":"Sales"}]})),
        reply(
            CHANNELS,
            json!({"value":[{"id":"19:c@thread.tacv2","displayName":"Renewals"}]}),
        ),
    ]
}

#[tokio::test]
async fn teams_checks_both_channel_coordinates_and_does_not_expand_files_or_deleted_messages() {
    let teams =
        json!({"value":[{"id":"T2","displayName":"Legal"},{"id":"T1","displayName":"Sales"}]});
    let channel = json!({"id":"19:c@thread.tacv2","displayName":"Renewals"});
    let message = json!({"id":"123","messageType":"message","channelIdentity":{"teamId":"T1","channelId":channel["id"]},
        "lastModifiedDateTime":"2026-01-12T10:23:45Z","body":{"contentType":"html","content":"<p>Review date</p><attachment>internal</attachment>"},
        "attachments":[{"contentUrl":"https://sharepoint.invalid/policy"}]});
    let mut deleted = message.clone();
    deleted["deletedDateTime"] = "2026-01-12T11:00:00Z".into();
    let mut other = message.clone();
    other["channelIdentity"]["teamId"] = "T2".into();
    let mut removed = deleted.clone();
    removed["id"] = "124".into();
    let mut child = message.clone();
    child["id"] = "125".into();
    child["replyToId"] = "123".into();
    let first = json!({"value":[message,removed,child],"@odata.nextLink":"{{origin}}/v1.0/teams/T1/channels/19:c@thread.tacv2/messages?$skiptoken=abc%2B%2F"});
    let mut requests = vec![
        reply(JOINED, teams.clone()),
        reply(CHANNELS, json!({"value":[channel]})),
        reply(JOINED, teams),
        reply(
            "/v1.0/teams/T2/channels?%24select=id%2CdisplayName",
            json!({"value":[]}),
        ),
    ];
    requests.extend(joined());
    requests.push(reply(ROOTS, first.clone()));
    requests.extend(joined());
    requests.extend(joined());
    requests.push(reply(
        &format!("{ROOTS}&%24skiptoken=abc%2B%2F"),
        json!({"value":[]}),
    ));
    requests.push(reply(ROOTS, first));
    requests.extend(joined());
    for row in [message, deleted, other] {
        requests.extend(joined());
        requests.push(reply(READ, row));
        requests.extend(joined());
    }
    let f = fixture(requests).await;
    let c = Client::new("teams", &format!("{}/v1.0", f.url), TOKEN).unwrap();
    let d = c.discover(None).await.unwrap();
    let collection = &d.items[0].id;
    assert_eq!(collection, COLLECTION);
    assert!(c.discover(d.next.as_deref()).await.unwrap().next.is_none());
    let page = c.scan(collection, None).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].text, "Review date");
    assert!(
        c.scan(collection, page.next.as_deref())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(c.read(collection, "123").await.unwrap(), page.items[0]);
    assert_eq!(c.read(collection, "123").await, Err(Error::Missing));
    assert_eq!(c.read(collection, "123").await, Err(Error::Denied));
}

#[tokio::test]
async fn teams_requires_current_team_and_channel_and_rejects_incomplete_membership() {
    let mut requests = vec![
        reply(JOINED, json!({"value":[]})),
        reply(
            JOINED,
            json!({"value":[{"id":"T1","error":{"code":"partial"}}]}),
        ),
        reply(
            JOINED,
            json!({"value":[{"id":"T1"}],"@odata.nextLink":"unread"}),
        ),
        reply(JOINED, json!({"value":[{"id":"T1"}]})),
        reply(CHANNELS, json!({"value":[{"id":"other"}]})),
    ];
    requests.extend(joined());
    requests.push(reply(READ,json!({"id":"123","messageType":"message","channelIdentity":{"teamId":"T1","channelId":"19:c@thread.tacv2"},
        "lastModifiedDateTime":"2026-01-12T10:23:45Z","body":{"contentType":"text","content":"old access"}})));
    requests.push(reply(JOINED, json!({"value":[]})));
    let f = fixture(requests).await;
    let c = Client::new("teams", &format!("{}/v1.0", f.url), TOKEN).unwrap();
    assert_eq!(c.scan(COLLECTION, None).await, Err(Error::Denied));
    assert_eq!(c.scan(COLLECTION, None).await, Err(Error::Malformed));
    assert_eq!(c.scan(COLLECTION, None).await, Err(Error::ResponseTooLarge));
    assert_eq!(c.read(COLLECTION, "123").await, Err(Error::Denied));
    assert_eq!(c.read(COLLECTION, "123").await, Err(Error::Denied));
}

#[tokio::test]
async fn teams_rejects_a_mixed_or_displaced_page_and_only_restarts_on_token_rejection() {
    let first = json!({"value":[],"@odata.nextLink":"{{origin}}/v1.0/teams/T1/channels/19:c@thread.tacv2/messages?$skiptoken=next"});
    let mut requests = Vec::new();
    for broken in [
        json!({"value":[],"error":{"code":"partial"}}),
        json!({"value":[],"@odata.nextLink":"{{origin}}/v1.0/teams/T1/channels/other/messages?$skiptoken=next"}),
        json!({"value":[],"@odata.nextLink":"{{origin}}/v1.0/teams/T1/channels/19:c@thread.tacv2/messages?$skiptoken=next&$expand=replies"}),
    ] {
        requests.extend(joined());
        requests.push(reply(ROOTS, broken));
    }
    requests.extend(joined());
    requests.push(reply(ROOTS, first));
    requests.extend(joined());
    for code in ["BadRequest", "InvalidSkipToken"] {
        requests.extend(joined());
        requests.push(
            reply(
                &format!("{ROOTS}&%24skiptoken=next"),
                json!({"error":{"code":code}}),
            )
            .status(400),
        );
    }
    let f = fixture(requests).await;
    let c = Client::new("teams", &format!("{}/v1.0", f.url), TOKEN).unwrap();
    for _ in 0..3 {
        assert_eq!(c.scan(COLLECTION, None).await, Err(Error::Malformed));
    }
    let next = c.scan(COLLECTION, None).await.unwrap().next.unwrap();
    assert_eq!(
        c.scan(COLLECTION, Some("legacy")).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(
        c.scan("T1|other", Some(&next)).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(c.scan(COLLECTION, Some(&next)).await, Err(Error::Malformed));
    assert_eq!(
        c.scan(COLLECTION, Some(&next)).await,
        Err(Error::CursorExpired)
    );
}
