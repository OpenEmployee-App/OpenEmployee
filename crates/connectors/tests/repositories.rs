mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn gitlab_issue_iids_are_local_to_project() {
    let row = json!({"id":4128,"iid":8,"project_id":42,"title":"Release","description":"Check signoff","state":"opened","updated_at":"2026-04-19T10:01:23Z"});
    let mut other = row.clone();
    other["project_id"] = 23.into();
    let f=fixture(vec![
        reply("/api/v4/projects?membership=true&simple=true&order_by=id&sort=asc&per_page=50&page=1",
            json!([{"id":42,"name_with_namespace":"Acme / App"}])),
        reply("/api/v4/projects/42/issues?scope=all&order_by=created_at&sort=asc&per_page=50&page=1",json!([row])),
        reply("/api/v4/projects/42/issues?scope=all&order_by=created_at&sort=asc&per_page=50&search=release&in=title%2Cdescription&page=1",json!([row])),
        reply("/api/v4/projects/42/issues/8",row),
        reply("/api/v4/projects/42/issues/8",other),
    ]).await;
    let c = Client::new("gitlab", &format!("{}/api/v4", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "42");
    let scan = c.scan("42", None).await.unwrap();
    let p = c.search("42", "release", None).await.unwrap();
    assert_eq!(p.items, scan.items);
    assert_eq!(p.items[0].title, "#8 Release");
    assert_eq!(c.read("42", "8").await.unwrap(), p.items[0]);
    assert_eq!(c.read("42", "8").await, Err(Error::Denied));
}

#[tokio::test]
async fn gitlab_short_pages_require_complete_consistent_headers() {
    let path =
        "/api/v4/projects/42/issues?scope=all&order_by=created_at&sort=asc&per_page=50&page=1";
    let page = || {
        reply(
            path,
            json!([{"id":4128,"iid":8,"project_id":42,"title":"Release","description":"Check","state":"opened","updated_at":"2026-04-19T10:01:23Z"}]),
        )
    };
    let f = fixture(vec![
        page().header("x-next-page", "2"),
        page().header("link", "</api/v4/projects/42/issues?page=2>; rel=\"next\""),
        page()
            .header("x-next-page", "")
            .header("link", "</api/v4/projects/42/issues?page=2>; rel=\"next\""),
        page().header("x-next-page", "2").header("x-next-page", "2"),
        page().header("x-next-page", "4"),
        page().header("link", "</api/v4/projects/7/issues?page=2>; rel=\"next\""),
    ])
    .await;
    let c = Client::new("gitlab", &format!("{}/api/v4", f.url), TOKEN).unwrap();
    for _ in 0..2 {
        assert!(c.scan("42", None).await.unwrap().next.is_some());
    }
    for _ in 0..4 {
        assert_eq!(c.scan("42", None).await, Err(Error::Malformed));
    }
}

#[tokio::test]
async fn gitlab_accepts_stable_defaults_in_issue_continuation_links() {
    let path =
        "/api/v4/projects/42/issues?scope=all&order_by=created_at&sort=asc&per_page=50&page=1";
    let row = json!({"id":4128,"iid":8,"project_id":42,"title":"Release","description":"Check",
        "state":"opened","updated_at":"2026-04-19T10:01:23Z"});
    let first_page = || {
        reply(path, json!([row])).header("x-next-page", "2").header(
            "link",
            "</api/v4/projects/42/issues?id=42&order_by=created_at&page=2&per_page=50&scope=all&sort=asc&state=all&with_labels_details=false>; rel=\"next\"",
        )
    };
    let mut second = row.clone();
    second["id"] = 4129.into();
    second["iid"] = 9.into();
    let f = fixture(vec![
        first_page(),
        reply(
            "/api/v4/projects/42/issues?scope=all&order_by=created_at&sort=asc&per_page=50&page=2",
            json!([second]),
        )
        .header("x-next-page", ""),
        first_page(),
    ])
    .await;
    let c = Client::new("gitlab", &format!("{}/api/v4", f.url), TOKEN).unwrap();
    let first = c.scan("42", None).await.unwrap();
    assert!(first.next.is_some());
    let last = c.scan("42", first.next.as_deref()).await.unwrap();
    assert_eq!(last.items[0].id, "9");
    assert!(last.next.is_none());
}

#[tokio::test]
async fn gitlab_accepts_stable_defaults_in_project_continuation_links() {
    let path =
        "/api/v4/projects?membership=true&simple=true&order_by=id&sort=asc&per_page=50&page=1";
    let first = json!({"id":42,"name_with_namespace":"Acme / App"});
    let second = json!({"id":43,"name_with_namespace":"Acme / Docs"});
    let f = fixture(vec![
        reply(path, json!([first])).header("x-next-page", "2").header(
            "link",
            "</api/v4/projects?imported=false&membership=true&order_by=id&owned=false&page=2&per_page=50&simple=true&sort=asc&starred=false&statistics=false&with_custom_attributes=false&with_issues_enabled=false&with_merge_requests_enabled=false>; rel=\"next\"",
        ),
        reply(
            "/api/v4/projects?membership=true&simple=true&order_by=id&sort=asc&per_page=50&page=2",
            json!([second]),
        )
        .header("x-next-page", ""),
    ])
    .await;
    let c = Client::new("gitlab", &format!("{}/api/v4", f.url), TOKEN).unwrap();
    let first_page = c.discover(None).await.unwrap();
    assert_eq!(first_page.next.as_deref(), Some("2"));
    let second_page = c.discover(first_page.next.as_deref()).await.unwrap();
    assert_eq!(second_page.items[0].id, "43");
    assert!(second_page.next.is_none());
}

#[tokio::test]
async fn gitlab_rejects_changed_or_ambiguous_pagination_defaults() {
    let issues =
        "/api/v4/projects/42/issues?scope=all&order_by=created_at&sort=asc&per_page=50&page=1";
    let projects =
        "/api/v4/projects?membership=true&simple=true&order_by=id&sort=asc&per_page=50&page=1";
    let issue_links = [
        "</api/v4/projects/42/issues?page=2&id=7>; rel=next",
        "</api/v4/projects/42/issues?page=2&id=42&id=42>; rel=next",
        "</api/v4/projects/42/issues?page=2&state=opened>; rel=next",
        "</api/v4/projects/42/issues?page=2&with_labels_details=true>; rel=next",
        "</api/v4/projects/42/issues?page=2&owned=false>; rel=next",
    ];
    let project_links = [
        "</api/v4/projects?page=2&membership=false>; rel=next",
        "</api/v4/projects?page=2&owned=true>; rel=next",
        "</api/v4/projects?page=2&with_custom_attributes=true>; rel=next",
        "</api/v4/projects?page=2&state=all>; rel=next",
    ];
    let responses = issue_links
        .iter()
        .map(|link| reply(issues, json!([])).header("link", link))
        .chain(
            project_links
                .iter()
                .map(|link| reply(projects, json!([])).header("link", link)),
        )
        .collect();
    let f = fixture(responses).await;
    let c = Client::new("gitlab", &format!("{}/api/v4", f.url), TOKEN).unwrap();
    for _ in issue_links {
        assert_eq!(c.scan("42", None).await, Err(Error::Malformed));
    }
    for _ in project_links {
        assert_eq!(c.discover(None).await, Err(Error::Malformed));
    }
}

#[tokio::test]
async fn gitlab_a_move_stub_cannot_share_an_iid_with_an_active_row() {
    let row = json!({"id":401,"iid":8,"project_id":42,"title":"Release","description":null,
        "state":"opened","updated_at":"2026-04-19T10:01:23Z"});
    let moved = json!({"id":402,"iid":8,"project_id":42,"moved_to_id":550});
    let f = fixture(vec![
        reply(
            "/api/v4/projects/42/issues?scope=all&order_by=created_at&sort=asc&per_page=50&page=1",
            json!([row, moved]),
        ),
        reply("/api/v4/projects/42/issues/8", moved),
    ])
    .await;
    let c = Client::new("gitlab", &format!("{}/api/v4", f.url), TOKEN).unwrap();
    assert_eq!(c.scan("42", None).await, Err(Error::Malformed));
    assert_eq!(c.read("42", "8").await, Err(Error::Missing));
}

#[tokio::test]
async fn bitbucket_never_accepts_changed_filters_or_a_truncated_result_count() {
    let repo = "/2.0/repositories/acme/app";
    let page = format!(
        "{repo}/pullrequests?state=OPEN&state=MERGED&state=DECLINED&state=SUPERSEDED&pagelen=25&page=1"
    );
    let f=fixture(vec![
        reply(&page,json!({"values":[],"next":"{{origin}}/2.0/repositories/acme/app/pullrequests?page=2&state=OPEN"})),
        reply(&page,json!({"values":[],"next":"{{origin}}/2.0/repositories/acme/app/pullrequests?page=2&pagelen=99"})),
        reply(&page,json!({"values":[],"next":"{{origin}}/2.0/repositories/acme/app/pullrequests?page=2&q=unrelated"})),
        reply(&page,json!({"values":[],"size":12,"pagelen":25,"page":1})),
        reply(&page,json!({"values":[],"page":2})),
        reply(&page,json!({"values":[],"error":{"message":"partial"}})),
    ]).await;
    let c = Client::new("bitbucket", &format!("{}{repo}", f.url), TOKEN).unwrap();
    for _ in 0..6 {
        assert_eq!(
            c.scan("{20000000-0000-4000-8000-000000000001}", None).await,
            Err(Error::Malformed)
        );
    }
}

#[tokio::test]
async fn bitbucket_fork_cannot_substitute_source_for_destination() {
    let repo = "/2.0/repositories/acme/app";
    let row = json!({"id":7,"title":"Implement","description":"PR summary","state":"OPEN",
        "updated_on":"2026-08-17T12:00:00+00:00","destination":{"repository":{"uuid":"{20000000-0000-4000-8000-000000000001}"}},"source":{"repository":{"uuid":"{20000000-0000-4000-8000-000000000002}"}}});
    let mut other = row.clone();
    other["destination"]["repository"]["uuid"] = "{20000000-0000-4000-8000-000000000002}".into();
    other["source"]["repository"]["uuid"] = "{20000000-0000-4000-8000-000000000001}".into();
    let page = format!(
        "{repo}/pullrequests?state=OPEN&state=MERGED&state=DECLINED&state=SUPERSEDED&pagelen=25&page=1"
    );
    let f=fixture(vec![
        reply(repo,json!({"uuid":"{20000000-0000-4000-8000-000000000001}","full_name":"acme/app"})),
        reply(&page,json!({"values":[row],"next":"{{origin}}/2.0/repositories/acme/app/pullrequests?page=2"})),
        reply(&format!("{repo}/pullrequests/7"),row),
        reply(&format!("{repo}/pullrequests/7"),other),
    ]).await;
    let c = Client::new("bitbucket", &format!("{}{repo}", f.url), TOKEN).unwrap();
    assert_eq!(
        c.discover(None).await.unwrap().items[0].id,
        "{20000000-0000-4000-8000-000000000001}"
    );
    let p = c
        .scan("{20000000-0000-4000-8000-000000000001}", None)
        .await
        .unwrap();
    assert!(p.next.is_some());
    assert_eq!(p.items[0].title, "PR #7 Implement");
    assert_eq!(
        c.read("{20000000-0000-4000-8000-000000000001}", "7")
            .await
            .unwrap(),
        p.items[0]
    );
    assert_eq!(
        c.read("{20000000-0000-4000-8000-000000000001}", "7").await,
        Err(Error::Denied)
    );
}
