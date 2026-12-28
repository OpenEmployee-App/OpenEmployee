mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::{Value, json};

#[tokio::test]
async fn zoom_binds_occurrence_and_refuses_unrelated_download_hosts() {
    let host = "HOST";
    let path = "/v2/meetings/A%252FB%252B%253D/transcript";
    let row = json!({"meeting_id":"A/B+=","meeting_topic":"Renewal","host_id":host,"transcript_created_time":"2026-08-15T17:00:00Z",
        "can_download":true,"download_url":"{{origin}}/rec/meeting/transcript/download/code"});
    let mut other = row.clone();
    other["host_id"] = "OTHER".into();
    let mut redirect = row.clone();
    redirect["download_url"] =
        "https://zoom.us.invalid/rec/meeting/transcript/download/code".into();
    let mut revoked = row.clone();
    revoked["can_download"] = false.into();
    let download = || {
        reply("/rec/meeting/transcript/download/code", Value::Null)
            .text("WEBVTT\n\n00:00:01.100 --> 00:00:04.900\nRenewal approved")
    };
    let f=fixture(vec![
        reply("/v2/users/me",json!({"id":host})),
        reply("/v2/users/me/recordings?page_size=4",json!({"meetings":[{"host_id":host,"uuid":"A/B+=","recording_files":[{"file_type":"TRANSCRIPT","status":"completed"}]}]})),
        reply("/v2/users/me",json!({"id":host})),
        reply(path,row.clone()),download(),reply(path,row.clone()),
        reply(path,row.clone()),download(),reply(path,row),
        reply(path,other),reply(path,redirect),reply(path,revoked),
    ]).await;
    let c = Client::new("zoom", &format!("{}/v2", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, host);
    let item = c.scan(host, None).await.unwrap().items.remove(0);
    assert!(item.text.contains("Renewal approved"));
    assert!(item.url.is_none());
    assert_eq!(c.read(host, &item.id).await.unwrap(), item);
    for _ in 0..3 {
        assert_eq!(c.read(host, &item.id).await, Err(Error::Denied));
    }
}

#[tokio::test]
async fn gong_transcript_ids_must_match_the_selected_calls() {
    let credential = format!("fixture-client:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&credential)));
    let row = json!({"id":"212","title":"Q4","started":"2026-10-12T16:00:00Z"});
    let t = json!({"callId":"212","transcript":[{"speakerId":"Sp1","sentences":[{"start":25,"end":85,"text":"Follow up tomorrow."}]}]});
    let mut mismatch = t.clone();
    mismatch["callId"] = "333".into();
    let filter = json!({"filter":{"callIds":["212"]}});
    let f = fixture(vec![
        auth(reply("/calls", json!({"calls":[row]}))),
        auth(reply(
            "/calls",
            json!({"calls":[row],"records":{"cursor":"next"}}),
        )),
        auth(reply("/calls/transcript", json!({"callTranscripts":[t]})).post(filter.clone())),
        auth(reply("/calls/212", json!({"call":row}))),
        auth(reply("/calls/transcript", json!({"callTranscripts":[t]})).post(filter.clone())),
        auth(reply("/calls/212", json!({"call":row}))),
        auth(reply("/calls/transcript", json!({"callTranscripts":[mismatch]})).post(filter)),
    ])
    .await;
    let c = Client::new("gong", &f.url, &credential).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "calls");
    let page = c.scan("calls", None).await.unwrap();
    assert!(
        page.next
            .as_deref()
            .is_some_and(|s| s.starts_with("gong:1:"))
    );
    assert_eq!(page.items[0].text, "[25-85 ms] Follow up tomorrow.\n");
    assert_eq!(c.read("calls", "212").await.unwrap(), page.items[0]);
    assert_eq!(c.read("calls", "212").await, Err(Error::Denied));
}
