use super::*;
use axum::http::StatusCode;
use openemployee_store::{BindDelivery, Revocable};
use sha2::{Digest, Sha256};

pub(super) mod swarm;
mod watch;

const ROLE: &str = include_str!("../../../../../../fixtures/roles/software-developer.json");
const REPO: &str = "Example/books";
const WORKFLOW: &str = ".github/workflows/test.yml";
const CONFIG: &str = "name: Checks\non: [push]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - run: cargo test\n";
const HEAD: &str = "12ea9ba451eb5ca7d2c145beae938ad1cabfc987";
const TREE: &str = "8e8fc0a381db12aee696573d386975df2d1a4022";
const MERGE: &str = "3d7a6d77481fe87a8731c01a1cba9f07cd359fbd";
const TIP: &str = "e3aafae13828a3d25f3851db928098aa5aee9381";

fn rest() -> Value {
    json!({"node_id":"PR_17","number":17,"state":"closed","merged":true,"merged_at":UPDATED,
        "body":"Private PR text","merge_commit_sha":MERGE,
        "head":{"sha":HEAD,"repo":{"node_id":"R_345","full_name":REPO}},
        "base":{"ref":"main","repo":{"node_id":"R_345","full_name":REPO}}})
}

fn page(nodes: Vec<Value>) -> Value {
    json!({"nodes":nodes,"totalCount":nodes.len(),"pageInfo":{"hasNextPage":false,"hasPreviousPage":false}})
}

fn graph() -> Value {
    let mut contexts = page(vec![
        json!({"__typename":"CheckRun","id":"CR_17","name":"test","status":"COMPLETED",
            "conclusion":"SUCCESS","isRequired":true,
            "checkSuite":{"commit":{"oid":HEAD},"app":{"databaseId":15368},
                "workflowRun":{"id":"WR_9","event":"push",
                    "file":{"path":WORKFLOW,"repositoryName":REPO,"viewerCanReadRepository":true,
                        "repositoryFileUrl":format!("https://github.com/{REPO}/blob/{HEAD}/{WORKFLOW}")}}}}),
        json!({"__typename":"StatusContext","id":"SC_7","context":"release / signoff",
            "isRequired":true,"state":"SUCCESS","commit":{"oid":HEAD},"creator":{"id":"U_12"}}),
    ]);
    contexts["checkRunCount"] = json!(1);
    contexts["statusContextCount"] = json!(1);
    let rules = page(vec![
        json!({"id":"RR_1","type":"REQUIRED_STATUS_CHECKS","parameters":{"requiredStatusChecks":[
            {"context":"test","integrationId":15368},{"context":"release / signoff","integrationId":null}]}}),
        json!({"id":"RR_2","type":"PULL_REQUEST","parameters":{"requiredApprovingReviewCount":1}}),
    ]);
    let reviews = page(vec![
        json!({"id":"PRR_3","state":"APPROVED","author":{"__typename":"User","id":"U_4"},"commit":{"oid":HEAD}}),
    ]);
    let threads = page(vec![json!({"id":"PRT_2","isResolved":true})]);
    json!({"data":{"repository":{"id":"R_345","nameWithOwner":REPO,
        "ref":{"name":"main","prefix":"refs/heads/","target":{"oid":TIP},
            "compare":{"baseTarget":{"oid":TIP},"headTarget":{"oid":MERGE},"aheadBy":0,"behindBy":2,"status":"BEHIND"},
            "refUpdateRule":{"requiredApprovingReviewCount":1,"requiredStatusCheckContexts":["test"]},"rules":rules},
        "object":{"oid":HEAD,"tree":{"oid":TREE},"file":{"path":WORKFLOW,"mode":33188,
            "object":{"byteSize":CONFIG.len(),"isBinary":false,"isTruncated":false,"text":CONFIG}}},
        "pullRequest":{"id":"PR_17","number":17,"state":"MERGED","merged":true,
            "baseRefName":"main","headRefOid":HEAD,"baseRepository":{"id":"R_345"},"headRepository":{"id":"R_345"},
            "author":{"id":"U_5"},"mergeCommit":{"oid":MERGE},"reviewDecision":"APPROVED",
            "latestOpinionatedReviews":reviews,"reviewThreads":threads,
            "statusCheckRollup":{"state":"SUCCESS","commit":{"oid":HEAD},"contexts":contexts}}}}})
}

fn policy(connection: Uuid) -> Value {
    json!({"connection":connection,"change":"17","repository":REPO,"target":"main",
        "ci_config_sha256":hex::encode(Sha256::digest(CONFIG)),"minimum_approvals":1,"merge":"human",
        "github":{"workflow":WORKFLOW,"checks":[{"kind":"workflow","name":"test","app_id":15368},
            {"kind":"status","name":"release / signoff","creator_id":"U_12"}]}})
}

