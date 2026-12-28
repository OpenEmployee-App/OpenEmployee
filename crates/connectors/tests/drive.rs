mod common;
use common::*;
use openemployee_connectors::{Access, Client, Error};
use serde_json::{Value, json};

const FIELDS: &str =
    "id,name,mimeType,parents,version,modifiedTime,capabilities(canDownload),trashed,webViewLink";
const FILTER: &str = "'Folder1' in parents and trashed = false and (mimeType = 'application/vnd.google-apps.document' or mimeType = 'text/plain' or mimeType = 'text/markdown' or mimeType = 'text/csv' or mimeType = 'application/json')";

fn list_path(q: &str, fields: &str, size: &str) -> String {
    let mut url = url::Url::parse("https://drive.example.com/drive/v3/files").unwrap();
    url.query_pairs_mut()
        .append_pair("q", q)
        .append_pair(
            "fields",
            &format!("nextPageToken,incompleteSearch,files({fields})"),
        )
        .append_pair("pageSize", size)
        .append_pair("supportsAllDrives", "true")
        .append_pair("includeItemsFromAllDrives", "true");
    format!("{}?{}", url.path(), url.query().unwrap())
}

fn fields_path() -> String {
    let fields = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("fields", FIELDS)
        .finish();
    format!("/drive/v3/files/F1?{fields}&supportsAllDrives=true")
}

fn file(mime: &str) -> Value {
    json!({"id":"F1","name":"Billing SOP","version":"89","modifiedTime":"2026-02-21T01:00:00Z",
        "mimeType":mime,"trashed":false,"parents":["Folder1"],"capabilities":{"canDownload":true}})
}

#[tokio::test]
async fn drive_media_needs_a_separate_download_and_matching_proof_on_both_sides() {
    use sha2::{Digest, Sha256};
    let fields = "id,name,mimeType,parents,version,modifiedTime,capabilities(canDownload),trashed,size,sha256Checksum";
    let query = format!(
        "{} or mimeType = 'image/png' or mimeType = 'image/jpeg' or mimeType = 'audio/wav' or mimeType = 'audio/x-wav' or mimeType = 'audio/flac' or mimeType = 'audio/mpeg' or mimeType = 'audio/ogg' or mimeType = 'video/webm' or mimeType = 'video/mp4')",
        &FILTER[..FILTER.len() - 1]
    );
    let metadata = format!(
        "/drive/v3/files/F1?{}&supportsAllDrives=true",
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair("fields", fields)
            .finish()
    );
    let body = "/drive/v3/files/F1?alt=media&supportsAllDrives=true";
    let mut clip = file("audio/wav");
    clip["name"] = "Audio note.wav".into();
    clip["size"] = "4".into();
    clip["sha256Checksum"] = hex::encode(Sha256::digest(b"RIFF")).into();
    let mut moved = clip.clone();
    moved["parents"] = json!(["Elsewhere"]);
    let mut changed = clip.clone();
    changed["version"] = "90".into();
    let mut denied = clip.clone();
    denied["capabilities"]["canDownload"] = false.into();
    let f = fixture(vec![
        reply(
            &list_path(&query, fields, "4"),
            json!({"files":[clip.clone()]}),
        ),
        reply(&metadata, clip.clone()),
        reply(&metadata, denied),
        reply(&metadata, changed.clone()),
        reply(&metadata, clip.clone()),
        reply(body, Value::Null).text("RIFF"),
        reply(&metadata, moved),
        reply(&metadata, clip.clone()),
        reply(body, Value::Null).text("RIFF"),
        reply(&metadata, changed),
        reply(&metadata, clip.clone()),
        reply(body, Value::Null).text("fake"),
        reply(&metadata, clip.clone()),
        reply(body, Value::Null).text("RIFF"),
        reply(&metadata, clip),
    ])
    .await;
    let client = Client::new("google.drive", &format!("{}/drive/v3", f.url), TOKEN).unwrap();
    let page = client.scan_drive_with_media("Folder1", None).await.unwrap();
    let selected = client.drive_media("Folder1", "F1").await.unwrap();
    assert_eq!(page.items[0].document, selected.document);
    assert_eq!(
        selected.document.url.as_deref(),
        Some("https://drive.google.com/file/d/F1/view")
    );
    assert!(!selected.document.text.contains("RIFF"));
    for err in [
        Error::Denied,
        Error::Unavailable,
        Error::Denied,
        Error::Unavailable,
        Error::Unavailable,
    ] {
        assert_eq!(client.download_drive_media(&selected).await, Err(err));
    }
    assert_eq!(
        client.download_drive_media(&selected).await.unwrap(),
        b"RIFF"
    );
}

