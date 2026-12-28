mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

const TEAM: &str = "20000000-0000-4000-8000-000000000001";
const OTHER: &str = "20000000-0000-4000-8000-000000000002";
const ID: &str = "10000000-0000-4000-8000-000000000001";

#[tokio::test]
async fn linear_uses_variables_checks_each_team_and_rejects_partial_graphql_results() {
    let team = json!({"id":TEAM,"name":"Platform"});
    let page = json!({"hasNextPage":false,"endCursor":null});
    let issue = json!({"id":ID,"identifier":"ENG-28","title":"Renewal dependency","updatedAt":"2026-03-01T08:00:00Z","archivedAt":null,"description":"Review terms","team":{"id":TEAM}});
    let mut moved = issue.clone();
    moved["team"]["id"] = OTHER.into();
    let discover = json!({"query":"query Teams($after: String) { teams(first: 50, after: $after) { nodes { id name } pageInfo { endCursor hasNextPage } } }","variables":{"after":null}});
    let search = json!({"query":"query Issues($team: String!, $after: String, $filter: IssueFilter) { team(id: $team) { id issues(first: 25, after: $after, filter: $filter) { nodes { id identifier title description updatedAt archivedAt url team { id } } pageInfo { endCursor hasNextPage } } } }",
        "variables":{"team":TEAM,"after":null,"filter":{"or":[{"title":{"containsIgnoreCase":"renewal"}},{"description":{"containsIgnoreCase":"renewal"}}]}}});
    let read = json!({"query":"query Issue($id: String!) { issue(id: $id) { id identifier title description updatedAt archivedAt url team { id } } }","variables":{"id":ID}});
    let mut scan = search.clone();
    scan["variables"]["filter"] = serde_json::Value::Null;
    let f = fixture(vec![
        reply(
            "/graphql",
            json!({"data":{"teams":{"nodes":[team],"pageInfo":page}}}),
        )
        .post(discover),
        reply(
            "/graphql",
            json!({"data":{"team":{"id":TEAM,"issues":{"nodes":[issue],"pageInfo":page}}}}),
        )
        .post(scan),
        reply(
            "/graphql",
            json!({"data":{"team":{"id":TEAM,"issues":{"nodes":[issue],"pageInfo":page}}}}),
        )
        .post(search),
        reply("/graphql", json!({"data":{"issue":issue}})).post(read.clone()),
        reply("/graphql", json!({"data":{"issue":moved}})).post(read.clone()),
        reply(
            "/graphql",
            json!({"data":{"issue":issue},"errors":[{"message":"unavailable"}]}),
        )
        .post(read.clone()),
        reply(
            "/graphql",
            json!({"errors":[{"extensions":{"code":"RATELIMITED"}}]}),
        )
        .post(read),
    ])
    .await;
    let c = Client::new("linear", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, TEAM);
    let all = c.scan(TEAM, None).await.unwrap();
    let page = c.search(TEAM, "renewal", None).await.unwrap();
    assert_eq!(all.items, page.items);
    assert!(page.next.is_none());
    assert!(page.items[0].title.contains("ENG-28"));
    assert_eq!(c.read(TEAM, ID).await.unwrap(), page.items[0]);
    assert_eq!(c.read(TEAM, ID).await, Err(Error::Denied));
    assert_eq!(c.read(TEAM, ID).await, Err(Error::Denied));
    assert_eq!(
        c.read(TEAM, ID).await,
        Err(Error::Throttled {
            retry_after_seconds: None
        })
    );
}

