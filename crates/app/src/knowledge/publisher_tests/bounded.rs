use super::*;

async fn ambiguous(f: Fixture, page: impl Fn(bool, bool) -> Vec<Reply>) {
    let before = f.step(page(true, false)).await;
    assert_eq!((before.state.as_str(), before.indexed), ("current", 1));
    for (present, reason) in [(false, "missing"), (true, "cursor_expired")] {
        let mut calls = page(false, false);
        calls.extend(page(present, true));
        let state = f.step(calls).await;
        assert_eq!(
            (state.state.as_str(), state.removed, state.indexed),
            (reason, 0, 1)
        );
        assert_eq!(state.completed_at, before.completed_at);
    }
    assert_eq!(f.step(page(true, false)).await.state, "current");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn airtable_does_not_retire_an_unreadable_field(pool: sqlx::PgPool) {
    let f = Fixture::for_source(pool, "airtable", "appA|tblB|fldC", "").await;
    ambiguous(f, |present, exact| {
        let schema = || get_reply("/meta/bases/appA/tables", json!({"tables":[{"id":"tblB","name":"Plans","fields":[{"id":"fldC","type":"singleLineText","name":"Terms"}]}]}));
        let mut path = String::from("/appA/tblB?fields%5B%5D=fldC&returnFieldsByFieldId=true&pageSize=50");
        if exact {
            path.push_str("&filterByFormula=RECORD_ID%28%29%3D%27recA%27");
        }
        let records = if present {
            json!([{"id":"recA","fields":{"fldC":"Terms"}}])
        } else if exact {
            json!([{"id":"recA","fields":{}}])
        } else {
            json!([])
        };
        vec![schema(), get_reply(path, json!({"records":records})), schema()]
    }).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn braintrust_does_not_retire_a_missing_dataset_row(pool: sqlx::PgPool) {
    let f = Fixture::for_source(pool, "braintrust", "D", "").await;
    ambiguous(f, |present, _| {
        let events = if present {
            json!([{"id":"E","dataset_id":"D","input":"When?","expected":"Today","_xact_id":"x1","created":"2026-12-14T12:00:00Z"}])
        } else {
            json!([])
        };
        vec![Reply {path:"/dataset/D/fetch".into(),request:Some(json!({"limit":50})),body:json!({"events":events})}]
    }).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn loopio_does_not_retire_a_missing_library_entry(pool: sqlx::PgPool) {
    let f = Fixture::for_source(pool, "loopio", "3", "").await;
    ambiguous(f, |present, _| {
        let items = if present {
            json!([{"id":9,"location":{"stack":{"id":3}},"questions":[{"text":"When?"}],"answer":{"text":"Today"},"lastUpdatedDate":"2026-12-14T12:00:00Z"}])
        } else {
            json!([])
        };
        vec![get_reply("/libraryEntries?pageSize=50&page=1&filter=%7B%22locations%22%3A%5B%7B%22stackID%22%3A3%7D%5D%7D",json!({"totalPages":1,"items":items}))]
    }).await;
}

fn spot(start: usize, limit: usize, ids: Value) -> Reply {
    get_reply(
        format!("/items?spot=A&start={start}&limit={limit}"),
        json!({"collection":ids}),
    )
}

fn item(id: usize, name: &str, allowed: bool) -> Reply {
    get_reply(
        format!("/items/{id}"),
        json!({"id":id.to_string(),"title":"Terms","can_download":allowed,"content_type":"File","content_name":name,"date_updated":"2026-12-14T12:00:00Z"}),
    )
}

fn confirm(id: usize) -> Vec<Reply> {
    let membership = || {
        (0..=200).step_by(50).map(|start| {
            let ids = if start == 200 {
                json!([{"id":id.to_string()}])
            } else {
                Value::Array(
                    (start..start + 50)
                        .map(|n| json!({"id":format!("other{n}")}))
                        .collect(),
                )
            };
            spot(start, 50, ids)
        })
    };
    let mut checks: Vec<_> = membership().collect();
    checks.push(item(id, "terms.pdf", true));
    checks.extend(membership());
    checks
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn highspot_checks_exclusions_in_later_polls_without_downloading_files(pool: sqlx::PgPool) {
    let f = Fixture::for_source(pool, "highspot", "A", "").await;
    let list = || spot(0, 4, json!([{"id":"1"},{"id":"2"},{"id":"3"}]));
    let mut calls = vec![list()];
    for id in 1..=3 {
        calls.extend([
            item(id, "terms.txt", true),
            get_reply(format!("/items/{id}/content"), json!("Policy")),
            item(id, "terms.txt", true),
        ]);
    }
    calls.push(list());
    let before = f.step(calls).await;
    assert_eq!((before.state.as_str(), before.indexed), ("current", 3));
    let held = f
        .step(vec![spot(0, 4, json!([])), spot(0, 4, json!([]))])
        .await;
    assert_eq!(
        (held.state.as_str(), held.pending_recheck),
        ("scanning", Some(3))
    );
    let member = || spot(0, 50, json!([{"id":"1"}]));
    let denied = f
        .step(vec![member(), item(1, "terms.pdf", false), member()])
        .await;
    assert_eq!((denied.state.as_str(), denied.removed), ("denied", 0));
    assert_eq!(denied.completed_at, before.completed_at);
    let mut batch = confirm(1);
    batch.extend(confirm(2));
    assert_eq!(batch.len(), 22);
    let pending = f.step(batch).await;
    assert_eq!(
        (
            pending.state.as_str(),
            pending.removed,
            pending.pending_recheck
        ),
        ("scanning", 2, Some(1))
    );
    assert_eq!(pending.completed_at, before.completed_at);
    let complete = f.step(confirm(3)).await;
    assert_eq!(
        (complete.state.as_str(), complete.removed, complete.indexed),
        ("current", 3, 0)
    );
}
