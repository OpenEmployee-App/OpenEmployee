use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn fireflies_holds_a_null_transcript_and_resets_on_rediscovery(pool: sqlx::PgPool) {
    let f = Fixture::for_source(pool, "fireflies", "U", "").await;
    let list = |present| {
        let rows = if present {
            json!([{"id":"M","title":"Terms","dateString":"2026-12-14T12:00:00Z","sentences":[{"start_time":0,"end_time":1,"text":"Terms"}]}])
        } else {
            json!([])
        };
        graph(
            "query Meetings($skip: Int!) { user { user_id } transcripts(limit: 4, skip: $skip) { id title dateString sentences { start_time end_time text } } }",
            json!({"skip":0}),
            json!({"user":{"user_id":"U"},"transcripts":rows}),
        )
    };
    let scope = |who, item| {
        graph(
            "query MeetingScope($id: String!) { user { user_id } transcript(id: $id) { id } }",
            json!({"id":"M"}),
            json!({"user":{"user_id":who},"transcript":item}),
        )
    };
    let before = f.step(vec![list(true)]).await;
    assert_eq!(before.indexed, 1);
    for (owner, row, reason) in [
        ("other", json!({"id":"M"}), "denied"),
        ("U", Value::Null, "missing"),
        ("U", json!({"id":"M"}), "cursor_expired"),
    ] {
        let held = f.step(vec![list(false), scope(owner, row)]).await;
        assert_eq!(
            (held.state.as_str(), held.indexed, held.removed),
            (reason, 1, 0)
        );
        assert_eq!(held.completed_at, before.completed_at);
    }
    assert_eq!(f.step(vec![list(true)]).await.state, "current");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn gong_requires_proof_beyond_a_partial_transcript_batch(pool: sqlx::PgPool) {
    let f = Fixture::for_source(pool, "gong", "calls", "").await;
    let call = json!({"id":"1","title":"Budget","started":"2026-12-14T12:00:00Z"});
    let list = || get_reply("/calls", json!({"calls":[call]}));
    let transcripts = |present| {
        let rows = if present {
            json!([{"callId":"1","transcript":[{"sentences":[{"start":2,"end":80,"text":"Budget"}]}]}])
        } else {
            json!([])
        };
        Reply {
            path: "/calls/transcript".into(),
            request: Some(json!({"filter":{"callIds":["1"]}})),
            body: json!({"callTranscripts":rows}),
        }
    };
    let before = f.step(vec![list(), transcripts(true)]).await;
    assert_eq!(before.indexed, 1);
    for (row, reason) in [
        (Value::Null, "missing"),
        (json!({"id":"1"}), "cursor_expired"),
    ] {
        let held = f
            .step(vec![
                list(),
                transcripts(false),
                get_reply("/calls/1", json!({"call":row})),
            ])
            .await;
        assert_eq!(
            (held.state.as_str(), held.indexed, held.removed),
            (reason, 1, 0)
        );
        assert_eq!(held.completed_at, before.completed_at);
    }
    assert_eq!(
        f.step(vec![list(), transcripts(true)]).await.state,
        "current"
    );
}

fn inventory(page: usize, count: usize) -> Reply {
    let start = page * 4;
    let rows=(start..count.min(start+4)).map(|n|json!({"host_id":"U","uuid":occurrence(n),"recording_files":[{"file_type":"TRANSCRIPT","status":"completed"}]})).collect::<Vec<_>>();
    let mut path = String::from("/v2/users/me/recordings?page_size=4");
    if page > 0 {
        path.push_str(&format!("&next_page_token={page}"));
    }
    let next = if start + 4 < count {
        (page + 1).to_string()
    } else {
        String::new()
    };
    get_reply(path, json!({"meetings":rows,"next_page_token":next}))
}

fn occurrence(n: usize) -> String {
    // Prefix-ordered base64 IDs keep the fixture independent of DB collation.
    "ABC".repeat(n + 1)
}

fn metadata(n: usize, reason: Option<&str>) -> Reply {
    let id = occurrence(n);
    let body = if let Some(reason) = reason {
        json!({"meeting_id":id,"host_id":"U","can_download":false,"download_restriction_reason":reason})
    } else {
        json!({"meeting_id":id,"host_id":"U","meeting_topic":"Terms","can_download":true,"transcript_created_time":"2026-12-15T12:30:00Z","download_url":"fixture"})
    };
    get_reply(format!("/v2/meetings/{id}/transcript"), body)
}

fn batch(page: usize, count: usize) -> Vec<Reply> {
    let mut replies = vec![inventory(page, count)];
    if page > 0 {
        replies.push(inventory(page - 1, count));
    }
    replies.push(get_reply("/v2/users/me", json!({"id":"U"})));
    for n in page * 4..count.min(page * 4 + 4) {
        replies.extend([
            metadata(n, None),
            get_reply("/rec/meeting/transcript/download/code", json!("Decision")),
            metadata(n, None),
        ]);
    }
    replies
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn zoom_verifies_trash_in_batches_and_holds_window_omissions(pool: sqlx::PgPool) {
    let f = Fixture::for_source(pool, "zoom", "U", "/v2").await;
    for page in 0..3 {
        assert_eq!(f.step(batch(page, 16)).await.pages, page as i32 + 1);
    }
    let before = f.step(batch(3, 16)).await;
    assert_eq!((before.state.as_str(), before.indexed), ("current", 16));
    assert_eq!(f.step(batch(0, 8)).await.pages, 1);
    for (reason, outcome) in [
        (Some("NOT_READY"), "unavailable"),
        (Some("NO_TRANSCRIPT_DATA"), "missing"),
        (None, "cursor_expired"),
    ] {
        let mut calls = batch(1, 8);
        calls.push(metadata(8, reason));
        let status = f.step(calls).await;
        assert_eq!(
            (status.state.as_str(), status.indexed, status.removed),
            (outcome, 16, 0)
        );
        assert_eq!(status.completed_at, before.completed_at);
    }
    assert_eq!(f.step(batch(0, 8)).await.pages, 1);
    let trashed = |n| metadata(n, Some("DELETED_OR_TRASHED"));
    let mut calls = batch(1, 8);
    calls.extend((8..15).map(trashed));
    assert_eq!(calls.len(), 22);
    let pending = f.step(calls).await;
    assert_eq!(
        (
            pending.state.as_str(),
            pending.removed,
            pending.pending_recheck
        ),
        ("scanning", 7, Some(1))
    );
    assert_eq!(pending.completed_at, before.completed_at);
    let done = f.step(vec![trashed(15)]).await;
    assert_eq!(
        (done.state.as_str(), done.removed, done.indexed),
        ("current", 8, 8)
    );
}
