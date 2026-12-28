//! Native pull delivery. REST fixes the requested pull, head and real merge
//! revision before one static GraphQL query collects the evidence together.
use super::*;
use openemployee_domain::{
    guest::git_object,
    presets::github::{Check, Policy, node_id, pull_number, repository},
};
use openemployee_store::DeliveryPolicy;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

const QUERY: &str = include_str!("github.graphql");

mod watch;
pub(super) use watch::inspect;

async fn response(request: RequestBuilder, token: &str) -> Option<Value> {
    metadata(request, token).await.ok()
}

async fn metadata(
    request: RequestBuilder,
    token: &str,
) -> Result<Value, openemployee_store::pull_watch::Outcome> {
    use openemployee_store::pull_watch::Outcome;
    let reply = request
        .bearer_auth(token)
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", "2022-11-28")
        .send()
        .await
        .map_err(|_| Outcome::Unavailable)?;
    let status = reply.status();
    if status != reqwest::StatusCode::OK {
        let headers = reply.headers();
        let retry = retry_seconds(headers);
        let exhausted = headers
            .get("x-ratelimit-remaining")
            .is_some_and(|v| v == "0");
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || (status == reqwest::StatusCode::FORBIDDEN && (retry.is_some() || exhausted))
        {
            let reset = headers
                .get("x-ratelimit-reset")
                .and_then(|v| v.to_str().ok()?.parse::<i64>().ok())
                .filter(|_| exhausted)
                .map_or(0, |v| {
                    v.saturating_sub(Utc::now().timestamp()).clamp(0, 86_400) as i32
                });
            return Err(Outcome::RateLimited(reset.max(retry.unwrap_or(0))));
        }
        return Err(
            if matches!(
                status,
                reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
            ) {
                Outcome::Refused
            } else {
                Outcome::Unavailable
            },
        );
    }
    bounded_json(reply, 1_048_576, Some(token))
        .await
        .ok_or(Outcome::Unavailable)
}

pub(super) async fn read(
    runtime: &Runtime,
    store: &Store,
    lease: &Lease,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    let token = token?;
    let binding = store.native_delivery(lease, permit).await.ok()?;
    let p = &binding.policy;
    let connection = permit.connection();
    let base = checked_endpoint(&connection.endpoint).ok()?;
    if repository(base.path())? != p.repository {
        return None;
    }
    let url = path(
        base.clone(),
        &connection.operation.path,
        permit.effect(),
        None,
    )?;
    let data = response(runtime.client.get(url), token).await?;
    let pull = Pull::from_rest(&data, p)?;
    let variables = variables(p, &pull)?;
    if store.native_delivery(lease, permit).await.ok()?.binding_id != binding.binding_id {
        return None;
    }
    let request = runtime
        .client
        .post(base.join("/graphql").ok()?)
        .json(&json!({"query":QUERY,"variables":variables}));
    let graph = response(request, token).await?;
    let evidence = proof(p, &pull, &graph)?;
    (store.native_delivery(lease, permit).await.ok()?.binding_id == binding.binding_id)
        .then_some(evidence)
}

fn variables(p: &DeliveryPolicy, pull: &Pull<'_>) -> Option<Value> {
    let scope = p.github.as_ref()?;
    let (owner, repo) = p.repository.split_once('/')?;
    Some(json!({
        "owner":owner, "repo":repo, "number":pull.number, "head":pull.head,
        "workflow":scope.workflow, "target":format!("refs/heads/{}",p.target),
        "merged":pull.revision.is_some(), "revision":pull.revision.unwrap_or_default(),
    }))
}

struct Pull<'a> {
    id: &'a str,
    repository_id: &'a str,
    number: i32,
    head: &'a str,
    closed: bool,
    revision: Option<&'a str>,
}

fn oid(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| s.len() == 40 && git_object(s))
}

fn id(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| node_id(s))
}

