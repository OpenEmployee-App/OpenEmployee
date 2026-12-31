use chrono::{DateTime, Utc};
use openemployee_domain::{
    Authority, Decision, Effect, EffectKind, Grant, Mode, RolePack, Target, authorize,
    canonical_json, sha256, valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, FromRow, PgConnection, Postgres, Transaction, types::Json};
use std::collections::BTreeMap;
use uuid::Uuid;

use crate::{Error, Store, tracker::assigned_comment};

pub mod decisions;
mod milestones;
mod review_proof;
pub use milestones::TaskMilestone;
pub(crate) use review_proof::review_deadline;

pub(crate) const FIXTURE_COMPANY: Uuid = Uuid::from_u128(0xf100);
const FIXTURE_ADMIN: Uuid = Uuid::from_u128(0xf101);
const FIXTURE_CONNECTION: Uuid = Uuid::from_u128(0xf102);
const FIXTURE_CAPABILITY: &str = "fixture.record.put";

#[derive(Debug, Clone)]
pub struct Human {
    pub(crate) id: Uuid,
    pub(crate) session: Option<Uuid>,
}

impl Human {
    pub(crate) fn internal(id: Uuid) -> Self {
        Self { id, session: None }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }
}

pub struct Fixture {
    pub admin_token: String,
    pub seats: Vec<Uuid>,
}

#[derive(Debug, Serialize, Deserialize, FromRow, PartialEq, Eq)]
pub struct SeatView {
    pub id: Uuid,
    pub name: String,
    pub role: String,
    pub role_digest: String,
    pub mode: String,
    pub paused: bool,
    #[serde(default)]
    pub can_assign: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retirement_revision: Option<i64>,
    #[serde(default)]
    pub release_pending: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_configure_discovery: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_configure_research: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_inspect_workspace: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_manage_previews: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_review_qualification: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment_queue: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_team: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_limit: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_team: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_set: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory_visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company_requests: Option<bool>,
}

#[derive(FromRow)]
pub(crate) struct DirectoryRow {
    #[sqlx(flatten)]
    pub seat: SeatView,
    assignment_team: Uuid,
    assignment_revision: i64,
    assignment_model: Option<Json<openemployee_domain::integrations::ModelProfile>>,
}

impl DirectoryRow {
    pub(crate) fn assignment_revision(&self) -> Option<i64> {
        self.assignment_model
            .as_ref()
            .filter(|model| {
                model.available_to(self.assignment_team, self.seat.id)
                    && model.data.permits("human.request")
                    && model.max_call_micros.is_some()
            })
            .map(|_| self.assignment_revision)
    }
}