#[tokio::test]
async fn only_a_rejected_continuation_resets_a_drive_listing() {
    let initial = list_path(
        "trashed = false and mimeType = 'application/vnd.google-apps.folder'",
        "id,name",
        "50",
    );
    let next = format!("{initial}&pageToken=old");
    let invalid = |location: &str| {
        json!({"error":{"code":400,"errors":[
            {"reason":"invalid","locationType":"parameter","location":location}
        ]}})
    };
    let requests = vec![
        reply(&initial, invalid("pageToken")).status(400),
        reply(&next, invalid("q")).status(400),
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
        reply(&next, json!({"files":[],"nextPageToken":"old"})),
    ];
    let f = fixture(requests).await;
    let client = Client::new("google.drive", &format!("{}/drive/v3", f.url), TOKEN).unwrap();
    assert_eq!(client.discover(None).await, Err(Error::Malformed));
    for expected in [
        Error::Malformed,
        Error::Malformed,
        Error::Denied,
        Error::CursorExpired,
        Error::CursorExpired,
        Error::CursorExpired,
    ] {
        assert_eq!(client.discover(Some("old")).await, Err(expected));
    }
}

#[tokio::test]
async fn discover_scan_and_search_with_bound_drive_filter_and_export() {
    let docs = file("application/vnd.google-apps.document");
    let query = FILTER;
    let search = format!("{query} and fullText contains 'Acme\\'s invoice'");
    let f = fixture(vec![
        reply(
            &list_path(
                "trashed = false and mimeType = 'application/vnd.google-apps.folder'",
                "id,name",
                "50",
            ),
            json!({"files":[{"id":"Folder1","name":"Billing"}]}),
        ),
        reply(
            &list_path(query, FIELDS, "4"),
            json!({"files":[docs],"nextPageToken":"abc=[]"}),
        ),
        reply(
            "/drive/v3/files/F1/export?mimeType=text%2Fplain",
            Value::Null,
        )
        .text("Check the invoice."),
        reply(&fields_path(), docs.clone()),
        reply(
            &format!("{}&pageToken=abc%3D%5B%5D", list_path(query, FIELDS, "4")),
            json!({"files":[],"incompleteSearch":true}),
        ),
        reply(
            &list_path(&search, FIELDS, "4"),
            json!({"files":[],"nextPageToken":"follow+"}),
        ),
        reply(
            &format!("{}&pageToken=follow%2B", list_path(&search, FIELDS, "4")),
            json!({"files":[docs]}),
        ),
        reply(
            "/drive/v3/files/F1/export?mimeType=text%2Fplain",
            Value::Null,
        )
        .text("Check the invoice."),
        reply(&fields_path(), docs),
    ])
    .await;
    let c = Client::new("google.drive", &format!("{}/drive/v3", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "Folder1");
    assert_eq!(
        c.scan("Folder1' or trashed=true", None).await,
        Err(Error::InvalidInput)
    );
    let page = c.scan("Folder1", None).await.unwrap();
    assert_eq!(page.items[0].text, "Check the invoice.");
    assert_eq!(page.items[0].access, Access::Revalidate);
    assert_eq!(
        c.scan("Folder1", page.next.as_deref()).await,
        Err(Error::Unavailable)
    );
    let first = c.search("Folder1", "Acme's invoice", None).await.unwrap();
    assert!(first.items.is_empty());
    assert_eq!(first.next.as_deref(), Some("follow+"));
    let found = c
        .search("Folder1", "Acme's invoice", first.next.as_deref())
        .await
        .unwrap();
    assert_eq!(found.items, page.items);
    assert!(found.next.is_none());
}

#[tokio::test]
async fn reject_contradictory_or_duplicate_drive_pages_before_download() {
    let row = file("text/plain");
    let initial = list_path(FILTER, FIELDS, "4");
    let next = format!("{initial}&pageToken=tail");
    let f = fixture(vec![
        reply(&initial, json!({"files":[],"error":{"code":429}})),
        reply(&initial, json!({"files":[row],"errors":[{}]})),
        reply(&initial, json!({"files":[row,{"id":"F2","error":{}}]})),
        reply(&initial, json!({"files":[row,{"id":"not/an/id"}]})),
        reply(&initial, json!({"files":[row,row]})),
        reply(&next, json!({"files":[row,row]})),
    ])
    .await;
    let client = Client::new("google.drive", &format!("{}/drive/v3", f.url), TOKEN).unwrap();
    for _ in 0..5 {
        assert_eq!(client.scan("Folder1", None).await, Err(Error::Malformed));
    }
    assert_eq!(
        client.scan("Folder1", Some("tail")).await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn only_authoritative_metadata_can_confirm_a_drive_departure() {
    let mut locked = file("text/plain");
    locked["capabilities"]["canDownload"] = false.into();
    let requests = [
        (file("text/plain"), 200, Err(Error::CursorExpired)),
        (locked, 200, Err(Error::Denied)),
        (json!({}), 403, Err(Error::Denied)),
        (json!({}), 404, Err(Error::Missing)),
        (
            json!({"id":"F2","trashed":true}),
            200,
            Err(Error::Malformed),
        ),
        (
            json!({"id":"F1","trashed":true,"error":{}}),
            200,
            Err(Error::Malformed),
        ),
        (
            json!({"id":"F1","trashed":false}),
            200,
            Err(Error::Malformed),
        ),
        (
            json!({"id":"F1","trashed":false,"parents":[]}),
            200,
            Err(Error::Malformed),
        ),
        (
            json!({"id":"F1","trashed":false,"parents":["Folder1","Folder2"]}),
            200,
            Err(Error::Malformed),
        ),
        (
            json!({"id":"F1","trashed":false,"parents":["Other/Folder"]}),
            200,
            Err(Error::Malformed),
        ),
        (
            json!({"id":"F1","trashed":false,"parents":["Folder2"]}),
            200,
            Ok(()),
        ),
        (json!({"id":"F1","trashed":true}), 200, Ok(())),
    ];
    let f = fixture(
        requests
            .iter()
            .map(|(body, status, _)| reply(&fields_path(), body.clone()).status(*status))
            .collect(),
    )
    .await;
    let client = Client::new("google.drive", &format!("{}/drive/v3", f.url), TOKEN).unwrap();
    for (_, _, expected) in requests {
        assert_eq!(
            client.verify_drive_departure("Folder1", "F1").await,
            expected
        );
    }
}

#[tokio::test]
async fn changed_or_moved_during_download_never_returns_stale_bytes() {
    let row = file("text/plain");
    let mut revoked = row.clone();
    revoked["capabilities"]["canDownload"] = false.into();
    let mut moved = row.clone();
    moved["parents"] = json!(["OtherFolder"]);
    let mut changed = row.clone();
    changed["version"] = "90".into();
    let mut replies = vec![reply(&fields_path(), revoked.clone())];
    for current in [moved, changed, revoked, row.clone()] {
        replies.push(reply(&fields_path(), row.clone()));
        replies.push(
            reply(
                "/drive/v3/files/F1?alt=media&supportsAllDrives=true",
                Value::Null,
            )
            .text("Company policy"),
        );
        replies.push(reply(&fields_path(), current));
    }
    let f = fixture(replies).await;
    let c = Client::new("google.drive", &format!("{}/drive/v3", f.url), TOKEN).unwrap();
    for error in [
        Error::Denied,
        Error::Denied,
        Error::Unavailable,
        Error::Denied,
    ] {
        assert_eq!(c.read("Folder1", "F1").await, Err(error));
    }
    assert_eq!(
        c.read("Folder1", "F1").await.unwrap().text,
        "Company policy"
    );
}
