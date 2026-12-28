use super::*;
use axum::{
    extract::{OriginalUri, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use openemployee_store::{BindDelivery, Revocable};
use sha2::{Digest, Sha256};

const ROLE: &str = include_str!("../../../../../../fixtures/roles/software-developer.json");
const BASE: &str = "/api/v4/projects/42";
const REPO: &str = "company/bookkeeping";
const REF: &str = "refs/merge-requests/11/head";
const HEAD: &str = "a19f8aaa362a09cd1c7ebef50246cc8ee7557402";
const MERGE: &str = "bea35aa8ceeed016bea3f87ac23927f869be4ca6";
const TIP: &str = "12febf797cfbea04171caf74a1266d69f17e5ab0";
const CONFIG: &str = "verify:\n  script: cargo test\n  rules:\n    - if: '$CI_PIPELINE_SOURCE == \"merge_request_event\"'\n";
// Generated independently with git hash-object and git mktree --missing.
const BLOB: &str = "6c3a245e80e2e52f9d6cd62a2a505c24c941668e";
const TREE: &str = "0fbc47127fb56d1e0c36c3b7f3aa2b0671b0aabd";

fn digest() -> String {
    hex::encode(Sha256::digest(CONFIG))
}

fn policy(connection: Uuid) -> Value {
    json!({"connection":connection,"change":"11","repository":REPO,"target":"release/main",
        "ci_config_sha256":digest(),"minimum_approvals":1,"merge":"human",
        "gitlab":{"project":"42","jobs":[{"name":"verify","runner_id":88}],"reviewers":[12,15]}})
}

fn pipeline() -> Value {
    json!({"id":61,"iid":2,"project_id":42,"sha":HEAD,"source":"merge_request_event","ref":REF,
        "tag":false,"status":"success","updated_at":UPDATED,"yaml_errors":null,"finished_at":UPDATED})
}

fn mr() -> Value {
    json!({"id":105,"iid":11,"project_id":42,"source_project_id":42,"target_project_id":42,
        "sha":HEAD,"state":"merged","updated_at":UPDATED,"merged_at":UPDATED,"merge_commit_sha":MERGE,
        "squash_commit_sha":null,"target_branch":"release/main","references":{"full":"company/bookkeeping!11"},
        "blocking_discussions_resolved":true,"author":{"id":10},"description":"Private change details",
        "diff_refs":{"head_sha":HEAD,"base_sha":TIP,"start_sha":TIP},"head_pipeline":pipeline()})
}

fn graph() -> Value {
    json!({"data":{"project":{"id":"gid://gitlab/Project/42","fullPath":REPO,"ciConfigPathOrDefault":".gitlab-ci.yml",
        "pipeline":{"id":"gid://gitlab/Ci::Pipeline/61","iid":"2","sha":HEAD,"ref":REF,
            "source":"merge_request_event","configSource":"REPOSITORY_SOURCE","mergeRequestEventType":"DETACHED",
            "status":"SUCCESS","complete":true,"child":false,"totalJobs":1,"failedJobsCount":0,
            "hasManualActions":false,"hasScheduledActions":false,"mergeRequest":{"iid":"11","diffHeadSha":HEAD}}}}})
}

fn approval() -> Value {
    json!({"id":105,"iid":11,"project_id":42,"state":"merged","updated_at":UPDATED,"approved":true,
        "approvals_left":0,"approvals_required":1,"approval_rules_left":[],"invalid_approvers_rules":[],
        "has_approval_rules":true,"approved_by":[{"approved_at":"2026-03-15T10:00:30Z",
            "user":{"id":12,"state":"active","locked":false,"name":"Private reviewer"}}]})
}

fn rules() -> Value {
    json!({"approval_rules_overwritten":false,"rules":[{"id":8,"approved":true,
        "approvals_required":1,"approved_by":[{"id":12}],"overridden":false,"contains_hidden_groups":false}]})
}

fn thread() -> Value {
    json!([{"id":"discussion-1","notes":[{"id":1126,"noteable_type":"MergeRequest","noteable_id":105,
        "resolvable":true,"resolved":true,"body":"Private discussion"}]}])
}

fn job() -> Value {
    json!({"id":301,"name":"verify","pipeline":pipeline(),"commit":{"id":HEAD},
        "status":"success","allow_failure":false,"runner":{"id":88},"erased_at":null,"finished_at":UPDATED})
}

fn status() -> Value {
    json!({"id":301,"name":"verify","sha":HEAD,"ref":REF,"status":"success","allow_failure":false,"finished_at":UPDATED})
}

fn tree() -> Value {
    json!([{"name":"src","path":"src","id":"2".repeat(40),"type":"tree","mode":"040000"},
        {"name":".gitlab-ci.yml","path":".gitlab-ci.yml","id":BLOB,"type":"blob","mode":"100644"},
        {"name":"src.txt","path":"src.txt","id":"3".repeat(40),"type":"blob","mode":"100644"}])
}

fn file() -> Value {
    json!({"file_path":".gitlab-ci.yml","file_name":".gitlab-ci.yml","ref":HEAD,"commit_id":HEAD,
        "size":CONFIG.len(),"encoding":"base64","content_sha256":digest(),"blob_id":BLOB,
        "content":STANDARD.encode(CONFIG)})
}

fn versions() -> Value {
    json!([{"id":9,"merge_request_id":105,"created_at":ORIGINAL,"state":"collected",
        "head_commit_sha":HEAD,"start_commit_sha":TIP,"base_commit_sha":TIP,"patch_id_sha":"5".repeat(40)}])
}

#[derive(Default)]
struct Site {
    case: &'static str,
    calls: Vec<String>,
    revoke: Option<(Store, Human, Uuid)>,
}
type Shared = Arc<Mutex<Site>>;

async fn api(
    State(site): State<Shared>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> axum::response::Response {
    authenticated_call(&headers);
    let path = uri.path().strip_prefix(BASE).unwrap_or(uri.path());
    let q: Vec<_> = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .into_owned()
        .collect();
    let query = |k| q.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let (case, again, revoke) = {
        let mut s = site.lock().unwrap();
        let again = s.calls.iter().any(|p| p == path);
        s.calls.push(path.into());
        (s.case, again, s.revoke.take())
    };
    if let Some((store, actor, id)) = revoke {
        store
            .revoke(&actor, Revocable::Connection, id)
            .await
            .unwrap();
    }
    let mut body = match path {
        "/merge_requests/11" => mr(),
        "/api/graphql" => {
            let query_text = query("query").unwrap();
            assert!(
                query_text.starts_with("query OpenEmployeePipeline")
                    && query_text.contains("configSource")
                    && !query_text.contains("mutation")
            );
            assert_eq!(
                serde_json::from_str::<Value>(query("variables").unwrap()).unwrap(),
                json!({"path":REPO,"iid":"2"})
            );
            graph()
        }
        "/pipelines/61" => pipeline(),
        "/pipelines/61/jobs" => {
            assert_eq!(query("include_retried"), Some("false"));
            json!([job()])
        }
        "/merge_requests/11/versions" => versions(),
        "/merge_requests/11/discussions" => thread(),
        "/merge_requests/11/approvals" => approval(),
        "/merge_requests/11/approval_state" if case == "denied" => {
            return StatusCode::FORBIDDEN.into_response();
        }
        "/merge_requests/11/approval_state" => rules(),
        "/repository/branches/release%2Fmain" => json!({"name":"release/main","commit":{"id":TIP}}),
        "/repository/tree" => {
            assert_eq!(query("ref"), Some(HEAD));
            tree()
        }
        "/repository/files/.gitlab-ci.yml" => {
            assert_eq!(query("ref"), Some(HEAD));
            file()
        }
        "/ci/lint" => {
            assert_eq!(query("content_ref"), Some(HEAD));
            assert_eq!(query("dry_run"), Some("false"));
            json!({"valid":true,"includes":[],"errors":[]})
        }
        "/repository/merge_base" => {
            assert_eq!(
                q,
                vec![
                    ("refs[]".into(), MERGE.into()),
                    ("refs[]".into(), TIP.into())
                ]
            );
            json!({"id":MERGE})
        }
        p if p == format!("/repository/commits/{HEAD}") => json!({"id":HEAD}),
        p if p == format!("/repository/commits/{MERGE}") => {
            json!({"id":MERGE,"parent_ids":[TIP,HEAD]})
        }
        p if p == format!("/repository/commits/{HEAD}/statuses") => {
            assert_eq!(query("pipeline_id"), Some("61"));
            assert_eq!(query("ref"), Some(REF));
            json!([status()])
        }
        _ => panic!("unexpected provider request {path}"),
    };
    match (case, path) {
        ("new_mr", "/merge_requests/11") if again => {
            body["updated_at"] = json!("2026-03-15T10:02:02Z")
        }
        ("other_project", "/merge_requests/11") => body["source_project_id"] = json!(43),
        ("rerun", "/pipelines/61") if again => body["updated_at"] = json!("2026-03-15T10:02:02Z"),
        ("not_ancestor", "/repository/merge_base") => body["id"] = json!(TIP),
        ("blocked", "/merge_requests/11/discussions") => {
            body[0]["notes"][0]["resolved"] = json!(false)
        }
        ("reopened", "/merge_requests/11/discussions") if again => {
            body[0]["notes"][0]["resolved"] = json!(false)
        }
        ("rule_changed", "/merge_requests/11/approval_state") if again => {
            body["rules"][0]["approvals_required"] = json!(2)
        }
        ("stale", "/merge_requests/11/approvals") => {
            body["approved_by"][0]["approved_at"] = json!("2026-03-15T09:59:12Z")
        }
        ("wrong_user", "/merge_requests/11/approvals") => {
            body["approved_by"][0]["user"]["id"] = json!(21)
        }
        ("no_review", "/merge_requests/11/approvals") => body["approved_by"] = json!([]),
        ("withdrawn", "/merge_requests/11/approvals") if again => body["approved_by"] = json!([]),
        ("hidden", "/merge_requests/11/approval_state") => {
            body["rules"][0]["contains_hidden_groups"] = json!(true)
        }
        ("other_runner", "/pipelines/61/jobs") => body[0]["runner"]["id"] = json!(33),
        ("skipped", "/pipelines/61/jobs") => body[0]["status"] = json!("skipped"),
        ("other_status", p) if p.ends_with("/statuses") => body[0]["id"] = json!(99),
        ("pending", p) if p.ends_with("/statuses") => body[0]["status"] = json!("pending"),
        ("config", "/repository/files/.gitlab-ci.yml") => {
            body["content_sha256"] = json!("d".repeat(64))
        }
        ("included", "/ci/lint") => body["includes"] = json!([{"type":"remote"}]),
        ("external", "/api/graphql") => {
            body["data"]["project"]["pipeline"]["configSource"] = json!("EXTERNAL_PROJECT_SOURCE")
        }
        ("partial", "/api/graphql") => body["errors"] = json!([{"message":"denied"}]),
        _ => (),
    }
    let paged = body.is_array();
    let mut response = Json(body).into_response();
    if paged {
        assert_eq!(query("page"), Some("1"));
        assert_eq!(query("per_page"), Some("100"));
        let headers = response.headers_mut();
        headers.insert("x-page", "1".parse().unwrap());
        headers.insert("x-per-page", "100".parse().unwrap());
        if case != "missing_end" || !path.ends_with("/statuses") {
            let next = if case == "truncated" && path.ends_with("/discussions") {
                "2"
            } else {
                ""
            };
            headers.insert("x-next-page", next.parse().unwrap());
        }
    }
    response
}

async fn setup(pool: sqlx::PgPool, count: usize) -> (Run, Shared) {
    let site = Arc::new(Mutex::new(Site::default()));
    let router = Router::new().fallback(get(api)).with_state(site.clone());
    let steps =
        vec![json!({"capability":"development.change.read","resource":"11","arguments":{}}); count];
    let run = Run::start(
        pool,
        router,
        Preset::GitlabDelivery,
        BASE,
        ROLE,
        "11",
        json!(steps),
    )
    .await;
    let revision = run
        .store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .revision;
    let input = |p: Value| -> BindDelivery {
        serde_json::from_value(json!({"revision":revision,"policy":p})).unwrap()
    };
    let view = run
        .store
        .engineering_desk(&run.admin, run.task)
        .await
        .unwrap();
    assert_eq!(view["targets"][0]["gitlab"], "42");
    assert_eq!(view["targets"][0]["change"], "11");
    let team = run.store.teams(&run.admin).await.unwrap()[0].id;
    let broad = Grant {
        capability: "development.change.read".into(),
        connection: run.connection,
        resource: "11".into(),
        include_children: true,
        require_review: false,
        expires_at: None,
        arguments: Default::default(),
    };
    assert!(
        run.store
            .allow_binding(&run.admin, team, broad)
            .await
            .is_err()
    );
    let mut both = policy(run.connection);
    both["github"] = json!({"workflow":".github/workflows/test.yml",
        "checks":[{"kind":"workflow","name":"verify","app_id":15368}]});
    assert!(
        run.store
            .bind_delivery(&run.admin, run.task, input(both))
            .await
            .is_err()
    );
    for (path, value) in [
        ("/gitlab/project", json!("41")),
        ("/gitlab", Value::Null),
        ("/change", json!("12")),
        ("/merge", json!("granted")),
        ("/minimum_approvals", json!(0)),
    ] {
        let mut p = policy(run.connection);
        *p.pointer_mut(path).unwrap() = value;
        assert!(
            run.store
                .bind_delivery(&run.admin, run.task, input(p))
                .await
                .is_err(),
            "{path}"
        );
    }
    run.store
        .bind_delivery(&run.admin, run.task, input(policy(run.connection)))
        .await
        .unwrap();
    (run, site)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_delivery_checks_each_job_approval_discussion_and_target_revision(
    pool: sqlx::PgPool,
) {
    let cases = [
        ("blocked", "open_threads"),
        ("not_ancestor", "merge_mismatch"),
        ("stale", "approvals"),
        ("other_runner", "required_checks"),
        ("pending", "required_checks"),
        ("skipped", "required_checks"),
        ("other_status", "unbound_jobs"),
        ("wrong_user", "approvals"),
        ("no_review", "approvals"),
    ];
    let (run, site) = setup(pool, cases.len() + 1).await;
    for (case, reason) in cases {
        *site.lock().unwrap() = Site {
            case,
            ..Default::default()
        };
        let data = run.verified().await;
        assert_eq!(data["tree"], TREE);
        let view = run
            .store
            .engineering_desk(&run.admin, run.task)
            .await
            .unwrap();
        assert_eq!(view["proof"]["state"], "blocked", "{case}");
        assert!(
            view["proof"]["blockers"]
                .as_array()
                .unwrap()
                .contains(&json!(reason)),
            "{case}"
        );
    }
    *site.lock().unwrap() = Site::default();
    let evidence = run.verified().await;
    assert_eq!(evidence["head"], HEAD);
    assert_eq!(evidence["tree"], TREE);
    assert_eq!(evidence["ci"]["config_sha256"], digest());
    assert_eq!(evidence["ci"]["run"], "61");
    assert_eq!(
        evidence["gitlab"]["jobs"],
        json!([{"name":"verify","id":301,"state":"passed"}])
    );
    assert_eq!(evidence["merged"]["revision"], MERGE);
    for secret in ["Private", "cargo test", "approved_by", "runner_id", TOKEN] {
        assert!(!evidence.to_string().contains(secret));
    }
    let view = run
        .store
        .engineering_desk(&run.admin, run.task)
        .await
        .unwrap();
    assert_eq!(view["proof"]["state"], "verified");
    assert_eq!(view["proof"]["gitlab"]["target_tip"], TIP);
    run.finish().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn gitlab_delivery_holds_on_untrusted_configuration_partial_or_changed_evidence(
    pool: sqlx::PgPool,
) {
    let (run, site) = setup(pool, 1).await;
    for case in [
        "other_project",
        "config",
        "included",
        "external",
        "partial",
        "new_mr",
        "rerun",
        "hidden",
        "withdrawn",
        "denied",
        "truncated",
        "missing_end",
        "reopened",
        "rule_changed",
    ] {
        *site.lock().unwrap() = Site {
            case,
            ..Default::default()
        };
        assert_eq!(run.step().await, Step::Held { task_id: run.task }, "{case}");
        let detail = run.store.detail(&run.admin, run.task).await.unwrap();
        assert!(detail.receipts.is_empty(), "{case}");
        if case == "other_project" {
            assert_eq!(site.lock().unwrap().calls.len(), 1);
        }
        run.store
            .retry_held(&run.admin, run.task, detail.task.revision)
            .await
            .unwrap();
    }
    *site.lock().unwrap() = Site {
        revoke: Some((run.store.clone(), run.admin.clone(), run.connection)),
        ..Default::default()
    };
    assert_eq!(run.step().await, Step::Held { task_id: run.task });
    assert!(
        run.store
            .detail(&run.admin, run.task)
            .await
            .unwrap()
            .receipts
            .is_empty()
    );
    assert_eq!(site.lock().unwrap().calls, ["/merge_requests/11"]);
}
