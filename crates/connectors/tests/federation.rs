mod common;
use common::*;
use openemployee_connectors::{Access, Client, Error};
use serde_json::json;

#[tokio::test]
async fn slack_search_withholds_a_result_if_membership_changes_in_flight() {
    let info = "/api/conversations.info?channel=C123";
    let member = |yes| json!({"ok":true,"channel":{"id":"C123","name":"finance","is_member":yes,"is_archived":false}});
    let f = fixture(vec![
        reply(info, member(true)),
        reply(
            "/api/search.messages?query=in%3Afinance+%22renewal%22&count=20&page=1",
            json!({"ok":true,"messages":{"paging":{"page":1,"pages":1},"matches":[
                {"ts":"1730000000.123456","text":"Withdrawal pending","channel":{"id":"C123"}}
            ]}}),
        ),
        reply(info, member(false)),
    ])
    .await;
    let c = Client::new("slack", &format!("{}/api", f.url), TOKEN).unwrap();
    assert!(matches!(
        c.search("C123", "renewal", None).await,
        Err(Error::Denied)
    ));
}

#[tokio::test]
async fn slack_scopes_queries_by_membership_and_rejects_cross_channel_results() {
    let info = "/api/conversations.info?channel=C123";
    let search = "/api/search.messages?query=in%3Afinance+%22renewal%22&count=20&page=1";
    let channel = json!({"ok": true, "channel": {"id":"C123","name":"finance","is_member":true,"is_archived":false}});
    let message =
        json!({"ts":"1730000000.123456","text":"Renewal confirmed", "channel":{"id":"C123"}});
    let results =
        json!({"ok":true,"messages":{"matches":[message], "paging":{"page":1,"pages":2}}});
    let mut wrong = results.clone();
    wrong["messages"]["matches"][0]["channel"]["id"] = "C999".into();
    let f = fixture(vec![
        reply("/api/users.conversations?types=public_channel%2Cprivate_channel&exclude_archived=true&limit=100",
            json!({"ok":true,"channels":[channel["channel"]],"response_metadata":{"next_cursor":"next-page"}})),
        reply(info, channel.clone()), reply(search, results),
        reply(info,channel.clone()),reply(info,channel.clone()),
        reply("/api/conversations.history?channel=C123&latest=1730000000.123456&oldest=1730000000.123456&inclusive=true&limit=1",
            json!({"ok":true,"messages":[message]})),
        reply(info,channel.clone()),
        reply(info, channel.clone()), reply(search, wrong),
        reply(info, json!({"ok":false,"error":"token_revoked"})),
        reply(info, json!({"ok":true,"channel":{"id":"C123","name":"finance","is_member":false,"is_archived":false}})),
    ]).await;
    let c = Client::new("slack", &format!("{}/api", f.url), TOKEN).unwrap();
    let page = c.discover(None).await.unwrap();
    assert_eq!(page.items[0].id, "C123");
    assert_eq!(page.next.as_deref(), Some("next-page"));
    assert_eq!(c.scan("C123", None).await, Err(Error::Unsupported));
    assert_eq!(
        c.search("C123", "escape\" in:other", None).await,
        Err(Error::InvalidInput)
    );
    let page = c.search("C123", "renewal", None).await.unwrap();
    assert_eq!(page.items[0].access, Access::Transient);
    assert_eq!(page.next.as_deref(), Some("2"));
    assert_eq!(
        c.read("C123", &page.items[0].id).await.unwrap(),
        page.items[0]
    );
    for _ in 0..3 {
        assert_eq!(c.search("C123", "renewal", None).await, Err(Error::Denied));
    }
}

