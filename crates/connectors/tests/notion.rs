mod common;
#[path = "notion/departures.rs"]
mod departures;
#[path = "notion/headers.rs"]
mod headers;
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::Value;
use serde_json::json;

const EDIT: &str = "2026-11-09T12:10:00Z";
const VERSION: &str = "2026-12-01";

#[tokio::test]
async fn title_discovery_filters_candidates_and_verifies_the_exact_current_page() {
    let mut deleted = selected();
    deleted["in_trash"] = true.into();
    let mut page = selected();
    page["properties"]["title"]["title"] = json!([{"plain_text":"New\n"},{"plain_text":"policy"}]);
    page["properties"]["private"] =
        json!({"type":"rich_text","rich_text":[{"plain_text":"Not a title"}]});
    let search = |response: Value, body: Value| {
        reply("/v1/search", response)
            .expect_header("notion-version", VERSION)
            .post(body)
    };
    let request =
        json!({"query":"policy","page_size":50,"filter":{"property":"object","value":"page"}});
    let mut next = request.clone();
    next["start_cursor"] = json!("cursor/+1");
    let f = fixture(vec![
        search(
            json!({"object":"list","results":[deleted],"has_more":true,"next_cursor":"cursor/+1"}),
            request,
        ),
        search(
            json!({"object":"list","results":[page],"has_more":false,"next_cursor":null}),
            next,
        ),
        current_page(),
        reply("/v1/pages/P1?filter_properties=title", deleted),
        reply("/v1/pages/P2?filter_properties=title", selected()),
    ])
    .await;
    let c = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    for wrong in [" ", "control\n", &"x".repeat(257)] {
        assert_eq!(
            c.discover_by_title(wrong, None).await,
            Err(Error::InvalidInput)
        );
    }
    let first = c.discover_by_title("policy", None).await.unwrap();
    assert!(first.items.is_empty());
    let second = c
        .discover_by_title("policy", first.next.as_deref())
        .await
        .unwrap();
    assert_eq!(second.items[0].name, "New policy");
    assert_eq!(second.next, None);
    c.verify_notion_page(&second.items[0].id).await.unwrap();
    assert_eq!(c.verify_notion_page("P1").await, Err(Error::Denied));
    assert_eq!(c.verify_notion_page("P2").await, Err(Error::Denied));
}

#[tokio::test]
async fn refuses_moved_withdrawn_or_transcluded_ancestors_and_cycles() {
    let leaf = item("LEAF", "B1", "Budget", false);
    let mut deleted = item("B1", "P1", "Section", true);
    deleted["in_trash"] = true.into();
    let mut requests = Vec::new();
    let mut errors = Vec::new();
    for (ancestor, expected) in [
        (item("B1", "P2", "Moved", true), Error::Denied),
        (item("B1", "B1", "Cycle", true), Error::Malformed),
        (item("B1", "P1", "Leaf", false), Error::Denied),
        (deleted, Error::Missing),
        (
            block("B1", "P1", "synced_block", true, json!({})),
            Error::Denied,
        ),
        (
            block("B1", "P1", "child_page", true, json!({})),
            Error::Denied,
        ),
        (
            block("B1", "P1", "child_database", true, json!({})),
            Error::Denied,
        ),
    ] {
        requests.extend([current_page(), retrieve(&leaf), retrieve(&ancestor)]);
        errors.push(expected);
    }
    requests.extend([
        current_page(),
        retrieve(&leaf),
        reply("/v1/blocks/B1", json!({})).status(404),
    ]);
    errors.push(Error::Missing);
    let f = fixture(requests).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    for error in errors {
        assert_eq!(client.read("P1", "LEAF").await, Err(error));
    }
}

