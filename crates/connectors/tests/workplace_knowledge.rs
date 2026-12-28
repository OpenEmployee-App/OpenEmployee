mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::{Value, json};

#[tokio::test]
async fn slab_preserves_text_and_rejects_a_different_organization() {
    let auth = |r: Exchange| r.authorization(TOKEN.into());
    let row = json!({"id":"P","title":"Policy","content":r#"[{"insert":"Terms"},{"insert":{"embed":"hidden"}},{"insert":" apply."}]"#,"updatedAt":"2026-02-21T18:30:00Z"});
    let search = json!({"query":"query Posts($q: String!, $after: String) { organization { id } search(query: $q, types: [POST], first: 25, after: $after) { edges { node { ... on PostSearchResult { post { id title content updatedAt } } } } pageInfo { endCursor hasNextPage } } }",
        "variables":{"q":"terms","after":null}});
    let read = json!({"query":"query Post($id: ID!) { organization { id } post(id: $id) { id title content updatedAt } }","variables":{"id":"P"}});
    let mut scan = search.clone();
    scan["variables"]["q"] = "".into();
    let f=fixture(vec![
        auth(reply("/v1/graphql",json!({"data":{"organization":{"id":"ORG","name":"Acme"}}})).post(json!({"query":"query Organization { organization { id name } }","variables":{}}))),
        auth(reply("/v1/graphql",json!({"data":{"organization":{"id":"ORG"},"search":{"edges":[{"node":{"post":row}}],"pageInfo":{"hasNextPage":false}}}})).post(scan)),
        auth(reply("/v1/graphql",json!({"data":{"organization":{"id":"ORG"},"search":{"edges":[{"node":{"post":row}}],"pageInfo":{"hasNextPage":false}}}})).post(search)),
        auth(reply("/v1/graphql",json!({"data":{"organization":{"id":"ORG"},"post":row}})).post(read.clone())),
        auth(reply("/v1/graphql",json!({"data":{"organization":{"id":"OTHER"},"post":row}})).post(read)),
    ]).await;
    let c = Client::new("slab", &format!("{}/v1", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "ORG");
    let all = c.scan("ORG", None).await.unwrap();
    let page = c.search("ORG", "terms", None).await.unwrap();
    assert_eq!(all.items, page.items);
    assert_eq!(page.items[0].text, "Terms apply.");
    assert_eq!(c.read("ORG", "P").await.unwrap(), page.items[0]);
    assert_eq!(c.read("ORG", "P").await, Err(Error::Denied));
}

#[tokio::test]
async fn loopio_questions_and_answers_remain_stack_bound() {
    let path = "/libraryEntries?pageSize=50&page=1&filter=%7B%22locations%22%3A%5B%7B%22stackID%22%3A3%7D%5D%7D";
    let row = json!({"id":9,"location":{"stack":{"id":3}},"questions":[{"text":"When?"}],"answer":{"text":"<p>Friday.</p>"},"lastUpdatedDate":"2026-05-01T08:00:00Z"});
    let mut other = row.clone();
    other["location"]["stack"]["id"] = 8.into();
    let f = fixture(vec![
        reply(
            "/stacks?pageSize=50&page=1",
            json!({"items":[{"id":3,"name":"Support"}],"totalPages":1}),
        ),
        reply(path, json!({"items":[row],"totalPages":1})),
        reply(path, json!({"items":[row],"totalPages":1})),
        reply(path, json!({"items":[other],"totalPages":1})),
    ])
    .await;
    let c = Client::new("loopio", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "3");
    let item = c.scan("3", None).await.unwrap().items.remove(0);
    assert_eq!(item.text, "Friday.");
    assert_eq!(c.read("3", "9").await.unwrap(), item);
    assert_eq!(c.read("3", "9").await, Err(Error::Denied));
}

#[tokio::test]
async fn highspot_rechecks_download_rights_and_spot_after_file_transfer() {
    let creds = format!("client:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let list = |n| {
        auth(reply(
            &format!("/items?spot=A&start=0&limit={n}"),
            json!({"collection":[{"id":"i"}]}),
        ))
    };
    let info = || {
        auth(reply(
            "/items/i",
            json!({"id":"i","title":"Sales kit","date_updated":"2026-07-15T10:00:00Z",
        "content_type":"File","content_name":"summary.md","can_download":true}),
        ))
    };
    let transfer = || auth(reply("/items/i/content", Value::Null).text("New terms"));
    let f = fixture(vec![
        auth(reply(
            "/spots?right=view&start=0&limit=50",
            json!({"collection":[{"id":"A","title":"Sales"}]}),
        )),
        list(4),
        info(),
        transfer(),
        info(),
        list(4),
        list(50),
        info(),
        transfer(),
        info(),
        list(50),
        list(50),
        info(),
        transfer(),
        info(),
        auth(reply(
            "/items?spot=A&start=0&limit=50",
            json!({"collection":[]}),
        )),
    ])
    .await;
    let c = Client::new("highspot", &f.url, &creds).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "A");
    let page = c.scan("A", None).await.unwrap();
    assert_eq!(page.items[0].text, "New terms");
    assert_eq!(c.read("A", "i").await.unwrap(), page.items[0]);
    assert_eq!(c.read("A", "i").await, Err(Error::Denied));
}
