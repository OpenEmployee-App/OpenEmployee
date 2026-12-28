mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::{Value, json};

const MEETINGS: &str = "query Meetings($skip: Int!) { user { user_id } transcripts(limit: 4, skip: $skip) { id title dateString sentences { start_time end_time text } } }";
const RECORDINGS: &str = "/v2/users/me/recordings?page_size=4";
const TRANSCRIPT: &str = "/v2/meetings/M/transcript";

#[tokio::test]
async fn zoom_compares_processing_status_before_downloading_the_next_page() {
    let first = |status| {
        reply(
            RECORDINGS,
            json!({"next_page_token":"next","meetings":[{"host_id":"U","uuid":"M","recording_files":[{"file_type":"TRANSCRIPT","status":status}]}]}),
        )
    };
    let f=fixture(vec![first("processing"),reply("/v2/users/me",json!({"id":"U"})),
        reply(&format!("{RECORDINGS}&next_page_token=next"),json!({"meetings":[{"host_id":"U","uuid":"N","recording_files":[{"file_type":"TRANSCRIPT","status":"completed"}]}]})),first("completed")]).await;
    let c = Client::new("zoom", &format!("{}/v2", f.url), TOKEN).unwrap();
    let cursor = c.scan("U", None).await.unwrap().next.unwrap();
    assert_eq!(c.scan("U", Some(&cursor)).await, Err(Error::CursorExpired));
}

#[tokio::test]
async fn zoom_requires_an_unambiguous_trash_state_for_the_exact_owner_and_occurrence() {
    let row = |reason| json!({"meeting_id":"M","host_id":"U","can_download":false,"download_restriction_reason":reason});
    let gone = || row("DELETED_OR_TRASHED");
    let mut masked = gone();
    masked["host_id"] = "other".into();
    let mut contradictory = gone();
    contradictory["download_url"] = "unused".into();
    let f = fixture(vec![
        reply(TRANSCRIPT, Value::Null).status(404),
        reply(TRANSCRIPT, row("NO_TRANSCRIPT_DATA")),
        reply(TRANSCRIPT, row("NOT_READY")),
        reply(TRANSCRIPT, masked),
        reply(TRANSCRIPT, contradictory),
        reply(
            TRANSCRIPT,
            json!({"meeting_id":"M","host_id":"U","can_download":true}),
        ),
        reply(TRANSCRIPT, gone()),
    ])
    .await;
    let c = Client::new("zoom", &format!("{}/v2", f.url), TOKEN).unwrap();
    for err in [
        Error::Missing,
        Error::Missing,
        Error::Unavailable,
        Error::Denied,
        Error::Malformed,
        Error::CursorExpired,
    ] {
        assert_eq!(c.verify_record_departure("U", "TQ").await, Err(err));
    }
    c.verify_record_departure("U", "TQ").await.unwrap();
}

#[tokio::test]
async fn zoom_holds_a_changed_transcript_and_a_switched_recording_owner() {
    let state = |when| json!({"meeting_id":"M","host_id":"U","meeting_topic":"Terms","transcript_created_time":when,"can_download":true,"download_url":"{{origin}}/rec/meeting/transcript/download/code"});
    let f = fixture(vec![
        reply(TRANSCRIPT, state("2026-12-11T19:00:00Z")),
        reply("/rec/meeting/transcript/download/code", Value::Null).text("Terms"),
        reply(TRANSCRIPT, state("2026-12-11T19:30:00Z")),
        reply(RECORDINGS, json!({"meetings":[]})),
        reply("/v2/users/me", json!({"id":"OTHER"})),
    ])
    .await;
    let c = Client::new("zoom", &format!("{}/v2", f.url), TOKEN).unwrap();
    assert_eq!(c.read("U", "TQ").await, Err(Error::Unavailable));
    assert_eq!(c.scan("U", None).await, Err(Error::Denied));
}

