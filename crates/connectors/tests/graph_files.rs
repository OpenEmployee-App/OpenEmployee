mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::{Value, json};

fn fields(base: &str, path: &str, fields: &str) -> String {
    let q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("$select", fields)
        .finish();
    format!("{base}{path}?{q}")
}

#[tokio::test]
async fn graph_file_downloads_never_receive_the_bearer_or_bypass_item_rechecks() {
    for (provider, base) in [
        ("onedrive", "/v1.0/me/drive"),
        ("sharepoint", "/v1.0/sites/Acme/drive"),
    ] {
        let select =
            "id,name,eTag,file,parentReference,webUrl,lastModifiedDateTime,remoteItem,deleted";
        let item = fields(base, "/items/F", select);
        let signed = fields(
            base,
            "/items/F",
            &format!("{select},@microsoft.graph.downloadUrl"),
        );
        let list = fields(
            base,
            "/items/R/children",
            "id,file,parentReference,remoteItem,deleted",
        );
        let row = json!({"id":"F","name":"SOP","file":{"mimeType":"text/plain"},"parentReference":{"driveId":"D","id":"R"},
            "eTag":"v1","lastModifiedDateTime":"2026-07-01T08:45:00Z","webUrl":"https://acme.sharepoint.com/Shared/SOP"});
        let mut with_url = row.clone();
        with_url["@microsoft.graph.downloadUrl"] =
            "{{origin}}/temporary?authorization=one-use".into();
        let mut changed = row.clone();
        changed["eTag"] = "v2".into();
        let mut changed_type = row.clone();
        changed_type["file"]["mimeType"] = "text/csv".into();
        let mut changed_time = row.clone();
        changed_time["lastModifiedDateTime"] = "2026-07-01T08:46:00Z".into();
        let mut malicious = row.clone();
        malicious["@microsoft.graph.downloadUrl"] = "https://elsewhere.invalid/temporary".into();
        let mut moved = row.clone();
        moved["parentReference"]["id"] = "private".into();
        let download = || {
            reply("/temporary?authorization=one-use", Value::Null)
                .anonymous()
                .text("Check the schedule")
        };
        let f=fixture(vec![
            reply(&fields(base,"","id,name"),json!({"id":"D","name":"Office"})),
            reply(&fields(base,"/root","id,folder"),json!({"id":"R","folder":{}})),
            reply(&format!("{list}&%24top=4"),json!({"value":[row,{"id":"skip","remoteItem":{},"file":{"mimeType":"text/plain"}}]})),
            reply(&signed,with_url.clone()),download(),reply(&item,row.clone()),
            reply(&signed,with_url.clone()),download(),reply(&item,row.clone()),
            reply(&signed,with_url.clone()),download(),reply(&item,changed),
            reply(&signed,with_url.clone()),download(),reply(&item,changed_type),
            reply(&signed,with_url.clone()),download(),reply(&item,changed_time),
            reply(&signed,malicious),reply(&signed,moved),
        ]).await;
        let c = Client::new(provider, &format!("{}{base}", f.url), TOKEN).unwrap();
        let collection = c.discover(None).await.unwrap().items[0].id.clone();
        assert_eq!(collection, "D|R");
        let p = c.scan(&collection, None).await.unwrap();
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].text, "Check the schedule");
        assert!(!serde_json::to_string(&p).unwrap().contains("one-use"));
        assert_eq!(c.read(&collection, "F").await.unwrap(), p.items[0]);
        for _ in 0..3 {
            assert_eq!(c.read(&collection, "F").await, Err(Error::Unavailable));
        }
        assert_eq!(c.read(&collection, "F").await, Err(Error::Denied));
        assert_eq!(c.read(&collection, "F").await, Err(Error::Denied));
    }
}

