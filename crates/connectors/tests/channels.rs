mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn discord_refuses_an_unverified_guild_identity() {
    let f = fixture(vec![
        reply(
            "/channels/400",
            json!({"id":"400","name":"ops","type":0,"guild_id":"not-a-guild"}),
        )
        .authorization(format!("Bot {TOKEN}")),
    ])
    .await;
    let c = Client::new("discord", &format!("{}/channels/400", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn zulip_refuses_an_ambiguous_subscription_state() {
    let creds = format!("reader@example.org:{TOKEN}");
    let f=fixture(vec![reply("/users/me/subscriptions",json!({"result":"success","subscriptions":[{"stream_id":78,"name":"Ops","is_archived":"true"}]})).authorization(format!("Basic {}",STANDARD.encode(&creds)))]).await;
    let c = Client::new("zulip", &f.url, &creds).unwrap();
    assert_eq!(c.discover(None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn discord_history_excludes_private_or_unrelated_channels() {
    let token = |r: Exchange| r.authorization(format!("Bot {TOKEN}"));
    let channel = "/api/v10/channels/400";
    let check = || {
        token(reply(
            channel,
            json!({"id":"400","guild_id":"900","type":0,"name":"team"}),
        ))
    };
    let row = json!({"id":"812","channel_id":"400","content":"Review at noon","timestamp":"2026-08-01T00:00:00Z"});
    let mut other = row.clone();
    other["channel_id"] = "500".into();
    let f = fixture(vec![
        check(),
        check(),
        token(reply(
            "/api/v10/channels/400/messages?limit=50",
            json!([row]),
        )),
        check(),
        check(),
        token(reply("/api/v10/channels/400/messages/812", row)),
        check(),
        check(),
        token(reply("/api/v10/channels/400/messages/812", other)),
        check(),
        token(reply(channel, json!({"id":"400","type":1,"name":"dm"}))),
    ])
    .await;
    let c = Client::new("discord", &format!("{}{channel}", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "400");
    assert_eq!(c.scan("500", None).await, Err(Error::Denied));
    let page = c.scan("400", None).await.unwrap();
    assert_eq!(page.items[0].text, "Review at noon");
    assert_eq!(c.read("400", "812").await.unwrap(), page.items[0]);
    assert_eq!(c.read("400", "812").await, Err(Error::Denied));
    assert_eq!(c.read("400", "812").await, Err(Error::Denied));
}

#[tokio::test]
async fn zulip_search_is_narrowed_before_request_and_private_results_are_rejected() {
    let creds = format!("reader@example.org:{TOKEN}");
    let req = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let row = json!({"id":888,"type":"stream","stream_id":78,"content":"Cutover","subject":"Changes","timestamp":1730000000});
    let mut private = row.clone();
    private["type"] = "private".into();
    let filter =
        json!([{"operator":"channel","operand":78},{"operator":"search","operand":"cutover"}]);
    let narrow = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("narrow", &filter.to_string())
        .finish();
    let search = format!(
        "/messages?{narrow}&anchor=newest&num_before=50&num_after=0&include_anchor=false&apply_markdown=false"
    );
    let channel = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "narrow",
            &json!([{"operator":"channel","operand":78}]).to_string(),
        )
        .finish();
    let scan = format!(
        "/messages?{channel}&anchor=newest&num_before=50&num_after=0&include_anchor=false&apply_markdown=false"
    );
    let joined = || {
        req(reply(
            "/users/me/subscriptions",
            json!({"result":"success","subscriptions":[{"name":"Ops","stream_id":78}]}),
        ))
    };
    let f = fixture(vec![
        joined(),
        joined(),
        req(reply(
            &scan,
            json!({"result":"success","messages":[row],"found_oldest":false}),
        )),
        joined(),
        joined(),
        req(reply(
            &scan.replace("anchor=newest", "anchor=888"),
            json!({"result":"success","messages":[],"found_oldest":true}),
        )),
        req(reply(
            &scan,
            json!({"result":"success","messages":[row],"found_oldest":false}),
        )),
        joined(),
        joined(),
        req(reply(
            &search,
            json!({"result":"success","messages":[row],"found_oldest":false}),
        )),
        joined(),
        joined(),
        req(reply(
            "/messages/888?apply_markdown=false",
            json!({"result":"success","message":row}),
        )),
        joined(),
        joined(),
        req(reply(
            "/messages/888?apply_markdown=false",
            json!({"result":"success","message":private}),
        )),
        joined(),
    ])
    .await;
    let c = Client::new("zulip", &f.url, &creds).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "78");
    let all = c.scan("78", None).await.unwrap();
    assert!(
        c.scan("78", all.next.as_deref())
            .await
            .unwrap()
            .next
            .is_none()
    );
    let page = c.search("78", "cutover", None).await.unwrap();
    assert_eq!(all.items, page.items);
    assert_eq!(page.next.as_deref(), Some("888"));
    assert_eq!(c.read("78", "888").await.unwrap(), page.items[0]);
    assert_eq!(c.read("78", "888").await, Err(Error::Denied));
}

#[tokio::test]
async fn discord_checks_current_guild_before_and_after_the_exact_edited_attachment() {
    let auth = |r: Exchange| r.authorization(format!("Bot {TOKEN}"));
    let check = |guild| {
        auth(reply(
            "/channels/400",
            json!({"id":"400","type":0,"guild_id":guild,"name":"ops"}),
        ))
    };
    let call = |v| auth(reply("/channels/400/messages/812", v));
    let row = json!({"id":"812","channel_id":"400","content":"","timestamp":"2026-08-01T00:00:00Z","edited_timestamp":"2026-08-01T01:00:00Z","attachments":[{"id":"123"}]});
    let mut requests = vec![check("900"), call(row.clone()), check("901")];
    for (field, value) in [
        ("id", json!("413")),
        ("attachments", json!([])),
        ("content", json!("Active")),
        ("edited_timestamp", json!(null)),
        ("id", json!("812")),
    ] {
        let mut candidate = row.clone();
        candidate[field] = value;
        requests.extend([check("900"), call(candidate), check("900")]);
    }
    let f = fixture(requests).await;
    let c = Client::new("discord", &format!("{}/channels/400", f.url), TOKEN).unwrap();
    for err in [
        Error::Denied,
        Error::Malformed,
        Error::Denied,
        Error::CursorExpired,
        Error::Denied,
    ] {
        assert_eq!(c.verify_record_departure("400", "812").await, Err(err));
    }
    c.verify_record_departure("400", "812").await.unwrap();
}

#[tokio::test]
async fn zulip_requires_current_subscription_and_a_confirmed_same_message_move() {
    let creds = format!("reader@example.org:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let joined = |streams: &[u64]| {
        auth(reply(
            "/users/me/subscriptions",
            json!({"result":"success",
        "subscriptions":streams.iter().map(|id|json!({"stream_id":id,"name":"Ops"})).collect::<Vec<_>>()}),
        ))
    };
    let message = |id, stream, kind| {
        auth(reply(
            "/messages/888?apply_markdown=false",
            json!({"result":"success",
        "message":{"id":id,"type":kind,"stream_id":stream}}),
        ))
    };
    let f = fixture(vec![
        joined(&[78]),
        message(888, 78, "stream"),
        joined(&[78]),
        joined(&[78]),
        message(888, 79, "stream"),
        joined(&[79]),
        joined(&[78]),
        message(888, 79, "stream"),
        joined(&[78]),
        joined(&[78]),
        message(888, 79, "private"),
        joined(&[78, 79]),
        joined(&[78]),
        message(889, 79, "stream"),
        joined(&[78, 79]),
        joined(&[78]),
        message(888, 79, "stream"),
        joined(&[78, 79]),
    ])
    .await;
    let c = Client::new("zulip", &f.url, &creds).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Denied,
        Error::Denied,
        Error::Denied,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("78", "888").await, Err(e));
    }
    c.verify_record_departure("78", "888").await.unwrap();
}
