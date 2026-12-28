use super::*;

fn table() -> Value {
    block(
        "T",
        "Nested",
        "table",
        true,
        json!({"table_width":3,"has_column_header":true,"has_row_header":true}),
    )
}
fn section() -> Value {
    item("Nested", "P1", "Contract dates", true)
}
fn heading(name: &str) -> Value {
    block(
        "Header",
        "T",
        "table_row",
        false,
        json!({"cells":[[{"plain_text":"Account"}],[],[{"plain_text":name}]]}),
    )
}
fn row() -> Value {
    block(
        "Row",
        "T",
        "table_row",
        false,
        json!({"cells":[[{"plain_text":"Acme"}],[],[{"plain_text":"Friday 1200"}]]}),
    )
}
fn first(value: Value) -> Exchange {
    reply("/v1/blocks/T/children?page_size=1",
        json!({"object":"list","type":"block","has_more":true,"next_cursor":"rows","results":[value]}))
    .expect_header("notion-version",VERSION)
}
fn prefix() -> Vec<Exchange> {
    vec![
        current_page(),
        children("P1", "", json!([section()]), None),
        current_page(),
        retrieve(&section()),
        children("Nested", "", json!([table()]), None),
        retrieve(&section()),
    ]
}
fn path() -> [Exchange; 2] {
    [retrieve(&table()), retrieve(&section())]
}
fn get() -> [Exchange; 4] {
    [
        current_page(),
        retrieve(&row()),
        retrieve(&table()),
        retrieve(&section()),
    ]
}

async fn table_position(client: &Client) -> String {
    let first = client.scan_located("P1", None).await.unwrap().next.unwrap();
    client
        .scan_located("P1", Some(&first))
        .await
        .unwrap()
        .next
        .unwrap()
}

#[tokio::test]
async fn nested_headings_are_citable_without_changing_values_or_persisting_headers_in_the_cursor() {
    let column = heading("Renewal\ndue");
    let mut requests = prefix();
    requests.push(current_page());
    requests.extend(path());
    requests.push(first(column.clone()));
    requests.push(children("T", "", json!([column]), Some("next")));
    requests.extend(path());
    requests.push(first(column.clone()));
    requests.push(current_page());
    requests.extend(path());
    requests.push(first(column.clone()));
    requests.push(children("T", "&start_cursor=next", json!([row()]), None));
    requests.push(children("T", "", json!([column]), Some("next")));
    requests.extend(path());
    requests.push(first(column.clone()));
    requests.push(current_page());
    requests.extend(get());
    requests.push(first(column.clone()));
    requests.extend(path());
    requests.push(retrieve(&row()));
    let f = fixture(requests).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let position = table_position(&client).await;
    let headings = client.scan_located("P1", Some(&position)).await.unwrap();
    assert_eq!(headings.items[0].records.len(), 2);
    assert_eq!(
        headings.items[0].records[1].locator,
        "Table row Header, column 3"
    );
    let next = headings.next.unwrap();
    assert!(!next.contains("Renewal") && !next.contains("Account"));
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let tail = client.scan_located("P1", Some(&next)).await.unwrap();
    assert!(tail.next.is_none());
    let live = client.read_located("P1", "Row").await.unwrap();
    assert_eq!(tail.items.as_slice(), std::slice::from_ref(&live));
    assert_eq!(live.document.text, "Acme\t\tFriday 1200");
    assert_eq!(live.records.len(), 2);
    assert_eq!(
        live.records[0].locator,
        r#"Table row Row, column 1 / "Account""#
    );
    assert_eq!(
        live.records[1].locator,
        r#"Table row Row, column 3 / "Renewal due" / row "Acme""#
    );
    assert_eq!(live.records[1].text, "Friday 1200");
}

