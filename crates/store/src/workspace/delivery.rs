//! Fresh provider proof, independent of command output and model claims.
use crate::{
    Error, Human, Lease, Store,
    jobs::lock_task,
    live::{controls, grants_for, operation},
    work::{Tx, can_review, current_human, log},
};
use openemployee_domain::{
    Effect, Target,
    guest::{branch_name, git_object},
    integrations::Operation,
    presets::{Preset, github, gitlab_delivery as gitlab, jobs::positive_id},
    valid_id, valid_resource,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

mod desk;

pub const READ: &str = "development.change.read";
pub const MERGE: &str = "development.change.merge";
pub const DEPLOY: &str = "development.deploy";
pub const AGENT: &str = "development.agent.request";
pub const SUBMIT: &str = "development.change.submit";
const PROVIDER: &str = "development.v1";

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MergePolicy {
    Human,
    Approval,
    Granted,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteAgent {
    pub name: String,
    pub ceiling_micros: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryPolicy {
    pub connection: Uuid,
    pub change: String,
    pub repository: String,
    pub target: String,
    pub ci_config_sha256: String,
    pub minimum_approvals: u16,
    pub merge: MergePolicy,
    pub deploy_to: Option<String>,
    pub remote_agent: Option<RemoteAgent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<github::Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gitlab: Option<gitlab::Policy>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindDelivery {
    pub revision: i64,
    pub previous: Option<Uuid>,
    pub policy: DeliveryPolicy,
}

#[derive(Serialize, FromRow)]
pub struct DeliveryBinding {
    pub binding_id: Uuid,
    pub policy: Json<DeliveryPolicy>,
    pub current: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    repository: String,
    change: String,
    target: String,
    head: String,
    tree: String,
    ci: Ci,
    review: Review,
    merged: Option<Merged>,
    deployment: Option<Deployment>,
    github: Option<GithubProof>,
    gitlab: Option<GitlabProof>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GitlabProof {
    state: String,
    project: String,
    target_tip: String,
    approved: bool,
    required_approvals: u16,
    unbound_jobs: u32,
    jobs: Vec<GitlabJob>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GitlabJob {
    name: String,
    state: String,
    id: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GithubProof {
    state: String,
    target_tip: String,
    review_decision: String,
    required_approvals: u16,
    changes_requested: bool,
    unbound_checks: u32,
    checks: Vec<GithubCheck>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GithubCheck {
    name: String,
    state: String,
    id: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ci {
    run: String,
    head: String,
    tree: String,
    config_sha256: String,
    passed: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    head: String,
    approvals: u16,
    open_threads: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Merged {
    head: String,
    revision: String,
    target_contains: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Deployment {
    revision: String,
    environment: String,
    healthy: bool,
}

impl Change {
    fn matches_target(&self, p: &DeliveryPolicy) -> bool {
        self.repository == p.repository
            && self.change == p.change
            && self.target == p.target
            && git_object(&self.head)
            && git_object(&self.tree)
            && self.head.len() == self.tree.len()
    }

    fn checks(&self, p: &DeliveryPolicy) -> Vec<&'static str> {
        let mut blockers = vec![];
        if !self.matches_target(p) {
            return vec!["target_mismatch"];
        }
        if self.ci.head != self.head || self.ci.tree != self.tree {
            blockers.push("ci_head");
        }
        if self.ci.config_sha256 != p.ci_config_sha256 {
            blockers.push("ci_configuration");
        }
        if !self.ci.passed || !valid_id(&self.ci.run) {
            blockers.push("ci_run");
        }
        if self.review.head != self.head {
            blockers.push("review_head");
        }
        if self.review.approvals < p.minimum_approvals {
            blockers.push("approvals");
        }
        if self.review.open_threads != 0 {
            blockers.push("open_threads");
        }
        match (&p.github, &self.github) {
            (Some(rules), Some(proof)) => {
                if proof.review_decision != "APPROVED" || proof.changes_requested {
                    blockers.push("review_decision");
                }
                if self.review.approvals < proof.required_approvals
                    && !blockers.contains(&"approvals")
                {
                    blockers.push("approvals");
                }
                if proof.unbound_checks != 0 {
                    blockers.push("unbound_checks");
                }
                if proof.checks.len() != rules.checks.len()
                    || !proof
                        .checks
                        .iter()
                        .zip(&rules.checks)
                        .all(|(observed, required)| {
                            observed.name == required.name()
                                && observed.state == "passed"
                                && observed.id.as_deref().is_some_and(github::node_id)
                        })
                {
                    blockers.push("required_checks");
                }
                if !git_object(&proof.target_tip)
                    || proof.state != "MERGED" && self.merged.is_some()
                    || proof.state == "MERGED" && self.merged.is_none()
                {
                    blockers.push("merge_mismatch");
                }
            }
            (None, None) => {}
            _ => blockers.push("provider_mismatch"),
        }
        match (&p.gitlab, &self.gitlab) {
            (Some(scope), Some(proof)) => {
                if scope.project != proof.project || !positive_id(&self.ci.run) {
                    blockers.push("provider_mismatch");
                }
                if !proof.approved {
                    blockers.push("gitlab_review");
                }
                if self.review.approvals < proof.required_approvals
                    && !blockers.contains(&"approvals")
                {
                    blockers.push("approvals");
                }
                if proof.unbound_jobs != 0 {
                    blockers.push("unbound_jobs");
                }
                if proof.jobs.len() != scope.jobs.len()
                    || !proof.jobs.iter().zip(&scope.jobs).all(|(job, wanted)| {
                        job.name == wanted.name
                            && job.state == "passed"
                            && job.id.is_some_and(|id| id > 0)
                    })
                {
                    blockers.push("required_checks");
                }
                if !git_object(&proof.target_tip)
                    || (proof.state == "merged") != self.merged.is_some()
                {
                    blockers.push("merge_mismatch");
                }
            }
            (None, None) => {}
            _ => blockers.push("provider_mismatch"),
        }
        blockers
    }

    fn checked(&self, p: &DeliveryPolicy) -> bool {
        self.checks(p).is_empty()
    }

    fn merged_revision(&self) -> Option<&str> {
        let merged = self.merged.as_ref()?;
        (merged.target_contains
            && merged.head == self.head
            && git_object(&merged.revision)
            && merged.revision.len() == self.head.len())
        .then_some(merged.revision.as_str())
    }

    fn complete(&self, p: &DeliveryPolicy) -> bool {
        self.checked(p)
            && self.merged_revision().is_some_and(|revision| {
                p.deploy_to.as_ref().is_none_or(|env| {
                    self.deployment.as_ref().is_some_and(|d| {
                        &d.environment == env && d.revision == revision && d.healthy
                    })
                })
            })
    }
}

/// Apply the ordinary pre-merge check predicates to a native watcher read.
/// This is never a delivery receipt or a merge authorization.
pub(crate) fn github_policy_checks(
    policy: &DeliveryPolicy,
    evidence: &Value,
) -> Result<Vec<&'static str>, Error> {
    let change: Change = serde_json::from_value(evidence.clone())?;
    if policy.github.is_none()
        || change.github.as_ref().is_none_or(|p| p.state != "OPEN")
        || change.merged.is_some()
        || change.deployment.is_some()
    {
        return Err(Error::Denied);
    }
    Ok(change.checks(policy))
}

pub fn development_operations() -> Vec<Operation> {
    let mut ops=vec![serde_json::from_value(json!({
        "capability":READ,"method":"get","path":[{"kind":"literal","text":"changes"},{"kind":"resource"}],
        "verification":{"kind":"read"}
    })).expect("fixed change read")];
    for (capability, action, args) in [
        (
            MERGE,
            "merge",
            &[
                "repository",
                "target",
                "head",
                "tree",
                "ci_config_sha256",
                "ci_run",
            ][..],
        ),
        (DEPLOY, "deploy", &["repository", "revision", "environment"]),
        (
            AGENT,
            "agent",
            &["repository", "target", "agent", "ceiling_micros"],
        ),
        (
            SUBMIT,
            "submit",
            &[
                "repository",
                "target",
                "branch",
                "base_commit",
                "patch",
                "proof",
            ],
        ),
    ] {
        let mut arguments = json!({});
        let mut body = json!({});
        for name in args {
            arguments[name] =
                json!({"kind":if *name=="ceiling_micros"{"integer"}else{"text"},"required":true});
            if *name != "proof" {
                body[name] = json!({"$arg":name});
            }
        }
        ops.push(serde_json::from_value(json!({"capability":capability,"method":"post",
            "path":[{"kind":"literal","text":"changes"},{"kind":"resource"},{"kind":"literal","text":action}],
            "arguments":arguments,"body":body,"idempotency_header":"idempotency_key",
            "verification":{"kind":"receipt","pointer":"/receipt"}
        })).expect("fixed change write"));
    }
    ops
}

pub(crate) async fn binding(tx: &mut Tx<'_>, task: Uuid) -> Result<Option<DeliveryBinding>, Error> {
    Ok(sqlx::query_as(
        "SELECT d.binding_id,d.configuration AS policy,
        s.id=d.seat_id AND s.role_digest=d.role_digest AND NOT s.paused AND p.enabled
        AND s.mode IN ('supervised','autonomous') AND NOT s.release_pending
        AND h.enabled AND h.kind='admin' AS current
        FROM development_delivery d JOIN tasks t ON t.id=d.task_id JOIN seats s ON s.id=t.seat_id
        JOIN principals p ON p.id=s.principal_id JOIN principals h ON h.id=d.approved_by
        WHERE d.task_id=$1 FOR SHARE OF d,h",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn check_read(tx: &mut Tx<'_>, seat: Uuid, p: &DeliveryPolicy) -> Result<(), Error> {
    let read = Effect {
        capability: READ.into(),
        target: Target {
            connection: p.connection,
            resource: p.change.clone(),
        },
        arguments: Default::default(),
    };
    let endpoint = operation(tx, &read).await?;
    let rules = controls(tx).await?;
    let provider_ok = match (&p.github, &p.gitlab, endpoint.provider.as_str()) {
        (None, None, PROVIDER) => endpoint.operation.0 == development_operations()[0],
        (None, Some(scope), gitlab::PROVIDER) => {
            let url = crate::checked_endpoint(&endpoint.endpoint)?;
            scope.valid(&p.repository, p.minimum_approvals)
                && gitlab::project(url.path()) == Some(scope.project.as_str())
                && positive_id(&p.change)
                && endpoint.operation.0 == Preset::GitlabDelivery.operations()[0]
                && p.merge == MergePolicy::Human
                && p.deploy_to.is_none()
                && p.remote_agent.is_none()
                && rules.allows_source(&format!("connection.{}", p.connection.simple()))
        }
        (Some(scope), None, github::PROVIDER) => {
            let url = crate::checked_endpoint(&endpoint.endpoint)?;
            scope.valid()
                && github::repository(url.path()) == Some(p.repository.as_str())
                && github::pull_number(&p.change).is_some()
                && endpoint.operation.0 == Preset::GithubDelivery.operations()[0]
                && p.merge == MergePolicy::Human
                && p.deploy_to.is_none()
                && p.remote_agent.is_none()
                && rules.allows_source(&format!("connection.{}", p.connection.simple()))
        }
        _ => false,
    };
    if !provider_ok
        || !rules.allows_effect(READ)
        || !grants_for(tx, seat)
            .await?
            .iter()
            .any(|g| g.matches(&read, chrono::Utc::now()))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Store {
    pub async fn bind_delivery(
        &self,
        human: &Human,
        task: Uuid,
        input: BindDelivery,
    ) -> Result<DeliveryBinding, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let item = lock_task(&mut tx, task).await?;
        if !crate::task_evidence::readable(&mut tx, task, human.id).await? {
            return Err(Error::Denied);
        }
        if item.revision != input.revision
            || !matches!(item.state.as_str(), "queued" | "waiting")
            || binding(&mut tx, task).await?.map(|b| b.binding_id) != input.previous
        {
            return Err(Error::Conflict("delivery assignment changed"));
        }
        let p = input.policy;
        if !valid_id(&p.change)
            || !valid_resource(&p.repository)
            || !branch_name(&p.target)
            || p.ci_config_sha256.len() != 64
            || !git_object(&p.ci_config_sha256)
            || p.minimum_approvals > 100
            || p.deploy_to.as_ref().is_some_and(|env| !valid_id(env))
            || p.remote_agent.as_ref().is_some_and(|r| {
                !valid_id(&r.name) || !(0..=1_000_000_000).contains(&r.ceiling_micros)
            })
        {
            return Err(Error::Invalid("delivery policy"));
        }
        check_read(&mut tx, item.seat_id, &p).await?;
        let id = Uuid::new_v4();
        let inserted=sqlx::query("INSERT INTO development_delivery(task_id,binding_id,seat_id,role_digest,configuration,approved_by)
            SELECT $1,$2,s.id,s.role_digest,$3,$4 FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            WHERE s.id=$5 AND r.pack->'capabilities' ? 'development.change.read'
            AND NOT EXISTS(SELECT 1 FROM proposals WHERE task_id=$1 AND state IN ('proposed','dispatching','uncertain'))
            ON CONFLICT(task_id) DO UPDATE SET binding_id=excluded.binding_id,seat_id=excluded.seat_id,
            role_digest=excluded.role_digest,configuration=excluded.configuration,approved_by=excluded.approved_by,approved_at=clock_timestamp()")
            .bind(task).bind(id).bind(Json(p)).bind(human.id).bind(item.seat_id).execute(&mut *tx).await?;
        if inserted.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        let view = binding(&mut tx, task).await?.ok_or(Error::Denied)?;
        if !view.current {
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            human.id,
            Some(task),
            "development.delivery_bound",
            json!({"id":id,"previous":input.previous}),
        )
        .await?;
        tx.commit().await?;
        Ok(view)
    }

    pub async fn delivery(&self, human: &Human, task: Uuid) -> Result<DeliveryBinding, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::NotFound);
        }
        let view = binding(&mut tx, task).await?.ok_or(Error::NotFound)?;
        if !view.current && kind != "admin" {
            return Err(Error::NotFound);
        }
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.delivery_inspected",
                json!({"id":view.binding_id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(view)
    }
}

pub(crate) async fn for_plan(
    tx: &mut Tx<'_>,
    lease: &Lease,
    model: &crate::ModelAccess,
) -> Result<Option<DeliveryBinding>, Error> {
    let Some(view) = binding(tx, lease.task_id).await? else {
        return Ok(None);
    };
    let source = format!("connection.{}", view.policy.connection.simple());
    if !view.current
        || !model.profile.data.permits(&source)
        || !controls(tx).await?.allows_source(&source)
    {
        return Err(Error::Denied);
    }
    check_read(tx, lease.seat_id, &view.policy).await?;
    Ok(Some(view))
}

#[derive(FromRow)]
struct Observation {
    id: Uuid,
    evidence: Value,
    observed_at: chrono::DateTime<chrono::Utc>,
    expires_at: chrono::DateTime<chrono::Utc>,
    fresh: bool,
    superseded: bool,
}

async fn observation(
    tx: &mut Tx<'_>,
    task: Uuid,
    b: &DeliveryBinding,
) -> Result<Option<Observation>, Error> {
    // UI and dispatch use the same clock, binding epoch and later-work fence.
    Ok(sqlx::query_as("SELECT a.id,r.evidence,a.started_at AS observed_at,
        a.started_at+interval '5 minutes' AS expires_at,
        a.started_at>clock_timestamp()-interval '5 minutes' AS fresh,
        EXISTS(SELECT 1 FROM attempts newer JOIN proposals q ON q.id=newer.proposal_id
            WHERE q.task_id=d.task_id AND newer.started_at>a.started_at)
        OR EXISTS(SELECT 1 FROM workspace_code_jobs j WHERE j.task_id=d.task_id AND j.created_at>a.started_at)
        AS superseded FROM development_delivery d
        JOIN proposals p ON p.task_id=d.task_id JOIN attempts a ON a.proposal_id=p.id
        JOIN receipts r ON r.attempt_id=a.id
        WHERE d.binding_id=$1 AND d.task_id=$2 AND p.effect->>'capability'=$3 AND a.seat_id=d.seat_id
        AND a.started_at>=d.approved_at AND a.connection=$4 AND a.resource=$5 AND r.verified
        ORDER BY a.started_at DESC,a.id DESC LIMIT 1")
        .bind(b.binding_id).bind(task).bind(READ).bind(b.policy.connection).bind(&b.policy.change).fetch_optional(&mut **tx).await?)
}

async fn latest(tx: &mut Tx<'_>, task: Uuid, b: &DeliveryBinding) -> Result<(Uuid, Change), Error> {
    let row = observation(tx, task, b)
        .await?
        .filter(|r| r.fresh && !r.superseded)
        .ok_or(Error::Conflict("fresh change read required"))?;
    let state: Change = serde_json::from_value(row.evidence)
        .map_err(|_| Error::Invalid("provider change evidence"))?;
    if !state.checked(&b.policy) {
        return Err(Error::Conflict(
            "review and CI have not passed for this change",
        ));
    }
    Ok((row.id, state))
}

/// Returns whether the human must approve this exact proposal in addition to
/// provider review, role, grant and company policy.
pub(crate) async fn dispatch(
    tx: &mut Tx<'_>,
    lease: &Lease,
    e: &Effect,
    access: &crate::OperationAccess,
) -> Result<bool, Error> {
    let cap = e.capability.as_str();
    if !matches!(cap, READ | MERGE | DEPLOY | AGENT | SUBMIT) {
        return Ok(false);
    }
    let b = binding(tx, lease.task_id).await?.ok_or(Error::Denied)?;
    let p = &b.policy;
    if !b.current
        || p.connection != e.target.connection
        || p.change != e.target.resource
        || match access.provider.as_str() {
            PROVIDER => !development_operations().contains(&access.operation.0),
            gitlab::PROVIDER => {
                cap != READ || access.operation.0 != Preset::GitlabDelivery.operations()[0]
            }
            github::PROVIDER => {
                cap != READ || access.operation.0 != Preset::GithubDelivery.operations()[0]
            }
            _ => true,
        }
    {
        return Err(Error::Denied);
    }
    check_read(tx, lease.seat_id, p).await?;
    let args = json!(e.arguments);
    match cap {
        READ => Ok(false),
        MERGE => {
            if p.merge == MergePolicy::Human {
                return Err(Error::Denied);
            }
            let (_, state) = latest(tx, lease.task_id, &b).await?;
            if state.merged.is_some()
                || args
                    != json!({"repository":p.repository,"target":p.target,"head":state.head,
                "tree":state.tree,"ci_config_sha256":p.ci_config_sha256,"ci_run":state.ci.run})
            {
                return Err(Error::Denied);
            }
            Ok(p.merge == MergePolicy::Approval)
        }
        DEPLOY => {
            let env = p.deploy_to.as_ref().ok_or(Error::Denied)?;
            let (_, state) = latest(tx, lease.task_id, &b).await?;
            let revision = state.merged_revision().ok_or(Error::Denied)?;
            if state.complete(p)
                || args != json!({"repository":p.repository,"revision":revision,"environment":env})
            {
                return Err(Error::Denied);
            }
            Ok(false)
        }
        AGENT => {
            let remote = p.remote_agent.as_ref().ok_or(Error::Denied)?;
            let used:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM attempts a JOIN proposals q ON q.id=a.proposal_id
                JOIN development_delivery d ON d.task_id=q.task_id WHERE d.binding_id=$1 AND a.started_at>=d.approved_at
                AND q.effect->>'capability'=$2 AND a.outcome<>'rejected')")
                .bind(b.binding_id).bind(AGENT).fetch_one(&mut **tx).await?;
            if used
                || args
                    != json!({"repository":p.repository,"target":p.target,"agent":remote.name,"ceiling_micros":remote.ceiling_micros})
            {
                return Err(Error::Denied);
            }
            Ok(true)
        }
        SUBMIT => {
            let project = super::projects::current(tx, lease.task_id, lease.seat_id)
                .await?
                .ok_or(Error::Denied)?
                .project;
            let proof = args["proof"]
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or(Error::Denied)?;
            let output:Value=sqlx::query_scalar("SELECT j.result FROM workspace_code_jobs j
                WHERE j.id=$1 AND j.project_id=$2 AND j.state='done' AND j.task_id=$3 AND j.seat_id=$4
                AND NOT EXISTS(SELECT 1 FROM workspace_code_jobs n WHERE n.project_id=j.project_id AND n.created_at>j.created_at)")
                .bind(proof).bind(project.id).bind(lease.task_id).bind(lease.seat_id).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
            let patch = output["stdout"]
                .as_str()
                .filter(|s| s.starts_with("diff --git ") && s.len() < 4096)
                .ok_or(Error::Denied)?;
            if args
                != json!({"repository":p.repository,"target":p.target,"branch":project.branch,"base_commit":project.base_commit,
                "patch":patch,"proof":proof})
            {
                return Err(Error::Denied);
            }
            Ok(true)
        }
        _ => Err(Error::Denied),
    }
}

pub(crate) async fn outcome(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    evidence: &[Uuid],
) -> Result<(), Error> {
    let Some(b) = binding(tx, task).await? else {
        return Ok(());
    };
    if !b.current {
        return Err(Error::Denied);
    }
    check_read(tx, seat, &b.policy).await?;
    let (receipt, state) = latest(tx, task, &b).await?;
    if !evidence.contains(&receipt) || !state.complete(&b.policy) {
        return Err(Error::Conflict(
            "the current merge or assigned deployment is not verified",
        ));
    }
    Ok(())
}
