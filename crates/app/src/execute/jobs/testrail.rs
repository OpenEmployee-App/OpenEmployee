//! Compare two closed runs with the same test definitions. Never create a
//! TestRail result: the testers, not the worker, attest to the two builds.
use super::{Runtime, checked_endpoint, unique_record};
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_domain::{
    canonical_json,
    presets::jobs::testrail::{Comparison, Scope, credentials, scope},
    sha256,
};
use openemployee_store::{Lease, LivePermit, Store};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

struct Reader<'a> {
    runtime: &'a Runtime,
    store: &'a Store,
    lease: &'a Lease,
    permit: &'a LivePermit,
    email: &'a str,
    key: &'a str,
    encoded: String,
}

impl Reader<'_> {
    async fn get(&self, route: &str) -> Option<Value> {
        self.store
            .recheck_record(self.lease, self.permit)
            .await
            .ok()?;
        let mut url = checked_endpoint(&self.permit.connection().endpoint).ok()?;
        url.set_path("/index.php");
        url.set_query(Some(&format!("/api/v2/{route}")));
        let response = self
            .runtime
            .client
            .get(url)
            .basic_auth(self.email, Some(self.key))
            .header("accept", "application/json")
            .header("content-type", "application/json")
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .send()
            .await
            .ok()?;
        if !super::complete_record(&response) {
            return None;
        }
        let body = unique_record(response, 1_048_576, Some(self.key)).await?;
        (body.get("error").is_none()
            && body.get("errors").is_none()
            && !crate::execute::contains_credential(&body, &self.encoded))
        .then_some(body)
    }
}

fn statuses(body: &Value) -> Option<()> {
    let rows = body.as_array()?;
    for (id, name) in [(1, "passed"), (5, "failed")] {
        let mut found = rows.iter().filter(|v| v["id"] == id || v["name"] == name);
        let row = found.next()?;
        if found.next().is_some()
            || row["id"] != id
            || row["name"] != name
            || row["is_system"] != true
            || row["is_final"] != true
            || row["is_untested"] != false
        {
            return None;
        }
    }
    Some(())
}

// A grant covers one complete, bounded run. Never fetch a continuation or
// silently treat the first page as all the evidence.
fn page<'a>(response: &'a Value, key: &str, count: usize) -> Option<&'a [Value]> {
    let rows = response[key].as_array()?;
    (response["offset"] == 0
        && response["limit"] == 250
        && response["size"] == count
        && rows.len() == count
        && response.pointer("/_links/next") == Some(&Value::Null)
        && response.pointer("/_links/prev") == Some(&Value::Null))
    .then_some(rows)
}

