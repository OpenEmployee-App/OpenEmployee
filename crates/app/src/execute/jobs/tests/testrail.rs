use super::*;
use axum::{
    extract::{OriginalUri, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use openemployee_store::Revocable;

const ROLE: &str = include_str!("../../../../../../fixtures/roles/quality-assurance.json");
pub(super) const EMAIL: &str = "qa-reader@example.invalid";
const TARGET: &str = "3/41/715/717";

pub(super) fn comparison() -> Value {
    json!({"reader":8,"original_tester":10,"retest_tester":12,
        "original_build":"run-1512","fixed_build":"run-1515","defect":"P-321",
        "cases":[9,12],"config_ids":[36]})
}

fn batch(retest: bool) -> Value {
    let (id, start, test, build, tester, status) = if retest {
        (717, 1700001000, 631, "run-1515", 12, 1)
    } else {
        (715, 1700000000, 531, "run-1512", 10, 5)
    };
    let defects = (!retest).then_some("P-12, P-321");
    let page = json!({"offset":0,"limit":250,"size":2,"_links":{"prev":null,"next":null}});
    let mut tests = page.clone();
    tests["tests"] = json!([
        {"run_id":id,"case_id":9,"id":test,"status_id":status,
            "title":"Private: edit", "custom_steps_separated":[{"content":"Edit row","expected":"Value saved"}]},
        {"run_id":id,"case_id":12,"id":test+1,"status_id":1,
            "title":"Private: read","custom_expected":"Value loaded","refs":"REQ-12"}
    ]);
    let mut states = page;
    // Provider order differs across endpoints. Join by test + case identity.
    states["results"] = json!([
        {"id":test+2001,"case_id":12,"test_id":test+1,"status_id":1,"created_by":tester,
            "version":build,"created_on":start+12,"comment":"Private notes","defects":null},
        {"id":test+2000,"case_id":9,"test_id":test,"status_id":status,"created_by":tester,
            "version":build,"created_on":start+4,"comment":"Private notes","defects":defects,
            "custom_step_results":[{"status_id":status}],"updated_by":tester}
    ]);
    json!({"run":{"id":id,"project_id":3,"suite_id":41,"config_ids":[36],
        "created_on":start,"completed_on":start+30,"is_completed":true,
        "is_archived":false,"dataset_id":null,"passed_count":if retest {2} else {1},
        "blocked_count":0,"retest_count":0,"untested_count":0,"failed_count":if retest {0} else {1},
        "custom_status1_count":0,"description":"Private run details"},
        "tests":tests,"states":states})
}

fn responses() -> Value {
    json!({"identity":{"id":8,"is_active":true,"email":EMAIL,"name":"Private name"},
        "statuses":[{"id":1,"is_system":true,"is_final":true,"name":"passed","is_untested":false},
            {"id":5,"is_system":true,"is_final":true,"name":"failed","is_untested":false}],
        "original":batch(false),"retest":batch(true)})
}

struct Site {
    data: Value,
    calls: Vec<&'static str>,
    refusal: Option<StatusCode>,
    reopen: bool,
    revoke: Option<(Store, Human, Uuid)>,
}
type Shared = Arc<Mutex<Site>>;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_ranged_states_cannot_verify_a_retest(pool: sqlx::PgPool) {
    let (run, site) = setup(pool, comparison()).await;
    run.refuse_partial(8, "/index.php").await;
    assert_eq!(site.lock().unwrap().calls.last(), Some(&"/retest/states"));
}

async fn get_v2(
    State(site): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let auth = STANDARD.encode(format!("{EMAIL}:{TOKEN}"));
    assert_eq!(headers["authorization"], format!("Basic {auth}"));
    assert_eq!(headers["content-type"], "application/json");
    let path = match uri.query().unwrap().strip_prefix("/api/v2/").unwrap() {
        "get_current_user/8" => "/identity",
        "get_statuses" => "/statuses",
        "get_run/715" => "/original/run",
        "get_run/717" => "/retest/run",
        "get_tests/715&limit=250&offset=0" => "/original/tests",
        "get_tests/717&limit=250&offset=0" => "/retest/tests",
        "get_test_states_for_run/715&limit=250&offset=0" => "/original/states",
        "get_test_states_for_run/717&limit=250&offset=0" => "/retest/states",
        _ => panic!("unexpected TestRail route"),
    };
    let (response, revoke) = {
        let mut s = site.lock().unwrap();
        let mut body = s.data.pointer(path).unwrap().clone();
        if s.reopen && path == "/retest/run" && s.calls.contains(&path) {
            body["is_completed"] = json!(false);
        }
        s.calls.push(path);
        if path == "/original/tests" {
            if let Some(code) = s.refusal {
                return (code, Json(body)).into_response();
            }
            (body, s.revoke.take())
        } else {
            (body, None)
        }
    };
    if let Some((store, admin, connection)) = revoke {
        store
            .revoke(&admin, Revocable::Connection, connection)
            .await
            .unwrap();
    }
    Json(response).into_response()
}

async fn setup(pool: sqlx::PgPool, proposal: Value) -> (Run, Shared) {
    let site = Arc::new(Mutex::new(Site {
        data: responses(),
        calls: vec![],
        refusal: None,
        reopen: false,
        revoke: None,
    }));
    let app = Router::new()
        .route("/index.php", get(get_v2))
        .with_state(site.clone());
    let steps = json!([{"capability":"qa.retest.record","resource":TARGET,"arguments":{"comparison":proposal}}]);
    let run = Run::start(pool, app, Preset::Testrail, "/", ROLE, TARGET, steps).await;
    (run, site)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_records_an_independent_retest_of_the_approved_failed_build(pool: sqlx::PgPool) {
    let (run, site) = setup(pool, comparison()).await;
    let receipt = run.verified().await;
    assert_eq!(receipt["reader"], 8);
    assert_eq!(receipt["defect"], "P-321");
    assert_eq!(
        receipt["original"],
        json!({"run":715,"build":"run-1512","tester":10,"closed_on":1700000030,"failed_count":1})
    );
    assert_eq!(
        receipt["retest"],
        json!({"run":717,"build":"run-1515","tester":12,"closed_on":1700001030,"passed_count":2})
    );
    let cases = receipt["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 2);
    assert_eq!(cases[0]["case"], 9);
    assert_eq!(cases[0]["original"]["failed"], true);
    assert_eq!(cases[0]["original"]["result"], 2531);
    assert_eq!(cases[0]["retest"]["result"], 2631);
    assert_eq!(cases[1]["original"]["failed"], false);
    assert_eq!(cases[1]["retest"]["passed"], true);
    for excluded in ["Private", EMAIL, "Value saved", "P-12", TOKEN] {
        assert!(!receipt.to_string().contains(excluded));
    }
    assert_eq!(
        site.lock().unwrap().calls,
        [
            "/identity",
            "/statuses",
            "/original/run",
            "/retest/run",
            "/original/tests",
            "/original/states",
            "/retest/tests",
            "/retest/states",
            "/original/run",
            "/retest/run",
            "/identity"
        ]
    );
    run.finish().await;
}

// A queue poll can skip a busy row before any model or provider call.
// Wait only for the original, still-queued revision. Never retry a result.
async fn checked_step(run: &Run, mut step: Step, label: &str) -> Step {
    let start = tokio::time::Instant::now();
    let mut revision = None;
    while step == Step::Idle {
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT t.revision FROM tasks t JOIN seats s ON s.id=t.seat_id
             WHERE t.id=$1 AND t.state='queued' AND NOT s.paused
             AND NOT EXISTS (SELECT FROM leases WHERE seat_id=t.seat_id)",
        )
        .bind(run.task)
        .fetch_optional(run.store.postgres())
        .await
        .unwrap();
        let current = current.expect("idle poll did not leave a queued TestRail task");
        assert_eq!(*revision.get_or_insert(current), current, "{label}");
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "TestRail task stayed idle: {label}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
        step = run.step().await;
    }
    step
}

async fn held(run: &Run, label: &str) {
    let step = checked_step(run, run.step().await, label).await;
    assert_eq!(step, Step::Held { task_id: run.task }, "{label}");
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    assert!(detail.receipts.is_empty(), "{label}");
    run.store
        .retry_held(&run.admin, run.task, detail.task.revision)
        .await
        .unwrap();
}

async fn reject_variants(pool: sqlx::PgPool, cases: &[(&str, Value)]) {
    let (run, site) = setup(pool, comparison()).await;
    for (path, value) in cases {
        let mut original = responses();
        *original.pointer_mut(path).unwrap() = value.clone();
        {
            let mut current = site.lock().unwrap();
            current.calls.clear();
            current.data = original;
        }
        held(&run, path).await;
        assert!(
            site.lock().unwrap().calls.iter().any(|call| path
                .strip_prefix(*call)
                .is_some_and(|suffix| suffix.starts_with('/'))),
            "did not inspect the altered response: {path}"
        );
    }
    site.lock().unwrap().data = responses();
    let verified = checked_step(&run, run.step().await, "restored response").await;
    let Step::Verified {
        task_id,
        attempt_id,
    } = verified
    else {
        panic!("restored response did not verify: {verified:?}");
    };
    assert_eq!(task_id, run.task);
    assert_eq!(run.receipt(attempt_id).await["defect"], "P-321");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_busy_task_skips_only_the_poll_and_still_checks_the_retried_record(
    pool: sqlx::PgPool,
) {
    let (run, site) = setup(pool.clone(), comparison()).await;
    site.lock().unwrap().refusal = Some(StatusCode::FORBIDDEN);
    held(&run, "initial refusal").await;
    {
        let mut current = site.lock().unwrap();
        current.calls.clear();
        current.refusal = None;
        current.data["original"]["tests"]["tests"][0]["run_id"] = json!(717);
    }
    let mut busy = pool.begin().await.unwrap();
    sqlx::query("SELECT seat_id FROM tasks WHERE id=$1 FOR UPDATE")
        .bind(run.task)
        .fetch_one(&mut *busy)
        .await
        .unwrap();
    let idle = run.step().await;
    assert_eq!(idle, Step::Idle);
    assert!(site.lock().unwrap().calls.is_empty());
    busy.rollback().await.unwrap();
    let step = checked_step(&run, idle, "changed run").await;
    assert_eq!(step, Step::Held { task_id: run.task });
    assert_eq!(
        site.lock()
            .unwrap()
            .calls
            .iter()
            .filter(|&&call| call == "/original/tests")
            .count(),
        1
    );
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_holds_on_wrong_identity_status_scope_or_open_runs(pool: sqlx::PgPool) {
    reject_variants(
        pool,
        &[
            ("/identity/id", json!(9)),
            ("/identity/is_active", json!(false)),
            ("/identity/email", json!("different@example.invalid")),
            ("/statuses/0/is_system", json!(false)),
            ("/original/run/project_id", json!(5)),
            ("/retest/run/suite_id", json!(66)),
            ("/retest/run/id", json!(715)),
            ("/original/run/config_ids", json!([38])),
            ("/original/run/dataset_id", json!(1)),
            ("/retest/run/is_completed", json!(false)),
            ("/retest/run/created_on", json!(1700000000)),
            ("/retest/run/custom_status1_count", json!(1)),
            ("/original/run/failed_count", json!(0)),
            ("/retest/run/blocked_count", json!(1)),
        ],
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_holds_on_partial_missing_or_changed_tests(pool: sqlx::PgPool) {
    reject_variants(
        pool,
        &[
            ("/original/tests/size", json!(3)),
            ("/retest/states/_links/next", json!("another page")),
            ("/retest/tests/offset", json!(1)),
            ("/original/tests/tests/0/run_id", json!(717)),
            ("/original/tests/tests/0/id", json!(532)),
            ("/retest/states/results/0/id", json!(2631)),
            ("/retest/states/results/0/test_id", json!(631)),
            ("/retest/states/results/1/case_id", json!(99)),
            (
                "/retest/tests/tests/0/custom_steps_separated/0/expected",
                json!("Skipped"),
            ),
            ("/retest/tests/tests/1/refs", json!("REQ-42")),
            ("/retest/tests/tests/1/custom_expected", Value::Null),
            ("/retest/tests/tests/1/title", json!(TOKEN)),
            (
                "/retest/states/results/1/comment",
                json!(STANDARD.encode(format!("{EMAIL}:{TOKEN}"))),
            ),
        ],
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_rejects_old_attempts_unapproved_testers_and_mismatched_defects(
    pool: sqlx::PgPool,
) {
    reject_variants(
        pool,
        &[
            ("/original/states/results/1/defects", json!("P-3210")),
            ("/retest/states/results/0/defects", json!("P-321")),
            ("/retest/states/results/1/created_by", json!(10)),
            ("/retest/states/results/1/updated_by", json!(10)),
            (
                "/retest/states/results/1/custom_step_results/0/status_id",
                json!(2),
            ),
            ("/original/states/results/1/version", json!("run-1515")),
            ("/retest/states/results/1/version", json!("run-1512")),
            ("/retest/states/results/1/created_on", json!(1700000002)),
            ("/original/states/results/0/created_on", json!(1700001031)),
            ("/original/states/results/1/status_id", json!(1)),
            ("/retest/tests/tests/0/status_id", json!(2)),
            ("/retest/states/results/1/status_id", json!(5)),
            ("/retest/states/results/0/id", json!(2531)),
        ],
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_holds_on_refusal_reopening_or_revocation_mid_read(pool: sqlx::PgPool) {
    let (run, site) = setup(pool, comparison()).await;
    for status in [
        StatusCode::FORBIDDEN,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::BAD_GATEWAY,
    ] {
        site.lock().unwrap().refusal = Some(status);
        held(&run, "provider unavailable").await;
        assert_eq!(site.lock().unwrap().calls.last(), Some(&"/original/tests"));
    }
    {
        let mut s = site.lock().unwrap();
        s.calls.clear();
        s.refusal = None;
        s.reopen = true;
    }
    held(&run, "reopened retest").await;
    {
        let mut s = site.lock().unwrap();
        assert_eq!(s.calls.last(), Some(&"/retest/run"));
        assert!(s.calls.contains(&"/retest/states"));
        s.revoke = Some((run.store.clone(), run.admin.clone(), run.connection));
        s.reopen = false;
        s.calls.clear();
    }
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert_eq!(site.lock().unwrap().calls.last(), Some(&"/original/tests"));
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_restricted_models_cannot_see_bound_builds_or_receipts(pool: sqlx::PgPool) {
    let (run, site) = setup(pool, comparison()).await;
    run.verified().await;
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_model_sources":[format!("connection.{}", run.connection.simple())]}))
        .bind(run.admin.id())
        .execute(run.store.postgres())
        .await
        .unwrap();
    let lease = run.store.claim_live().await.unwrap().unwrap();
    let plan = run.store.plan_live(&lease).await.unwrap();
    assert!(plan.tools.is_empty());
    assert!(plan.observations.is_empty());
    assert_eq!(site.lock().unwrap().calls.len(), 11);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_cannot_substitute_a_subset_of_the_approved_cases(pool: sqlx::PgPool) {
    let mut forged = comparison();
    forged["cases"] = json!([12]);
    let (run, site) = setup(pool, forged).await;
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(site.lock().unwrap().calls.is_empty());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_interrupted_worker_read(pool: sqlx::PgPool) {
    let run = setup(pool, comparison()).await.0;
    let evidence = run
        .interrupted_read(11, "/index.php", "qa.retest.record")
        .await;
    assert_eq!(evidence["defect"], "P-321");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn testrail_recovers_worker_read_after_review(pool: sqlx::PgPool) {
    let run = setup(pool, comparison()).await.0;
    let evidence = run
        .retry_worker_read(11, "/index.php", "/id", json!(9))
        .await;
    assert_eq!(evidence["defect"], "P-321");
}