#[tokio::test]
async fn zoom_rejects_mixed_error_and_empty_recording_list() {
    let f = fixture(vec![reply(
        RECORDINGS,
        json!({"error":"denied","meetings":[]}),
    )])
    .await;
    let c = Client::new("zoom", &format!("{}/v2", f.url), TOKEN).unwrap();
    assert_eq!(c.scan("U", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn fireflies_rejects_mixed_error_and_empty_transcript_list() {
    let f = fixture(vec![
        reply(
            "/graphql",
            json!({"error":"denied","data":{"user":{"user_id":"U"},"transcripts":[]}}),
        )
        .post(json!({"query":MEETINGS,"variables":{"skip":0}})),
    ])
    .await;
    let c = Client::new("fireflies", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("U", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn gong_rejects_mixed_error_and_empty_transcript_batch() {
    let creds = format!("client:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let call = json!({"id":"1","title":"Policy","started":"2026-12-11T19:00:00Z"});
    let f = fixture(vec![
        auth(reply("/calls", json!({"calls":[call]}))),
        auth(
            reply(
                "/calls/transcript",
                json!({"errors":["authorization"],"callTranscripts":[]}),
            )
            .post(json!({"filter":{"callIds":["1"]}})),
        ),
    ])
    .await;
    let c = Client::new("gong", &f.url, &creds).unwrap();
    assert_eq!(c.scan("calls", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn fireflies_checks_exact_id_and_owner_without_requesting_transcript_content() {
    let lookup = |owner, transcript| {
        reply("/graphql",json!({"data":{"user":{"user_id":owner},"transcript":transcript}})).post(json!({"query":"query MeetingScope($id: String!) { user { user_id } transcript(id: $id) { id } }","variables":{"id":"M"}}))
    };
    let f = fixture(vec![
        lookup("other", json!({"id":"M"})),
        lookup("U", Value::Null),
        lookup("U", json!({"id":"different"})),
        lookup("U", json!({"id":"M"})),
    ])
    .await;
    let c = Client::new("fireflies", &f.url, TOKEN).unwrap();
    for err in [
        Error::Denied,
        Error::Missing,
        Error::Malformed,
        Error::CursorExpired,
    ] {
        assert_eq!(c.verify_record_departure("U", "M").await, Err(err));
    }
}

#[tokio::test]
async fn fireflies_restores_a_page_only_if_the_last_transcript_revision_matches() {
    let listing = |skip, first| {
        let transcripts = if skip == 0 {
            (0..4).map(|id|json!({"id":id.to_string(),"title":"Policy","dateString":"2026-12-11T19:00:00Z","sentences":[{"start_time":0,"end_time":1,"text":first}]})).collect::<Vec<_>>()
        } else {
            vec![]
        };
        reply(
            "/graphql",
            json!({"data":{"user":{"user_id":"U"},"transcripts":transcripts}}),
        )
        .post(json!({"query":MEETINGS,"variables":{"skip":skip}}))
    };
    let f = fixture(vec![
        listing(0, "draft"),
        listing(4, ""),
        listing(0, "updated"),
    ])
    .await;
    let c = Client::new("fireflies", &f.url, TOKEN).unwrap();
    let cursor = c.scan("U", None).await.unwrap().next.unwrap();
    assert_eq!(
        c.scan("another", Some(&cursor)).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(c.scan("U", Some(&cursor)).await, Err(Error::CursorExpired));
}

#[tokio::test]
async fn gong_checks_call_order_before_fetching_another_transcript_batch() {
    let creds = format!("client:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let row = |id| json!({"id":id,"title":"Policy","started":"2026-12-11T19:00:00Z"});
    let origin = |id| {
        auth(reply(
            "/calls",
            json!({"calls":[row(id)],"records":{"cursor":"next"}}),
        ))
    };
    let f = fixture(vec![
        origin("1"),
        auth(
            reply("/calls/transcript", json!({"callTranscripts":[]}))
                .post(json!({"filter":{"callIds":["1"]}})),
        ),
        auth(reply("/calls?cursor=next", json!({"calls":[row("2")]}))),
        origin("3"),
        auth(reply("/calls/1", json!({"call":null}))),
        auth(reply("/calls/1", json!({"call":row("2")}))),
        auth(reply("/calls/1", json!({"call":row("1")}))),
    ])
    .await;
    let c = Client::new("gong", &f.url, &creds).unwrap();
    let cursor = c.scan("calls", None).await.unwrap().next.unwrap();
    assert_eq!(
        c.scan("calls", Some(&cursor)).await,
        Err(Error::CursorExpired)
    );
    for err in [Error::Missing, Error::Denied, Error::CursorExpired] {
        assert_eq!(c.verify_record_departure("calls", "1").await, Err(err));
    }
}