fn text(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn criteria(test: &Value) -> Option<String> {
    let steps = test["custom_steps_separated"]
        .as_array()
        .is_some_and(|steps| {
            !steps.is_empty()
                && steps
                    .iter()
                    .all(|step| text(&step["content"]) && text(&step["expected"]))
        });
    if !text(&test["title"]) || !(steps || text(&test["custom_expected"])) {
        return None;
    }
    // Run-specific test IDs, assignees and statuses will differ. Hash the
    // actual case snapshots, not just their persistent case IDs.
    let fields: Value = test
        .as_object()?
        .iter()
        .filter(|(k, _)| {
            k.starts_with("custom_")
                || matches!(k.as_str(), "title" | "case_id" | "type_id" | "refs")
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    Some(sha256(&canonical_json(&fields)))
}

struct Window {
    created: u64,
    closed: u64,
    failed: usize,
}

fn closed(run: &Value, scope: &Scope, id: u64, c: &Comparison) -> Option<Window> {
    let created = run["created_on"].as_u64()?;
    let ended = run["completed_on"].as_u64()?;
    let failed = usize::try_from(run["failed_count"].as_u64()?).ok()?;
    let mut config: Vec<u64> = serde_json::from_value(run["config_ids"].clone()).ok()?;
    config.sort_unstable();
    if run["id"] != id
        || run["project_id"] != scope.project
        || run["suite_id"] != scope.suite
        || run["is_completed"] != true
        || run["is_archived"] != false
        || run.get("dataset_id") != Some(&Value::Null)
        || config != c.config_ids
        || created == 0
        || ended < created
        || ended > chrono::Utc::now().timestamp() as u64
        || run["blocked_count"] != 0
        || run["untested_count"] != 0
        || run["retest_count"] != 0
        || run
            .as_object()?
            .iter()
            .any(|(k, v)| k.starts_with("custom_status") && k.ends_with("_count") && v != 0)
        || (id == scope.original) != (failed > 0)
        || run["passed_count"] != c.cases.len().checked_sub(failed)?
    {
        return None;
    }
    Some(Window {
        created,
        closed: ended,
        failed,
    })
}

struct Test {
    id: u64,
    criteria: String,
    failed: bool,
    result: u64,
    tested: u64,
}

type Batch = BTreeMap<u64, Test>;

fn snapshot(
    tests: &Value,
    states: &Value,
    run: u64,
    window: &Window,
    c: &Comparison,
) -> Option<Batch> {
    let n = c.cases.len();
    let mut current = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for state in page(states, "results", n)? {
        let id = state["id"].as_u64()?;
        let test_id = state["test_id"].as_u64()?;
        if id == 0 || test_id == 0 || !ids.insert(id) || current.insert(test_id, state).is_some() {
            return None;
        }
    }
    let (tester, build) = if window.failed > 0 {
        (c.original_tester, &c.original_build)
    } else {
        (c.retest_tester, &c.fixed_build)
    };
    let mut batch = Batch::new();
    for test in page(tests, "tests", n)? {
        let id = test["id"].as_u64()?;
        let case = test["case_id"].as_u64()?;
        let result = current.remove(&id)?;
        let tested = result["created_on"].as_u64()?;
        let failed = match test["status_id"].as_u64()? {
            1 => false,
            5 => true,
            _ => return None,
        };
        if test["run_id"] != run
            || result["case_id"] != case
            || result["status_id"] != test["status_id"]
            || result["version"].as_str()? != build
            || result["created_by"] != tester
            || result
                .get("updated_by")
                .is_some_and(|v| !v.is_null() && v != tester)
            || !(window.created..=window.closed).contains(&tested)
        {
            return None;
        }
        if failed {
            // TestRail's server-side defect filter uses substring matching.
            // A returned BUG-120 is not evidence for a requested BUG-12.
            if !result["defects"]
                .as_str()?
                .split(',')
                .any(|d| d.trim() == c.defect)
            {
                return None;
            }
        } else {
            let defects = result.get("defects")?;
            if !defects.is_null() && !defects.as_str()?.trim().is_empty() {
                return None;
            }
            if !result["custom_step_results"].is_null()
                && result["custom_step_results"]
                    .as_array()?
                    .iter()
                    .any(|s| s["status_id"] != 1)
            {
                return None;
            }
        }
        let entry = Test {
            id,
            criteria: criteria(test)?,
            failed,
            result: result["id"].as_u64()?,
            tested,
        };
        if batch.insert(case, entry).is_some() {
            return None;
        }
    }
    (batch.keys().eq(c.cases.iter())
        && batch.values().filter(|t| t.failed).count() == window.failed)
        .then_some(batch)
}

impl Reader<'_> {
    async fn identity(&self, c: &Comparison) -> Option<()> {
        let current = self.get(&format!("get_current_user/{}", c.reader)).await?;
        (current["id"] == c.reader
            && current["is_active"] == true
            && current["email"].as_str()?.eq_ignore_ascii_case(self.email))
        .then_some(())
    }

    async fn cases(&self, id: u64, window: &Window, c: &Comparison) -> Option<Batch> {
        let tests = self
            .get(&format!("get_tests/{id}&limit=250&offset=0"))
            .await?;
        let states = self
            .get(&format!("get_test_states_for_run/{id}&limit=250&offset=0"))
            .await?;
        snapshot(&tests, &states, id, window, c)
    }
}

pub(in crate::execute) async fn read(
    runtime: &Runtime,
    store: &Store,
    lease: &Lease,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    let token = token?;
    let (email, key) = credentials(token)?;
    let client = Reader {
        runtime,
        store,
        lease,
        permit,
        email,
        key,
        encoded: STANDARD.encode(token),
    };
    let e = permit.effect();
    let scope = scope(&e.target.resource)?;
    let c = Comparison::parse(e.arguments.get("comparison")?)?;
    client.identity(&c).await?;
    statuses(&client.get("get_statuses").await?)?;
    let original = format!("get_run/{}", scope.original);
    let retest = format!("get_run/{}", scope.retest);
    let first = client.get(&original).await?;
    let before = closed(&first, &scope, scope.original, &c)?;
    let second = client.get(&retest).await?;
    let after = closed(&second, &scope, scope.retest, &c)?;
    if after.created <= before.closed {
        return None;
    }
    let baseline = client.cases(scope.original, &before, &c).await?;
    let rerun = client.cases(scope.retest, &after, &c).await?;
    let mut tests = BTreeSet::new();
    let mut results = BTreeSet::new();
    let mut evidence = Vec::new();
    for id in &c.cases {
        let a = baseline.get(id)?;
        let b = rerun.get(id)?;
        if a.criteria != b.criteria
            || !tests.insert(a.id)
            || !tests.insert(b.id)
            || !results.insert(a.result)
            || !results.insert(b.result)
        {
            return None;
        }
        evidence.push(json!({"case":id,"criteria_sha256":a.criteria,
            "original":{"test":a.id,"result":a.result,"tested_on":a.tested,"failed":a.failed},
            "retest":{"test":b.id,"result":b.result,"tested_on":b.tested,"passed":true}}));
    }
    if client.get(&original).await? != first || client.get(&retest).await? != second {
        return None;
    }
    client.identity(&c).await?;
    store.recheck_record(lease, permit).await.ok()?;
    Some(
        json!({"reader":c.reader,"project":scope.project,"suite":scope.suite,"config_ids":c.config_ids,
        "defect":c.defect,"original":{"run":scope.original,"build":c.original_build,"tester":c.original_tester,
            "closed_on":before.closed,"failed_count":before.failed},
        "retest":{"run":scope.retest,"build":c.fixed_build,"tester":c.retest_tester,
            "closed_on":after.closed,"passed_count":c.cases.len()},"cases":evidence}),
    )
}