#[tokio::test]
async fn slack_transient_reads_refuse_removed_membership_replies_and_wrong_channels() {
    let info = "/api/conversations.info?channel=C123";
    let path = "/api/conversations.history?channel=C123&latest=1730000000.123456&oldest=1730000000.123456&inclusive=true&limit=1";
    let member = |name: &str, yes| {
        reply(
            info,
            json!({"ok":true,"channel":{"id":"C123","name":name,"is_member":yes,"is_archived":false}}),
        )
    };
    let active = || member("finance", true);
    let message = json!({"ts":"1730000000.123456","text":"Renewal confirmed"});
    let mut child = message.clone();
    child["thread_ts"] = "1730000000.123450".into();
    let mut other = message.clone();
    other["channel"] = "C999".into();
    let history = |m| reply(path, json!({"ok":true,"messages":[m]}));
    let f = fixture(vec![
        member("finance", false),
        active(),
        history(message.clone()),
        member("finance", false),
        active(),
        history(message),
        member("renamed", true),
        active(),
        history(other),
        active(),
        history(child),
        active(),
        history(json!({"ts":"1730000000.123456","subtype":"message_deleted"})),
    ])
    .await;
    let c = Client::new("slack", &format!("{}/api", f.url), TOKEN).unwrap();
    for _ in 0..4 {
        assert_eq!(
            c.read("C123", "1730000000.123456").await,
            Err(Error::Denied)
        );
    }
    for _ in 0..2 {
        assert_eq!(
            c.read("C123", "1730000000.123456").await,
            Err(Error::Missing)
        );
    }
}

#[tokio::test]
async fn slack_search_skips_deleted_or_thread_only_matches_without_losing_the_next_page() {
    let info = "/api/conversations.info?channel=C123";
    let member = || {
        reply(
            info,
            json!({"ok":true,"channel":{"id":"C123","name":"finance","is_member":true,"is_archived":false}}),
        )
    };
    let page =
        |n| format!("/api/search.messages?query=in%3Afinance+%22renewal%22&count=20&page={n}");
    let f=fixture(vec![
        member(),
        reply(&page(1),json!({"ok":true,"messages":{"paging":{"page":1,"pages":2},"matches":[
            {"channel":{"id":"C123"},"ts":"1730000000.123456","thread_ts":"1730000000.123450","text":"child"},
            {"channel":{"id":"C123"},"ts":"1730000000.123457","subtype":"message_deleted"},
            {"channel":{"id":"C123"},"ts":"1730000000.123458","hidden":true,"text":"withdrawn"}
        ]}})),member(),
        member(),
        reply(&page(2),json!({"ok":true,"messages":{"paging":{"page":2,"pages":2},"matches":[
            {"channel":{"id":"C123"},"ts":"1730000000.123459","thread_ts":"1730000000.123459","text":"root","reply_count":12}
        ]}})),member(),
    ]).await;
    let c = Client::new("slack", &format!("{}/api", f.url), TOKEN).unwrap();
    let first = c.search("C123", "renewal", None).await.unwrap();
    assert!(first.items.is_empty());
    assert_eq!(first.next.as_deref(), Some("2"));
    let result = c
        .search("C123", "renewal", first.next.as_deref())
        .await
        .unwrap();
    assert_eq!(result.items.len(), 1);
    assert_eq!(result.items[0].text, "root");
    assert_eq!(result.items[0].access, Access::Transient);
}

#[tokio::test]
async fn scoped_onyx_results_are_distinct_transient_sections() {
    let section = json!({"citation_id":1,"title":"Renewals","content":"First paragraph",
        "link":"https://docs.example.com/renewals","updated_at":null,"source_type":"notion"});
    let mut other = section.clone();
    other["content"] = "Second paragraph".into();
    let f = fixture(vec![
        reply("/api/search/raw",json!({"results":[section,other]}))
            .post(json!({"query":"renewal terms","context_chunks":0,"document_sets":["Success playbook"]})),
    ]).await;
    let c = Client::new("onyx", &format!("{}/api", f.url), TOKEN).unwrap();
    let page = c
        .search("Success playbook", "renewal terms", None)
        .await
        .unwrap();
    assert!(page.next.is_none());
    assert_ne!(page.items[0].id, page.items[1].id);
    assert!(
        page.items
            .iter()
            .all(|r| r.collection == "Success playbook" && r.access == Access::Transient)
    );
    assert_eq!(
        c.scan("Success playbook", None).await,
        Err(Error::Unsupported)
    );
    assert_eq!(
        c.read("Success playbook", &page.items[0].id).await,
        Err(Error::Unsupported)
    );
}
