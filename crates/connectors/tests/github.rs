mod common;
use common::*;
use openemployee_connectors::{Access, Client, Error};
use serde_json::{Value, json};

fn issue(number: u32) -> Value {
    json!({"number": number,"id":1000+number,"repository_url":"{{origin}}/repos/labs/contracts", "state": "open", "title": "Renewal blocker",
        "body": "Uploaded the signed terms.", "updated_at": "2026-06-01T12:34:56Z",
        "html_url": format!("https://github.com/labs/contracts/issues/{number}")})
}

#[tokio::test]
async fn github_checks_pull_identity_and_its_source_link_on_scan_and_read() {
    let list =
        "/repos/labs/contracts/issues?state=all&sort=created&direction=asc&per_page=50&page=1";
    let read = "/repos/labs/contracts/issues/8";
    let mut valid = issue(8);
    valid["url"] = "{{origin}}/repos/labs/contracts/issues/8".into();
    valid["html_url"] = "https://github.com/labs/contracts/pull/8".into();
    valid["pull_request"] = json!({"url":"{{origin}}/repos/labs/contracts/pulls/8"});
    let mut moved = valid.clone();
    moved["pull_request"]["url"] = "{{origin}}/repos/labs/other/pulls/8".into();
    let mut different = valid.clone();
    different["url"] = "{{origin}}/repos/labs/contracts/issues/19".into();
    let mut wrong_link = valid.clone();
    wrong_link["html_url"] = "https://github.com/labs/contracts/pull/9".into();
    let mut other_site = valid.clone();
    other_site["html_url"] = "https://unrelated.invalid/labs/contracts/pull/8".into();
    let mut unknown = valid.clone();
    unknown["pull_request"] = json!({});
    let f = fixture(vec![
        reply(list, json!([valid])),
        reply(read, valid),
        reply(list, json!([issue(2), moved])),
        reply(read, different),
        reply(read, wrong_link),
        reply(read, other_site),
        reply(read, unknown),
    ])
    .await;
    let c = Client::new(
        "github.issues",
        &format!("{}/repos/labs/contracts", f.url),
        TOKEN,
    )
    .unwrap();
    let current = c.scan("issues", None).await.unwrap().items.remove(0);
    assert_eq!(c.read("issues", "8").await.unwrap(), current);
    assert!(current.text.starts_with("pull request #8 (open)"));
    assert_eq!(c.scan("issues", None).await, Err(Error::Denied));
    assert_eq!(c.read("issues", "8").await, Err(Error::Denied));
    assert_eq!(c.read("issues", "8").await, Err(Error::Denied));
    assert_eq!(c.read("issues", "8").await, Err(Error::Denied));
    assert_eq!(c.read("issues", "8").await, Err(Error::Malformed));
}

#[tokio::test]
async fn github_rejects_the_same_number_in_another_repository() {
    let read = "/repos/labs/contracts/issues/1";
    let mut elsewhere = issue(1);
    elsewhere["repository_url"] = "{{origin}}/repos/other/contracts".into();
    let f = fixture(vec![reply(read, elsewhere)]).await;
    let c = Client::new(
        "github.issues",
        &format!("{}/repos/labs/contracts", f.url),
        TOKEN,
    )
    .unwrap();
    assert!(matches!(c.read("issues", "1").await, Err(Error::Denied)));
}

#[tokio::test]
async fn github_follows_a_short_page_with_a_next_link() {
    let list =
        "/repos/labs/contracts/issues?state=all&sort=created&direction=asc&per_page=50&page=1";
    let f=fixture(vec![
        reply(list,json!([issue(1)])).header("link","</repos/labs/contracts/issues?page=2>; rel=\"next\", </repos/labs/contracts/issues?page=2>; rel=\"last\"")
    ]).await;
    let c = Client::new(
        "github.issues",
        &format!("{}/repos/labs/contracts", f.url),
        TOKEN,
    )
    .unwrap();
    assert!(c.scan("issues", None).await.unwrap().next.is_some());
}

#[tokio::test]
async fn github_numeric_page_alias_must_belong_to_the_selected_repository() {
    let list =
        "/repos/labs/contracts/issues?state=all&sort=created&direction=asc&per_page=50&page=1";
    let page = |url| reply(list, json!([issue(1)])).header("link", url);
    let repo = || {
        reply(
            "/repos/labs/contracts",
            json!({"full_name":"labs/contracts","id":42}),
        )
    };
    let f=fixture(vec![
        page("</repositories/42/issues?page=2&per_page=50>; rel=\"next\""),repo(),
        page("</repositories/43/issues?page=2>; rel=\"next\""),repo(),
        page("</repos/other/contracts/issues?page=2>; rel=\"next\""),
        page("</repos/labs/contracts/issues?page=2&state=closed>; rel=\"next\""),
        page("</repos/labs/contracts/issues?page=1>; rel=\"next\""),
        page("</repos/labs/contracts/issues?page=2>; rel=\"next\", </repos/labs/contracts/issues?page=3>; rel=\"next\""),
        page("<https://other.invalid/repos/labs/contracts/issues?page=2>; rel=\"next\"")
    ]).await;
    let c = Client::new(
        "github.issues",
        &format!("{}/repos/labs/contracts", f.url),
        TOKEN,
    )
    .unwrap();
    assert!(c.scan("issues", None).await.unwrap().next.is_some());
    for _ in 0..6 {
        assert_eq!(c.scan("issues", None).await, Err(Error::Malformed));
    }
}

