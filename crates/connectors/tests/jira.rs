mod common;
use common::*;
use openemployee_connectors::{Access, Client, Error};
use serde_json::json;

#[tokio::test]
async fn cloud_search_is_project_bound_and_extracts_only_visible_adf_text() {
    let project = json!({"id":"100","name":"Operations"});
    let issue = json!({"id":"200","key":"OPS-20","fields":{"project":project,"summary":"Cutover",
    "updated":"2026-06-22T09:23:45.000+0200","description":{"type":"doc","version":1,"content":[
        {"type":"paragraph","content":[{"type":"text","text":"First line","marks":[{"type":"link","attrs":{"href":"hidden"}}]}]},
        {"type":"paragraph","content":[{"type":"text","text":"Second line"}]}
    ]}}});
    let mut other = issue.clone();
    other["fields"]["project"]["id"] = "200".into();
    let search = json!({"fields":["summary","description","updated","project"],"maxResults":50,
        "jql":"project = 100 AND (summary ~ \"cutover\" OR description ~ \"cutover\") ORDER BY id ASC"});
    let mut more = search.clone();
    more["nextPageToken"] = "opaque+/".into();
    let mut scan = search.clone();
    scan["jql"] = "project = 100 ORDER BY id ASC".into();
    let f = fixture(vec![
        reply(
            "/site/rest/api/3/project/search?startAt=0&maxResults=50",
            json!({"startAt":0,"total":1,"values":[project]}),
        ),
        reply(
            "/site/rest/api/3/search/jql",
            json!({"issues":[issue],"isLast":true}),
        )
        .post(scan),
        reply(
            "/site/rest/api/3/search/jql",
            json!({"issues":[issue],"nextPageToken":"opaque+/","isLast":false}),
        )
        .post(search),
        reply(
            "/site/rest/api/3/search/jql",
            json!({"issues":[],"isLast":true}),
        )
        .post(more),
        reply(
            "/site/rest/api/3/issue/200?fields=summary%2Cdescription%2Cupdated%2Cproject",
            issue,
        ),
        reply(
            "/site/rest/api/3/issue/200?fields=summary%2Cdescription%2Cupdated%2Cproject",
            other,
        ),
    ])
    .await;
    let c = Client::new("jira.cloud", &format!("{}/site", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "100");
    assert_eq!(
        c.scan("100 OR project = 200", None).await,
        Err(Error::InvalidInput)
    );
    assert_eq!(
        c.search("100", "ok\" OR project = 200", None).await,
        Err(Error::InvalidInput)
    );
    let scan = c.scan("100", None).await.unwrap();
    assert!(scan.next.is_none());
    let page = c.search("100", "cutover", None).await.unwrap();
    assert_eq!(scan.items, page.items);
    assert_eq!(page.items[0].text, "First line\nSecond line");
    assert_eq!(page.items[0].access, Access::Revalidate);
    assert!(
        c.search("100", "cutover", page.next.as_deref())
            .await
            .unwrap()
            .next
            .is_none()
    );
    assert_eq!(c.read("100", "200").await.unwrap(), page.items[0]);
    assert_eq!(c.read("100", "200").await, Err(Error::Denied));
}

#[tokio::test]
async fn data_center_reconciles_server_offsets_and_fails_on_stalled_page() {
    let issue = json!({"id":"507","key":"OPS-21","fields":{"project":{"id":"60"},"summary":"Cutover",
        "updated":"2026-06-22T09:23:45.000+0000","description":"h1. Check signoff"}});
    let request = |start| {
        json!({"fields":["summary","description","updated","project"],"startAt":start,
        "maxResults":50,"jql":"project = 60 ORDER BY id ASC"})
    };
    let mut search = request(0);
    search["jql"] =
        r#"project = 60 AND (summary ~ "cutover" OR description ~ "cutover") ORDER BY id ASC"#
            .into();
    let f = fixture(vec![
        reply(
            "/rest/api/2/project",
            json!([{"id":"60","name":"Operations"}]),
        ),
        reply(
            "/rest/api/2/search",
            json!({"issues":[issue],"startAt":0,"total":4}),
        )
        .post(request(0)),
        reply(
            "/rest/api/2/search",
            json!({"issues":[],"startAt":1,"total":4}),
        )
        .post(request(1)),
        reply(
            "/rest/api/2/search",
            json!({"issues":[issue],"startAt":0,"total":1}),
        )
        .post(search),
        reply(
            "/rest/api/2/issue/507?fields=summary%2Cdescription%2Cupdated%2Cproject",
            issue,
        ),
    ])
    .await;
    let c = Client::new("jira.data_center", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "60");
    let page = c.scan("60", None).await.unwrap();
    assert_eq!(page.next.as_deref(), Some("1"));
    assert_eq!(
        c.scan("60", page.next.as_deref()).await,
        Err(Error::Malformed)
    );
    let filtered = c.search("60", "cutover", None).await.unwrap();
    assert!(filtered.next.is_none());
    assert_eq!(filtered.items, page.items);
    assert_eq!(c.read("60", "507").await.unwrap().text, "h1. Check signoff");
}

#[tokio::test]
async fn cloud_rejects_partial_results_and_only_resets_a_rejected_continuation() {
    let path = "/rest/api/3/search/jql";
    let request = json!({"fields":["summary","description","updated","project"],"maxResults":50,
        "jql":"project = 7 ORDER BY id ASC","nextPageToken":"opaque+"});
    let partial = [
        json!({"issues":[]}),
        json!({"issues":[],"isLast":"true"}),
        json!({"issues":[],"isLast":false}),
        json!({"issues":[],"isLast":true,"nextPageToken":"more"}),
        json!({"issues":[],"isLast":true,"warningMessages":["some issues unavailable"]}),
        json!({"issues":[],"isLast":true,"errors":{"jql":"not all queries succeeded"}}),
        json!({"issues":[],"isLast":true,"errorMessages":["failed"]}),
    ];
    let mut exchanges: Vec<_> = partial
        .iter()
        .map(|v| reply(path, v.clone()).post(request.clone()))
        .collect();
    exchanges.extend([
        reply(path, json!({"errors":{"jql":"bad project"}}))
            .status(400)
            .post(request.clone()),
        reply(path, json!({"errors":{"nextPageToken":"invalid"}}))
            .status(400)
            .post(request.clone()),
        reply(
            path,
            json!({"issues":[],"isLast":false,"nextPageToken":"opaque+"}),
        )
        .post(request.clone()),
        reply(
            path,
            json!({"issues":[],"isLast":true,"warningMessages":[],"errorMessages":[],"errors":{}}),
        )
        .post(request),
    ]);
    let f = fixture(exchanges).await;
    let c = Client::new("jira.cloud", &f.url, TOKEN).unwrap();
    let page = || c.scan("7", Some("opaque+"));
    for _ in 0..=partial.len() {
        assert_eq!(page().await, Err(Error::Malformed));
    }
    assert_eq!(page().await, Err(Error::CursorExpired));
    assert_eq!(page().await, Err(Error::CursorExpired));
    assert!(page().await.unwrap().next.is_none());
}

#[tokio::test]
async fn data_center_rejects_inconsistent_offsets_totals_and_duplicate_issues() {
    let path = "/rest/api/2/search";
    let request = json!({"fields":["summary","description","updated","project"],"maxResults":50,
        "jql":"project = 7 ORDER BY id ASC","startAt":10});
    let issue = json!({"id":"10","key":"OPS-10","fields":{"project":{"id":"7"},"summary":"Cutover",
        "updated":"2026-06-22T09:23:45.000+0000","description":null}});
    let mut previous = issue.clone();
    previous["id"] = "9".into();
    let partial = [
        json!({"startAt":0,"total":0,"issues":[]}),
        json!({"startAt":10,"total":10,"issues":[issue]}),
        json!({"startAt":10,"total":12,"issues":[issue,issue]}),
        json!({"startAt":10,"total":12,"issues":[issue,previous]}),
        json!({"startAt":10,"maxResults":1,"total":12,"issues":[previous,issue]}),
        json!({"startAt":10,"total":11,"issues":[issue],"errorMessages":["access changed"]}),
    ];
    let mut exchanges: Vec<_> = partial
        .iter()
        .map(|v| reply(path, v.clone()).post(request.clone()))
        .collect();
    exchanges.extend([
        reply(path, json!({"startAt":10,"total":9,"issues":[]})).post(request.clone()),
        reply(
            path,
            json!({"startAt":10,"total":12,"issues":[previous,issue]}),
        )
        .post(request),
    ]);
    let f = fixture(exchanges).await;
    let c = Client::new("jira.data_center", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("7", Some("+10")).await, Err(Error::InvalidInput));
    assert_eq!(c.scan("7", Some("010")).await, Err(Error::InvalidInput));
    let page = || c.scan("7", Some("10"));
    for _ in 0..partial.len() {
        assert_eq!(page().await, Err(Error::Malformed));
    }
    assert_eq!(page().await, Err(Error::CursorExpired));
    assert_eq!(page().await.unwrap().items.len(), 2);
}

#[tokio::test]
async fn a_project_move_requires_positive_evidence_for_the_exact_issue_on_both_apis() {
    for (provider, version) in [("jira.cloud", "3"), ("jira.data_center", "2")] {
        let path = format!("/site/rest/api/{version}/issue/10?fields=project");
        let movement = json!({"id":"10","fields":{"project":{"id":"8"}}});
        let mut mixed = movement.clone();
        mixed["errorMessages"] = json!(["partial response"]);
        let f = fixture(vec![
            reply(&path, json!({"id":"11","fields":{"project":{"id":"8"}}})),
            reply(&path, json!({"id":"10","fields":{"project":{"id":"07"}}})),
            reply(&path, mixed),
            reply(&path, json!({})).status(404),
            reply(&path, json!({})).status(403),
            reply(&path, json!({"id":"10","fields":{"project":{"id":"7"}}})),
            reply(&path, movement),
        ])
        .await;
        let c = Client::new(provider, &format!("{}/site", f.url), TOKEN).unwrap();
        assert_eq!(
            c.verify_jira_departure("07", "10").await,
            Err(Error::InvalidInput)
        );
        assert_eq!(
            c.verify_jira_departure("7", "OPS-10").await,
            Err(Error::InvalidInput)
        );
        let check = || c.verify_jira_departure("7", "10");
        for _ in 0..3 {
            assert_eq!(check().await, Err(Error::Malformed));
        }
        assert_eq!(check().await, Err(Error::Missing));
        assert_eq!(check().await, Err(Error::Denied));
        assert_eq!(check().await, Err(Error::CursorExpired));
        assert_eq!(check().await, Ok(()));
    }
}