#[derive(Default)]
struct Responses {
    rest: Value,
    metadata_status: Option<(StatusCode, Option<&'static str>)>,
    graph: Value,
    deny: bool,
    revoke: Option<(Store, Human, Uuid)>,
    gets: usize,
    queries: usize,
}

type Shared = Arc<Mutex<Responses>>;

async fn setup(pool: sqlx::PgPool, count: usize) -> (Run, Shared) {
    let state = Arc::new(Mutex::new(Responses {
        rest: rest(),
        graph: graph(),
        ..Default::default()
    }));
    let app = Router::new()
        .route(
            "/repos/Example/books/pulls",
            get({
                let state = state.clone();
                move |headers: HeaderMap, uri: axum::http::Uri| async move {
                    authenticated_call(&headers);
                    assert_eq!(
                        uri.query(),
                        Some("state=open&sort=created&direction=asc&per_page=50&page=1")
                    );
                    Json(json!([state.lock().unwrap().rest]))
                }
            }),
        )
        .route(
            "/repos/Example/books/pulls/17",
            get({
                let state = state.clone();
                move |headers: HeaderMap| async move {
                    authenticated_call(&headers);
                    assert_eq!(headers["x-github-api-version"], "2022-11-28");
                    let (body, revoke, status) = {
                        let mut r = state.lock().unwrap();
                        r.gets += 1;
                        (r.rest.clone(), r.revoke.take(), r.metadata_status)
                    };
                    if let Some((store, actor, connection)) = revoke {
                        store
                            .revoke(&actor, Revocable::Connection, connection)
                            .await
                            .unwrap();
                    }
                    let (status, delay) = status.unwrap_or((StatusCode::OK, None));
                    let mut headers = HeaderMap::new();
                    if let Some(delay) = delay {
                        headers.insert("retry-after", delay.parse().unwrap());
                    }
                    (status, headers, Json(body))
                }
            }),
        )
        .route(
            "/repos/Example/books/pulls/17/files",
            get(|headers: HeaderMap| async move {
                authenticated_call(&headers);
                assert_eq!(headers["x-github-api-version"], "2022-11-28");
                Json(json!([{"filename":"src/auth.rs","patch":"@@ -1,1 +1,3 @@\n fn check(user) {\n+    allow_admin();\n }"}]))
            }),
        )
        .route(
            "/graphql",
            post({
                let state = state.clone();
                move |headers: HeaderMap, Json(input): Json<Value>| async move {
                    authenticated_call(&headers);
                    let q = input["query"].as_str().unwrap();
                    assert!(
                        q.starts_with("query OpenEmployeeDelivery(") && !q.contains("mutation")
                    );
                    for field in [
                        "writersOnly: true",
                        "reviewThreads",
                        "requiredStatusChecks",
                        "isRequired",
                        "headTarget",
                        "isTruncated",
                    ] {
                        assert!(q.contains(field));
                    }
                    let mut r = state.lock().unwrap();
                    r.queries += 1;
                    let merged = r.rest["merged"] == true;
                    assert_eq!(
                        input["variables"],
                        json!({"owner":"Example","repo":"books","number":17,
                "head":HEAD,"workflow":WORKFLOW,"target":"refs/heads/main","merged":merged,
                "revision":if merged { MERGE } else { "" }})
                    );
                    (
                        if r.deny {
                            StatusCode::FORBIDDEN
                        } else {
                            StatusCode::OK
                        },
                        Json(r.graph.clone()),
                    )
                }
            }),
        );
    let steps =
        vec![json!({"capability":"development.change.read","resource":"17","arguments":{}}); count];
    let run = Run::start(
        pool,
        app,
        Preset::GithubDelivery,
        "/repos/Example/books",
        ROLE,
        "17",
        json!(steps),
    )
    .await;
    (run, state)
}

async fn bind(run: &Run, policy: Value) -> Result<(), openemployee_store::Error> {
    let task = run.store.detail(&run.admin, run.task).await.unwrap().task;
    let bind: BindDelivery =
        serde_json::from_value(json!({"revision":task.revision,"policy":policy})).unwrap();
    run.store
        .bind_delivery(&run.admin, run.task, bind)
        .await
        .map(|_| ())
}

async fn desk(run: &Run) -> Value {
    run.store
        .engineering_desk(&run.admin, run.task)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn github_delivery_requires_current_reviews_ci_and_a_reachable_merge(pool: sqlx::PgPool) {
    let (run, state) = setup(pool, 6).await;
    let view = desk(&run).await;
    assert_eq!(view["targets"][0]["github"], REPO);
    assert_eq!(view["targets"][0]["change"], "17");
    for (field, value) in [
        ("repository", json!("Other/books")),
        ("change", json!("18")),
        ("merge", json!("granted")),
        ("deploy_to", json!("prod")),
        ("github", Value::Null),
        (
            "remote_agent",
            json!({"name":"external","ceiling_micros":0}),
        ),
    ] {
        let mut p = policy(run.connection);
        p[field] = value;
        assert!(bind(&run, p).await.is_err(), "{field}");
    }
    bind(&run, policy(run.connection)).await.unwrap();
    {
        let mut r = state.lock().unwrap();
        r.rest["state"] = json!("open");
        r.rest["merged"] = json!(false);
        r.rest["merged_at"] = Value::Null;
        let pr = &mut r.graph["data"]["repository"]["pullRequest"];
        pr["state"] = json!("OPEN");
        pr["merged"] = json!(false);
        pr["mergeCommit"] = Value::Null;
        pr["reviewDecision"] = json!("CHANGES_REQUESTED");
        pr["latestOpinionatedReviews"]["nodes"][0]["commit"]["oid"] = json!(TIP);
        pr["reviewThreads"]["nodes"][0]["isResolved"] = json!(false);
        pr["statusCheckRollup"]["contexts"]["nodes"][0]["status"] = json!("IN_PROGRESS");
        pr["statusCheckRollup"]["contexts"]["nodes"][1]["state"] = json!("PENDING");
    }
    let open = run.verified().await;
    assert!(open["merged"].is_null());
    assert_eq!(open["review"]["approvals"], 0);
    assert_eq!(open["review"]["open_threads"], 1);
    assert_eq!(open["github"]["checks"][0]["state"], "pending");
    assert_eq!(open["github"]["checks"][1]["state"], "pending");
    let view = desk(&run).await;
    assert_eq!(view["proof"]["state"], "blocked");
    for reason in [
        "review_decision",
        "approvals",
        "open_threads",
        "required_checks",
        "merge_pending",
    ] {
        assert!(
            view["proof"]["blockers"]
                .as_array()
                .unwrap()
                .contains(&json!(reason))
        );
    }
    // Neither a successful rollup nor an approval is enough if the workflow
    // changed and a required status was supplied by a different account.
    {
        let mut r = state.lock().unwrap();
        r.rest = rest();
        r.graph = graph();
        let repo = &mut r.graph["data"]["repository"];
        repo["object"]["file"]["object"]["text"] = json!(CONFIG.replace("test", "fmt "));
        repo["pullRequest"]["statusCheckRollup"]["contexts"]["nodes"][1]["creator"]["id"] =
            json!("U_9");
        repo["ref"]["refUpdateRule"]["requiredStatusCheckContexts"] = json!(["test", "audit"]);
        repo["ref"]["rules"]["nodes"][1]["parameters"]["requiredApprovingReviewCount"] = json!(2);
    }
    let changed = run.verified().await;
    assert_eq!(changed["github"]["unbound_checks"], 1);
    assert_eq!(changed["github"]["checks"][1]["state"], "untrusted");
    assert_eq!(changed["github"]["required_approvals"], 2);
    let view = desk(&run).await;
    for reason in ["ci_configuration", "approvals", "unbound_checks"] {
        assert!(
            view["proof"]["blockers"]
                .as_array()
                .unwrap()
                .contains(&json!(reason))
        );
    }
    {
        let mut r = state.lock().unwrap();
        r.graph = graph();
        let pr = &mut r.graph["data"]["repository"]["pullRequest"];
        pr["reviewDecision"] = Value::Null;
        let contexts = &mut pr["statusCheckRollup"]["contexts"];
        contexts["nodes"].as_array_mut().unwrap().pop();
        contexts["nodes"][0]["conclusion"] = json!("SKIPPED");
        contexts["totalCount"] = json!(1);
        contexts["statusContextCount"] = json!(0);
    }
    let missing = run.verified().await;
    assert_eq!(missing["github"]["checks"][0]["state"], "failed");
    assert_eq!(missing["github"]["checks"][1]["state"], "missing");
    assert_eq!(missing["github"]["review_decision"], "NOT_REPORTED");
    assert_eq!(desk(&run).await["proof"]["state"], "blocked");
    {
        let mut r = state.lock().unwrap();
        r.graph = graph();
        let compare = &mut r.graph["data"]["repository"]["ref"]["compare"];
        compare["status"] = json!("DIVERGED");
        compare["aheadBy"] = json!(1);
    }
    assert_eq!(run.verified().await["merged"]["target_contains"], false);
    assert_eq!(
        desk(&run).await["proof"]["blockers"],
        json!(["merge_mismatch"])
    );
    {
        let mut r = state.lock().unwrap();
        r.graph = graph();
        let contexts =
            &mut r.graph["data"]["repository"]["pullRequest"]["statusCheckRollup"]["contexts"];
        contexts["nodes"][0]["checkSuite"]["workflowRun"]["file"]["repositoryFileUrl"] =
            json!(format!("https://github.com/{REPO}/blob/{TIP}/{WORKFLOW}"));
    }
    assert_eq!(
        run.verified().await["github"]["checks"][0]["state"],
        "untrusted"
    );
    assert_eq!(desk(&run).await["proof"]["state"], "blocked");
    state.lock().unwrap().graph = graph();
    let result = run.verified().await;
    assert_eq!(result["head"], HEAD);
    assert_eq!(result["tree"], TREE);
    assert_eq!(result["merged"]["revision"], MERGE);
    assert_eq!(result["github"]["target_tip"], TIP);
    assert_eq!(
        result["ci"]["config_sha256"],
        policy(run.connection)["ci_config_sha256"]
    );
    assert_eq!(result["ci"]["passed"], true);
    for private in ["Private PR text", "ubuntu-latest", "U_4", TOKEN] {
        assert!(!result.to_string().contains(private));
    }
    let view = desk(&run).await;
    assert_eq!(view["proof"]["state"], "verified");
    assert_eq!(view["proof"]["merged_revision"], MERGE);
    assert_eq!(view["proof"]["github"]["checks"][1]["id"], "SC_7");
    run.finish().await;
    let r = state.lock().unwrap();
    assert_eq!((r.gets, r.queries), (6, 6));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn github_delivery_denies_partial_pages_changed_pulls_and_revocation(pool: sqlx::PgPool) {
    let (run, state) = setup(pool, 1).await;
    bind(&run, policy(run.connection)).await.unwrap();
    let cases = [
        ("forbidden", Value::Null),
        (
            "/errors",
            json!([{"message":"not authorized to read checks"}]),
        ),
        ("/data/repository/pullRequest/headRefOid", json!(TIP)),
        ("/data/repository/pullRequest/baseRefName", json!("other")),
        ("/data/repository/pullRequest/mergeCommit/oid", json!(HEAD)),
        (
            "/data/repository/pullRequest/reviewThreads/pageInfo/hasNextPage",
            json!(true),
        ),
        (
            "/data/repository/pullRequest/latestOpinionatedReviews/totalCount",
            json!(2),
        ),
        (
            "/data/repository/pullRequest/statusCheckRollup/contexts/pageInfo/hasNextPage",
            json!(true),
        ),
        (
            "/data/repository/pullRequest/statusCheckRollup/contexts/nodes/1/commit/oid",
            json!(TIP),
        ),
        ("/data/repository/ref/rules/nodes/0/parameters", Value::Null),
        ("/data/repository/ref/compare/headTarget/oid", json!(HEAD)),
        (
            "/data/repository/object/file/object/isTruncated",
            json!(true),
        ),
        ("/data/repository/object/file/object/text", json!(TOKEN)),
    ];
    for (path, value) in &cases {
        {
            let mut r = state.lock().unwrap();
            r.deny = *path == "forbidden";
            r.graph = graph();
            match *path {
                "forbidden" => (),
                "/errors" => r.graph["errors"] = value.clone(),
                _ => *r.graph.pointer_mut(path).unwrap() = value.clone(),
            }
        }
        assert_eq!(run.step().await, Step::Held { task_id: run.task }, "{path}");
        let detail = run.store.detail(&run.admin, run.task).await.unwrap();
        assert!(detail.receipts.is_empty(), "{path}");
        run.store
            .retry_held(&run.admin, run.task, detail.task.revision)
            .await
            .unwrap();
    }
    {
        let mut r = state.lock().unwrap();
        r.graph = graph();
        r.rest["head"]["repo"]["full_name"] = json!("Fork/books");
    }
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    let detail = run.store.detail(&run.admin, run.task).await.unwrap();
    run.store
        .retry_held(&run.admin, run.task, detail.task.revision)
        .await
        .unwrap();
    {
        let mut r = state.lock().unwrap();
        r.rest = rest();
        r.revoke = Some((run.store.clone(), run.admin.clone(), run.connection));
    }
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    assert_eq!(desk(&run).await["proof"]["state"], "read_denied");
    let r = state.lock().unwrap();
    assert_eq!((r.gets, r.queries), (cases.len() + 2, cases.len()));
}