#[tokio::test]
async fn deepest_terminal_continuation_fits_the_published_request_bound() {
    let mut requests = Vec::new();
    let mut chain = Vec::new();
    let mut parent = String::from("P1");
    // Seven nested sections and a table exhaust the supported depth.
    for depth in 1..=8 {
        let child = match depth {
            8 => table(),
            7 => item("Nested", &parent, "Contract dates", true),
            _ => item(&format!("section-{depth}"), &parent, "Section", true),
        };
        requests.push(current_page());
        requests.extend(chain.iter().rev().map(retrieve));
        requests.push(children(&parent, "", json!([child]), None));
        requests.extend(chain.iter().rev().map(retrieve));
        parent = child["id"].as_str().unwrap().to_owned();
        chain.push(child);
    }
    let checked_path = || {
        chain
            .iter()
            .rev()
            .map(retrieve)
            .chain([first(heading("Renewal"))])
    };
    let previous = || children("T", "", json!([heading("Renewal")]), Some("tail"));
    requests.push(current_page());
    requests.extend(checked_path());
    requests.push(previous());
    requests.extend(checked_path());
    let start = requests.len();
    requests.push(current_page());
    requests.extend(checked_path());
    requests.push(children("T", "&start_cursor=tail", json!([row()]), None));
    requests.push(previous());
    requests.extend(checked_path());
    requests.push(current_page());
    let final_requests = requests.len() - start;
    let reader_start = requests.len();
    requests.extend([current_page(), retrieve(&row())]);
    requests.extend(checked_path());
    requests.extend(chain.iter().rev().map(retrieve));
    requests.push(retrieve(&row()));
    let reader_requests = requests.len() - reader_start;
    let f = fixture(requests).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let mut cursor = None;
    for _ in 0..9 {
        cursor = Some(
            client
                .scan("P1", cursor.as_deref())
                .await
                .unwrap()
                .next
                .unwrap(),
        );
    }
    let last = client.scan("P1", cursor.as_deref()).await.unwrap();
    assert!(last.next.is_none());
    assert_eq!(last.items[0].id, "Row");
    assert_eq!(client.read("P1", "Row").await.unwrap(), last.items[0]);
    assert_eq!(reader_requests, 20);
    let notion = openemployee_connectors::manifests()
        .iter()
        .find(|m| m.provider == "notion")
        .unwrap();
    assert!(
        final_requests <= notion.max_round_trips,
        "used {final_requests} requests, published maximum {}",
        notion.max_round_trips
    );
}

#[tokio::test]
async fn a_header_only_page_cannot_confirm_an_additional_row() {
    let mut requests = Vec::from(get());
    requests.push(reply("/v1/blocks/T/children?page_size=1", json!({
        "object":"list","type":"block","has_more":false,"next_cursor":null,"results":[heading("Renewal")]
    })));
    requests.extend(path());
    let f = fixture(requests).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    assert_eq!(
        client.read_located("P1", "Row").await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn a_header_edit_without_a_new_block_timestamp_invalidates_each_batch() {
    for during in [true, false] {
        let column = heading("Renewal");
        let mut requests = prefix();
        requests.push(current_page());
        requests.extend(path());
        requests.push(first(column.clone()));
        requests.push(children("T", "", json!([column]), Some("next")));
        requests.extend(path());
        if !during {
            requests.push(first(column.clone()));
            requests.push(current_page());
            requests.extend(path());
        }
        requests.push(first(heading("Payment")));
        let f = fixture(requests).await;
        let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
        let mut position = table_position(&client).await;
        if !during {
            position = client
                .scan_located("P1", Some(&position))
                .await
                .unwrap()
                .next
                .unwrap();
        }
        assert_eq!(
            client.scan_located("P1", Some(&position)).await,
            Err(Error::CursorExpired)
        );
    }
}

#[tokio::test]
async fn a_moved_table_or_an_unreadable_header_never_supplies_a_label() {
    let mut moved = section();
    moved["parent"]["page_id"] = json!("P2");
    let mut requests = Vec::new();
    requests.extend(get());
    requests.push(first(heading("Renewal due")));
    requests.extend([retrieve(&table()), retrieve(&moved)]);
    let mut wrong = heading("Other table");
    wrong["parent"]["block_id"] = json!("Another");
    let mut partial = heading("Other column");
    partial["table_row"]["cells"]
        .as_array_mut()
        .unwrap()
        .remove(1);
    let mut archived = heading("Withdrawn");
    archived["in_trash"] = json!(true);
    let mut ambiguous = heading("Other scope");
    ambiguous["parent"]["page_id"] = json!("P1");
    let mut errored = heading("Partial label");
    errored["errors"] = json!([{"code":"partial"}]);
    for invalid in [wrong, partial, archived, ambiguous, errored] {
        requests.extend(get());
        requests.push(first(invalid));
    }
    requests.extend(get());
    requests.push(first(heading("Hidden")).status(403));
    requests.extend(get());
    requests.push(
        first(heading("Slow"))
            .status(429)
            .header("Retry-After", "17"),
    );
    let f = fixture(requests).await;
    let client = Client::new("notion", &format!("{}/v1", f.url), TOKEN).unwrap();
    let load = || client.read_located("P1", "Row");
    assert_eq!(load().await, Err(Error::Denied));
    for _ in 0..5 {
        assert_eq!(load().await, Err(Error::Malformed));
    }
    assert_eq!(load().await, Err(Error::Denied));
    assert_eq!(
        load().await,
        Err(Error::Throttled {
            retry_after_seconds: Some(17)
        })
    );
}