#[tokio::test]
async fn nested_read_needs_the_same_visible_block_after_its_ancestor_check() {
    let leaf = item("Leaf", "Section", "Expected departure", false);
    let parent = item("Section", "P1", "Schedules", true);
    let mut archived = leaf.clone();
    archived["in_trash"] = true.into();
    let mut newest = leaf.clone();
    newest["request_id"] = "unrelated-response-metadata".into();
    let mut partial = leaf.clone();
    partial["errors"] = json!([{"code":"partial"}]);
    let mut conflicting = leaf.clone();
    conflicting["parent"]["page_id"] = json!("Elsewhere");
    let mut requests = Vec::new();
    for last in [
        retrieve(&item("Leaf", "Other", "Expected departure", false)),
        retrieve(&item("Leaf", "Section", "New departure", false)),
        retrieve(&archived),
        retrieve(&partial),
        retrieve(&conflicting),
        retrieve(&leaf).status(429).header("Retry-After", "25"),
        retrieve(&newest),
    ] {
        requests.extend([current_page(), retrieve(&leaf), retrieve(&parent), last]);
    }
    let f = fixture(requests).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let read = || client.read_located("P1", "Leaf");
    for error in [
        Error::Denied,
        Error::Denied,
        Error::Missing,
        Error::Malformed,
        Error::Malformed,
        Error::Throttled {
            retry_after_seconds: Some(25),
        },
    ] {
        assert_eq!(read().await, Err(error));
    }
    assert_eq!(read().await.unwrap().document.text, "Expected departure");
}