#[tokio::test]
async fn graph_files_confirm_only_same_drive_moves_or_explicit_deletions() {
    for (provider, base) in [
        ("onedrive", "/v1.0/me/drive"),
        ("sharepoint", "/v1.0/sites/Acme/drive"),
    ] {
        let path = fields(base, "/items/F", "id,parentReference,deleted,remoteItem");
        let moved = json!({"id":"F","parentReference":{"driveId":"D","id":"archive"}});
        let deleted = json!({"id":"F","parentReference":{"driveId":"D"},"deleted":{}});
        let f = fixture(vec![
            reply(&path, moved.clone()),
            reply(&path, deleted),
            reply(
                &path,
                json!({"id":"F","parentReference":{"driveId":"D","id":"R"}}),
            ),
            reply(
                &path,
                json!({"id":"F","parentReference":{"driveId":"X","id":"archive"}}),
            ),
            reply(
                &path,
                json!({"id":"F","deleted":{},"parentReference":{"driveId":"X"}}),
            ),
            reply(
                &path,
                json!({"id":"F","remoteItem":{},"parentReference":{"driveId":"D","id":"archive"}}),
            ),
            reply(
                &path,
                json!({"id":"other","parentReference":{"driveId":"D","id":"archive"}}),
            ),
            reply(
                &path,
                json!({"id":"F","deleted":true,"parentReference":{"driveId":"D"}}),
            ),
            reply(
                &path,
                json!({"id":"F","parentReference":{"driveId":"D","id":"F"}}),
            ),
            reply(&path, json!({"id":"F","deleted":{}})),
            reply(
                &path,
                json!({"id":"F","error":{},"parentReference":{"driveId":"D","id":"archive"}}),
            ),
            reply(&path, moved).status(404),
        ])
        .await;
        let c = Client::new(provider, &format!("{}{base}", f.url), TOKEN).unwrap();
        for expected in [
            Ok(()),
            Ok(()),
            Err(Error::CursorExpired),
            Err(Error::Denied),
            Err(Error::Denied),
            Err(Error::Denied),
            Err(Error::Malformed),
            Err(Error::Malformed),
            Err(Error::Malformed),
            Err(Error::Malformed),
            Err(Error::Malformed),
            Err(Error::Missing),
        ] {
            assert_eq!(c.verify_graph_file_departure("D|R", "F").await, expected);
        }
    }
}

#[tokio::test]
async fn graph_children_refuse_failed_pages_and_stalled_continuations_before_download() {
    for (provider, base) in [
        ("onedrive", "/v1.0/me/drive"),
        ("sharepoint", "/v1.0/sites/Acme/drive"),
    ] {
        let path = fields(
            base,
            "/items/R/children",
            "id,file,parentReference,remoteItem,deleted",
        );
        let list = format!("{path}&%24top=4");
        let next = format!("{list}&%24skipToken=more%2B");
        let continuation = "{{origin}}".to_owned() + base + "/items/R/children?$skiptoken=more%2B";
        let row = json!({"id":"F","file":{"mimeType":"text/plain"},"parentReference":{"driveId":"D","id":"R"}});
        let f = fixture(vec![
            reply(&list, json!({"value":[],"error":{"code":"accessDenied"}})),
            reply(&list, json!({"value":[row,{"id":"gone","error":{}}]})),
            reply(&list, json!({"value":[row,row]})),
            reply(&next, json!({"value":[row],"@odata.nextLink":continuation})),
            reply(&next, json!({"value":[],"@odata.nextLink":"https://other.invalid/files?$skipToken=elsewhere"})),
        ]).await;
        let c = Client::new(provider, &format!("{}{base}", f.url), TOKEN).unwrap();
        for expected in [Error::Malformed, Error::Malformed, Error::CursorExpired] {
            assert_eq!(c.scan("D|R", None).await, Err(expected));
        }
        assert_eq!(
            c.scan("D|R", Some("more+")).await,
            Err(Error::CursorExpired)
        );
        assert_eq!(c.scan("D|R", Some("more+")).await, Err(Error::Malformed));
    }
}
