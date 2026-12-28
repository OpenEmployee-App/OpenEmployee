mod common;
use base64::{Engine, engine::general_purpose::STANDARD};
use common::*;
use openemployee_connectors::{Client, Error};
use serde_json::json;

#[tokio::test]
async fn discourse_refuses_a_partial_topic_page() {
    let auth = |r: Exchange| {
        r.anonymous()
            .expect_header("api-key", TOKEN)
            .expect_header("api-username", "reader")
    };
    let f = fixture(vec![
        auth(reply(
            "/c/8/show.json",
            json!({"category":{"id":8,"slug":"ops"}}),
        )),
        auth(reply(
            "/c/ops/8.json?page=0",
            json!({"errors":["access changed"],"topic_list":{"topics":[]}}),
        )),
    ])
    .await;
    let c = Client::new("discourse", &f.url, &format!("reader:{TOKEN}")).unwrap();
    assert_eq!(c.scan("8", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn xenforo_refuses_a_partial_thread_page() {
    let f = fixture(vec![
        reply(
            "/forums/8/threads?page=1",
            json!({"errors":[{"code":"denied"}],"threads":[],"pagination":{"last_page":1}}),
        )
        .anonymous()
        .expect_header("xf-api-key", TOKEN),
    ])
    .await;
    let c = Client::new("xenforo", &f.url, TOKEN).unwrap();
    assert_eq!(c.scan("8", None).await, Err(Error::Malformed));
}

#[tokio::test]
async fn discourse_requires_a_visible_regular_topic_with_the_same_id() {
    let info = |v| {
        reply("/t/18.json", v)
            .anonymous()
            .expect_header("api-key", TOKEN)
            .expect_header("api-username", "reader")
    };
    let f = fixture(vec![
        info(json!({"id":18,"category_id":8,"archetype":"regular","visible":true})),
        info(json!({"id":18,"category_id":9,"archetype":"private_message","visible":true})),
        info(json!({"id":18,"category_id":9,"archetype":"regular","visible":false})),
        info(json!({"id":19,"category_id":9,"archetype":"regular","visible":true})),
        info(json!({"id":18,"category_id":9,"archetype":"regular","visible":true})),
    ])
    .await;
    let c = Client::new("discourse", &f.url, &format!("reader:{TOKEN}")).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Denied,
        Error::Denied,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("8", "18").await, Err(e));
    }
    c.verify_record_departure("8", "18").await.unwrap();
}

#[tokio::test]
async fn xenforo_confirms_a_visible_thread_move_without_requesting_the_post() {
    let info = |v| {
        reply("/threads/18", json!({"thread":v}))
            .anonymous()
            .expect_header("xf-api-key", TOKEN)
    };
    let f=fixture(vec![
        info(json!({"thread_id":18,"node_id":8,"discussion_state":"visible"})),
        info(json!({"thread_id":18,"node_id":9,"discussion_state":"moderated"})),
        info(json!({"thread_id":18,"node_id":9,"discussion_state":"visible","discussion_type":"redirect"})),
        info(json!({"thread_id":19,"node_id":9,"discussion_state":"visible"})),
        info(json!({"thread_id":18,"node_id":9,"discussion_state":"visible"})),
    ]).await;
    let c = Client::new("xenforo", &f.url, TOKEN).unwrap();
    for e in [
        Error::CursorExpired,
        Error::Denied,
        Error::Denied,
        Error::Malformed,
    ] {
        assert_eq!(c.verify_record_departure("8", "18").await, Err(e));
    }
    c.verify_record_departure("8", "18").await.unwrap();
}

#[tokio::test]
async fn discourse_withholds_restricted_or_recategorized_topics() {
    let auth = |r: Exchange| {
        r.anonymous()
            .expect_header("api-key", TOKEN)
            .expect_header("api-username", "reader")
    };
    let row = json!({"id":18,"category_id":8,"archetype":"regular","visible":true,"title":"Ship date",
        "post_stream":{"posts":[{"post_type":1,"post_number":1,"hidden":false,"cooked":"<p>Friday</p>","updated_at":"2026-04-15T15:30:00Z"}]}});
    let mut moved = row.clone();
    moved["category_id"] = 12.into();
    let mut restricted = row.clone();
    restricted["archetype"] = "private_message".into();
    let f = fixture(vec![
        auth(reply(
            "/categories.json",
            json!({"category_list":{"categories":[{"id":8,"name":"Projects"}]}}),
        )),
        auth(reply(
            "/c/8/show.json",
            json!({"category":{"id":8,"slug":"projects"}}),
        )),
        auth(reply(
            "/c/projects/8.json?page=0",
            json!({"topic_list":{"topics":[{"id":18}]}}),
        )),
        auth(reply("/t/18.json", row.clone())),
        auth(reply("/t/18.json", row)),
        auth(reply("/t/18.json", moved)),
        auth(reply("/t/18.json", restricted)),
    ])
    .await;
    let c = Client::new("discourse", &f.url, &format!("reader:{TOKEN}")).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "8");
    let page = c.scan("8", None).await.unwrap();
    assert_eq!(page.items[0].text, "Friday");
    assert_eq!(c.read("8", "18").await.unwrap(), page.items[0]);
    assert_eq!(c.read("8", "18").await, Err(Error::Denied));
    assert_eq!(c.read("8", "18").await, Err(Error::Denied));
}