#[tokio::test]
async fn repository_scope_scan_and_identity_bound_read() {
    let rows = (1..=50).map(issue).collect::<Vec<_>>();
    let f = fixture(vec![
        reply(
            "/repos/labs/contracts",
            json!({"full_name":"labs/contracts"}),
        ),
        reply(
            "/repos/labs/contracts/issues?state=all&sort=created&direction=asc&per_page=50&page=1",
            json!(rows),
        ),
        reply(
            "/repos/labs/contracts/issues?state=all&sort=created&direction=asc&per_page=50&page=2",
            json!([]),
        ),
        reply(
            "/repos/labs/contracts/issues?state=all&sort=created&direction=asc&per_page=50&page=1",
            json!(rows),
        ),
        reply("/repos/labs/contracts/issues/1", issue(1)),
        reply("/repos/labs/contracts/issues/1", issue(2)),
        reply("/repos/labs/contracts/issues/1", json!({})).status(403),
    ])
    .await;
    let client = Client::new(
        "github.issues",
        &format!("{}/repos/labs/contracts", f.url),
        TOKEN,
    )
    .unwrap();
    let collections = client.discover(None).await.unwrap();
    assert_eq!(collections.items[0].id, "issues");
    assert_eq!(
        client.scan("elsewhere", None).await,
        Err(Error::InvalidInput)
    );
    let page = client.scan("issues", None).await.unwrap();
    assert_eq!(page.items.len(), 50);
    assert!(page.next.is_some());
    assert_eq!(
        client.scan("issues", Some("2")).await,
        Err(Error::CursorExpired)
    );
    let next = client.scan("issues", page.next.as_deref()).await.unwrap();
    assert!(next.items.is_empty() && next.next.is_none());
    let first = client.read("issues", "1").await.unwrap();
    assert_eq!(first, page.items[0]);
    assert_eq!(first.access, Access::Revalidate);
    assert!(first.text.contains("signed terms"));
    assert_eq!(client.read("issues", "1").await, Err(Error::Malformed));
    assert_eq!(client.read("issues", "1").await, Err(Error::Denied));
}

#[tokio::test]
async fn transport_fails_closed_and_preserves_backoff() {
    let path = "/repos/labs/contracts/issues/1";
    let f = fixture(vec![
        reply(path, json!({}))
            .status(302)
            .header("location", "/outside"),
        reply(path, json!({}))
            .status(429)
            .header("retry-after", "17"),
        reply(path, json!({})).status(410),
        reply(path, json!({})).status(404),
        reply(path, json!({})).status(503),
        reply(path, json!({ "error": TOKEN, "message": "secret" })),
        reply(path, json!({ "body": "a".repeat(4 * 1024 * 1024) })),
    ])
    .await;
    let client = Client::new(
        "github.issues",
        &format!("{}/repos/labs/contracts", f.url),
        TOKEN,
    )
    .unwrap();
    for error in [
        Error::Malformed,
        Error::Throttled {
            retry_after_seconds: Some(17),
        },
        Error::CursorExpired,
        Error::Missing,
        Error::Unavailable,
        Error::Malformed,
        Error::ResponseTooLarge,
    ] {
        assert_eq!(client.read("issues", "1").await, Err(error));
    }
}

#[tokio::test]
async fn no_fallback_or_user_supplied_destinations() {
    for endpoint in [
        "https://user@host.invalid",
        "http://host.invalid",
        "https://host.invalid?redirect=yes",
        "https://host.invalid#other",
        "file:///tmp",
    ] {
        assert!(matches!(
            Client::new("github.issues", endpoint, TOKEN),
            Err(Error::InvalidInput)
        ));
    }
    let f = fixture(vec![]).await;
    let c = Client::new("github.issues", &f.url, TOKEN).unwrap();
    for id in [
        "..",
        "%2e%2e",
        "/b",
        "1/elsewhere",
        "1?other",
        "1#override",
        "2\\3",
        "1\r\n",
    ] {
        assert_eq!(c.read("issues", id).await, Err(Error::InvalidInput));
    }
    assert_eq!(
        c.scan("issues", Some("https://other.invalid")).await,
        Err(Error::InvalidInput)
    );
    assert_eq!(
        c.search("issues", "terms", None).await,
        Err(Error::Unsupported)
    );
}