#[tokio::test]
async fn linear_transfer_requires_exact_issue_and_authoritative_team_or_archive_state() {
    let payload = json!({"query":"query IssueLocation($id: String!) { issue(id: $id) { id archivedAt team { id } } }",
        "variables":{"id":ID}});
    let active = json!({"id":ID,"team":{"id":TEAM},"archivedAt":null});
    let moved = json!({"id":ID,"team":{"id":OTHER},"archivedAt":null});
    let ambiguous = [
        json!({"id":TEAM,"team":{"id":OTHER},"archivedAt":null}),
        json!({"id":ID,"team":{"id":"renamed-team"},"archivedAt":null}),
        json!({"id":ID,"team":{"id":OTHER}}),
        json!({"id":ID,"team":{"id":TEAM},"archivedAt":false}),
        json!({"id":ID,"team":{"id":TEAM},"archivedAt":"not a date"}),
        json!({"id":ID,"team":null,"archivedAt":"2026-03-04T00:00:00Z"}),
    ];
    let request = |row: serde_json::Value| {
        reply("/graphql", json!({"data":{"issue":row}})).post(payload.clone())
    };
    let mut cases = ambiguous.iter().cloned().map(request).collect::<Vec<_>>();
    cases.extend([
        request(json!(null)),
        reply("/graphql",json!({"data":{"issue":moved},"errors":[{"extensions":{"code":"FORBIDDEN"}},{"extensions":{"code":"RATELIMITED"}}]})).post(payload.clone()),
        request(active),request(moved),
        request(json!({"id":ID,"team":{"id":TEAM},"archivedAt":"2026-03-04T00:00:00Z"}))
    ]);
    let f = fixture(cases).await;
    let c = Client::new("linear", &f.url, TOKEN).unwrap();
    assert_eq!(
        c.verify_linear_departure(TEAM, "ENG-28").await,
        Err(Error::InvalidInput)
    );
    assert_eq!(
        c.verify_linear_departure("Platform", ID).await,
        Err(Error::InvalidInput)
    );
    let check = || c.verify_linear_departure(TEAM, ID);
    for _ in 0..ambiguous.len() {
        assert_eq!(check().await, Err(Error::Malformed));
    }
    assert_eq!(check().await, Err(Error::Missing));
    assert_eq!(check().await, Err(Error::Denied));
    assert_eq!(check().await, Err(Error::CursorExpired));
    assert_eq!(check().await, Ok(()));
    assert_eq!(check().await, Ok(()));
}

#[tokio::test]
async fn linear_scans_bind_the_team_and_restart_only_on_an_explicit_cursor_error() {
    let request = |after: serde_json::Value| {
        json!({"query":"query Issues($team: String!, $after: String, $filter: IssueFilter) { team(id: $team) { id issues(first: 25, after: $after, filter: $filter) { nodes { id identifier title description updatedAt archivedAt url team { id } } pageInfo { endCursor hasNextPage } } } }",
        "variables":{"team":TEAM,"after":after,"filter":null}})
    };
    let issue = json!({"id":ID,"identifier":"ENG-1","title":"Renewal","description":null,
        "updatedAt":"2026-03-01T08:00:00Z","archivedAt":null,"team":{"id":TEAM}});
    let page = |nodes| json!({"data":{"team":{"id":TEAM,"issues":{"nodes":nodes,"pageInfo":{"hasNextPage":true,"endCursor":"next"}}}}});
    let failure = |code: &str| {
        reply("/graphql", json!({"errors":[{"extensions":{"code":code}}]}))
            .status(400)
            .post(request(json!("next")))
    };
    let mut archived = issue.clone();
    archived["archivedAt"] = "2026-12-03T15:00:00Z".into();
    let f = fixture(vec![
        reply("/graphql", page(json!([issue, issue]))).post(request(json!(null))),
        reply("/graphql", page(json!([archived]))).post(request(json!(null))),
        reply("/graphql", page(json!([issue]))).post(request(json!(null))),
        failure("BAD_USER_INPUT"),
        failure("INVALID_CURSOR"),
        failure("CURSOR_EXPIRED"),
    ])
    .await;
    let c = Client::new("linear", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("Platform", None).await, Err(Error::InvalidInput));
    assert_eq!(c.scan(TEAM, None).await, Err(Error::Malformed));
    assert_eq!(c.scan(TEAM, None).await, Err(Error::Denied));
    let token = c.scan(TEAM, None).await.unwrap().next.unwrap();
    assert_eq!(c.scan(OTHER, Some(&token)).await, Err(Error::CursorExpired));
    assert_eq!(c.scan(TEAM, Some("old")).await, Err(Error::CursorExpired));
    assert_eq!(c.scan(TEAM, Some(&token)).await, Err(Error::Malformed));
    for _ in 0..2 {
        assert_eq!(c.scan(TEAM, Some(&token)).await, Err(Error::CursorExpired));
    }
}