#[tokio::test]
async fn xenforo_restarts_if_the_listing_reorders_during_hydration() {
    let auth = |r: Exchange| r.anonymous().expect_header("xf-api-key", TOKEN);
    let list = "/api/forums/8/threads?page=1";
    let rows = (1..=5).map(|i| json!({"thread_id":i})).collect::<Vec<_>>();
    let mut requests = vec![
        auth(reply(
            "/api/forums",
            json!({"forums":[{"node_id":8,"title":"QA"}]}),
        )),
        auth(reply(
            list,
            json!({"threads":rows,"pagination":{"last_page":1}}),
        )),
    ];
    for i in (1..=4).chain([1]) {
        requests.push(auth(reply(&format!("/api/threads/{i}?with_first_post=1"),json!({
          "thread":{"thread_id":i,"node_id":8,"discussion_state":"visible","first_post_id":111,"title":"Question"},
          "first_post":{"thread_id":i,"post_id":111,"message_state":"visible","message":"Please confirm.","post_date":1700000000}}))));
    }
    requests.push(auth(reply(
        list,
        json!({"threads":[{"thread_id":2}],"pagination":{"last_page":1}}),
    )));
    let f = fixture(requests).await;
    let c = Client::new("xenforo", &format!("{}/api", f.url), TOKEN).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].name, "QA");
    let page = c.scan("8", None).await.unwrap();
    assert_eq!(page.items.len(), 4);
    assert_eq!(page.items[0].text, "Please confirm.");
    assert_eq!(c.read("8", "1").await.unwrap(), page.items[0]);
    assert_eq!(
        c.scan("8", page.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn testrail_verifies_project_and_suite_before_showing_test_steps() {
    let creds = format!("reader@example.org:{TOKEN}");
    let auth = |r: Exchange| r.authorization(format!("Basic {}", STANDARD.encode(&creds)));
    let suite = json!({"id":33,"project_id":10,"name":"Regression","is_completed":false});
    let case = json!({"id":8,"suite_id":33,"title":"Checkout","updated_on":1700000000,
        "custom_steps_separated":[{"content":"Add item","expected":"Total updates"}]});
    let f = fixture(vec![
        auth(reply(
            "/index.php?/api/v2/get_projects&is_completed=0&limit=1&offset=0",
            json!({"offset":0,"limit":1,"size":1,"projects":[{"id":10,"name":"Billing","is_completed":false}],"_links":{"next":null}}),
        )),
        auth(reply("/index.php?/api/v2/get_suites/10", json!([suite]))),
        auth(reply("/index.php?/api/v2/get_suite/33", suite.clone())),
        auth(reply(
            "/index.php?/api/v2/get_cases/10&suite_id=33&limit=50&offset=0",
            json!({"offset":0,"limit":50,"size":1,"cases":[case],"_links":{"next":null}}),
        )),
        active_suite(),
        auth(reply("/index.php?/api/v2/get_suite/33", suite)),
        auth(reply("/index.php?/api/v2/get_case/8", case.clone())),
        active_suite(),
        auth(reply("/index.php?/api/v2/get_case/8", case)),
        auth(reply(
            "/index.php?/api/v2/get_suite/33",
            json!({"id":33,"project_id":12}),
        )),
    ])
    .await;
    let c = Client::new("testrail", &f.url, &creds).unwrap();
    assert_eq!(c.discover(None).await.unwrap().items[0].id, "10|33");
    let page = c.scan("10|33", None).await.unwrap();
    assert_eq!(page.items[0].text, "Add item\nTotal updates");
    assert_eq!(c.read("10|33", "8").await.unwrap(), page.items[0]);
    assert_eq!(c.read("10|33", "8").await, Err(Error::Denied));
}

fn rail(path: &str, value: serde_json::Value) -> Exchange {
    reply(&format!("/index.php?/api/v2/{path}"), value).authorization(format!(
        "Basic {}",
        STANDARD.encode(format!("reader@example.org:{TOKEN}"))
    ))
}

fn active_suite() -> Exchange {
    rail(
        "get_suite/33",
        json!({"id":33,"project_id":10,"is_completed":false}),
    )
}

#[tokio::test]
async fn testrail_ambiguous_case_cannot_prove_a_read_or_departure() {
    let case = |data| rail("get_case/73", data);
    let f = fixture(vec![
        active_suite(),
        case(json!(null)).text(r#"{"id":73,"suite_id":42,"suite_\u0069d":33,"title":"Checkout","updated_on":1700000000}"#),
        active_suite(),
        case(json!({"id":73,"suite_id":33,"project_id":11,"title":"Checkout","updated_on":1700000000})),
        active_suite(),
        case(json!({"id":73,"suite_id":33,"title":"Checkout","updated_on":1700000000,
            "custom_steps_separated":[{"content":"Wait","error":"partial"}]})),
        active_suite(),
        case(json!(null)).text(r#"{"id":73,"suite_id":33,"is_deleted":false,"is_deleted":true}"#),
    ]).await;
    let c = Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    let duplicate = c.read_located("10|33", "73").await;
    let project = c.read_located("10|33", "73").await;
    let step = c.read_located("10|33", "73").await;
    let departure = c.verify_testrail_departure("10|33", "73").await;
    assert_eq!(
        [
            duplicate.is_ok(),
            project.is_ok(),
            step.is_ok(),
            departure.is_ok()
        ],
        [false; 4],
        "accepted duplicate suite, contradictory project, partial step, duplicate deletion"
    );
    assert_eq!(duplicate, Err(Error::Malformed));
    assert_eq!(project, Err(Error::Denied));
    assert_eq!(step, Err(Error::Malformed));
    assert_eq!(departure, Err(Error::Malformed));
}

#[tokio::test]
async fn testrail_a_list_cannot_outlive_its_active_suite() {
    let f = fixture(vec![
        active_suite(),
        rail(
            "get_cases/10&suite_id=33&limit=50&offset=0",
            json!({"offset":0,"limit":50,"size":1,"cases":[{"id":73,"suite_id":33,
                "title":"Checkout","updated_on":1700000000}],"_links":{"next":null}}),
        ),
        rail(
            "get_suite/33",
            json!({"id":33,"project_id":11,"is_completed":false}),
        ),
    ])
    .await;
    let c = Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    assert!(
        matches!(c.scan_located("10|33", None).await, Err(Error::Denied)),
        "published results after the suite changed projects"
    );
}

#[tokio::test]
async fn testrail_confirms_the_selected_case_after_the_scope_check() {
    let original = json!({"id":73,"suite_id":33,"title":"Checkout","updated_on":1700000000,
        "custom_steps_separated":[{"content":"Pay","expected":"Invoice generated"}]});
    let mut shifted = original.clone();
    shifted["custom_steps_separated"] = json!([{"content":"Pay\nInvoice generated"}]);
    let mut other = original.clone();
    other["id"] = json!(74);
    let mut requests = Vec::new();
    for last in [
        rail("get_case/73", shifted),
        rail("get_case/73", other),
        rail("get_case/73", json!(null))
            .status(429)
            .header("Retry-After", "61"),
        rail("get_case/73", original.clone()),
    ] {
        requests.extend([
            active_suite(),
            rail("get_case/73", original.clone()),
            active_suite(),
            last,
        ]);
    }
    let f = fixture(requests).await;
    let c = Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    let read = || c.read_located("10|33", "73");
    assert_eq!(read().await, Err(Error::Denied));
    assert_eq!(read().await, Err(Error::Malformed));
    assert_eq!(
        read().await,
        Err(Error::Throttled {
            retry_after_seconds: Some(61)
        })
    );
    assert_eq!(
        read().await.unwrap().records[1].locator,
        "Case C73 / Step 1 / Expected result"
    );
}

#[tokio::test]
async fn testrail_resumes_suites_before_advancing_to_the_next_active_project() {
    let projects = |id| {
        rail(
            "get_projects&is_completed=0&limit=1&offset=0",
            json!({"offset":0,"limit":1,"size":1,"projects":[{"id":id,"name":"Billing","is_completed":false}],
            "_links":{"next":"/api/v2/get_projects&limit=1&offset=1"}}),
        )
    };
    let first = || {
        rail(
            "get_suites/10",
            json!({"offset":0,"limit":2,"size":2,"suites":[
        {"id":33,"project_id":10,"name":"Regression","is_completed":false},
        {"id":34,"project_id":10,"name":"Old tests","is_completed":true}],
        "_links":{"next":"/api/v2/get_suites/10&limit=2&offset=2"}}),
        )
    };
    let f=fixture(vec![
        projects(10),first(),projects(10),
        rail("get_suites/10&limit=2&offset=2",json!({"offset":2,"limit":2,"size":1,
            "suites":[{"id":35,"project_id":10,"name":"Payment","is_completed":false}],"_links":{"next":null}})),
        rail("get_projects&is_completed=0&limit=1&offset=1",
            json!({"offset":1,"limit":1,"size":1,"projects":[{"id":11,"name":"HR","is_completed":false}],"_links":{"next":null}})),
        rail("get_suites/11",json!({"offset":0,"limit":250,"size":0,"suites":[],"_links":{"next":null}})),
        projects(10),first(),projects(11),
    ]).await;
    let c = Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    let page = c.discover(None).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, "10|33");
    let page = c.discover(page.next.as_deref()).await.unwrap();
    assert_eq!(page.items[0].name, "Billing: Payment");
    let page = c.discover(page.next.as_deref()).await.unwrap();
    assert!(page.items.is_empty() && page.next.is_none());
    let page = c.discover(None).await.unwrap();
    assert_eq!(
        c.discover(page.next.as_deref()).await,
        Err(Error::CursorExpired)
    );
}

#[tokio::test]
async fn testrail_rejects_invalid_discovery_positions_and_duplicate_legacy_suites() {
    let suite = json!({"id":33,"project_id":10,"name":"Regression","is_completed":false});
    let f = fixture(vec![
        rail(
            "get_projects&is_completed=0&limit=1&offset=0",
            json!({"offset":0,"limit":1,"size":1,"projects":[{"id":10,"name":"Billing","is_completed":false}],"_links":{"next":null}}),
        ),
        rail("get_suites/10", json!([suite,suite])),
    ]).await;
    let c = Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    assert_eq!(c.discover(None).await, Err(Error::Malformed));
    for cursor in [
        json!([0, null]),
        json!([0,{"project":0,"offset":2,"limit":2}]),
        json!([0,{"project":10,"offset":1,"limit":2}]),
        json!([0,{"project":10,"offset":2,"limit":0}]),
        json!([0,{"project":10,"offset":2,"limit":2,"unexpected":true}]),
        json!([0,{"project":10,"offset":4294967294u32,"limit":2}]),
    ] {
        assert_eq!(
            c.discover(Some(&cursor.to_string())).await,
            Err(Error::CursorExpired)
        );
    }
}

#[tokio::test]
async fn testrail_rejects_incomplete_case_pages_and_archived_collections() {
    let suite = || {
        rail(
            "get_suite/33",
            json!({"id":33,"project_id":10,"is_completed":false}),
        )
    };
    let rows: Vec<_> = (1..=50)
        .map(|id| {
            json!({"id":id,"suite_id":33,"title":"Checkout",
        "updated_on":1700000000,"custom_steps":"Add item"})
        })
        .collect();
    let valid = json!({"offset":0,"size":50,"limit":50,"cases":rows,
        "_links":{"next":"/api/v2/get_cases/10&limit=50&offset=50"}});
    let list = "get_cases/10&suite_id=33&limit=50&offset=0";
    let mut exchanges = vec![
        suite(),
        rail(list, valid.clone()),
        suite(),
        suite(),
        rail(
            "get_cases/10&suite_id=33&limit=50&offset=49",
            json!({"offset":49,"size":2,"limit":50,"cases":[rows[49],{"id":51,"suite_id":33,
                "title":"Refund","updated_on":1700000001}],"_links":{"next":null}}),
        ),
        suite(),
    ];
    let malformed = [
        ("/size", json!(49)),
        ("/offset", json!(50)),
        ("/limit", json!(51)),
        ("/_links", json!({})),
        ("/_links/next", json!(false)),
        (
            "/_links/next",
            json!("/api/v2/get_cases/10&limit=50&offset=100"),
        ),
        (
            "/_links/next",
            json!("/api/v2/get_cases/99&limit=50&offset=50"),
        ),
        (
            "/_links/next",
            json!("/api/v2/get_cases/10&suite_id=34&limit=50&offset=50"),
        ),
        ("/cases/1/id", json!(1)),
    ];
    for (key, value) in &malformed {
        let mut broken = valid.clone();
        *broken.pointer_mut(key).unwrap() = value.clone();
        exchanges.extend([suite(), rail(list, broken)]);
    }
    exchanges.push(rail(
        "get_suite/33",
        json!({"id":33,"project_id":10,"is_completed":true}),
    ));
    let f = fixture(exchanges).await;
    let c = Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    let page = c.scan("10|33", None).await.unwrap();
    assert_eq!(page.items.len(), 50);
    let page = c.scan("10|33", page.next.as_deref()).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, "51");
    assert!(page.next.is_none());
    for (key, _) in malformed {
        assert_eq!(c.scan("10|33", None).await, Err(Error::Malformed), "{key}");
    }
    assert_eq!(c.scan("10|33", None).await, Err(Error::Denied));
}

#[tokio::test]
async fn testrail_resumes_only_the_selected_suite_and_yields_each_case_once() {
    let cases = |id| {
        json!({"id":id,"suite_id":33,"title":"Checkout","updated_on":1700000000,
        "custom_steps_separated":[{"content":"Pay","expected":"Invoice generated"}]})
    };
    let page = |offset: u32, rows: Vec<serde_json::Value>, more: bool| {
        let next = more.then(|| {
            format!(
                "/api/v2/get_cases/10&suite_id=33&limit=50&offset={}",
                offset + 50
            )
        });
        [
            rail(
                "get_suite/33",
                json!({"id":33,"project_id":10,"is_completed":false}),
            ),
            rail(
                &format!("get_cases/10&suite_id=33&limit=50&offset={offset}"),
                json!({"offset":offset,"limit":50,"size":rows.len(),"cases":rows,"_links":{"next":next}}),
            ),
        ]
    };
    let mut exchanges = Vec::from(page(0, (1..=50).map(cases).collect(), true));
    exchanges.push(active_suite());
    exchanges.extend(page(49, (50..=99).map(cases).collect(), true));
    exchanges.push(active_suite());
    exchanges.extend(page(98, (99..=101).map(cases).collect(), false));
    exchanges.push(active_suite());
    let mut edited = cases(50);
    edited["custom_steps_separated"][0] = json!({"content":"Pay\nInvoice generated"});
    let mut moved = cases(50);
    moved["suite_id"] = 34.into();
    let mut deleted = cases(50);
    deleted["is_deleted"] = true.into();
    for rows in [
        vec![],
        vec![cases(51)],
        vec![edited],
        vec![moved],
        vec![deleted],
    ] {
        exchanges.extend(page(49, rows, false));
    }
    let f = fixture(exchanges).await;
    let client =
        || Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    let first = client().scan("10|33", None).await.unwrap();
    let cursor = first.next.as_deref().unwrap();
    let resumed = client();
    for wrong_collection in ["10|34", "11|33"] {
        assert_eq!(
            resumed.scan(wrong_collection, Some(cursor)).await,
            Err(Error::CursorExpired)
        );
    }
    for invalid in ["0", "49", "50", "{", "{}"] {
        assert_eq!(
            resumed.scan("10|33", Some(invalid)).await,
            Err(Error::CursorExpired)
        );
    }
    for (field, bad) in [
        ("offset", json!(0)),
        ("offset", json!(50)),
        ("anchor", json!("not-a-revision")),
        ("extra", json!(1)),
    ] {
        let mut invalid: serde_json::Value = serde_json::from_str(cursor).unwrap();
        invalid[field] = bad;
        assert_eq!(
            resumed.scan("10|33", Some(&invalid.to_string())).await,
            Err(Error::CursorExpired)
        );
    }
    let second = resumed.scan("10|33", Some(cursor)).await.unwrap();
    let last = resumed
        .scan("10|33", Some(second.next.as_deref().unwrap()))
        .await
        .unwrap();
    assert!(last.next.is_none());
    let ids = first
        .items
        .into_iter()
        .chain(second.items)
        .chain(last.items)
        .map(|row| row.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, (1..=101).map(|id| id.to_string()).collect::<Vec<_>>());
    for expected in [
        Error::CursorExpired,
        Error::CursorExpired,
        Error::CursorExpired,
        Error::Denied,
        Error::Denied,
    ] {
        assert_eq!(resumed.scan("10|33", Some(cursor)).await, Err(expected));
    }
}

#[tokio::test]
async fn testrail_needs_positive_membership_evidence_before_retiring_an_omitted_case() {
    let suite = || {
        rail(
            "get_suite/33",
            json!({"id":33,"project_id":10,"is_completed":false}),
        )
    };
    let case = |data| rail("get_case/73", data);
    let mut requests = vec![
        suite(),
        case(json!({"id":73,"suite_id":34})),
        suite(),
        suite(),
        case(json!({"id":73,"suite_id":33,"is_deleted":true})),
        suite(),
    ];
    for data in [
        json!({"id":73,"suite_id":33,"is_deleted":0}),
        json!({"id":74,"suite_id":34}),
        json!({"id":73,"is_deleted":true}),
        json!({"id":73,"suite_id":33,"is_deleted":"yes"}),
    ] {
        requests.extend([suite(), case(data)]);
    }
    for code in [400, 403, 404, 503] {
        requests.extend([suite(), case(json!({"error":"refused"})).status(code)]);
    }
    requests.push(rail(
        "get_suite/33",
        json!({"id":33,"project_id":11,"is_completed":false}),
    ));
    let f = fixture(requests).await;
    let c = Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    for expected in [
        Ok(()),
        Ok(()),
        Err(Error::CursorExpired),
        Err(Error::Malformed),
        Err(Error::Malformed),
        Err(Error::Malformed),
        Err(Error::Malformed),
        Err(Error::Denied),
        Err(Error::Missing),
        Err(Error::Unavailable),
        Err(Error::Denied),
    ] {
        assert_eq!(c.verify_testrail_departure("10|33", "73").await, expected);
    }
}

#[tokio::test]
async fn testrail_keeps_expected_results_distinct_when_flat_text_is_unchanged() {
    let suite = || {
        rail(
            "get_suite/33",
            json!({"id":33,"project_id":10,"is_completed":false}),
        )
    };
    let case = json!({"id":8,"suite_id":33,"title":"Checkout","updated_on":1700000000,
        "custom_preconds":"Open cart","custom_steps_separated":[
            {"content":"Add item","expected":null},
            {"shared_step_id":9,"content":"Private shared instruction","expected":"Hidden result"},
            {"content":"Pay","expected":"Invoice generated"}]});
    let mut shifted = case.clone();
    shifted["custom_steps_separated"][2] = json!({"content":"Pay\nInvoice generated"});
    let mut malformed = case.clone();
    malformed["custom_steps_separated"][0]["content"] = json!({"text":"not a step"});
    let mut deleted = case.clone();
    deleted["is_deleted"] = true.into();
    let f = fixture(vec![
        suite(),
        rail(
            "get_cases/10&suite_id=33&limit=50&offset=0",
            json!({"offset":0,"limit":50,"size":1,"cases":[case],"_links":{"next":null}}),
        ),
        suite(),
        suite(),
        rail("get_case/8", case.clone()),
        suite(),
        rail("get_case/8", case),
        suite(),
        rail("get_case/8", shifted.clone()),
        suite(),
        rail("get_case/8", shifted),
        suite(),
        rail("get_case/8", malformed),
        suite(),
        rail("get_case/8", deleted),
    ])
    .await;
    let c = Client::new("testrail", &f.url, &format!("reader@example.org:{TOKEN}")).unwrap();
    let scan = c.scan_located("10|33", None).await.unwrap();
    let read = c.read_located("10|33", "8").await.unwrap();
    assert_eq!(read, scan.items[0]);
    assert_eq!(
        read.document.text,
        "Open cart\nAdd item\nPay\nInvoice generated"
    );
    assert_eq!(
        read.records
            .iter()
            .map(|r| (r.locator.as_str(), r.text.as_str()))
            .collect::<Vec<_>>(),
        [
            ("Case C8 / Preconditions", "Open cart"),
            ("Case C8 / Step 1 / Action", "Add item"),
            ("Case C8 / Step 3 / Action", "Pay"),
            ("Case C8 / Step 3 / Expected result", "Invoice generated")
        ]
    );
    let moved = c.read_located("10|33", "8").await.unwrap();
    assert_eq!(moved.document.text, read.document.text);
    assert_ne!(moved.document.revision, read.document.revision);
    assert_eq!(c.read("10|33", "8").await, Err(Error::Malformed));
    assert_eq!(c.read("10|33", "8").await, Err(Error::Denied));
}