impl<'a> Pull<'a> {
    fn from_rest(data: &'a Value, p: &DeliveryPolicy) -> Option<Self> {
        let number = pull_number(&p.change)?;
        let base = &data["base"];
        let head = &data["head"];
        let repository_id = id(&base["repo"]["node_id"])?;
        if data["number"] != number
            || base["ref"] != p.target
            || base["repo"]["full_name"] != p.repository
            || head["repo"]["full_name"] != p.repository
            || head["repo"]["node_id"] != repository_id
        {
            return None;
        }
        let closed = match data["state"].as_str()? {
            "open" => false,
            "closed" => true,
            _ => return None,
        };
        // For an open pull, merge_commit_sha may be a temporary test merge.
        let revision = if data["merged"].as_bool()? {
            if !closed || data["merged_at"].as_str()?.is_empty() {
                return None;
            }
            Some(oid(&data["merge_commit_sha"])?)
        } else {
            if !data.get("merged_at")?.is_null() {
                return None;
            }
            None
        };
        Some(Self {
            id: id(&data["node_id"])?,
            repository_id,
            number,
            head: oid(&head["sha"])?,
            closed,
            revision,
        })
    }
}

// A bounded read only proves a complete connection. Null nodes, duplicates,
// omitted pages and count mismatches cannot establish absence of a blocker.
fn page(connection: &Value) -> Option<&[Value]> {
    let nodes = connection["nodes"].as_array()?;
    let mut seen = BTreeSet::new();
    if connection["pageInfo"]["hasPreviousPage"] != false
        || connection["pageInfo"]["hasNextPage"] != false
        || connection["totalCount"].as_u64()? != nodes.len() as u64
        || nodes.len() > 100
        || !nodes
            .iter()
            .all(|node| id(&node["id"]).is_some_and(|id| seen.insert(id)))
    {
        return None;
    }
    Some(nodes)
}

fn workflow_digest(commit: &Value, scope: &Policy) -> Option<String> {
    let file = &commit["file"];
    let blob = &file["object"];
    let text = blob["text"].as_str()?;
    if file["path"] != scope.workflow
        || !matches!(file["mode"].as_u64()?, 0o100644 | 0o100755)
        || blob["isBinary"] != false
        || blob["isTruncated"] != false
        || text.is_empty()
        || text.len() > 256_000
        || blob["byteSize"].as_u64()? != text.len() as u64
    {
        return None;
    }
    Some(hex::encode(Sha256::digest(text.as_bytes())))
}

#[derive(Default)]
struct Rules<'a> {
    checks: BTreeMap<&'a str, Option<i32>>,
    approvals: u16,
}

impl<'a> Rules<'a> {
    fn read(branch: &'a Value) -> Option<Self> {
        let mut rules = Self::default();
        let legacy = branch.get("refUpdateRule")?;
        if !legacy.is_null() {
            rules.approvals =
                u16::try_from(legacy["requiredApprovingReviewCount"].as_u64()?).ok()?;
            for name in legacy["requiredStatusCheckContexts"].as_array()? {
                rules.checks.insert(name.as_str()?, None);
            }
        }
        for rule in page(&branch["rules"])? {
            let params = &rule["parameters"];
            match rule["type"].as_str()? {
                "REQUIRED_STATUS_CHECKS" => {
                    for item in params["requiredStatusChecks"].as_array()? {
                        let name = item["context"].as_str()?;
                        let producer = rules.checks.entry(name).or_default();
                        let app = item.get("integrationId")?;
                        if !app.is_null() {
                            let app = i32::try_from(app.as_u64()?).ok()?;
                            if app == 0 || producer.is_some_and(|old| old != app) {
                                return None;
                            }
                            *producer = Some(app);
                        }
                    }
                }
                "PULL_REQUEST" => {
                    let min =
                        u16::try_from(params["requiredApprovingReviewCount"].as_u64()?).ok()?;
                    rules.approvals = rules.approvals.max(min);
                }
                // Organization workflows, queues and future rule kinds cannot
                // be inferred from the direct head's ordinary status rollup.
                "REQUIRED_WORKFLOW_STATUS_CHECKS" | "MERGE_QUEUE" | "UNKNOWN" => return None,
                _ => (),
            }
        }
        Some(rules)
    }
}

