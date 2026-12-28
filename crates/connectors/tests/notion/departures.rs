use super::*;

#[tokio::test]
async fn positive_removal_evidence_is_required_even_after_a_complete_list() {
    let leaf = item("NOTE", "P1", "Meeting room", false);
    let mut archived = leaf.clone();
    archived["in_trash"] = true.into();
    let mut error = archived.clone();
    error["error"] = json!("incomplete");
    let mut wrong = archived.clone();
    wrong["id"] = "OTHER".into();
    let mut invalid_parent = leaf.clone();
    invalid_parent["parent"]["page_id"] = "unknown".into();
    let mut moved = leaf.clone();
    moved["parent"]["page_id"] = "11111111-0000-4000-8000-000000000002".into();
    let mut partial = leaf.clone();
    partial["bulleted_list_item"] = Value::Null;
    for (block, expected) in [
        (leaf, Err(Error::CursorExpired)),
        (partial, Err(Error::Malformed)),
        (invalid_parent, Err(Error::Malformed)),
        (error, Err(Error::Malformed)),
        (wrong, Err(Error::Denied)),
        (item("NOTE", "P1", "   ", false), Ok(())),
        (archived, Ok(())),
        (moved, Ok(())),
    ] {
        let f = fixture(vec![
            current_page(),
            reply("/v1/blocks/NOTE", block).expect_header("notion-version", VERSION),
        ])
        .await;
        let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
        assert_eq!(client.verify_notion_departure("P1", "NOTE").await, expected);
    }
}

#[tokio::test]
async fn two_deep_departures_fit_the_published_request_limit() {
    let mut path = Vec::new();
    let mut parent = "P1".to_owned();
    for n in 1..=8 {
        let id = format!("B{n}");
        path.push(item(&id, &parent, "Section", true));
        parent = id;
    }
    path[0]["in_trash"] = true.into();
    let mut requests = Vec::new();
    for _ in 0..2 {
        requests.push(current_page());
        requests.push(retrieve(&item("NOTE", &parent, "Meeting room", false)));
        requests.extend(path.iter().rev().map(retrieve));
        requests.push(retrieve(&item("NOTE", &parent, "Meeting room", false)));
    }
    let max = openemployee_connectors::manifests()
        .iter()
        .find(|m| m.provider == "notion")
        .unwrap()
        .max_round_trips;
    assert_eq!(requests.len(), 22);
    assert!(requests.len() <= max);
    let f = fixture(requests).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    for _ in 0..2 {
        client.verify_notion_departure("P1", "NOTE").await.unwrap();
    }
}

#[tokio::test]
async fn an_escaped_child_or_unresolved_parent_cannot_confirm_departure() {
    let leaf = item("NOTE", "B1", "Meeting room", false);
    let mut trashed = item("B1", "P1", "Section", true);
    trashed["in_trash"] = true.into();
    let f = fixture(vec![
        current_page(),
        retrieve(&leaf),
        retrieve(&trashed),
        retrieve(&item("NOTE", "P1", "Meeting room", false)),
    ])
    .await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    assert_eq!(
        client.verify_notion_departure("P1", "NOTE").await,
        Err(Error::CursorExpired)
    );
    for (reply, expected) in [
        (
            retrieve(&item("B1", "P1", "Live section", true)),
            Err(Error::CursorExpired),
        ),
        (
            retrieve(&item("B1", "NOTE", "Cycle", true)),
            Err(Error::Malformed),
        ),
        (
            reply("/v1/blocks/B1", json!({})).status(404),
            Err(Error::Missing),
        ),
        (
            reply("/v1/blocks/B1", json!({})).status(403),
            Err(Error::Denied),
        ),
    ] {
        let f = fixture(vec![current_page(), retrieve(&leaf), reply]).await;
        let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
        assert_eq!(client.verify_notion_departure("P1", "NOTE").await, expected);
    }
}