#[tokio::test]
async fn never_completes_a_scan_from_stale_ancestry_or_shifted_siblings() {
    let list = item("L", "P1", "Section", true);
    let mut changed = selected();
    changed["last_edited_time"] = json!("2026-12-09T12:10:00Z");
    let f = fixture(vec![
        current_page(),
        children(
            "P1",
            "",
            json!([list, item("B", "P1", "Later", false)]),
            None,
        ),
        current_page(),
        retrieve(&item("L", "P2", "Section", true)),
        current_page(),
        retrieve(&list),
        children("L", "", json!([item("C", "L", "Nested", false)]), None),
        retrieve(&list),
        current_page(),
        children(
            "P1",
            "",
            json!([item("B", "P1", "Later", false), list]),
            None,
        ),
        reply("/v1/pages/P1?filter_properties=title", changed),
        current_page(),
    ])
    .await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let first = client.scan("P1", None).await.unwrap().next.unwrap();
    assert_eq!(
        client.scan("P1", Some(&first)).await,
        Err(Error::CursorExpired)
    );
    let second = client.scan("P1", Some(&first)).await.unwrap().next.unwrap();
    assert_eq!(
        client.scan("P1", Some(&second)).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(
        client.scan("P1", Some(&second)).await,
        Err(Error::CursorExpired)
    );
    assert_eq!(
        client.scan("P1", Some("legacy-root-only")).await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn a_resumed_sibling_batch_must_keep_its_continuation_and_projected_revision() {
    let section = item("L", "P1", "Section", true);
    let later = item("B", "P1", "Later", false);
    let original = || children("P1", "", json!([section, later]), Some("another/page"));
    let f = fixture(vec![
        current_page(),
        original(),
        current_page(),
        retrieve(&section),
        children("L", "", json!([]), None),
        retrieve(&section),
        current_page(),
        children("P1", "", json!([section, later]), None),
        current_page(),
        children("P1", "", json!([section, later]), Some("different/page")),
        current_page(),
        children(
            "P1",
            "",
            json!([item("L", "P1", "Changed", true), later]),
            Some("another/page"),
        ),
        current_page(),
        original(),
        current_page(),
        children(
            "P1",
            "&start_cursor=another%2Fpage",
            json!([item("C", "P1", "Last", false)]),
            None,
        ),
        original(),
        current_page(),
    ])
    .await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let start = client.scan("P1", None).await.unwrap();
    let nested = client.scan("P1", start.next.as_deref()).await.unwrap();
    let resume = nested.next.unwrap();
    assert!(!resume.contains("Section") && !resume.contains("Later"));
    for _ in 0..3 {
        assert_eq!(
            client.scan("P1", Some(&resume)).await,
            Err(Error::CursorExpired)
        );
    }
    let stable = client.scan("P1", Some(&resume)).await.unwrap();
    assert_eq!(stable.items.len(), 1);
    assert_eq!(stable.items[0].id, "B");
    let final_page = client.scan("P1", stable.next.as_deref()).await.unwrap();
    assert_eq!(final_page.items[0].id, "C");
    assert!(final_page.next.is_none());
}

#[tokio::test]
async fn a_late_edit_on_the_previous_provider_page_invalidates_the_tail() {
    let first = || {
        children(
            "P1",
            "",
            json!([item("A", "P1", "First", false)]),
            Some("part/2"),
        )
    };
    let second = |text, next| {
        children(
            "P1",
            "&start_cursor=part%2F2",
            json!([item("B", "P1", text, false)]),
            Some(next),
        )
    };
    let third = || {
        children(
            "P1",
            "&start_cursor=part%2B3",
            json!([item("C", "P1", "Last", false)]),
            None,
        )
    };
    let f = fixture(vec![
        current_page(),
        first(),
        current_page(),
        second("Original instruction", "part+3"),
        first(),
        // The block ID, page stamp and edit time stay identical.
        current_page(),
        third(),
        second("Revised instruction", "part+3"),
        current_page(),
        third(),
        second("Original instruction", "new/continuation"),
        current_page(),
        third(),
        second("Original instruction", "part+3"),
        current_page(),
    ])
    .await;
    let c = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let start = c.scan("P1", None).await.unwrap();
    let middle = c.scan("P1", start.next.as_deref()).await.unwrap();
    assert_eq!(middle.items.len(), 1);
    let last = middle.next.unwrap();
    assert!(!last.contains("instruction"));
    for _ in 0..2 {
        assert_eq!(c.scan("P1", Some(&last)).await, Err(Error::CursorExpired));
    }
    let done = c.scan("P1", Some(&last)).await.unwrap();
    assert!(done.next.is_none());
    assert_eq!(done.items.len(), 1);
    assert_eq!(done.items[0].id, "C");
}

#[tokio::test]
async fn contradictory_parent_cannot_confirm_read_or_child_listing() {
    let mut leaf = item("NOTE", "P1", "Fixture text", false);
    leaf["parent"]["block_id"] = json!("OtherSection");
    let f = fixture(vec![current_page(), retrieve(&leaf)]).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let read = client.read_located("P1", "NOTE").await;

    let f = fixture(vec![
        current_page(),
        children("P1", "", json!([leaf]), Some("more")),
    ])
    .await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let listing = client.scan_located("P1", None).await;
    assert!(
        matches!(read, Err(Error::Malformed)) && matches!(listing, Err(Error::Malformed)),
        "ambiguous parent accepted: read={}, listing={}",
        read.is_ok(),
        listing.is_ok()
    );
}

#[tokio::test]
async fn duplicate_fields_cannot_overwrite_scope_or_finish_a_partial_list() {
    let leaf = item("NOTE", "P1", "Fixture text", false);
    let duplicate = leaf
        .to_string()
        .replace(r#""page_id":"P1""#, r#""page_id":"P2","page_\u0069d":"P1""#);
    let f = fixture(vec![
        current_page(),
        retrieve(&leaf).text(&duplicate),
        current_page(),
        reply("/v1/blocks/P1/children?page_size=50", Value::Null).text(
            r#"{"object":"list","has_more":false,"results":[],"next_cursor":"pending","next_cursor":null}"#),
        current_page(),
        retrieve(&leaf),
    ]).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    assert!(
        matches!(
            client.read_located("P1", "NOTE").await,
            Err(Error::Malformed)
        ),
        "an escaped duplicate parent was accepted"
    );
    assert!(matches!(
        client.scan_located("P1", None).await,
        Err(Error::Malformed)
    ));
    assert!(client.read_located("P1", "NOTE").await.is_ok());
}

#[tokio::test]
async fn incomplete_block_list_envelopes_are_never_evidence_of_removal() {
    let responses = [
        json!({"results":[],"has_more":false,"next_cursor":null}),
        json!({"object":"list","results":[],"has_more":false}),
        json!({"object":"list","type":"page","results":[],"has_more":false,"next_cursor":null}),
        json!({"object":"list","results":[],"has_more":false,"next_cursor":"lost"}),
        json!({"object":"list","results":[],"has_more":true,"next_cursor":null}),
        json!({"object":"list","results":[],"has_more":false,"next_cursor":null,"errors":[{"code":"partial"}]}),
    ];
    let f = fixture(
        responses
            .iter()
            .flat_map(|response| {
                [
                    current_page(),
                    reply("/v1/blocks/P1/children?page_size=50", response.clone()),
                ]
            })
            .collect(),
    )
    .await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    for _ in responses {
        assert_eq!(client.scan("P1", None).await, Err(Error::Malformed));
    }
}

#[tokio::test]
async fn a_container_moved_within_the_selected_page_cannot_resume_its_old_branch() {
    let group = item("L", "P1", "First section", true);
    let f = fixture(vec![
        current_page(),
        children("P1", "", json!([group]), None),
        current_page(),
        retrieve(&item("L", "M", "First section", true)),
        retrieve(&item("M", "P1", "Another section", true)),
        current_page(),
    ])
    .await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let cursor = client.scan("P1", None).await.unwrap().next.unwrap();
    assert_eq!(
        client.scan("P1", Some(&cursor)).await,
        Err(Error::CursorExpired)
    );
    let old = cursor.replacen("notion:6:", "notion:5:", 1);
    assert_eq!(
        client.scan("P1", Some(&old)).await,
        Err(Error::CursorExpired)
    );
}

fn selected() -> Value {
    json!({"object":"page","id":"P1","in_trash":false,"last_edited_time":EDIT,
        "url":"https://www.notion.so/P1","properties":{"title":{"type":"title","title":[{"plain_text":"Policy"}]}}})
}

fn current_page() -> Exchange {
    reply("/v1/pages/P1?filter_properties=title", selected())
        .expect_header("notion-version", VERSION)
}

#[tokio::test]
async fn moving_a_selected_page_between_parents_invalidates_the_scan_without_a_timestamp_change() {
    let at = |parent: &str| {
        let mut page = selected();
        page["parent"] = json!({"type":"page_id","page_id":parent});
        reply("/v1/pages/P1?filter_properties=title", page)
    };
    let f = fixture(vec![
        at("before"),
        children("P1", "", json!([]), None),
        at("after"),
        at("after"),
        children(
            "P1",
            "",
            json!([item("B", "P1", "Current", false)]),
            Some("next"),
        ),
        at("before"),
        at("before"),
        children("P1", "", json!([item("B", "P1", "Current", false)]), None),
        at("before"),
    ])
    .await;
    let c = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    assert_eq!(c.scan("P1", None).await, Err(Error::CursorExpired));
    let next = c.scan("P1", None).await.unwrap().next.unwrap();
    assert!(!next.contains("after"));
    assert_eq!(c.scan("P1", Some(&next)).await, Err(Error::CursorExpired));
    let current = c.scan("P1", None).await.unwrap();
    assert_eq!(current.items[0].text, "Current");
    assert!(current.next.is_none());
}

#[tokio::test]
async fn terminal_block_list_is_not_a_snapshot_if_the_page_changed_or_cannot_be_confirmed() {
    let mut changed = selected();
    changed["last_edited_time"] = json!("2026-12-09T12:10:00Z");
    let mut moved = selected();
    moved["url"] = json!("https://www.notion.so/Relocated-P1");
    let check = "/v1/pages/P1?filter_properties=title";
    let empty = || children("P1", "", json!([]), None);
    let f = fixture(vec![
        current_page(),
        empty(),
        reply(check, changed),
        current_page(),
        empty(),
        reply(check, moved),
        current_page(),
        empty(),
        reply(check, json!({}))
            .status(429)
            .header("retry-after", "90"),
        current_page(),
        empty(),
        reply(check, json!({})).status(403),
        current_page(),
        empty(),
        current_page(),
    ])
    .await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    for _ in 0..2 {
        assert_eq!(client.scan("P1", None).await, Err(Error::CursorExpired));
    }
    assert_eq!(
        client.scan("P1", None).await,
        Err(Error::Throttled {
            retry_after_seconds: Some(90)
        })
    );
    assert_eq!(client.scan("P1", None).await, Err(Error::Denied));
    let stable = client.scan("P1", None).await.unwrap();
    assert!(stable.items.is_empty() && stable.next.is_none());
}

fn block(id: &str, parent: &str, kind: &str, children: bool, content: Value) -> Value {
    let boundary = if parent.starts_with('P') {
        "page_id"
    } else {
        "block_id"
    };
    json!({"object":"block","id":id,"type":kind,"has_children":children,"in_trash":false,
        "last_edited_time":EDIT, "parent":{"type":boundary,(boundary):parent},(kind):content})
}

fn item(id: &str, parent: &str, value: &str, children: bool) -> Value {
    block(
        id,
        parent,
        "bulleted_list_item",
        children,
        json!({"rich_text":[{"plain_text":value}]}),
    )
}

fn retrieve(row: &Value) -> Exchange {
    reply(
        &format!("/v1/blocks/{}", row["id"].as_str().unwrap()),
        row.clone(),
    )
    .expect_header("notion-version", VERSION)
}

fn children(parent: &str, start: &str, rows: Value, next: Option<&str>) -> Exchange {
    reply(
        &format!("/v1/blocks/{parent}/children?page_size=50{start}"),
        json!({"object":"list","results":rows,"has_more":next.is_some(),"next_cursor":next}),
    )
    .expect_header("notion-version", VERSION)
}

#[tokio::test]
async fn resumes_nested_tables_then_siblings_and_provider_pages_under_the_current_reader() {
    let list = item("B1", "P1", "Billing rules", true);
    let table = block("T", "B1", "table", true, json!({"table_width":2}));
    let row = block(
        "R",
        "T",
        "table_row",
        false,
        json!({"cells":[[{"plain_text":"Remit"}],[{"plain_text":"Friday"}]]}),
    );
    let later = item("B2", "P1", "Archive", false);
    let child_page = block(
        "P2",
        "P1",
        "child_page",
        true,
        json!({"title":"Private child page"}),
    );
    let link = block(
        "L",
        "P1",
        "link_to_page",
        true,
        json!({"type":"page_id","page_id":"P2"}),
    );
    let root = || {
        children(
            "P1",
            "",
            json!([list, child_page, link, later]),
            Some("root+2"),
        )
    };
    let f = fixture(vec![
        current_page(),
        root(),
        current_page(),
        retrieve(&list),
        children("B1", "", json!([table]), Some("list/2")),
        retrieve(&list),
        current_page(),
        retrieve(&table),
        retrieve(&list),
        children("T", "", json!([row]), None),
        retrieve(&table),
        retrieve(&list),
        current_page(),
        retrieve(&list),
        children(
            "B1",
            "&start_cursor=list%2F2",
            json!([item("B3", "B1", "Mail", false)]),
            None,
        ),
        children("B1", "", json!([table]), Some("list/2")),
        retrieve(&list),
        current_page(),
        root(),
        current_page(),
        children(
            "P1",
            "&start_cursor=root%2B2",
            json!([item("B4", "P1", "Review", false)]),
            None,
        ),
        root(),
        current_page(),
        current_page(),
        retrieve(&row),
        retrieve(&table),
        retrieve(&list),
        retrieve(&row),
    ])
    .await;
    let mut docs = Vec::new();
    let mut skipped = Vec::new();
    let mut cursor = None;
    loop {
        // Each step deliberately recreates the client to exercise a restart.
        let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
        let (page, exclusions) = client
            .scan_notion_with_skips("P1", cursor.as_deref())
            .await
            .unwrap();
        for excluded in exclusions {
            assert!(matches!(
                excluded.reason,
                openemployee_connectors::NotionSkipReason::SeparateScope
            ));
            skipped.push(excluded.id);
        }
        docs.extend(page.items.into_iter().map(|d| d.document));
        let Some(next) = page.next else {
            break;
        };
        assert!(!next.contains("Billing") && !next.contains("Private"));
        cursor = Some(next);
    }
    assert_eq!(skipped, ["P2", "L"]);
    assert_eq!(
        docs.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["B1", "R", "B3", "B2", "B4"]
    );
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let read = client.read("P1", "R").await.unwrap();
    assert_eq!(read, docs[1]);
    assert_eq!(read.text, "Remit\tFriday");
    assert_eq!(read.url.as_deref(), Some("https://www.notion.so/P1#R"));
}

#[tokio::test]
async fn a_nested_page_requires_the_same_table_and_ancestors_after_the_read() {
    let section = item("S", "P1", "Section", true);
    let table = block("T", "S", "table", true, json!({"table_width":1}));
    let row = block(
        "R",
        "T",
        "table_row",
        false,
        json!({"cells":[[{"plain_text":"Friday"}]]}),
    );
    let mut requests = vec![
        current_page(),
        children("P1", "", json!([section]), None),
        current_page(),
        retrieve(&section),
        children("S", "", json!([table]), None),
        retrieve(&section),
    ];
    // The page always advertises a continuation. Neither changed result may
    // be indexed, even briefly, before the next scan steps see the change.
    for (after, parent) in [
        (
            block("T", "S", "table", true, json!({"table_width":2})),
            section.clone(),
        ),
        (table.clone(), item("S", "P2", "Section", true)),
        (table.clone(), section.clone()),
    ] {
        requests.extend([
            current_page(),
            retrieve(&table),
            retrieve(&section),
            children("T", "", json!([row]), Some("later")),
            retrieve(&after),
            retrieve(&parent),
        ]);
    }
    let f = fixture(requests).await;
    let c = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let first = c.scan("P1", None).await.unwrap();
    let next = c
        .scan("P1", first.next.as_deref())
        .await
        .unwrap()
        .next
        .unwrap();
    for _ in 0..2 {
        assert_eq!(c.scan("P1", Some(&next)).await, Err(Error::CursorExpired));
    }
    let stable = c.scan("P1", Some(&next)).await.unwrap();
    assert_eq!(stable.items[0].text, "Friday");
    assert!(stable.next.is_some());
}

#[tokio::test]
async fn a_table_resize_or_edited_parent_restarts_the_walk_before_trusting_the_next_page() {
    let table = block("T", "P1", "table", true, json!({"table_width":3}));
    let changed = block("T", "P1", "table", true, json!({"table_width":2}));
    let mut edited = table.clone();
    edited["last_edited_time"] = json!("2026-11-09T12:11:00Z");
    let row = block(
        "R",
        "T",
        "table_row",
        false,
        json!({"cells":[[{"plain_text":"First"}],[],[{"plain_text":"Friday"}]]}),
    );
    let f = fixture(vec![
        current_page(),
        children("P1", "", json!([table]), None),
        current_page(),
        retrieve(&table),
        children("T", "", json!([row]), Some("next")),
        retrieve(&table),
        current_page(),
        retrieve(&changed),
        current_page(),
        retrieve(&edited),
        current_page(),
        retrieve(&table),
        children("T", "&start_cursor=next", json!([]), None),
        children("T", "", json!([row]), Some("next")),
        retrieve(&table),
        current_page(),
    ])
    .await;
    let c = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let start = c.scan_located("P1", None).await.unwrap();
    let first = c.scan_located("P1", start.next.as_deref()).await.unwrap();
    assert_eq!(first.items[0].records[1].locator, "Table row R, column 3");
    let checkpoint = first.next.unwrap();
    assert!(!checkpoint.contains("Friday"));
    for _ in 0..2 {
        assert_eq!(
            c.scan_located("P1", Some(&checkpoint)).await,
            Err(Error::CursorExpired)
        );
    }
    let done = c.scan_located("P1", Some(&checkpoint)).await.unwrap();
    assert!(done.items.is_empty() && done.next.is_none());
}

#[tokio::test]
async fn a_table_row_needs_its_current_parent_and_every_declared_cell() {
    let table = block("T", "P1", "table", true, json!({"table_width":3}));
    let short = block(
        "R",
        "T",
        "table_row",
        false,
        json!({"cells":[[{"plain_text":"Cutover"}],[{"plain_text":"Friday"}]]}),
    );
    let complete = block(
        "R",
        "T",
        "table_row",
        false,
        json!({"cells":[[{"plain_text":"Cutover"}],[],[{"plain_text":"Friday"}]]}),
    );
    let f = fixture(vec![
        current_page(),
        retrieve(&short),
        retrieve(&table),
        current_page(),
        retrieve(&complete),
        retrieve(&item("T", "P1", "No longer a table", true)),
        current_page(),
        retrieve(&complete),
        retrieve(&table),
        retrieve(&complete),
    ])
    .await;
    let c = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    assert_eq!(c.read_located("P1", "R").await, Err(Error::Malformed));
    assert_eq!(c.read_located("P1", "R").await, Err(Error::Malformed));
    let ready = c.read_located("P1", "R").await.unwrap();
    assert_eq!(ready.records[1].locator, "Table row R, column 3");
}

#[tokio::test]
async fn located_table_cells_retain_empty_columns_and_reject_ambiguous_flattening() {
    let make = |cells: Value| block("R", "T", "table_row", false, json!({"cells": cells}));
    let row = make(json!([[{"plain_text":"Term\tdate"}],[],[{"plain_text":"Friday"}]]));
    let changed =
        make(json!([[{"plain_text":"Term"}],[{"plain_text":"date"}],[{"plain_text":"\tFriday"}]]));
    let table = block("T", "P1", "table", true, json!({"table_width":3}));
    let f = fixture(vec![
        current_page(),
        children("P1", "", json!([table]), None),
        current_page(),
        retrieve(&table),
        children("T", "", json!([row]), None),
        retrieve(&table),
        current_page(),
        current_page(),
        retrieve(&row),
        retrieve(&table),
        retrieve(&row),
        current_page(),
        retrieve(&changed),
        retrieve(&table),
        retrieve(&changed),
    ])
    .await;
    let c = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let start = c.scan_located("P1", None).await.unwrap();
    let scan = c.scan_located("P1", start.next.as_deref()).await.unwrap();
    let first = c.read_located("P1", "R").await.unwrap();
    assert_eq!(&first, &scan.items[0]);
    assert_eq!(first.records.len(), 2);
    assert_eq!(first.records[0].text, "Term\tdate");
    assert_eq!(first.records[1].locator, "Table row R, column 3");
    assert_eq!(first.records[1].text, "Friday");
    let current = c.read_located("P1", "R").await.unwrap();
    assert_eq!(first.document.text, current.document.text);
    assert_ne!(first.document.revision, current.document.revision);
}

#[tokio::test]
async fn projects_visible_text_without_expanding_linked_content() {
    let page = json!({"object":"page","id":"P1","in_trash":false,"last_edited_time":"2026-11-09T12:10:00Z",
        "properties":{"name":{"type":"title","title":[{"plain_text":"Work"},{"plain_text":"flow"}]}}});
    let block = |id: &str, kind: &str, content: serde_json::Value| {
        json!({"object":"block","id":id,
        "type":kind,(kind):content,"in_trash":false,"has_children":false,
        "last_edited_time":"2026-11-09T12:10:00Z","parent":{"type":"page_id","page_id":"P1"}})
    };
    let todo = block(
        "B1",
        "to_do",
        json!({"rich_text":[{"plain_text":"Ask "},
        {"type":"mention","plain_text":"@Owner","href":"https://example.invalid/secret"}],"checked":true}),
    );
    let mut changed = todo.clone();
    changed["to_do"]["checked"] = false.into();
    let code = block(
        "B2",
        "code",
        json!({"rich_text":[{"plain_text":"x + y"}],"caption":[{"plain_text":"Total"}]}),
    );
    let math = block("B3", "equation", json!({"expression":"x^2"}));
    let external = block(
        "B4",
        "synced_block",
        json!({"rich_text":[{"plain_text":"Withheld"}]}),
    );
    let current = || reply("/v1/pages/P1?filter_properties=title", page.clone());
    let f=fixture(vec![current(),reply("/v1/blocks/P1/children?page_size=50",
        json!({"object":"list","has_more":false,"next_cursor":null,"results":[todo,code,math,external]})),
        current(),current(),reply("/v1/blocks/B1",changed)]).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let scan = client.scan("P1", None).await.unwrap();
    let text: Vec<_> = scan.items.iter().map(|d| d.text.as_str()).collect();
    assert_eq!(text, ["[x] Ask @Owner", "Total\nx + y", "x^2"]);
    assert_eq!(scan.items[0].title, "Workflow");
    let live = client.read("P1", "B1").await.unwrap();
    assert_eq!(live.text, "[ ] Ask @Owner");
    assert_ne!(live.revision, scan.items[0].revision);
}

#[tokio::test]
async fn select_a_page_and_reread_its_current_direct_text_blocks() {
    let page = json!({"object":"page","id":"P1","in_trash":false,"url":"https://www.notion.so/P1","last_edited_time":"2026-11-09T12:10:00Z",
        "properties":{"SOP":{"type":"title","title":[{"plain_text":"Billing"}]}}});
    let mut trashed = page.clone();
    trashed["in_trash"] = true.into();
    let block = json!({"object":"block","type":"paragraph","id":"B1","parent":{"type":"page_id","page_id":"P1"},"in_trash":false,"has_children":false,
        "last_edited_time":"2026-10-29T08:30:00Z","paragraph":{"rich_text":[{"plain_text":"Ask for "},{"plain_text":"receipts."}]}});
    let mut moved = block.clone();
    moved["parent"]["page_id"] = "P2".into();
    let child = json!({"object":"block","type":"child_page","parent":{"type":"page_id","page_id":"P1"},"in_trash":false,
        "id":"B2","child_page":{"title":"Private documents"}});
    let version = |r: Exchange| r.expect_header("notion-version", "2026-12-01");
    let current = || version(reply("/v1/pages/P1?filter_properties=title", page.clone()));
    let f = fixture(vec![
        version(
            reply("/v1/search", json!({"results":[page],"has_more":false}))
                .post(json!({"filter":{"property":"object","value":"page"},"page_size":50})),
        ),
        current(),
        version(reply(
            "/v1/blocks/P1/children?page_size=50",
            json!({"object":"list","results":[block,child],"has_more":true,"next_cursor":"C1"}),
        )),
        current(),
        version(reply("/v1/blocks/B1", block)),
        current(),
        version(reply("/v1/blocks/B1", moved)),
        version(reply("/v1/pages/P1?filter_properties=title", trashed)),
    ])
    .await;
    let c = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].name, "Billing");
    let page = c.scan("P1", None).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].text, "Ask for receipts.");
    assert!(page.next.is_some());
    assert_eq!(c.read("P1", "B1").await.unwrap(), page.items[0]);
    assert_eq!(c.read("P1", "B1").await, Err(Error::Denied));
    assert_eq!(c.read("P1", "B1").await, Err(Error::Denied));
}