fn evaluate_check(
    expected: &Check,
    actual: &Value,
    app: Option<i32>,
    repository: &str,
    workflow: &str,
) -> Option<&'static str> {
    match expected {
        Check::Workflow { app_id, .. } => {
            let suite = &actual["checkSuite"];
            let run = &suite["workflowRun"];
            let file = &run["file"];
            let head = oid(&suite["commit"]["oid"])?;
            // Compare the provider's link as data. Never request a returned
            // URL, or accept the same path at a mutable branch or other SHA.
            let pinned = format!("https://github.com/{repository}/blob/{head}/{workflow}");
            if actual["__typename"] != "CheckRun"
                || suite["app"]["databaseId"] != *app_id
                || app.is_some_and(|id| id != *app_id)
                || id(&run["id"]).is_none()
                || !matches!(run["event"].as_str(), Some("push" | "pull_request"))
                || file["path"] != workflow
                || file["repositoryName"] != repository
                || file["repositoryFileUrl"] != pinned
                || file["viewerCanReadRepository"] != true
            {
                return Some("untrusted");
            }
            Some(match actual["status"].as_str()? {
                "COMPLETED" if actual["conclusion"] == "SUCCESS" => "passed",
                "COMPLETED" => "failed",
                _ => "pending",
            })
        }
        Check::Status { creator_id, .. } => {
            if actual["__typename"] != "StatusContext"
                || actual["creator"]["id"] != *creator_id
                || app.is_some()
            {
                return Some("untrusted");
            }
            Some(match actual["state"].as_str()? {
                "SUCCESS" => "passed",
                "PENDING" | "EXPECTED" => "pending",
                _ => "failed",
            })
        }
    }
}

struct Ci {
    passed: bool,
    run: String,
    results: Vec<Value>,
    unbound: usize,
}

fn checks(rollup: &Value, pull: &Pull<'_>, p: &DeliveryPolicy, rules: &Rules<'_>) -> Option<Ci> {
    let scope = p.github.as_ref()?;
    if rollup["commit"]["oid"] != pull.head {
        return None;
    }
    let contexts = &rollup["contexts"];
    let mut observed = BTreeMap::new();
    let mut required: BTreeSet<&str> = rules.checks.keys().copied().collect();
    let mut runs = 0;
    let nodes = page(contexts)?;
    for node in nodes {
        let (name, head) = match node["__typename"].as_str()? {
            "StatusContext" => (node["context"].as_str()?, &node["commit"]["oid"]),
            "CheckRun" => {
                runs += 1;
                (node["name"].as_str()?, &node["checkSuite"]["commit"]["oid"])
            }
            _ => return None,
        };
        if head != pull.head || observed.insert(name, node).is_some() {
            return None;
        }
        if node["isRequired"].as_bool()? {
            required.insert(name);
        }
    }
    if contexts["checkRunCount"] != runs || contexts["statusContextCount"] != nodes.len() - runs {
        return None;
    }
    let mut results = Vec::new();
    let mut passed = rollup["state"].as_str()? == "SUCCESS";
    for expected in &scope.checks {
        let name = expected.name();
        required.remove(name);
        let result = if let Some(node) = observed.get(name) {
            let app = rules.checks.get(name).copied().flatten();
            let state = evaluate_check(expected, node, app, &p.repository, &scope.workflow)?;
            json!({"name":name, "id":node["id"], "state":state})
        } else {
            json!({"name":name, "id":null, "state":"missing"})
        };
        passed &= result["state"] == "passed";
        results.push(result);
    }
    // A composite CI receipt is keyed by the immutable check/status evidence,
    // not by an arbitrary first result or a model-provided run name.
    let run = hex::encode(Sha256::digest(openemployee_domain::canonical_json(&json!(
        results
    ))));
    Some(Ci {
        passed: passed && required.is_empty(),
        run,
        results,
        unbound: required.len(),
    })
}

