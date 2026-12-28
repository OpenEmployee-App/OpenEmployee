mod common;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn fireflies_verifies_the_owner_and_keeps_sentence_offsets_without_attendee_profiles() {
    let row = json!({"id":"M","dateString":"2026-05-22T10:00:00Z","title":"Budget","sentences":[{"text":"Recheck expense dates.","start_time":2.5,"end_time":4.8}]});
    let query = json!({"query":"query Meetings($skip: Int!, $keyword: String!) { user { user_id } transcripts(limit: 4, skip: $skip, keyword: $keyword, scope: \"all\") { id title dateString sentences { start_time end_time text } } }",
        "variables":{"skip":0,"keyword":"expense"}});
    let read = json!({"query":"query Meeting($id: String!) { user { user_id } transcript(id: $id) { id title dateString sentences { start_time end_time text } } }","variables":{"id":"M"}});
    let scan = json!({"query":"query Meetings($skip: Int!) { user { user_id } transcripts(limit: 4, skip: $skip) { id title dateString sentences { start_time end_time text } } }","variables":{"skip":0}});
    let f = fixture(vec![
        reply("/graphql", json!({"data":{"user":{"user_id":"U"}}}))
            .post(json!({"query":"query Owner { user { user_id } }","variables":{}})),
        reply(
            "/graphql",
            json!({"data":{"user":{"user_id":"U"},"transcripts":[row]}}),
        )
        .post(scan),
        reply(
            "/graphql",
            json!({"data":{"user":{"user_id":"U"},"transcripts":[row]}}),
        )
        .post(query),
        reply(
            "/graphql",
            json!({"data":{"user":{"user_id":"U"},"transcript":row}}),
        )
        .post(read.clone()),
        reply(
            "/graphql",
            json!({"data":{"user":{"user_id":"OTHER"},"transcript":row}}),
        )
        .post(read),
    ])
    .await;
    let c = Client::new("fireflies", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "U");
    let all = c.scan("U", None).await.unwrap();
    let page = c.search("U", "expense", None).await.unwrap();
    assert_eq!(all.items, page.items);
    assert_eq!(page.items[0].text, "[2.500-4.800] Recheck expense dates.\n");
    assert_eq!(c.read("U", "M").await.unwrap(), page.items[0]);
    assert_eq!(c.read("U", "M").await, Err(Error::Denied));
}

#[tokio::test]
async fn productboard_limits_field_selection_and_rejects_archived_entities() {
    let fields = "fields%5B%5D=name&fields%5B%5D=description&fields%5B%5D=archived";
    let row = json!({"id":"F","type":"feature","updatedAt":"2026-01-03T02:30:00Z","fields":{"archived":false,"name":"Audit view","description":"<p>Show change history.</p>"}});
    let mut archived = row.clone();
    archived["fields"]["archived"] = true.into();
    let f = fixture(vec![
        reply(
            "/entities?type%5B%5D=feature&archived=false&fields%5B%5D=name",
            json!({"data":[]}),
        ),
        reply(
            "/entities?type%5B%5D=initiative&archived=false&fields%5B%5D=name",
            json!({}),
        )
        .status(403),
        reply(
            &format!("/entities?type%5B%5D=feature&archived=false&{fields}"),
            json!({"data":[row],"links":{"next":"{{origin}}/entities?pageCursor=opaque%2B"}}),
        ),
        reply(&format!("/entities/F?{fields}"), json!({"data":row})),
        reply(&format!("/entities/F?{fields}"), json!({"data":archived})),
    ])
    .await;
    let c = Client::new("productboard", &f.url, TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items.len(), 1);
    let page = c.scan("feature", None).await.unwrap();
    assert_eq!(
        c.scan("initiative", page.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(page.items[0].text, "Show change history.");
    assert_eq!(c.read("feature", "F").await.unwrap(), page.items[0]);
    assert_eq!(c.read("feature", "F").await, Err(Error::Denied));
}