#[derive(Debug, Serialize, Deserialize, FromRow, PartialEq)]
pub struct TaskView {
    pub id: Uuid,
    pub seat_id: Uuid,
    pub title: String,
    pub state: String,
    pub revision: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[sqlx(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub employee_help: Option<EmployeeHelp>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EmployeeHelp {
    pub name: String,
    pub state: String,
    pub pending: i64,
    pub replies: i64,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct TaskDetail {
    pub task: TaskView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_actions: Option<crate::RequestActions>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_activity: Vec<TaskMilestone>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<TaskWait>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    pub review: Option<PendingReview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_check: Option<ResultCheck>,
    pub receipts: Vec<ResultReceipt>,
    pub outcome: Option<OutcomeReview>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub research_brief: Option<crate::Finding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub research_gaps: Vec<crate::ResearchGap>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub research_labels: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub research_units: BTreeMap<String, String>,
    pub shared_result: Option<String>,
    // Only the opt-in result envelope carries a file. Keep v1 TaskDetail strict.
    #[serde(skip)]
    pub shared_file: Option<crate::result_files::SharedFile>,
    // Reviewer-only transport metadata is never part of the result body.
    #[serde(skip)]
    pub result_delivery: Option<String>,
    // Only a header on a private task read. Never part of the v1 detail body.
    #[serde(skip)]
    pub research_governing_changed: bool,
    #[serde(skip)]
    pub research_limit: Option<&'static str>,
    #[serde(skip)]
    pub research_selection: Option<&'static str>,
    pub can_review: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_report_receipt: Option<Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_set_standby: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_mail_evidence: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_engineering: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_manage_meeting: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_model: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduling: Option<Scheduling>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskWait {
    Scheduled {
        wake_on: DateTime<Utc>,
    },
    FindingRejected {
        issue: crate::FindingIssue,
    },
    ReviewRequested,
    InvalidReply,
    TruncatedReply,
    ReportInterrupted,
    ModelUnavailable {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        timed_out: bool,
    },
    ModelNotStarted,
    ModelAccess,
    UsageUnavailable {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dispatch_attempted: Option<bool>,
    },
    TimeLimit,
    AccessDenied,
    InterruptedRead,
    ConflictingRead,
    WritePreflightFailed,
    WriteAccessDenied,
    WriteRateLimited,
    SearchDenied,
    SearchRateLimited,
    SearchIncomplete,
    SearchUnavailable,
    OperatorReview,
}

pub(crate) async fn current_wait(
    tx: &mut Tx<'_>,
    task: &TaskView,
) -> Result<Option<TaskWait>, Error> {
    // A prior attempt's hold must not explain a later wait on the same task.
    // Return only known categories; provider details stay out of the desk.
    let row = sqlx::query_as::<_, (Option<DateTime<Utc>>, Option<String>)>(
        "SELECT t.wake_on, (SELECT h.detail->>'reason' FROM history h
             WHERE h.task_id=t.id AND h.event='task.held'
               AND h.detail->'wait_started' = to_jsonb((extract(epoch FROM t.updated_at)*1000000)::bigint)
             ORDER BY h.seq DESC LIMIT 1)
         FROM tasks t WHERE t.id=$1 AND t.revision=$2 AND t.seat_id=$3
           AND t.state='waiting' AND t.updated_at=$4",
    )
    .bind(task.id)
    .bind(task.revision)
    .bind(task.seat_id)
    .bind(task.updated_at)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match row {
        Some((Some(wake_on), _)) => Some(TaskWait::Scheduled { wake_on }),
        Some((_, Some(code))) => Some(match code.as_str() {
            "model_requested_review" => TaskWait::ReviewRequested,
            "unusable_model_response" => TaskWait::InvalidReply,
            "model_reply_truncated" => TaskWait::TruncatedReply,
            "report_retry_interrupted" => TaskWait::ReportInterrupted,
            "model_unavailable" | "model_reply_timeout" => TaskWait::ModelUnavailable {
                timed_out: code == "model_reply_timeout",
            },
            "brief_model_not_started" => TaskWait::ModelNotStarted,
            "model_credential_unavailable" => TaskWait::ModelAccess,
            "model_meter_unavailable" | "model_meter_not_started" | "model_meter_unsettled" => {
                TaskWait::UsageUnavailable {
                    // Earlier executors did not distinguish dispatch from settlement.
                    dispatch_attempted: match code.as_str() {
                        "model_meter_not_started" => Some(false),
                        "model_meter_unsettled" => Some(true),
                        _ => None,
                    },
                }
            }
            "execution_deadline" => TaskWait::TimeLimit,
            "effect_or_data_denied" => TaskWait::AccessDenied,
            "job_read_interrupted" => TaskWait::InterruptedRead,
            "job_read_conflict" => TaskWait::ConflictingRead,
            "job_write_preflight" => TaskWait::WritePreflightFailed,
            "job_write_denied" => TaskWait::WriteAccessDenied,
            "job_write_rate_limited" => TaskWait::WriteRateLimited,
            "search_denied" => TaskWait::SearchDenied,
            "search_rate_limited" => TaskWait::SearchRateLimited,
            "search_incomplete" => TaskWait::SearchIncomplete,
            "search_unavailable" => TaskWait::SearchUnavailable,
            _ => crate::FindingIssue::from_code(&code)
                .map(|issue| TaskWait::FindingRejected { issue })
                .unwrap_or(TaskWait::OperatorReview),
        }),
        _ => None,
    })
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Scheduling {
    pub priority: i16,
    pub interrupt_priority: Option<i16>,
    pub can_configure: bool,
}

#[derive(FromRow)]
struct TaskAccess {
    meetings: bool,
    mail: bool,
    engineering: bool,
    team: Uuid,
    requester: Uuid,
    pinned_model: Option<Uuid>,
    priority: i16,
    interrupt_priority: Option<i16>,
    membership: Option<String>,
    live: bool,
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct OutcomeReview {
    pub report: String,
    pub evidence: Vec<Uuid>,
    pub reviewed_by: Option<Uuid>,
    #[sqlx(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<OutcomeCheck>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum OutcomeCheck {
    Ready {
        receipts: i32,
        runs: i32,
        handoffs: i32,
    },
    ProofUnavailable,
    DeliveryPending,
    ReviewUnavailable,
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct PendingReview {
    pub id: Uuid,
    pub digest: String,
    pub effect: Json<Effect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_label: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub github_comment: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub github_issue: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub role_draft: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_session_proof: bool,
    #[sqlx(skip)]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_review: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct ResultReceipt {
    pub attempt_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at: Option<DateTime<Utc>>,
    pub verified: bool,
    pub evidence: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub public_search: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub github_comment: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub github_issue: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub zendesk_reply: bool,
    #[sqlx(default)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_restore_review: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ResultCheck {
    pub attempt_id: Uuid,
    pub connection_label: String,
}

/// An uncertain write can be checked only when the original app supports
/// readback. Do not expose the action body or invite a manual re-send.
async fn result_check(
    tx: &mut Tx<'_>,
    task: &TaskView,
    live: bool,
    human: &Human,
    team: Uuid,
) -> Result<Option<ResultCheck>, Error> {
    let Some((attempt_id, Json(effect), label)) =
        sqlx::query_as::<_, (Uuid, Json<Effect>, Option<String>)>(
            "SELECT a.id,p.effect,c.label FROM attempts a JOIN proposals p ON p.id=a.proposal_id
         LEFT JOIN connections c ON c.id=a.connection
         WHERE p.task_id=$1 AND p.state='uncertain' AND a.outcome='uncertain' AND a.seat_id=$2",
        )
        .bind(task.id)
        .bind(task.seat_id)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    if !crate::live::inverse::visible(tx, human, team, task, &effect).await? {
        return Ok(None);
    }
    let connection_label = if live {
        match crate::live::readback_connection(tx, human, task.id, task.seat_id, &effect).await {
            Ok(_) => label.ok_or(Error::NotFound)?,
            Err(Error::Denied | Error::Conflict(_) | Error::Invalid(_) | Error::Domain(_)) => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    } else if effect.target.connection == FIXTURE_CONNECTION
        && effect.capability == FIXTURE_CAPABILITY
    {
        "Practice records".into()
    } else {
        return Ok(None);
    };
    Ok(Some(ResultCheck {
        attempt_id,
        connection_label,
    }))
}

#[derive(Debug, Clone)]
pub struct Lease {
    pub(crate) seat_id: Uuid,
    pub(crate) task_id: Uuid,
    pub(crate) token: Uuid,
    pub(crate) generation: i64,
    pub(crate) input: Value,
    pub(crate) report_receipt: Option<Uuid>,
}

impl Lease {
    pub fn report_receipt(&self) -> Option<Uuid> {
        self.report_receipt
    }

    pub fn seat_id(&self) -> Uuid {
        self.seat_id
    }

    pub fn task_id(&self) -> Uuid {
        self.task_id
    }
}

#[derive(Debug)]
pub struct Permit {
    attempt_id: Uuid,
    proposal_id: Uuid,
    effect: Effect,
}

impl Permit {
    pub fn attempt_id(&self) -> Uuid {
        self.attempt_id
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Idle,
    Study {
        seat_id: Uuid,
        study_id: Uuid,
    },
    PullReview {
        seat_id: Uuid,
        watch_id: Uuid,
        number: i32,
    },
    Yielded {
        task_id: Uuid,
    },
    AwaitingApproval {
        task_id: Uuid,
    },
    Verified {
        task_id: Uuid,
        attempt_id: Uuid,
    },
    Reconciliation {
        task_id: Uuid,
        attempt_id: Uuid,
    },
    Preview {
        task_id: Uuid,
    },
    Held {
        task_id: Uuid,
    },
    OutcomeReview {
        task_id: Uuid,
    },
}

#[derive(FromRow)]
pub(crate) struct Context {
    pub(crate) agent: Uuid,
    pub(crate) revision: i64,
    pub(crate) policy_revision: i64,
    pub(crate) role: Json<RolePack>,
    pub(crate) mode: String,
    pub(crate) now: DateTime<Utc>,
}

#[derive(FromRow)]
struct Proposal {
    id: Uuid,
    revision: i64,
    policy_revision: i64,
    digest: String,
    effect: Json<Effect>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureChange {
    resource: String,
    field: String,
    value: String,
    expected_revision: i64,
}

impl FixtureChange {
    fn check(&self) -> Result<(), Error> {
        if !openemployee_domain::valid_resource(&self.resource)
            || !valid_id(&self.field)
            || self.value.len() > 4096
            || !(0..i64::MAX).contains(&self.expected_revision)
        {
            return Err(Error::Invalid("fixture change"));
        }
        Ok(())
    }

    fn effect(self) -> Result<Effect, Error> {
        self.check()?;
        Ok(Effect {
            capability: FIXTURE_CAPABILITY.into(),
            target: Target {
                connection: FIXTURE_CONNECTION,
                resource: self.resource,
            },
            arguments: BTreeMap::from([
                ("field".into(), json!(self.field)),
                ("value".into(), json!(self.value)),
                ("expected_revision".into(), json!(self.expected_revision)),
            ]),
        })
    }

    fn from_effect(effect: &Effect) -> Result<Self, Error> {
        if effect.capability != FIXTURE_CAPABILITY
            || effect.target.connection != FIXTURE_CONNECTION
            || effect.arguments.len() != 3
        {
            return Err(Error::Denied);
        }
        let field = effect
            .arguments
            .get("field")
            .and_then(Value::as_str)
            .ok_or(Error::Invalid("fixture field"))?
            .to_owned();
        let value = effect
            .arguments
            .get("value")
            .and_then(Value::as_str)
            .ok_or(Error::Invalid("fixture value"))?
            .to_owned();
        let expected_revision = effect
            .arguments
            .get("expected_revision")
            .and_then(Value::as_i64)
            .ok_or(Error::Invalid("fixture revision"))?;
        let change = Self {
            resource: effect.target.resource.clone(),
            field,
            value,
            expected_revision,
        };
        change.check()?;
        Ok(change)
    }
}

pub(crate) type Tx<'a> = Transaction<'a, Postgres>;

enum ApprovalStep {
    Staged(StagedApproval),
    ReadAssignment(Box<(crate::OperationAccess, Effect)>),
}

#[must_use = "finish approval after the last work page or chat card write"]
pub(crate) struct StagedApproval {
    task: Uuid,
    reviewer: Human,
    expires_at: DateTime<Utc>,
}

impl StagedApproval {
    pub(crate) fn on_card(mut self, expires_at: DateTime<Utc>) -> Self {
        // The card limits when we may accept a response. It doesn't shorten
        // the lifetime of a decision that was already recorded in time.
        self.expires_at = self.expires_at.min(expires_at);
        self
    }

    pub(crate) async fn commit(self, tx: Tx<'_>) -> Result<(), Error> {
        self.commit_from(tx, None).await
    }

    async fn commit_from(self, mut tx: Tx<'_>, device: Option<Uuid>) -> Result<(), Error> {
        if let Some(device) = device {
            crate::mobile::current_device(&mut tx, &self.reviewer, device).await?;
        } else if self.reviewer.session.is_some()
            && let Err(error) = current_human(&mut tx, &self.reviewer).await
        {
            tx.rollback().await?;
            return Err(error);
        }
        // A journal, queue or card update may have waited past a grant
        // expiry or source change. Check both readers in one fresh snapshot.
        let (readable, current, valid): (bool, bool, bool) = sqlx::query_as(
            "SELECT task_knowledge_readable($1,$2), task_knowledge_current($1), $3>clock_timestamp()",
        )
        .bind(self.task)
        .bind(self.reviewer.id)
        .bind(self.expires_at)
        .fetch_one(&mut *tx)
        .await?;
        if !readable || !current || !valid {
            tx.rollback().await?;
            return Err(if !readable {
                Error::Denied
            } else if !current {
                Error::Conflict("worker knowledge access or source revision has changed")
            } else {
                Error::Conflict("approval expired; review the action again")
            });
        }
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) enum Submission<'a> {
    Named,
    Routed(&'a str),
    FollowUp(Uuid, i64, bool),
}

pub(crate) async fn log(
    tx: &mut Tx<'_>,
    actor: Uuid,
    task: Option<Uuid>,
    name: &str,
    detail: Value,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO history (actor_id, task_id, event, detail) VALUES ($1,$2,$3,$4)")
        .bind(actor)
        .bind(task)
        .bind(name)
        .bind(detail)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn current_human(tx: &mut Tx<'_>, human: &Human) -> Result<String, Error> {
    // Lock the principal before its session, in the same order as departure.
    // Trusted internal actors have no browser session. A previously authenticated
    // caller may have lost theirs while awaiting a provider response.
    sqlx::query_scalar(
        "WITH actor AS MATERIALIZED (
            SELECT id,kind FROM principals WHERE id=$1 AND enabled AND kind IN ('admin','employee') FOR SHARE
        ) SELECT kind,set_config('openemployee.reader_session',coalesce($2::uuid::text,''),true)
        FROM actor p WHERE $2 IS NULL OR EXISTS(SELECT 1 FROM sessions s
            WHERE s.session_id=$2 AND s.principal_id=p.id AND s.revoked_at IS NULL
            AND s.expires_at>clock_timestamp() AND local_session_eligible(s) FOR SHARE OF s)",
    )
    .bind(human.id)
    .bind(human.session)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)
}

pub(crate) async fn can_review(tx: &mut Tx<'_>, actor: Uuid, team: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM principals p WHERE p.id=$1 AND p.enabled AND (
            p.kind='admin' OR (p.kind='employee' AND EXISTS(SELECT 1 FROM memberships m
            WHERE m.principal_id=p.id AND m.team_id=$2 AND m.role IN ('owner','reviewer')))))",
    )
    .bind(actor)
    .bind(team)
    .fetch_one(&mut **tx)
    .await?)
}

pub(crate) async fn context(tx: &mut Tx<'_>, lease: &Lease) -> Result<Context, Error> {
    let mut ctx = assigned_context(tx, lease).await?;
    crate::swarm::restrict_context(tx, lease, &mut ctx).await?;
    crate::task_evidence::validate(tx, lease.task_id).await?;
    Ok(ctx)
}

// Stale knowledge must not prevent a worker from stopping safely.
pub(crate) async fn assigned_context(tx: &mut Tx<'_>, lease: &Lease) -> Result<Context, Error> {
    let ctx = leased_context(tx, lease).await?;
    // Serialize the final authorization check with a provider notification.
    // Release the shared lock with the journal transaction, before the call.
    let fresh:Option<bool>=sqlx::query_scalar("SELECT NOT suspended AND synced_at IS NOT NULL
        AND synced_at>clock_timestamp()-interval '90 seconds' FROM tracker_links WHERE task_id=$1 FOR SHARE")
        .bind(lease.task_id).fetch_optional(&mut **tx).await?;
    if fresh == Some(false) {
        return Err(Error::Conflict("tracker assignment needs verification"));
    }
    Ok(ctx)
}

/// Only the receipt path can settle an existing permit during tracker refresh.
/// It must still own the exact running lease and generation.
pub(crate) async fn leased_context(tx: &mut Tx<'_>, lease: &Lease) -> Result<Context, Error> {
    // All claim, dispatch and reclaim paths lock the seat before the task.
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(lease.seat_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query_as::<_, Context>(
        "SELECT s.principal_id AS agent,t.revision,s.policy_revision,r.pack AS role,s.mode,clock_timestamp() AS now
         FROM leases l JOIN seats s ON s.id=l.seat_id JOIN tasks t ON t.id=l.task_id
         JOIN principals p ON p.id=s.principal_id JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         WHERE l.seat_id=$1 AND t.id=$2 AND l.token=$3 AND l.generation=$4 AND s.generation=$4
         AND l.expires_at>clock_timestamp() AND NOT s.paused AND p.enabled AND t.state='running'
         FOR UPDATE OF t")
        .bind(lease.seat_id).bind(lease.task_id).bind(lease.token).bind(lease.generation)
        .fetch_optional(&mut **tx).await?.ok_or(Error::Conflict("the task lease is no longer current"))
}

pub(crate) async fn release(tx: &mut Tx<'_>, lease: &Lease) -> Result<(), Error> {
    sqlx::query("DELETE FROM leases WHERE token=$1")
        .bind(lease.token)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) async fn hold_for_review(tx: &mut Tx<'_>, task: Uuid) -> Result<Value, Error> {
    Ok(sqlx::query_scalar(
        "UPDATE tasks SET state='waiting',wake_on=NULL,updated_at=clock_timestamp()
         WHERE id=$1 RETURNING to_jsonb((extract(epoch FROM updated_at)*1000000)::bigint)",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?)
}

pub(crate) async fn set_state(tx: &mut Tx<'_>, task: Uuid, state: &str) -> Result<(), Error> {
    sqlx::query("UPDATE tasks SET state=$2,updated_at=clock_timestamp() WHERE id=$1")
        .bind(task)
        .bind(state)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub(crate) fn parse_mode(mode: &str) -> Result<Mode, Error> {
    match mode {
        "replay" => Ok(Mode::Replay),
        "shadow" => Ok(Mode::Shadow),
        "supervised" => Ok(Mode::Supervised),
        "autonomous" => Ok(Mode::Autonomous),
        _ => Err(Error::Invalid("stored mode")),
    }
}

macro_rules! tasks_query {
    ($tail:literal) => {
        concat!("SELECT t.id,t.seat_id,t.title,t.state,t.revision,t.created_at,t.updated_at FROM tasks t", $tail)
    };
}

pub(crate) async fn recovery_sources_readable(
    tx: &mut Tx<'_>,
    id: Uuid,
    seat: Uuid,
    actor: Uuid,
) -> Result<bool, Error> {
    Ok(crate::task_evidence::readable(tx, id, actor).await?
        && crate::live::reply_access(tx, id, seat, true).await?)
}

pub(crate) async fn private_retry_issue(
    tx: &mut Tx<'_>,
    id: Uuid,
    actor: Uuid,
) -> Result<Option<crate::FindingIssue>, Error> {
    #[derive(FromRow)]
    struct Held {
        #[sqlx(flatten)]
        task: TaskView,
        research: bool,
    }
    let Held { task, research } = sqlx::query_as(
        "SELECT id,seat_id,title,state,revision,created_at,updated_at,
             input ? 'research_brief' AS research FROM tasks WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    let wait = current_wait(tx, &task).await?;
    if matches!(
        wait,
        Some(
            TaskWait::ModelUnavailable { .. }
                | TaskWait::ModelNotStarted
                | TaskWait::ModelAccess
                | TaskWait::UsageUnavailable { .. }
        )
    ) {
        if !recovery_sources_readable(tx, id, task.seat_id, actor).await? {
            return Err(Error::Denied);
        }
    } else if research && !crate::task_evidence::readable(tx, id, actor).await? {
        return Err(Error::Denied);
    }
    Ok(match wait {
        Some(TaskWait::FindingRejected { issue }) if research => Some(issue),
        _ => None,
    })
}

impl Store {
    pub async fn require_fixture(&self) -> Result<(), Error> {
        let org: Option<Uuid> = sqlx::query_scalar("SELECT id FROM company WHERE singleton")
            .fetch_optional(&self.pool)
            .await?;
        if org != Some(FIXTURE_COMPANY) {
            return Err(Error::Conflict(
                "the deterministic executor requires a fixture database",
            ));
        }
        Ok(())
    }

    /// Explicit fixture setup. It cannot turn a real organization into a demo.
    pub async fn seed_fixture(&self) -> Result<Fixture, Error> {
        self.setup_fixture(false).await
    }

    /// A demonstration consumes the fixture queue. Leave any interrupted
    /// work available to a fixture session instead of advancing it here.
    pub async fn start_fixture_demo(&self) -> Result<Fixture, Error> {
        self.setup_fixture(true).await
    }

    async fn setup_fixture(&self, demo: bool) -> Result<Fixture, Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("INSERT INTO company (id,name) VALUES ($1,'OpenEmployee Reference Company') ON CONFLICT DO NOTHING")
            .bind(FIXTURE_COMPANY).execute(&mut *tx).await?;
        let org: Uuid = sqlx::query_scalar("SELECT id FROM company WHERE singleton FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;
        if org != FIXTURE_COMPANY {
            return Err(Error::Conflict(
                "fixture setup requires a dedicated fixture database",
            ));
        }
        if demo
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM tasks WHERE state NOT IN ('done','closed','canceled'))",
            )
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(Error::Conflict(
                "Demo stopped: unfinished work. Inspect tasks and receipts with fixture-session or use a fresh fixture database.",
            ));
        }
        sqlx::query("INSERT INTO principals (id,name,kind) VALUES ($1,'Fixture Company Admin','admin') ON CONFLICT DO NOTHING")
            .bind(FIXTURE_ADMIN).execute(&mut *tx).await?;
        let roles = [
            (
                include_str!("../../../fixtures/roles/billing.json"),
                0xf110_u128,
            ),
            (
                include_str!("../../../fixtures/roles/customer-success.json"),
                0xf120,
            ),
            (
                include_str!("../../../fixtures/roles/operations.json"),
                0xf130,
            ),
        ];
        let mut ids = Vec::with_capacity(roles.len());
        for (manifest, base) in roles {
            let pack: RolePack = serde_json::from_str(manifest)?;
            pack.validate()?;
            let digest = pack.digest();
            let team = Uuid::from_u128(base + 1);
            let agent = Uuid::from_u128(base + 2);
            let seat = Uuid::from_u128(base + 3);
            sqlx::query("INSERT INTO teams (id,label) VALUES ($1,$2) ON CONFLICT DO NOTHING")
                .bind(team)
                .bind(&pack.title)
                .execute(&mut *tx)
                .await?;
            sqlx::query("INSERT INTO principals (id,name,kind) VALUES ($1,$2,'agent') ON CONFLICT DO NOTHING")
                .bind(agent).bind(&pack.title).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO role_versions (role,digest,pack) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING")
                .bind(&pack.role).bind(&digest).bind(Json(&pack)).execute(&mut *tx).await?;
            sqlx::query(
                "INSERT INTO seats (id,team_id,principal_id,name,role,role_digest,mode)
                 VALUES ($1,$2,$3,$4,$5,$6,'replay') ON CONFLICT DO NOTHING",
            )
            .bind(seat)
            .bind(team)
            .bind(agent)
            .bind(&pack.title)
            .bind(&pack.role)
            .bind(digest)
            .execute(&mut *tx)
            .await?;
            let grant = Grant {
                capability: FIXTURE_CAPABILITY.into(),
                connection: FIXTURE_CONNECTION,
                resource: format!("demo/{}", pack.role),
                include_children: true,
                require_review: true,
                expires_at: None,
                arguments: Default::default(),
            };
            sqlx::query("INSERT INTO grants (id,seat_id,grant_spec) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING")
                .bind(Uuid::from_u128(base + 4)).bind(seat).bind(Json(grant)).execute(&mut *tx).await?;
            ids.push(seat);
        }
        if demo
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM seats s JOIN principals p ON p.id=s.principal_id
             WHERE s.id=ANY($1) AND (s.paused OR NOT p.enabled OR s.mode<>'replay'))",
            )
            .bind(&ids)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(Error::Conflict(
                "Demo stopped: reference seats unavailable. Check their pause, access and replay settings or use a fresh fixture database.",
            ));
        }
        let token = format!(
            "oe_{}{}",
            Uuid::new_v4().as_simple(),
            Uuid::new_v4().as_simple()
        );
        let digest = Sha256::digest(token.as_bytes()).to_vec();
        sqlx::query("INSERT INTO sessions (digest,principal_id,expires_at) VALUES ($1,$2,clock_timestamp()+interval '8 hours')")
            .bind(digest).bind(FIXTURE_ADMIN).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Fixture {
            admin_token: token,
            seats: ids,
        })
    }

    pub async fn authenticate(&self, token: &str) -> Result<Human, Error> {
        Ok(self.authenticate_with_connection(token).await?.0)
    }

    pub(crate) async fn authenticate_with_connection(
        &self,
        token: &str,
    ) -> Result<(Human, sqlx::pool::PoolConnection<Postgres>), Error> {
        if token.len() != 67
            || !token.starts_with("oe_")
            || !token[3..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Denied);
        }
        let digest = Sha256::digest(token.as_bytes()).to_vec();
        let mut connection = crate::search_timing::checkout(&self.pool).await?;
        let (id,session,touch) = sqlx::query_as::<_, (Uuid,Uuid,bool)>(
            "SELECT p.id,s.session_id,s.passkey_id IS NOT NULL AND s.last_used_at<now()-interval '30 seconds'
             FROM sessions s JOIN principals p ON p.id=s.principal_id
             WHERE s.digest=$1 AND s.expires_at>clock_timestamp() AND s.revoked_at IS NULL AND p.enabled
             AND p.kind IN ('admin','employee') AND local_session_eligible(s)")
            .bind(digest).fetch_optional(&mut *connection).await?.ok_or(Error::Denied)?;
        if touch {
            sqlx::query("UPDATE sessions s SET last_used_at=clock_timestamp() WHERE session_id=$1
                AND revoked_at IS NULL AND expires_at>clock_timestamp() AND local_session_eligible(s)")
                .bind(session).execute(&mut *connection).await?;
        }
        Ok((
            Human {
                id,
                session: Some(session),
            },
            connection,
        ))
    }

    pub async fn session_profile(&self, human: &Human) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let (name, company): (String, String) = sqlx::query_as(
            "SELECT p.name,c.name FROM principals p CROSS JOIN company c WHERE p.id=$1",
        )
        .bind(human.id)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(json!({"id":human.id,"admin":kind=="admin","name":name,"company":company}))
    }

    pub async fn directory(&self, human: &Human) -> Result<Vec<SeatView>, Error> {
        Ok(self.directory_page(human, None, 1000).await?.0)
    }

    pub async fn directory_page(
        &self,
        human: &Human,
        after: Option<Uuid>,
        limit: u32,
    ) -> Result<(Vec<SeatView>, Option<Uuid>), Error> {
        let mut tx = self.pool.begin().await?;
        let limit = limit.clamp(1, 1000) as usize;
        let mut rows = Self::directory_rows(&mut tx, human, after, None, limit + 1, false).await?;
        tx.commit().await?;
        let next = (rows.len() > limit).then(|| rows[limit - 1].seat.id);
        rows.truncate(limit);
        Ok((rows.into_iter().map(|row| row.seat).collect(), next))
    }

    pub(crate) async fn directory_rows(
        tx: &mut Tx<'_>,
        human: &Human,
        after: Option<Uuid>,
        only: Option<Uuid>,
        limit: usize,
        assignment_status: bool,
    ) -> Result<Vec<DirectoryRow>, Error> {
        let kind = current_human(tx, human).await?;
        let assignment_status = assignment_status
            && crate::live::controls(tx)
                .await?
                .allows_source("human.request");
        // Resolve the cursor inside the same visible roster as the returned
        // records. A hidden or revoked employee must not reveal a sort position.
        let rows = sqlx::query_as(
            "WITH visible AS NOT MATERIALIZED (
             SELECT s.id,s.name,s.role,s.role_digest,s.mode,s.paused,s.release_pending,
              NOT p.enabled AS disabled,
              s.team_id AS assignment_team,s.control_revision AS assignment_revision,
              CASE WHEN $6 AND p.enabled AND NOT s.paused AND NOT s.release_pending
                AND s.mode<>'replay' AND s.primary_model IS NOT NULL
                AND EXISTS(SELECT FROM company_spend WHERE singleton)
                AND EXISTS(SELECT FROM seat_spend b WHERE b.seat_id=s.id) THEN
                (SELECT mp.profile FROM model_profiles mp WHERE mp.enabled
                    AND (mp.unavailable_until IS NULL OR mp.unavailable_until<=statement_timestamp())
                    AND (mp.id=s.primary_model OR (mp.id=s.fallback_model AND EXISTS(
                        SELECT FROM model_replay_checks rc WHERE rc.profile_id=mp.id
                        AND rc.role=s.role AND rc.role_digest=s.role_digest)))
                    ORDER BY (mp.id=s.primary_model) DESC LIMIT 1)
                END AS assignment_model,
              (p.enabled AND ($2='admin' OR s.company_requests OR seat_request_granted(s.id,$1))) AS can_assign,
              CASE WHEN p.enabled AND ($2='admin' OR m.role IN ('owner','reviewer'))
                THEN s.control_revision END AS control_revision,
              CASE WHEN $2='admin' AND NOT p.enabled
                THEN coalesce(w.retired_until,s.unbound_archive_until) END AS retired_until,
              CASE WHEN $2='admin' AND
                (p.enabled OR (w.state='off' AND w.retired_until>statement_timestamp()) OR
                 (w.seat_id IS NULL AND s.unbound_archive_until>statement_timestamp()))
                THEN s.control_revision END AS retirement_revision,
              (p.enabled AND s.mode<>'replay' AND r.pack ? 'discovery'
                AND ($2='admin' OR coalesce(m.role='owner',false))) AS can_configure_discovery,
              (p.enabled AND s.mode<>'replay' AND ($2='admin' OR coalesce(m.role='owner',false))) AS can_configure_research,
              ($2='admin' OR coalesce(m.role='owner',false)) AS can_inspect_workspace,
              ($2='admin' AND p.enabled AND EXISTS(
                SELECT FROM workspace_hosts WHERE provider IN ('simulated','libvirt'))) AS can_manage_previews,
              ($2='admin' OR coalesce(m.role IN ('owner','reviewer'),false)) AS can_review_qualification,
              q.queue_id AS assignment_queue,
              CASE WHEN q.queue_id IS NOT NULL THEN team.label END AS queue_team,
              CASE WHEN p.enabled AND s.mode<>'replay' AND ($2='admin' OR m.role='owner')
                  THEN coalesce(q.max_open,0) END AS route_limit,
              CASE WHEN p.enabled AND s.mode<>'replay' AND ($2='admin' OR m.role='owner')
                  THEN s.team_id END AS budget_team,
              CASE WHEN p.enabled AND s.mode<>'replay' AND ($2='admin' OR m.role='owner')
                  THEN EXISTS (SELECT FROM seat_spend b WHERE b.seat_id=s.id) END AS daily_budget_set,
              CASE WHEN p.enabled AND ($2='admin' OR m.role='owner') THEN s.public_profile END AS directory_visible,
              CASE WHEN p.enabled AND ($2='admin' OR m.role='owner') THEN s.company_requests END AS company_requests
             FROM seats s JOIN principals p ON p.id=s.principal_id
             JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
             LEFT JOIN workspaces w ON w.seat_id=s.id AND $2='admin' AND NOT p.enabled
             LEFT JOIN memberships m ON m.team_id=s.team_id AND m.principal_id=$1
             LEFT JOIN current_queue_members q ON q.seat_id=s.id AND ($2='admin'
                OR (m.role IS NOT NULL AND (s.company_requests OR seat_request_granted(s.id,$1)))
                OR m.role='owner')
             LEFT JOIN teams team ON team.id=q.team_id
             WHERE $2='admin' OR (p.enabled AND (s.public_profile OR m.role IS NOT NULL)))
             SELECT * FROM visible
             WHERE ($5::uuid IS NULL OR id=$5)
                AND ($3::uuid IS NULL OR (name,id) > (SELECT name,id FROM visible WHERE id=$3))
             ORDER BY name,id LIMIT $4")
            .bind(human.id).bind(kind).bind(after).bind(limit as i64).bind(only).bind(assignment_status)
            .fetch_all(&mut **tx).await?;
        Ok(rows)
    }

    pub async fn submit(
        &self,
        human: &Human,
        seat: Uuid,
        title: &str,
        input: Value,
        key: &str,
    ) -> Result<TaskView, Error> {
        let mut tx = self.pool.begin().await?;
        let task = Self::submit_named_in(&mut tx, human, seat, title, input, key).await?;
        tx.commit().await?;
        Ok(task)
    }

    pub(crate) async fn submit_named_in(
        tx: &mut Tx<'_>,
        human: &Human,
        seat: Uuid,
        title: &str,
        input: Value,
        key: &str,
    ) -> Result<TaskView, Error> {
        let (mut task, created) = Self::submit_in(tx, human, seat, title, input, key).await?;
        // Only this entry point represents a new named assignment. Shared
        // intake also supports follow-ups, meetings and assistant handoffs.
        if created {
            crate::issue_publication::on_assignment(tx, &mut task).await?;
        }
        Ok(task)
    }

    pub(crate) async fn submit_in(
        tx: &mut Tx<'_>,
        human: &Human,
        seat: Uuid,
        title: &str,
        input: Value,
        key: &str,
    ) -> Result<(TaskView, bool), Error> {
        Self::submit_direct(tx, human, seat, title, input, key, Submission::Named).await
    }

    pub(crate) async fn submit_direct(
        tx: &mut Tx<'_>,
        human: &Human,
        seat: Uuid,
        title: &str,
        input: Value,
        key: &str,
        origin: Submission<'_>,
    ) -> Result<(TaskView, bool), Error> {
        if !valid_id(key)
            || title.trim().is_empty()
            || title.len() > 220
            || !input.is_object()
            || canonical_json(&input).len() > 128_000
        {
            return Err(Error::Invalid("task or idempotency key"));
        }
        let digest = match origin {
            Submission::Named => sha256(&canonical_json(&json!([seat, title, input]))),
            Submission::Routed(route) => sha256(&canonical_json(&json!([
                "routed", route, seat, title, input
            ]))),
            Submission::FollowUp(source, revision, conflicting) => {
                sha256(&canonical_json(&json!([
                    "follow_up",
                    source,
                    revision,
                    conflicting,
                    seat,
                    title,
                    input
                ])))
            }
        };
        let kind = current_human(tx, human).await?;
        Self::lock_intake(tx, human, key).await?;
        let allowed: Option<bool> = sqlx::query_scalar(
            "SELECT (s.company_requests OR $2='admin' OR seat_request_granted(s.id,$3))
             FROM seats s JOIN principals p ON p.id=s.principal_id WHERE s.id=$1 AND p.enabled FOR SHARE OF s")
            .bind(seat).bind(kind).bind(human.id).fetch_optional(&mut **tx).await?;
        if allowed != Some(true) {
            return Err(Error::Denied);
        }
        if let Some((old,id)) = sqlx::query_as::<_,(String,Uuid)>(
            "SELECT input_digest, task_id FROM intake WHERE provider='direct' AND connection=$1 AND event_id=$2")
            .bind(human.id).bind(key).fetch_optional(&mut **tx).await?
        {
            if old != digest {
                return Err(Error::Conflict("idempotency key has different content"));
            }
            let task = sqlx::query_as(tasks_query!(" WHERE t.id=$1"))
                .bind(id).fetch_one(&mut **tx).await?;
            return Ok((task, false));
        }
        let id = Uuid::new_v4();
        let task = sqlx::query_as(
            "INSERT INTO tasks (id,seat_id,requester_id,title,input,state) VALUES ($1,$2,$3,$4,$5,'queued')
             RETURNING id,seat_id,title,state,revision,created_at,updated_at")
            .bind(id).bind(seat).bind(human.id).bind(title).bind(&input).fetch_one(&mut **tx).await?;
        sqlx::query("INSERT INTO intake (provider,connection,event_id,input_digest,task_id) VALUES ('direct',$1,$2,$3,$4)")
            .bind(human.id).bind(key).bind(digest).bind(id).execute(&mut **tx).await?;
        if input.get("personal_research").is_some() {
            if !matches!(origin, Submission::Named) {
                return Err(Error::Denied);
            }
            let grant = crate::knowledge::delegation::private_grant(&input)?;
            crate::knowledge::delegation::derive(tx, human, seat, id, grant).await?;
        } else {
            crate::knowledge::research::record_request(tx, human, id, &input).await?;
        }
        log(
            tx,
            human.id,
            Some(id),
            "task.assigned",
            json!({"seat_id":seat}),
        )
        .await?;
        Ok((task, true))
    }

    pub async fn list_tasks(
        &self,
        human: &Human,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Vec<TaskView>, Error> {
        let mut tx = self.pool.begin().await?;
        let rows = Self::list_tasks_in(&mut tx, human, before, limit, None).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub(crate) async fn list_tasks_in(
        tx: &mut Tx<'_>,
        human: &Human,
        before: Option<Uuid>,
        limit: u32,
        seat: Option<Uuid>,
    ) -> Result<Vec<TaskView>, Error> {
        let kind = current_human(tx, human).await?;
        let rows: Vec<TaskView> = sqlx::query_as(tasks_query!(
            " JOIN seats s ON s.id=t.seat_id
             WHERE ($3::uuid IS NULL OR t.id < $3) AND ($5::uuid IS NULL OR t.seat_id=$5) AND
              ($2='admin' OR t.requester_id=$1 OR EXISTS(SELECT 1 FROM memberships m
               WHERE m.principal_id=$1 AND m.team_id=s.team_id))
             ORDER BY t.id DESC LIMIT $4"
        ))
        .bind(human.id)
        .bind(&kind)
        .bind(before)
        .bind(i64::from(limit.clamp(1, 100)))
        .bind(seat)
        .fetch_all(&mut **tx)
        .await?;
        if kind == "admin" {
            log(
                tx,
                human.id,
                None,
                "admin.task_listing",
                json!({"task_ids":rows.iter().map(|t|t.id).collect::<Vec<_>>()}),
            )
            .await?;
        }
        Ok(rows)
    }

    pub async fn detail(&self, human: &Human, task_id: Uuid) -> Result<TaskDetail, Error> {
        self.detail_with_delivery(human, task_id, false).await
    }

    pub async fn detail_with_delivery(
        &self,
        human: &Human,
        task_id: Uuid,
        include_delivery: bool,
    ) -> Result<TaskDetail, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let TaskAccess {
            meetings,
            mail,
            engineering,
            team,
            requester,
            pinned_model,
            priority,
            interrupt_priority,
            membership,
            live,
        } = sqlx::query_as(
            "SELECT s.team_id AS team,t.requester_id AS requester,t.pinned_model,t.priority,
                    s.interrupt_priority,m.role AS membership,s.mode <> 'replay' AS live,
                    ((s.mode IN ('supervised','autonomous') AND t.state IN ('queued','waiting')
                        AND EXISTS(SELECT FROM role_versions r WHERE r.role=s.role AND r.digest=s.role_digest
                        AND r.pack->'capabilities' ?| ARRAY['meeting.listen','meeting.speak']))
                     OR EXISTS(SELECT FROM meeting_visits v WHERE v.task_id=t.id AND v.seat_id=s.id
                        AND v.task_revision=t.revision AND v.revoked_at IS NULL AND v.ended_at IS NULL
                        AND v.expires_at>statement_timestamp())
                     OR EXISTS(SELECT FROM meeting_retention g JOIN meeting_visits v ON v.id=g.visit_id
                        WHERE v.task_id=t.id AND v.seat_id=s.id AND v.team_id=s.team_id
                          AND v.revoked_at IS NULL AND g.withdrawn_at IS NULL AND g.expires_at>statement_timestamp())
                     OR EXISTS(SELECT FROM meeting_promises p JOIN meeting_visits v ON v.id=p.visit_id
                        WHERE p.task_id=t.id AND v.task_id=t.id AND v.seat_id=s.id
                          AND v.team_id=s.team_id
                          AND v.principal_id=s.principal_id AND task_knowledge_readable(p.follow_up,$2))) AS meetings,
                    EXISTS(SELECT 1 FROM mail_items i WHERE i.task_id=t.id) AS mail,
                    (s.mode IN ('supervised','autonomous') AND EXISTS(
                       SELECT 1 FROM role_versions r WHERE r.role=s.role AND r.digest=s.role_digest AND
                       (r.pack->'capabilities' ?& ARRAY['workspace.code','workspace.develop'] OR
                        r.pack->'capabilities' ? 'development.change.read')))
                    OR EXISTS(SELECT 1 FROM development_delivery d WHERE d.task_id=t.id)
                    OR EXISTS(SELECT 1 FROM development_projects p WHERE p.task_id=t.id AND p.seat_id=s.id
                             AND p.revoked_at IS NULL) AS engineering
                FROM tasks t JOIN seats s ON s.id=t.seat_id
                LEFT JOIN memberships m ON m.team_id=s.team_id AND m.principal_id=$2
                WHERE t.id=$1",
        )
        .bind(task_id)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let member = membership.is_some();
        if kind != "admin" && !member && requester != human.id {
            return Err(Error::NotFound);
        }
        let mut task: TaskView = sqlx::query_as(tasks_query!(" WHERE id=$1"))
            .bind(task_id)
            .fetch_one(&mut *tx)
            .await?;
        let visible = crate::task_evidence::readable(&mut tx, task_id, human.id).await?;
        let can_review = visible && can_review(&mut tx, human.id, team).await?;
        let wait = if can_review && task.state == "waiting" {
            let help: Option<Json<EmployeeHelp>> = sqlx::query_scalar(concat!(
                "SELECT ", include_str!("cards/help.sql"),
                " FROM tasks t WHERE t.id=$3 AND t.seat_id=$4 AND t.revision=$5 AND t.state='waiting'"
            ))
            .bind(human.id)
            .bind(&kind)
            .bind(task.id)
            .bind(task.seat_id)
            .bind(task.revision)
            .fetch_optional(&mut *tx)
            .await?.flatten();
            task.employee_help = help.map(|Json(item)| item);
            current_wait(&mut tx, &task).await?
        } else {
            None
        };
        // Only show the requester's words. Provider payloads, worker context and
        // other advanced inputs do not belong in the human task summary.
        let instructions = if visible && (requester == human.id || can_review) {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT CASE
                    WHEN jsonb_typeof(t.input->'request')='string' THEN t.input->>'request'
                    WHEN jsonb_typeof(t.input#>'{research_brief,question}')='string'
                        THEN t.input#>>'{research_brief,question}'
                 END
                 FROM tasks t WHERE t.id=$1 AND t.revision=$2 AND t.seat_id=$3
                   AND t.requester_id=$4 AND EXISTS (
                      SELECT 1 FROM intake i WHERE i.provider='direct'
                        AND i.task_id=t.id AND i.connection=t.requester_id)",
            )
            .bind(task_id)
            .bind(task.revision)
            .bind(task.seat_id)
            .bind(requester)
            .fetch_optional(&mut *tx)
            .await?
            .flatten()
            .filter(|s| !s.trim().is_empty())
        } else {
            None
        };
        let mut review: Option<PendingReview> = if can_review {
            sqlx::query_as(
                "SELECT p.id,p.digest,p.effect,
                    CASE WHEN p.effect->>'capability'='web.search' AND c.provider='brave.search'
                         THEN 'Brave Search / ' || c.label
                         WHEN p.effect->>'capability'='web.search' AND c.provider='searxng'
                         THEN 'SearXNG / ' || c.label ELSE c.label END AS connection_label,
                    (c.provider='github.issues' AND p.effect->>'capability'='tracker.issue.comment') IS TRUE AS github_comment,
                    (c.provider='github.issues' AND p.effect->>'capability'='tracker.issue.create') IS TRUE AS github_issue,
                    EXISTS(SELECT FROM issue_publications x JOIN principals a ON a.id=x.requested_by
                          WHERE x.proposal_id=p.id AND a.kind='agent') AS role_draft,
                    coalesce((SELECT (rules#>'{review_proof,capabilities}') ? (p.effect->>'capability')
                              FROM company_control_versions ORDER BY revision DESC LIMIT 1),false)
                      AS requires_session_proof
                 FROM proposals p LEFT JOIN connections c
                   ON c.id=(p.effect#>>'{target,connection}')::uuid
                      AND (c.team_id IS NULL OR c.team_id=$3)
                 WHERE p.task_id=$1 AND p.state='proposed' AND $2='waiting_approval'
                   AND task_knowledge_current(p.task_id)",
            )
            .bind(task_id)
            .bind(&task.state)
            .bind(team)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            None
        };
        let private_evidence = visible
            && (member || kind == "admin")
            && crate::live::reply_access(&mut tx, task_id, task.seat_id, can_review).await?;
        let recent_activity = if visible {
            milestones::recent(&mut tx, &task, can_review && private_evidence).await?
        } else {
            Vec::new()
        };
        let result_check = if can_review && private_evidence && task.state == "needs_reconciliation"
        {
            result_check(&mut tx, &task, live, human, team).await?
        } else {
            None
        };
        let mut receipts: Vec<ResultReceipt> = if private_evidence {
            sqlx::query_as(
                "SELECT r.attempt_id,r.recorded_at,r.verified,r.evidence,
                    (r.verified AND a.outcome='verified' AND c.provider IN ('searxng','brave.search')
                     AND p.effect->>'capability'='web.search' AND r.evidence->>'provider'=c.provider
                     AND r.evidence->>'connection'=c.id::text) IS TRUE AS public_search,
                    (c.provider='github.issues' AND p.effect->>'capability'='tracker.issue.comment') IS TRUE AS github_comment,
                    (c.provider='github.issues' AND p.effect->>'capability'='tracker.issue.create') IS TRUE AS github_issue,
                    (c.provider='zendesk.tickets' AND p.effect->>'capability'='support.case.reply'
                     AND r.verified AND a.outcome='verified') IS TRUE AS zendesk_reply
                 FROM receipts r JOIN attempts a ON a.id=r.attempt_id
                 JOIN proposals p ON p.id=a.proposal_id LEFT JOIN connections c ON c.id=a.connection
                 WHERE p.task_id=$1 ORDER BY r.recorded_at")
                .bind(task_id).fetch_all(&mut *tx).await?
        } else {
            Vec::new()
        };
        if let Some(pending) = &review
            && !crate::live::inverse::visible(&mut tx, human, team, &task, &pending.effect).await?
        {
            review = None;
        }
        if let Some(pending) = &mut review {
            let policy: Option<i64> = sqlx::query_scalar(
                "SELECT p.policy_revision FROM proposals p JOIN seats s
                  ON s.id=$2 AND s.policy_revision=p.policy_revision
                 WHERE p.id=$1 AND p.revision=$3 AND p.state='proposed'",
            )
            .bind(pending.id)
            .bind(task.seat_id)
            .bind(task.revision)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(policy) = policy {
                let binding = crate::task_evidence::effect_binding(
                    &mut tx,
                    task_id,
                    Some(&pending.effect),
                    pending.effect.digest(task_id, task.revision, policy),
                )
                .await?;
                let checked = if live {
                    crate::live::selected_digest(
                        &mut tx,
                        task.seat_id,
                        &pending.effect,
                        binding.digest,
                    )
                    .await
                } else {
                    Ok(binding.digest)
                };
                match checked {
                    Ok(current) if current == pending.digest => {
                        pending.source_review = binding.reasons
                    }
                    Ok(_)
                    | Err(
                        Error::Denied | Error::Conflict(_) | Error::Invalid(_) | Error::Domain(_),
                    ) => review = None,
                    Err(error) => return Err(error),
                }
            } else {
                review = None;
            }
        }
        if let Some(pending) = &review
            && crate::issue_publication::creates(&pending.effect.capability)
        {
            match crate::issue_publication::check(&mut tx, task.seat_id, task_id, &pending.effect)
                .await
            {
                Ok(()) => {}
                Err(Error::Denied | Error::Conflict(_) | Error::Invalid(_) | Error::Domain(_)) => {
                    review = None
                }
                Err(error) => return Err(error),
            }
        }
        if let Some(pending) = &review
            && (pending.github_comment
                || assigned_comment::requires_live_read(&pending.effect.capability))
        {
            match crate::tracker::comment_review(
                &mut tx,
                task.seat_id,
                task.id,
                pending.id,
                &pending.effect,
            )
            .await
            {
                Ok(()) => {}
                Err(Error::Denied | Error::Conflict(_) | Error::Invalid(_) | Error::Domain(_)) => {
                    review = None
                }
                Err(error) => return Err(error),
            }
        }
        if can_review
            && live
            && task.state == "done"
            && receipts
                .iter()
                .any(|r| r.evidence.get("confirmed_change").is_some())
        {
            match crate::live::inverse::require_owner(&mut tx, human, team).await {
                Ok(()) => {
                    for item in receipts
                        .iter_mut()
                        .filter(|r| r.verified && r.evidence.get("confirmed_change").is_some())
                    {
                        item.can_restore_review =
                            crate::live::inverse::available(&mut tx, &task, item.attempt_id)
                                .await?;
                    }
                }
                Err(Error::Denied) => {}
                Err(e) => return Err(e),
            }
        }
        let mut outcome: Option<OutcomeReview> = if private_evidence {
            sqlx::query_as("SELECT report,evidence,reviewed_by FROM task_outcomes WHERE task_id=$1 AND revision=$2")
                .bind(task_id).bind(task.revision).fetch_optional(&mut *tx).await?
        } else {
            None
        };
        if can_review
            && task.state == "waiting"
            && let Some(pending) = &mut outcome
            && pending.reviewed_by.is_none()
        {
            pending.check = Some(crate::jobs::review_status(&mut tx, &task, human, pending).await?);
        }
        let research = if can_review {
            crate::knowledge::brief::for_review(&mut tx, &task, human.id, wait.as_ref()).await?
        } else {
            Default::default()
        };
        let research_governing_changed = !visible
            && task.state == "waiting"
            && crate::knowledge::brief::governing_changed(&mut tx, &task, human.id).await?;
        let shared_result = sqlx::query_scalar(
            "SELECT shared_result FROM task_outcomes WHERE task_id=$1 AND reviewed_by IS NOT NULL AND revision=$2 AND $3",
        )
        .bind(task_id)
        .bind(task.revision)
        .bind(visible)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
        if kind == "admin" && !member {
            log(
                &mut tx,
                human.id,
                Some(task_id),
                "admin.task_inspected",
                json!({}),
            )
            .await?;
        }
        let request_actions = if visible && (can_review || requester == human.id) {
            crate::jobs::requests::available(&mut tx, human, &task, requester, can_review).await?
        } else {
            None
        };
        let can_set_standby = can_review
            && live
            && (kind == "admin" || membership.as_deref() == Some("owner"))
            && matches!(task.state.as_str(), "queued" | "running")
            && crate::jobs::standby::supported(&mut tx, task_id).await?
            && match crate::peer_delegation::authenticated(&mut tx, human).await {
                Ok(()) => true,
                Err(Error::Denied) => false,
                Err(error) => return Err(error),
            };
        let shared_file =
            if visible && task.state == "done" && (requester == human.id || can_review) {
                crate::result_files::shared_file(&mut tx, task_id, human.id, can_review).await?
            } else {
                None
            };
        let retry_report_receipt = if can_review
            && live
            && outcome.is_none()
            && crate::live::report_retry::recoverable(wait.as_ref())
            && let [receipt] = receipts.as_slice()
            && receipt.verified
            && crate::live::report_retry::available(&mut tx, &task, human.id, receipt.attempt_id)
                .await?
        {
            Some(receipt.attempt_id)
        } else {
            None
        };
        let result_delivery = if include_delivery
            && can_review
            && task.state == "done"
            && shared_result.is_some()
            && crate::work::can_review(&mut tx, human.id, team).await?
        {
            sqlx::query_scalar(
                "SELECT r.provider || '/' || CASE
                    WHEN sd.state='verified' AND sd.message_ts IS NULL THEN 'uncertain'
                    WHEN td.state='verified' AND td.message_id IS NULL THEN 'uncertain'
                    ELSE coalesce(sd.state,td.state) END
                 FROM tasks t JOIN task_reply_routes r ON r.task_id=t.id
                 LEFT JOIN slack_deliveries sd ON r.provider='slack' AND sd.task_id=t.id AND sd.revision=t.revision
                 LEFT JOIN teams_deliveries td ON r.provider='teams' AND td.task_id=t.id AND td.revision=t.revision
                 WHERE t.id=$1 AND t.revision=$2 AND t.state='done' AND t.seat_id=$4
                   AND task_knowledge_readable(t.id,$3)",
            )
            .bind(task_id)
            .bind(task.revision)
            .bind(human.id)
            .bind(task.seat_id)
            .fetch_optional(&mut *tx)
            .await?
            .flatten()
        } else {
            None
        };
        tx.commit().await?;
        Ok(TaskDetail {
            retry_report_receipt,
            task,
            request_actions,
            recent_activity,
            wait,
            instructions,
            review,
            result_check,
            receipts,
            outcome,
            research_brief: research.finding,
            research_governing_changed,
            research_limit: research.limit,
            research_selection: research.selection,
            research_gaps: research.gaps,
            research_labels: research.labels,
            research_units: research.units,
            shared_result,
            shared_file,
            result_delivery,
            can_review,
            can_set_standby,
            has_mail_evidence: mail && can_review,
            has_engineering: engineering && can_review,
            can_manage_meeting: meetings
                && can_review
                && (kind == "admin" || membership.as_deref() == Some("owner")),
            pinned_model: pinned_model.filter(|_| can_review),
            scheduling: (can_review && live).then_some(Scheduling {
                priority,
                interrupt_priority,
                can_configure: kind == "admin" || membership.as_deref() == Some("owner"),
            }),
        })
    }

    pub async fn sweep_expired(&self) -> Result<u64, Error> {
        let mut db = self.pool.acquire().await?;
        Self::sweep_expired_on(&mut db).await
    }

    /// Restore must drain leases without opening the incomplete company.
    pub async fn sweep_expired_on(db: &mut PgConnection) -> Result<u64, Error> {
        let mut tx = db.begin().await?;
        let expired: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
            "SELECT s.id,l.task_id,s.principal_id FROM seats s JOIN leases l ON l.seat_id=s.id
             WHERE l.expires_at<=clock_timestamp() FOR UPDATE OF s SKIP LOCKED LIMIT 128",
        )
        .fetch_all(&mut *tx)
        .await?;
        for (seat, task, actor) in &expired {
            let lost_read = crate::live::discard_job_read(&mut tx, *task).await?;
            let attempts = sqlx::query(
                "UPDATE attempts a SET outcome='uncertain' FROM proposals p
                 WHERE a.proposal_id=p.id AND p.task_id=$1 AND a.outcome='dispatching'",
            )
            .bind(task)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if attempts > 0 {
                sqlx::query("UPDATE proposals SET state='uncertain' WHERE task_id=$1 AND state='dispatching'")
                    .bind(task).execute(&mut *tx).await?;
                set_state(&mut tx, *task, "needs_reconciliation").await?;
            } else if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM outcome_report_retries r JOIN tasks t
                 ON t.id=r.task_id AND t.revision=r.revision WHERE t.id=$1 AND t.state='running')",
            )
            .bind(task)
            .fetch_one(&mut *tx)
            .await?
            {
                // An interrupted report may already have incurred a model charge.
                // Leave the receipt alone and require a fresh reviewer decision.
                let started = hold_for_review(&mut tx, *task).await?;
                log(
                    &mut tx,
                    *actor,
                    Some(*task),
                    "task.held",
                    json!({"reason":"report_retry_interrupted","wait_started":started}),
                )
                .await?;
            } else if lost_read {
                // A reviewer may request a new observation at a new revision.
                let started = hold_for_review(&mut tx, *task).await?;
                log(
                    &mut tx,
                    *actor,
                    Some(*task),
                    "task.held",
                    json!({"reason":"job_read_interrupted","wait_started":started}),
                )
                .await?;
            } else {
                sqlx::query("UPDATE tasks SET state='queued',updated_at=clock_timestamp() WHERE id=$1 AND state='running'")
                    .bind(task).execute(&mut *tx).await?;
            }
            sqlx::query("UPDATE seats SET generation=generation+1 WHERE id=$1")
                .bind(seat)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM leases WHERE seat_id=$1")
                .bind(seat)
                .execute(&mut *tx)
                .await?;
            log(
                &mut tx,
                *actor,
                Some(*task),
                "lease.expired",
                json!({"uncertain":attempts>0}),
            )
            .await?;
            crate::jobs::standby::recover(&mut tx, *task, *actor).await?;
        }
        tx.commit().await?;
        Ok(expired.len() as u64)
    }

    pub async fn claim(&self) -> Result<Option<Lease>, Error> {
        self.claim_mode(None).await
    }

    pub async fn claim_live(&self) -> Result<Option<Lease>, Error> {
        self.advance_round_schedule(false).await?;
        self.expire_query_history().await?;
        self.expire_assistant_threads().await?;
        self.expire_document_reviews().await?;
        self.expire_file_reviews().await?;
        self.expire_issue_import_reviews().await?;
        self.expire_meeting_text().await?;
        self.discover_due().await?;
        self.claim_mode(Some(false)).await
    }

    async fn claim_mode(&self, replay: Option<bool>) -> Result<Option<Lease>, Error> {
        self.release_due_waits(replay).await?;
        self.sweep_expired().await?;
        self.advance_due_swarms(replay).await?;
        let mut tx = self.pool.begin().await?;
        let candidate: Option<(Uuid,Uuid)> = sqlx::query_as(
            "SELECT s.id,s.principal_id FROM seats s JOIN principals p ON p.id=s.principal_id
             JOIN LATERAL (SELECT priority,ready_at,id,
                           EXISTS(SELECT FROM discovered_work d WHERE d.task_id=t.id) AS discovered
                           FROM tasks t WHERE seat_id=s.id AND state='queued' AND swarm_task_ready(t.id)
                           AND NOT EXISTS(SELECT 1 FROM active_task_transforms d WHERE d.task_id=t.id AND d.blocked_by IS NOT NULL)
                           AND ready_at<=clock_timestamp() AND NOT EXISTS(SELECT 1 FROM tracker_links k WHERE k.task_id=t.id AND
                           (k.suspended OR k.synced_at IS NULL OR k.synced_at<=clock_timestamp()-interval '90 seconds'))
                           ORDER BY priority DESC,discovered,ready_at,id LIMIT 1) q ON true
             WHERE NOT s.paused AND p.enabled AND ($1::boolean IS NULL OR (s.mode='replay')=$1)
             AND NOT EXISTS(SELECT 1 FROM leases l WHERE l.seat_id=s.id)
             AND NOT EXISTS(SELECT 1 FROM meeting_reservations m WHERE m.seat_id=s.id)
             AND NOT EXISTS(SELECT 1 FROM github_pull_watches w JOIN github_pull_reviews j ON j.watch_id=w.id
                 WHERE w.seat_id=s.id AND j.lease IS NOT NULL AND j.lease_until>clock_timestamp())
             ORDER BY q.priority DESC,q.discovered,q.ready_at,q.id FOR UPDATE OF s SKIP LOCKED LIMIT 1")
            .bind(replay)
            .fetch_optional(&mut *tx).await?;
        let Some((seat_id, actor)) = candidate else {
            return Ok(None);
        };
        let task: Option<(Uuid,Value,Option<Uuid>)> = sqlx::query_as(
            "SELECT id,input,(SELECT r.receipt_id FROM outcome_report_retries r
                 WHERE r.task_id=t.id AND r.revision=t.revision)
             FROM tasks t WHERE seat_id=$1 AND state='queued' AND ready_at<=clock_timestamp() AND swarm_task_ready(t.id)
             AND NOT EXISTS(SELECT 1 FROM active_task_transforms d WHERE d.task_id=t.id AND d.blocked_by IS NOT NULL)
             AND NOT EXISTS(SELECT 1 FROM tracker_links k WHERE k.task_id=t.id AND
                 (k.suspended OR k.synced_at IS NULL OR k.synced_at<=clock_timestamp()-interval '90 seconds'))
             ORDER BY priority DESC,EXISTS(SELECT FROM discovered_work d WHERE d.task_id=t.id),
                      ready_at,id FOR UPDATE SKIP LOCKED LIMIT 1")
            .bind(seat_id).fetch_optional(&mut *tx).await?;
        let Some((task_id, input, report_receipt)) = task else {
            return Ok(None);
        };
        crate::modules::requirements::validate(&mut tx, task_id).await?;
        crate::study::interrupt(&mut tx, seat_id).await?;
        let generation: i64 = sqlx::query_scalar(
            "UPDATE seats SET generation=generation+1 WHERE id=$1 RETURNING generation",
        )
        .bind(seat_id)
        .fetch_one(&mut *tx)
        .await?;
        let token = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO leases(seat_id,task_id,token,generation,expires_at,report_receipt)
             VALUES ($1,$2,$3,$4,clock_timestamp()+interval '90 seconds',$5)",
        )
        .bind(seat_id)
        .bind(task_id)
        .bind(token)
        .bind(generation)
        .bind(report_receipt)
        .execute(&mut *tx)
        .await?;
        set_state(&mut tx, task_id, "running").await?;
        log(
            &mut tx,
            actor,
            Some(task_id),
            "task.claimed",
            json!({"generation":generation}),
        )
        .await?;
        tx.commit().await?;
        Ok(Some(Lease {
            seat_id,
            task_id,
            input,
            report_receipt,
            token,
            generation,
        }))
    }

    pub async fn propose(&self, lease: &Lease, effect: Effect) -> Result<Uuid, Error> {
        self.propose_in(self.pool.begin().await?, lease, effect, None)
            .await
    }

    pub(crate) async fn propose_in(
        &self,
        mut tx: Tx<'_>,
        lease: &Lease,
        mut effect: Effect,
        child: Option<(&Human, Uuid, Uuid)>,
    ) -> Result<Uuid, Error> {
        use openemployee_domain::presets::{issue_comment, jira_comment, linear_comment};
        if lease.report_receipt().is_some()
            || lease.private_review()
            || lease.research_only()
            || crate::issue_publication::creates(&effect.capability)
            || effect.capability == openemployee_domain::presets::jobs::confluence::RESTORE
        {
            return Err(Error::Denied);
        }
        effect.check()?;
        let ctx = context(&mut tx, lease).await?;
        if let Some((human, id, token)) = child {
            current_human(&mut tx, human).await?;
            sqlx::query(
                "SELECT 1 FROM swarm_children WHERE id=$1 AND lease_token=$2
                         AND task_id=$3 AND state='running' FOR SHARE",
            )
            .bind(id)
            .bind(token)
            .bind(lease.task_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Denied)?;
        }
        if !ctx.role.capabilities.contains(&effect.capability) {
            return Err(Error::Denied);
        }
        crate::peer_delegation::check_action(&mut tx, lease, &effect, None).await?;
        let id = Uuid::new_v4();
        if assigned_comment::requires_live_read(&effect.capability) {
            let prepared = match effect.capability.as_str() {
                linear_comment::CAPABILITY => linear_comment::prepare(&mut effect),
                jira_comment::CAPABILITY | jira_comment::DC_CAPABILITY => {
                    jira_comment::prepare(&mut effect)
                }
                _ => false,
            };
            if !prepared {
                return Err(Error::Invalid("Issue comment text or scope"));
            }
            crate::live::operation(&mut tx, &effect).await?;
            assigned_comment::review(&mut tx, lease.seat_id, lease.task_id, &effect).await?;
        }
        if effect.capability == issue_comment::CAPABILITY
            && crate::live::operation(&mut tx, &effect).await?.provider == issue_comment::PROVIDER
            && !issue_comment::prepare(&mut effect, id)
        {
            return Err(Error::Invalid("issue comment text"));
        }
        crate::swarm::check_action(&mut tx, lease, &effect, None).await?;
        let digest = effect.digest(lease.task_id, ctx.revision, ctx.policy_revision);
        let digest =
            crate::task_evidence::effect_digest(&mut tx, lease.task_id, &effect, digest).await?;
        let digest = if ctx.mode == "replay" {
            digest
        } else {
            let selected =
                crate::live::selected_digest(&mut tx, lease.seat_id, &effect, digest).await?;
            crate::live::paired_observation(&mut tx, lease, &effect, &ctx).await?;
            selected
        };
        sqlx::query(
            "INSERT INTO proposals (id,task_id,revision,policy_revision,digest,effect,state)
             VALUES ($1,$2,$3,$4,$5,$6,'proposed')",
        )
        .bind(id)
        .bind(lease.task_id)
        .bind(ctx.revision)
        .bind(ctx.policy_revision)
        .bind(digest)
        .bind(Json(effect))
        .execute(&mut *tx)
        .await?;
        crate::swarm::link(&mut tx, lease.task_id, id).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "effect.proposed",
            json!({"proposal_id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn approve(&self, human: &Human, id: Uuid, digest: &str) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        match Self::approve_in(&mut tx, human, id, digest).await {
            Ok(approval) => approval.commit(tx).await,
            Err(error) => {
                // A stale review can lock a newly queued task and its new seat.
                // Release both before the executor's SKIP LOCKED claim.
                tx.rollback().await?;
                Err(error)
            }
        }
    }

    pub(crate) async fn approve_in(
        tx: &mut Tx<'_>,
        human: &Human,
        id: Uuid,
        digest: &str,
    ) -> Result<StagedApproval, Error> {
        match Self::approve_or_check(tx, human, id, digest, None).await? {
            ApprovalStep::Staged(approval) => Ok(approval),
            ApprovalStep::ReadAssignment(_) => Err(Error::Conflict(
                "Open this approval in the work desk to check the current issue assignment.",
            )),
        }
    }

    /// Recheck the same reviewer, pending effect and credential between
    /// provider requests. Never hold a database lock across the network.
    pub async fn pending_assignment_read(
        &self,
        human: &Human,
        id: Uuid,
        digest: &str,
        expected: &crate::OperationAccess,
        effect: &Effect,
    ) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        let pending = Self::approve_or_check(&mut tx, human, id, digest, None).await?;
        tx.rollback().await?;
        Ok(matches!(pending, ApprovalStep::ReadAssignment(check)
            if &check.0 == expected && &check.1 == effect))
    }

    /// No database lock is held across the authenticated tracker read. A
    /// changed connection, grant, seat, or proposal invalidates the result.
    pub async fn approve_with_assignment_read(
        &self,
        human: &Human,
        id: Uuid,
        digest: &str,
        verify: impl AsyncFnOnce(&crate::OperationAccess, &Effect) -> bool,
    ) -> Result<(), Error> {
        self.approve_after_read(human, None, id, digest, verify)
            .await
    }

    pub async fn approve_mobile_review(
        &self,
        human: &Human,
        device: Uuid,
        id: Uuid,
        digest: &str,
        verify: impl AsyncFnOnce(&crate::OperationAccess, &Effect) -> bool,
    ) -> Result<(), Error> {
        self.approve_after_read(human, Some(device), id, digest, verify)
            .await
    }

    async fn approve_after_read(
        &self,
        human: &Human,
        device: Option<Uuid>,
        id: Uuid,
        digest: &str,
        verify: impl AsyncFnOnce(&crate::OperationAccess, &Effect) -> bool,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let check = match Self::approve_or_check(&mut tx, human, id, digest, None).await {
            Ok(ApprovalStep::Staged(approval)) => return approval.commit_from(tx, device).await,
            Ok(ApprovalStep::ReadAssignment(check)) => check,
            Err(error) => {
                tx.rollback().await?;
                return Err(error);
            }
        };
        tx.rollback().await?;
        let (access, effect) = *check;
        if !verify(&access, &effect).await {
            return Err(Error::Conflict(
                "The current issue and its assignment could not be verified.",
            ));
        }
        let mut tx = self.pool.begin().await?;
        match Self::approve_or_check(&mut tx, human, id, digest, Some(&access)).await {
            Ok(ApprovalStep::Staged(approval)) => approval.commit_from(tx, device).await,
            Ok(ApprovalStep::ReadAssignment(_)) => {
                tx.rollback().await?;
                Err(Error::Denied)
            }
            Err(error) => {
                tx.rollback().await?;
                Err(error)
            }
        }
    }

    async fn approve_or_check(
        tx: &mut Tx<'_>,
        human: &Human,
        id: Uuid,
        digest: &str,
        verified: Option<&crate::OperationAccess>,
    ) -> Result<ApprovalStep, Error> {
        let kind = current_human(tx, human).await?;
        let (seat, team, task, Json(effect)): (Uuid, Uuid, Uuid, Json<Effect>) = sqlx::query_as(
            "SELECT s.id,s.team_id,t.id,p.effect FROM proposals p JOIN tasks t ON t.id=p.task_id
             JOIN seats s ON s.id=t.seat_id WHERE p.id=$1",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
        let policy: i64 =
            sqlx::query_scalar("SELECT policy_revision FROM seats WHERE id=$1 FOR UPDATE")
                .bind(seat)
                .fetch_one(&mut **tx)
                .await?;
        let (revision, state): (i64, String) =
            sqlx::query_as("SELECT revision,state FROM tasks WHERE id=$1 FOR UPDATE")
                .bind(task)
                .fetch_one(&mut **tx)
                .await?;
        // Keep the qualifying appointment through the approval write.
        // A concurrent demotion then sees and expires the committed decision.
        if kind != "admin" {
            sqlx::query(
                "SELECT 1 FROM memberships WHERE principal_id=$1 AND team_id=$2
                 AND role IN ('reviewer','owner') FOR SHARE",
            )
            .bind(human.id)
            .bind(team)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::Denied)?;
        }
        if !crate::task_evidence::readable(tx, task, human.id).await? {
            return Err(Error::Denied);
        }
        crate::task_evidence::validate(tx, task).await?;
        crate::peer_delegation::approval(tx, human, task).await?;
        crate::swarm::review(tx, human, task, id).await?;
        if effect.capability == openemployee_domain::presets::jobs::confluence::RESTORE {
            crate::live::inverse::require_owner(tx, human, team).await?;
            crate::live::inverse::check(tx, seat, task, &effect, None).await?;
        }
        let matching: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM proposals WHERE id=$1 AND digest=$2 AND state='proposed'
              AND revision=$3 AND policy_revision=$4 AND effect=$5)",
        )
        .bind(id)
        .bind(digest)
        .bind(revision)
        .bind(policy)
        .bind(Json(&effect))
        .fetch_one(&mut **tx)
        .await?;
        if state != "waiting_approval" || !matching {
            return Err(Error::Conflict(
                "approval does not match the currently pending action",
            ));
        }
        let base = crate::task_evidence::effect_digest(
            tx,
            task,
            &effect,
            effect.digest(task, revision, policy),
        )
        .await?;
        if crate::live::selected_digest(tx, seat, &effect, base).await? != digest {
            return Err(Error::Conflict("the reviewed action has changed"));
        }
        crate::issue_publication::check(tx, seat, task, &effect).await?;
        if effect.capability == openemployee_domain::presets::issue_comment::CAPABILITY
            && crate::live::operation(tx, &effect).await?.provider
                == openemployee_domain::presets::issue_comment::PROVIDER
        {
            crate::tracker::comment_review(tx, seat, task, id, &effect).await?;
        }
        let controls = crate::live::controls(tx).await?;
        let limit = review_proof::require(tx, &controls, &effect.capability, human).await?;
        if assigned_comment::requires_live_read(&effect.capability) {
            assigned_comment::review(tx, seat, task, &effect).await?;
            let access = crate::live::operation(tx, &effect).await?;
            let Some(expected) = verified else {
                return Ok(ApprovalStep::ReadAssignment(Box::new((access, effect))));
            };
            if expected != &access {
                return Err(Error::Denied);
            }
        }
        let expires_at = sqlx::query_scalar(
            "INSERT INTO approvals (proposal_id,actor_id,digest,reviewer_session,expires_at,created_at) VALUES ($1,$2,$3,$4,least(clock_timestamp()+interval '15 minutes',$5),clock_timestamp())
             ON CONFLICT (proposal_id) DO UPDATE SET actor_id=EXCLUDED.actor_id,digest=EXCLUDED.digest,
                 reviewer_session=EXCLUDED.reviewer_session,expires_at=EXCLUDED.expires_at,created_at=clock_timestamp()
             RETURNING expires_at")
            .bind(id).bind(human.id).bind(digest).bind(human.session).bind(limit).fetch_one(&mut **tx).await?;
        set_state(tx, task, "queued").await?;
        // A reviewer may close this task again before the next lease.
        crate::study::interrupt(tx, seat).await?;
        log(
            tx,
            human.id,
            Some(task),
            "effect.approved",
            json!({"proposal_id":id,"effect_digest":digest}),
        )
        .await?;
        Ok(ApprovalStep::Staged(StagedApproval {
            task,
            reviewer: human.clone(),
            expires_at,
        }))
    }

    pub async fn prepare_fixture(&self, lease: &Lease, id: Uuid) -> Result<Option<Permit>, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let proposal: Proposal = sqlx::query_as(
            "SELECT id,revision,policy_revision,digest,effect FROM proposals WHERE id=$1 AND task_id=$2
             AND state='proposed' FOR UPDATE")
            .bind(id).bind(lease.task_id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        let effect = proposal.effect.0;
        FixtureChange::from_effect(&effect)?;
        let binding = crate::task_evidence::effect_binding(
            &mut tx,
            lease.task_id,
            Some(&effect),
            effect.digest(lease.task_id, ctx.revision, proposal.policy_revision),
        )
        .await?;
        if proposal.revision != ctx.revision
            || binding.digest != proposal.digest
            || !ctx.role.capabilities.contains(&effect.capability)
        {
            return Err(Error::Conflict(
                "the proposal does not match the current task",
            ));
        }
        let grants: Vec<Json<Grant>> = sqlx::query_scalar(
            "SELECT grant_spec FROM grants WHERE seat_id=$1 AND revoked_at IS NULL",
        )
        .bind(lease.seat_id)
        .fetch_all(&mut *tx)
        .await?;
        let rules = crate::live::controls(&mut tx).await?;
        if !rules.allows_effect(&effect.capability) {
            return Err(Error::Denied);
        }
        let mut grants: Vec<_> = grants.into_iter().map(|g| g.0).collect();
        let swarm_review = crate::swarm::check_action(&mut tx, lease, &effect, Some(id)).await?;
        for grant in &mut grants {
            grant.require_review |= binding.review()
                || swarm_review
                || rules.require_review.contains(&grant.capability);
        }
        let review =
            crate::live::current_review(&mut tx, lease, proposal.id, &rules, &effect.capability)
                .await?;
        let decision = authorize(
            &effect,
            Authority {
                mode: parse_mode(&ctx.mode)?,
                effect_kind: EffectKind::Write,
                fixture_tool: true,
                policy_revision: proposal.policy_revision,
                current_policy_revision: ctx.policy_revision,
                digest: &proposal.digest,
                grants: &grants,
                review: review.as_ref(),
                now: ctx.now,
            },
        )?;
        match decision {
            Decision::AwaitReview => {
                set_state(&mut tx, lease.task_id, "waiting_approval").await?;
                release(&mut tx, lease).await?;
                log(
                    &mut tx,
                    ctx.agent,
                    Some(lease.task_id),
                    "effect.waiting_approval",
                    json!({"proposal_id":id}),
                )
                .await?;
                tx.commit().await?;
                return Ok(None);
            }
            Decision::Preview => {
                sqlx::query("UPDATE proposals SET state='previewed' WHERE id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                set_state(&mut tx, lease.task_id, "waiting").await?;
                release(&mut tx, lease).await?;
                log(
                    &mut tx,
                    ctx.agent,
                    Some(lease.task_id),
                    "effect.previewed",
                    json!({"proposal_id":id}),
                )
                .await?;
                tx.commit().await?;
                return Ok(None);
            }
            Decision::Dispatch => return Err(Error::Denied),
            Decision::Simulate => {}
        }
        let attempt_id = Uuid::new_v4();
        let scope = crate::qualification::run_fingerprint(&mut tx, lease.seat_id).await?;
        let inserted = sqlx::query(
            "INSERT INTO attempts (id,proposal_id,seat_id,generation,outcome,connection,resource,run_scope)
             VALUES ($1,$2,$3,$4,'dispatching',$5,$6,$7) ON CONFLICT DO NOTHING",
        )
        .bind(attempt_id)
        .bind(id)
        .bind(lease.seat_id)
        .bind(lease.generation)
        .bind(effect.target.connection)
        .bind(&effect.target.resource)
        .bind(scope)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(Error::Conflict("an overlapping effect is pending"));
        }
        sqlx::query("UPDATE proposals SET state='dispatching' WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "effect.dispatch_journaled",
            json!({"attempt_id":attempt_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(Some(Permit {
            attempt_id,
            proposal_id: id,
            effect,
        }))
    }

    /// The fixture service is intentionally a separate transaction from the dispatch journal.
    pub async fn apply_fixture(&self, lease: &Lease, permit: &Permit) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let digest:String = sqlx::query_scalar(
            "SELECT p.digest FROM attempts a JOIN proposals p ON p.id=a.proposal_id
              WHERE a.id=$1 AND p.id=$2 AND p.task_id=$3 AND p.policy_revision=$4 AND a.outcome='dispatching' AND a.generation=$5
                AND p.effect=$6 AND p.state='dispatching' AND p.revision=$7 AND a.seat_id=$8 FOR SHARE OF a,p")
            .bind(permit.attempt_id).bind(permit.proposal_id).bind(lease.task_id).bind(ctx.policy_revision)
            .bind(lease.generation).bind(Json(&permit.effect)).bind(ctx.revision).bind(lease.seat_id)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let binding = crate::task_evidence::effect_binding(
            &mut tx,
            lease.task_id,
            Some(&permit.effect),
            permit
                .effect
                .digest(lease.task_id, ctx.revision, ctx.policy_revision),
        )
        .await?;
        let rules = crate::live::controls(&mut tx).await?;
        if ctx.mode != "replay"
            || !ctx.role.capabilities.contains(&permit.effect.capability)
            || binding.digest != digest
            || !rules.allows_effect(&permit.effect.capability)
        {
            return Err(Error::Denied);
        }
        let review = crate::live::current_review(
            &mut tx,
            lease,
            permit.proposal_id,
            &rules,
            &permit.effect.capability,
        )
        .await?;
        let swarm =
            crate::swarm::check_action(&mut tx, lease, &permit.effect, Some(permit.proposal_id))
                .await?;
        let mut grants: Vec<Grant> = sqlx::query_scalar::<_, Json<Grant>>(
            "SELECT grant_spec FROM grants WHERE seat_id=$1 AND revoked_at IS NULL FOR SHARE",
        )
        .bind(lease.seat_id)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|g| g.0)
        .collect();
        for grant in &mut grants {
            grant.require_review |=
                binding.review() || swarm || rules.require_review.contains(&grant.capability);
        }
        if authorize(
            &permit.effect,
            Authority {
                mode: parse_mode(&ctx.mode)?,
                effect_kind: EffectKind::Write,
                fixture_tool: true,
                policy_revision: ctx.policy_revision,
                current_policy_revision: ctx.policy_revision,
                digest: &digest,
                grants: &grants,
                review: review.as_ref(),
                now: sqlx::query_scalar("SELECT clock_timestamp()")
                    .fetch_one(&mut *tx)
                    .await?,
            },
        )? != Decision::Simulate
        {
            return Err(Error::Denied);
        }
        let change = FixtureChange::from_effect(&permit.effect)?;
        let updated = if change.expected_revision == 0 {
            sqlx::query(
                "INSERT INTO fixture_records VALUES ($1,$2,$3,$4,1,$5) ON CONFLICT DO NOTHING",
            )
            .bind(FIXTURE_CONNECTION)
            .bind(&change.resource)
            .bind(&change.field)
            .bind(&change.value)
            .bind(permit.attempt_id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                == 1
        } else {
            sqlx::query(
                "UPDATE fixture_records SET value=$4,revision=revision+1,last_attempt=$5
                 WHERE connection=$1 AND resource=$2 AND field=$3 AND revision=$6",
            )
            .bind(FIXTURE_CONNECTION)
            .bind(&change.resource)
            .bind(&change.field)
            .bind(&change.value)
            .bind(permit.attempt_id)
            .bind(change.expected_revision)
            .execute(&mut *tx)
            .await?
            .rows_affected()
                == 1
        };
        // Absence of an exact readback is deliberately not success, even when the value happens to match.
        tx.commit().await?;
        Ok(updated)
    }

    pub async fn finish_fixture(&self, lease: &Lease, permit: Permit) -> Result<Step, Error> {
        let mut tx = self.pool.begin().await?;
        // Preserve existing tracker and knowledge checks. An already-applied
        // write still needs its receipt after a transform is withdrawn.
        let ctx = assigned_context(&mut tx, lease).await?;
        crate::task_evidence::validate_for_model(&mut tx, lease.task_id, None).await?;
        resolve_fixture(
            &mut tx,
            permit.attempt_id,
            permit.proposal_id,
            lease.task_id,
            ctx.agent,
            &permit.effect,
        )
        .await?;
        let verified =
            sqlx::query_scalar::<_, bool>("SELECT verified FROM receipts WHERE attempt_id=$1")
                .bind(permit.attempt_id)
                .fetch_optional(&mut *tx)
                .await?
                .unwrap_or(false);
        release(&mut tx, lease).await?;
        tx.commit().await?;
        Ok(if verified {
            Step::Verified {
                task_id: lease.task_id,
                attempt_id: permit.attempt_id,
            }
        } else {
            Step::Reconciliation {
                task_id: lease.task_id,
                attempt_id: permit.attempt_id,
            }
        })
    }

    /// Reconcile a reclaimed fixture attempt by readback only; never resubmit it.
    pub async fn reconcile_fixture(&self, human: &Human, attempt: Uuid) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let (seat,team,task,proposal,effect):(Uuid,Uuid,Uuid,Uuid,Json<Effect>) = sqlx::query_as(
            "SELECT s.id,s.team_id,t.id,p.id,p.effect FROM attempts a JOIN proposals p ON p.id=a.proposal_id
             JOIN tasks t ON t.id=p.task_id JOIN seats s ON s.id=t.seat_id WHERE a.id=$1")
            .bind(attempt).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        let state: String = sqlx::query_scalar("SELECT state FROM tasks WHERE id=$1 FOR UPDATE")
            .bind(task)
            .fetch_one(&mut *tx)
            .await?;
        if state != "needs_reconciliation"
            || !can_review(&mut tx, human.id, team).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::Denied);
        }
        resolve_fixture(&mut tx, attempt, proposal, task, human.id, &effect.0).await?;
        let done: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM receipts WHERE attempt_id=$1 AND verified)",
        )
        .bind(attempt)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(done)
    }

    pub async fn fixture_step(&self) -> Result<Step, Error> {
        self.require_fixture().await?;
        self.advance_round_schedule(true).await?;
        let Some(lease) = self.claim_mode(Some(true)).await? else {
            return Ok(Step::Idle);
        };
        let pending: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM proposals WHERE task_id=$1 AND state='proposed'")
                .bind(lease.task_id)
                .fetch_optional(&self.pool)
                .await?;
        let id = match pending {
            Some(existing) => existing,
            None => {
                // In practice mode the employee's note is context for the reviewer,
                // never part of the deterministic record change.
                let mut input = lease.input.clone();
                if input.get("request").is_some_and(Value::is_string)
                    && let Some(fields) = input.as_object_mut()
                {
                    fields.remove("request");
                }
                let change: FixtureChange = serde_json::from_value(input)?;
                self.propose(&lease, change.effect()?).await?
            }
        };
        let Some(permit) = self.prepare_fixture(&lease, id).await? else {
            let state: String = sqlx::query_scalar("SELECT state FROM tasks WHERE id=$1")
                .bind(lease.task_id)
                .fetch_one(&self.pool)
                .await?;
            return Ok(if state == "waiting_approval" {
                Step::AwaitingApproval {
                    task_id: lease.task_id,
                }
            } else {
                Step::Preview {
                    task_id: lease.task_id,
                }
            });
        };
        self.apply_fixture(&lease, &permit).await?;
        self.finish_fixture(&lease, permit).await
    }
}

async fn resolve_fixture(
    tx: &mut Tx<'_>,
    attempt: Uuid,
    proposal: Uuid,
    task: Uuid,
    actor: Uuid,
    effect: &Effect,
) -> Result<(), Error> {
    let change = FixtureChange::from_effect(effect)?;
    let exists:bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM attempts a JOIN proposals p ON p.id=a.proposal_id
            WHERE a.id=$1 AND p.id=$2 AND p.task_id=$3 AND a.outcome IN ('dispatching','uncertain'))")
        .bind(attempt).bind(proposal).bind(task).fetch_one(&mut **tx).await?;
    if !exists {
        return Err(Error::Conflict("the attempt cannot be reconciled"));
    }
    let result:Option<i64> = sqlx::query_scalar(
        "SELECT revision FROM fixture_records WHERE connection=$1 AND resource=$2 AND field=$3 AND value=$4 AND last_attempt=$5")
        .bind(FIXTURE_CONNECTION).bind(&change.resource).bind(&change.field).bind(&change.value)
        .bind(attempt).fetch_optional(&mut **tx).await?;
    if let Some(revision) = result {
        let evidence = json!({"source":"fixture-readback","resource":change.resource,"field":change.field,
            "value":change.value,"revision":revision,"attempt_id":attempt});
        sqlx::query("INSERT INTO receipts (attempt_id,verified,evidence) VALUES ($1,true,$2)")
            .bind(attempt)
            .bind(evidence)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE attempts SET outcome='verified' WHERE id=$1")
            .bind(attempt)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE proposals SET state='verified' WHERE id=$1")
            .bind(proposal)
            .execute(&mut **tx)
            .await?;
        set_state(tx, task, "done").await?;
        log(
            tx,
            actor,
            Some(task),
            "effect.verified",
            json!({"attempt_id":attempt}),
        )
        .await?;
    } else {
        sqlx::query("UPDATE attempts SET outcome='uncertain' WHERE id=$1")
            .bind(attempt)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE proposals SET state='uncertain' WHERE id=$1")
            .bind(proposal)
            .execute(&mut **tx)
            .await?;
        set_state(tx, task, "needs_reconciliation").await?;
        log(
            tx,
            actor,
            Some(task),
            "effect.uncertain",
            json!({"attempt_id":attempt}),
        )
        .await?;
    }
    Ok(())
}