fn reviews(pr: &Value, head: &str) -> Option<(usize, usize, bool)> {
    let author = id(&pr["author"]["id"])?;
    let mut reviewers = BTreeSet::new();
    let mut approvals = 0;
    let mut changes = false;
    for review in page(&pr["latestOpinionatedReviews"])? {
        let reviewer = id(&review["author"]["id"])?;
        if !reviewers.insert(reviewer) {
            return None;
        }
        match review["state"].as_str()? {
            "APPROVED"
                if reviewer != author
                    && review["author"]["__typename"] == "User"
                    && review["commit"]["oid"] == head =>
            {
                approvals += 1
            }
            "CHANGES_REQUESTED" => changes = true,
            "APPROVED" | "DISMISSED" | "COMMENTED" => (),
            _ => return None,
        }
    }
    let mut open = 0;
    for thread in page(&pr["reviewThreads"])? {
        if !thread["isResolved"].as_bool()? {
            open += 1;
        }
    }
    Some((approvals, open, changes))
}

fn merge_result(branch: &Value, tip: &str, pull: &Pull<'_>) -> Option<Value> {
    let Some(revision) = pull.revision else {
        return Some(Value::Null);
    };
    let compare = &branch["compare"];
    if compare["baseTarget"]["oid"] != tip || compare["headTarget"]["oid"] != revision {
        return None;
    }
    // The live target is the comparison base. The merged commit must be
    // that tip or strictly behind it, never ahead or on a diverged branch.
    let contains = match (
        compare["status"].as_str()?,
        compare["aheadBy"].as_u64()?,
        compare["behindBy"].as_u64()?,
    ) {
        ("IDENTICAL", 0, 0) => revision == tip,
        ("BEHIND", 0, 1..) => revision != tip,
        ("AHEAD" | "DIVERGED", _, _) => false,
        _ => return None,
    };
    Some(json!({"head":pull.head,"revision":revision,"target_contains":contains}))
}

fn proof(p: &DeliveryPolicy, pull: &Pull<'_>, response: &Value) -> Option<Value> {
    if response.get("errors").is_some() {
        return None;
    }
    let repository = &response["data"]["repository"];
    let pr = &repository["pullRequest"];
    let state = match (pull.closed, pull.revision) {
        (_, Some(_)) => "MERGED",
        (true, None) => "CLOSED",
        (false, None) => "OPEN",
    };
    let branch = &repository["ref"];
    let tip = oid(&branch["target"]["oid"])?;
    let commit = &repository["object"];
    if repository["id"] != pull.repository_id
        || repository["nameWithOwner"] != p.repository
        || pr["id"] != pull.id
        || pr["number"] != pull.number
        || pr["state"] != state
        || pr["baseRepository"]["id"] != pull.repository_id
        || pr["headRepository"]["id"] != pull.repository_id
        || pr["baseRefName"] != p.target
        || pr["headRefOid"] != pull.head
        || pr["merged"] != pull.revision.is_some()
        || !match pull.revision {
            Some(revision) => pr["mergeCommit"]["oid"] == revision,
            None => pr.get("mergeCommit")?.is_null(),
        }
        || branch["prefix"] != "refs/heads/"
        || branch["name"] != p.target
        || commit["oid"] != pull.head
    {
        return None;
    }
    let tree = oid(&commit["tree"]["oid"])?;
    let digest = workflow_digest(commit, p.github.as_ref()?)?;
    let rules = Rules::read(branch)?;
    let ci = checks(&pr["statusCheckRollup"], pull, p, &rules)?;
    let (approvals, open_threads, changes_requested) = reviews(pr, pull.head)?;
    let decision = match pr.get("reviewDecision")? {
        Value::Null => "NOT_REPORTED",
        Value::String(s)
            if matches!(
                s.as_str(),
                "APPROVED" | "REVIEW_REQUIRED" | "CHANGES_REQUESTED"
            ) =>
        {
            s
        }
        _ => return None,
    };
    let merged = merge_result(branch, tip, pull)?;
    Some(json!({
        "repository":p.repository, "change":p.change, "target":p.target, "head":pull.head, "tree":tree,
        "ci":{"run":ci.run,"head":pull.head,"tree":tree,"config_sha256":digest,"passed":ci.passed},
        "review":{"head":pull.head,"approvals":approvals,"open_threads":open_threads},
        "merged":merged,
        "github":{"state":state,"target_tip":tip,"review_decision":decision,
            "required_approvals":rules.approvals.max(p.minimum_approvals),"changes_requested":changes_requested,
            "unbound_checks":ci.unbound,"checks":ci.results},
    }))
}
