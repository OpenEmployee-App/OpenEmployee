use chrono::{DateTime, Utc};
use openemployee_domain::{Effect, RolePack, Target, valid_resource_part};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, OperationAccess, Store,
    collaboration::unresolved,
    issue_publication,
    jobs::{fence, lock_task, pending},
    live::{controls, grants_for, operation},
    work::{Tx, can_review, current_human, log},
};

const CAP: &str = "tracker.issue.read";
const PROVIDERS: &[&str] = &["jira.cloud", "jira.data_center", "github.issues", "linear"];

pub(crate) mod assigned_comment;
pub mod import;
pub(crate) mod linear_comment;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub revision: i64,
    pub connection: Uuid,
    pub resource: String,
    pub confirm_upstream_id: Option<String>,
}

impl Track {
    pub fn valid_identity(provider: &str, id: &str) -> bool {
        match provider {
            "linear" => Uuid::parse_str(id).is_ok_and(|u| !u.is_nil() && u.to_string() == id),
            "jira.cloud" | "jira.data_center" | "github.issues" => id
                .parse::<u64>()
                .is_ok_and(|n| n > 0 && n.to_string() == id),
            _ => false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackerBinding {
    pub external_actor: String,
    pub seat_id: Uuid,
}

#[derive(FromRow)]
struct Link {
    connection_id: Uuid,
    external_item: String,
    upstream_id: Option<String>,
    duplicate_identity: bool,
    revision: i64,
    upstream_assignee: Option<String>,
    suspended: bool,
}

pub struct TrackerCheck {
    pub task_id: Uuid,
    revision: i64,
    dc_keyed: bool,
    linear_scope: Option<import::linear::Scope>,
    pub effect: Effect,
    pub connection: OperationAccess,
}

impl TrackerCheck {
    pub fn linear_scope(&self) -> Option<&import::linear::Scope> {
        self.linear_scope.as_ref()
    }
    pub fn uses_jira_user_key(&self) -> bool {
        self.dc_keyed
    }
}

#[derive(Debug, Clone, Copy)]
pub enum TrackerFailure {
    Throttled,
    Unavailable,
    Unauthorized,
    InvalidResponse,
    Missing,
    Configuration,
    IdentityChanged,
    AlreadyLinked,
}

impl TrackerFailure {
    fn label(self) -> &'static str {
        match self {
            Self::Throttled => "throttled",
            Self::Unavailable => "unavailable",
            Self::Unauthorized => "unauthorized",
            Self::InvalidResponse => "invalid_response",
            Self::Missing => "missing",
            Self::Configuration => "configuration",
            Self::IdentityChanged => "issue_identity_changed",
            Self::AlreadyLinked => "issue_already_linked",
        }
    }
}

#[derive(Serialize, FromRow)]
pub struct TrackerHealth {
    pub provider: String,
    pub connection_id: Uuid,
    pub external_item: String,
    pub upstream_id: Option<String>,
    pub requires_identity_review: bool,
    pub upstream_assignee: Option<String>,
    pub suspended: bool,
    pub fresh: bool,
    pub synced_at: Option<DateTime<Utc>>,
    pub next_sync_at: DateTime<Utc>,
    pub failures: i32,
    pub last_failure: Option<String>,
    pub last_failed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
pub struct TrackerChoice {
    pub connection: Uuid,
    pub label: String,
    pub provider: String,
    pub resource: String,
}

// Claim and observation lock links before grants. Take those same locks
// first, including transfers that may finish on a different worker.
pub(crate) async fn lock_revocation(
    tx: &mut Tx<'_>,
    revoked: crate::Revocable,
    id: Uuid,
) -> Result<(), Error> {
    let whole_connection = match revoked {
        crate::Revocable::Model => return Ok(()),
        crate::Revocable::Binding => false,
        crate::Revocable::Connection => true,
    };
    sqlx::query(
        "SELECT l.task_id FROM tracker_links l
         WHERE ($2 AND l.connection_id=$1) OR (NOT $2 AND EXISTS (
            SELECT FROM eligible_bindings b WHERE b.id=$1 AND b.connection_id=l.connection_id
              AND b.capability=$3 AND b.grant_spec->>'resource'=l.external_item))
         ORDER BY l.task_id FOR UPDATE OF l",
    )
    .bind(id)
    .bind(whole_connection)
    .bind(CAP)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Revoke the earlier poll's authority together with the grant. Even a
/// different tool cannot act on an unverified tracker-owned assignment.
pub(crate) async fn invalidate_revoked_access(
    tx: &mut Tx<'_>,
    revoked: crate::Revocable,
    id: Uuid,
) -> Result<(), Error> {
    let whole_connection = match revoked {
        crate::Revocable::Model => return Ok(()),
        crate::Revocable::Binding => false,
        crate::Revocable::Connection => true,
    };
    sqlx::query(
        "UPDATE tracker_links l SET synced_at=NULL,revision=l.revision+1,
            next_sync_at=CASE WHEN l.failures=0 THEN clock_timestamp() ELSE l.next_sync_at END,
            last_failure='unauthorized',last_failed_at=clock_timestamp()
         FROM tasks t
         WHERE l.task_id=t.id AND t.state NOT IN ('closed','done','canceled')
           AND NOT EXISTS (SELECT FROM linear_assignment_scopes la
                           WHERE la.connection_id=l.connection_id AND la.retired_at IS NOT NULL)
           AND (($2 AND l.connection_id=$1) OR (NOT $2 AND EXISTS (
               SELECT FROM grants g JOIN eligible_bindings b ON b.id=g.binding_id
               WHERE g.binding_id=$1 AND g.seat_id=t.seat_id AND g.revoked_at IS NULL
                 AND b.connection_id=l.connection_id AND b.capability=$3
                 AND g.grant_spec->>'resource'=l.external_item)))",
    )
    .bind(id)
    .bind(whole_connection)
    .bind(CAP)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn record_failure(
    tx: &mut Tx<'_>,
    task: Uuid,
    revision: i64,
    failure: TrackerFailure,
    retry_seconds: Option<i32>,
) -> Result<(), Error> {
    let retry = retry_seconds.unwrap_or(0).clamp(0, 86_400);
    let clear = matches!(
        failure,
        TrackerFailure::Unauthorized
            | TrackerFailure::Missing
            | TrackerFailure::Configuration
            | TrackerFailure::IdentityChanged
            | TrackerFailure::AlreadyLinked
            | TrackerFailure::InvalidResponse
    );
    let (connection,next):(Uuid,DateTime<Utc>)=sqlx::query_as("UPDATE tracker_links SET
        revision=revision+1, failures=least(1000,failures+1), last_failure=$3, last_failed_at=clock_timestamp(),
        synced_at=CASE WHEN $4 THEN NULL ELSE synced_at END,
        next_sync_at=clock_timestamp()+make_interval(secs=>greatest($5::integer,least(900,30*(1<<least(failures,5)))))
        WHERE task_id=$1 AND revision=$2 RETURNING connection_id,next_sync_at")
        .bind(task).bind(revision).bind(failure.label()).bind(clear).bind(retry)
        .fetch_optional(&mut **tx).await?.ok_or(Error::Conflict("tracker observation has been superseded"))?;
    if matches!(failure, TrackerFailure::Throttled)
        || (matches!(failure, TrackerFailure::Unavailable) && retry > 0)
    {
        sqlx::query(
            "UPDATE connections SET tracker_retry_at=greatest(tracker_retry_at,$2) WHERE id=$1",
        )
        .bind(connection)
        .bind(next)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrackerUpdate {
    Observed,
    Transferred,
    Held,
}

fn effect(connection: Uuid, resource: String) -> Effect {
    Effect {
        capability: CAP.into(),
        target: Target {
            connection,
            resource,
        },
        arguments: Default::default(),
    }
}

// Serialize a new observation with the mapping it is about to use, even
// when this issue was previously assigned to a different upstream actor.
async fn lock_mapping(
    tx: &mut Tx<'_>,
    connection: Uuid,
    actor: &str,
    changing: bool,
) -> Result<(), Error> {
    let lock = if changing {
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))"
    } else {
        "SELECT pg_advisory_xact_lock_shared(hashtextextended($1,0))"
    };
    sqlx::query(lock)
        .bind(format!("tracker.assignee:{connection}:{actor}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn allowed(tx: &mut Tx<'_>, seat: Uuid, effect: &Effect) -> Result<bool, Error> {
    allowed_read(tx, seat, effect, false).await
}

// The link is locked. Two different keys can still resolve to the same
// provider issue at once. Keep the winner; record a retryable hold on the other.
async fn pin_issue(
    tx: &mut Tx<'_>,
    task: Uuid,
    link: &Link,
    provider: &str,
    issue: &str,
) -> Result<Option<TrackerFailure>, Error> {
    if link
        .upstream_id
        .as_deref()
        .is_some_and(|saved| saved != issue)
    {
        return Ok(Some(TrackerFailure::IdentityChanged));
    }
    if link.duplicate_identity {
        return Ok(Some(TrackerFailure::AlreadyLinked));
    }
    if matches!(provider, "jira.cloud" | "jira.data_center")
        && link.upstream_id.is_none()
        && issue_publication::jira_outgoing(
            tx,
            link.connection_id,
            &link.external_item,
            Some(issue),
        )
        .await?
    {
        return Ok(Some(TrackerFailure::Unavailable));
    }
    if provider == "linear"
        && issue_publication::linear_publication(tx, link.connection_id, issue).await?
    {
        return Ok(Some(TrackerFailure::AlreadyLinked));
    }
    if provider == "github.issues" {
        if issue_publication::published_identity(tx, link.connection_id, issue).await? {
            sqlx::query(
                "UPDATE tracker_links SET upstream_id=$2,duplicate_identity=true,
                   suspended=true,synced_at=NULL WHERE task_id=$1",
            )
            .bind(task)
            .bind(issue)
            .execute(&mut **tx)
            .await?;
            return Ok(Some(TrackerFailure::AlreadyLinked));
        }
        if link.upstream_id.is_none()
            && issue_publication::unsettled(tx, link.connection_id).await?
        {
            return Ok(Some(TrackerFailure::Unavailable));
        }
    }
    if link.upstream_id.is_some() {
        return Ok(None);
    }
    let mut savepoint = sqlx::Acquire::begin(&mut **tx).await?;
    match sqlx::query("UPDATE tracker_links SET upstream_id=$2 WHERE task_id=$1")
        .bind(task)
        .bind(issue)
        .execute(&mut *savepoint)
        .await
    {
        Ok(_) => {
            savepoint.commit().await?;
            Ok(None)
        }
        Err(e)
            if e.as_database_error().and_then(|e| e.constraint())
                == Some("one_task_per_tracker_issue") =>
        {
            savepoint.rollback().await?;
            sqlx::query(
                "UPDATE tracker_links SET upstream_id=$2,duplicate_identity=true WHERE task_id=$1",
            )
            .bind(task)
            .bind(issue)
            .execute(&mut **tx)
            .await?;
            Ok(Some(TrackerFailure::AlreadyLinked))
        }
        Err(e) => Err(e.into()),
    }
}

async fn allowed_read(
    tx: &mut Tx<'_>,
    seat: Uuid,
    effect: &Effect,
    exact: bool,
) -> Result<bool, Error> {
    let role: Json<RolePack> = sqlx::query_scalar(
        "SELECT r.pack FROM seats s JOIN role_versions r
         ON r.role=s.role AND r.digest=s.role_digest WHERE s.id=$1",
    )
    .bind(seat)
    .fetch_one(&mut **tx)
    .await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    let rules = controls(tx).await?;
    let grants = grants_for(tx, seat).await?;
    Ok(role.capabilities.iter().any(|cap| cap == CAP)
        && rules.allows_effect(CAP)
        && !rules.require_review.contains(CAP)
        && matches_grants(&grants, effect, now)
        && (!exact
            || grants
                .iter()
                .any(|g| !g.include_children && g.matches(effect, now))))
}

fn matches_grants(
    grants: &[openemployee_domain::Grant],
    effect: &Effect,
    now: DateTime<Utc>,
) -> bool {
    let mut matching = grants.iter().filter(|g| g.matches(effect, now)).peekable();
    matching.peek().is_some() && matching.all(|grant| !grant.require_review)
}

pub(crate) async fn comment_reader(
    tx: &mut Tx<'_>,
    seat: Uuid,
    target: &Target,
) -> Result<(), Error> {
    github_reader(tx, seat, target).await.map(|_| ())
}

async fn github_reader(
    tx: &mut Tx<'_>,
    seat: Uuid,
    target: &Target,
) -> Result<OperationAccess, Error> {
    let read = effect(target.connection, target.resource.clone());
    let op = operation(tx, &read).await?;
    let preset = openemployee_domain::presets::Preset::GithubIssues;
    if op.provider != preset.provider()
        || *op.operation != preset.operations()[0]
        || !controls(tx)
            .await?
            .allows_source(&format!("connection.{}", target.connection.simple()))
        || !allowed_read(tx, seat, &read, true).await?
    {
        return Err(Error::Denied);
    }
    Ok(op)
}

/// Only a deliberate, fresh tracker link can receive a publication. One
/// verified publication consumes this task's slot even after a new draft.
pub(crate) async fn comment_destination(
    tx: &mut Tx<'_>,
    seat: Uuid,
    task: Uuid,
    target: &Target,
    issue_id: &str,
) -> Result<(String, bool), Error> {
    comment_reader(tx, seat, target).await?;
    sqlx::query_as(
        "SELECT l.upstream_assignee, EXISTS (SELECT FROM proposals p WHERE p.task_id=l.task_id
              AND p.state='verified' AND p.effect->>'capability'=$5) AS posted
         FROM tracker_links l
         JOIN tracker_assignees a ON a.connection_id=l.connection_id
             AND a.external_actor=l.upstream_assignee AND a.seat_id=$1
         WHERE l.task_id=$2 AND l.connection_id=$3 AND l.external_item=$4 AND l.upstream_id=$6
           AND NOT l.suspended AND l.synced_at>clock_timestamp()-interval '90 seconds'
         FOR SHARE OF l,a",
    )
    .bind(seat)
    .bind(task)
    .bind(target.connection)
    .bind(&target.resource)
    .bind(openemployee_domain::presets::issue_comment::CAPABILITY)
    .bind(issue_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict("a current linked issue is required"))
}

pub(crate) async fn comment_assignee(
    tx: &mut Tx<'_>,
    seat: Uuid,
    task: Uuid,
    effect: &Effect,
) -> Result<String, Error> {
    if assigned_comment::requires_live_read(&effect.capability) {
        return assigned_comment::review(tx, seat, task, effect).await;
    }
    let issue_id = effect
        .arguments
        .get("issue_id")
        .and_then(serde_json::Value::as_str)
        .ok_or(Error::Denied)?;
    let (assignee, posted) = comment_destination(tx, seat, task, &effect.target, issue_id).await?;
    if posted {
        return Err(Error::Conflict("this task has already published a comment"));
    }
    Ok(assignee)
}

pub(crate) async fn comment_review(
    tx: &mut Tx<'_>,
    seat: Uuid,
    task: Uuid,
    proposal: Uuid,
    effect: &Effect,
) -> Result<(), Error> {
    use openemployee_domain::presets::issue_comment;
    if assigned_comment::requires_live_read(&effect.capability) {
        return assigned_comment::review(tx, seat, task, effect)
            .await
            .map(|_| ());
    }
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    if !issue_comment::valid(effect, proposal)
        || !controls(tx).await?.allows_effect(&effect.capability)
        || !grants_for(tx, seat)
            .await?
            .iter()
            .any(|g| g.matches(effect, now))
    {
        return Err(Error::Denied);
    }
    comment_assignee(tx, seat, task, effect).await?;
    Ok(())
}

impl Store {
    pub async fn tracker_choices(
        &self,
        human: &Human,
        task: Uuid,
    ) -> Result<Vec<TrackerChoice>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await? {
            return Err(Error::NotFound);
        }
        let rules = controls(&mut tx).await?;
        if !pending(&item.state)
            || crate::issue_publication::reserved(&mut tx, task).await?
            || !rules.allows_effect(CAP)
            || rules.require_review.contains(CAP)
            || unresolved(&mut tx, task).await?
        {
            return Ok(Vec::new());
        }
        let rows:Vec<(Uuid,String,String,String)>=sqlx::query_as("SELECT DISTINCT c.id,c.label,c.provider,g.grant_spec->>'resource'
            FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            JOIN grants g ON g.seat_id=s.id JOIN eligible_bindings b ON b.id=g.binding_id AND b.team_id=s.team_id
            JOIN connections c ON c.id=b.connection_id JOIN operations o ON o.connection_id=c.id AND o.capability=$2
            WHERE s.id=$1 AND s.mode<>'replay' AND c.enabled AND (c.team_id IS NULL OR c.team_id=s.team_id)
              AND NOT EXISTS(SELECT FROM linear_assignment_scopes la WHERE la.connection_id=c.id)
              AND c.provider=ANY($3) AND g.revoked_at IS NULL AND b.enabled AND g.grant_spec->>'capability'=$2
              AND r.pack->'capabilities' ? $2 AND o.definition->'verification'->>'kind'='read'
              AND NOT EXISTS (SELECT FROM issue_publications x JOIN proposals p ON p.id=x.proposal_id
                   WHERE x.connection_id=c.id AND (x.issue_number=g.grant_spec->>'resource'
                   OR p.state IN ('dispatching','uncertain')))
              AND NOT EXISTS (SELECT 1 FROM tracker_links l WHERE l.task_id=$4
                OR (l.connection_id=c.id AND (l.external_item=g.grant_spec->>'resource'
                  OR (c.provider<>'github.issues' AND l.upstream_id=g.grant_spec->>'resource'))))
            ORDER BY c.label,4,c.id LIMIT 128")
            .bind(item.seat_id).bind(CAP).bind(PROVIDERS).bind(task).fetch_all(&mut *tx).await?;
        let grants = grants_for(&mut tx, item.seat_id).await?;
        let now = Utc::now();
        let mut choices = Vec::new();
        for (connection, label, provider, resource) in rows {
            let proposal = effect(connection, resource.clone());
            if valid_resource_part(&resource) && matches_grants(&grants, &proposal, now) {
                choices.push(TrackerChoice {
                    connection,
                    label,
                    provider,
                    resource,
                });
            }
        }
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.tracker_choices_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(choices)
    }

    pub async fn tracker_health(
        &self,
        human: &Human,
        id: Uuid,
    ) -> Result<Option<TrackerHealth>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, id).await?;
        if !can_review(&mut tx, human.id, item.team_id).await? {
            return Err(Error::NotFound);
        }
        let row=sqlx::query_as("SELECT c.provider,l.connection_id,l.external_item,l.upstream_id,l.requires_identity_review,
            l.upstream_assignee,l.suspended,
            COALESCE(l.synced_at>clock_timestamp()-interval '90 seconds',false) AS fresh,l.synced_at,
            greatest(l.next_sync_at,c.tracker_retry_at) AS next_sync_at,l.failures,l.last_failure,l.last_failed_at
            FROM tracker_links l JOIN connections c ON c.id=l.connection_id WHERE l.task_id=$1")
            .bind(id).fetch_optional(&mut *tx).await?;
        if kind == "admin" && row.is_some() {
            log(
                &mut tx,
                human.id,
                Some(id),
                "admin.tracker_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(row)
    }

    pub async fn tracker_failed(
        &self,
        check: TrackerCheck,
        reason: TrackerFailure,
        retry: Option<i32>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        record_failure(&mut tx, check.task_id, check.revision, reason, retry).await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn link_tracker(
        &self,
        human: &Human,
        task_id: Uuid,
        input: Track,
    ) -> Result<(), Error> {
        if !valid_resource_part(&input.resource) {
            return Err(Error::Invalid("tracker item ID"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let task = lock_task(&mut tx, task_id).await?;
        if !can_review(&mut tx, human.id, task.team_id).await? {
            return Err(Error::NotFound);
        }
        if task.revision != input.revision
            || !pending(&task.state)
            || crate::issue_publication::reserved(&mut tx, task_id).await?
            || unresolved(&mut tx, task_id).await?
        {
            return Err(Error::Conflict("task cannot be linked at this revision"));
        }
        let proposed = effect(input.connection, input.resource);
        let con = operation(&mut tx, &proposed).await?;
        if con.provider == "linear" && import::linear::binding(&mut tx, con.id).await?.is_some() {
            return Err(Error::Conflict(
                "Use reviewed assignment for this Linear connection.",
            ));
        }
        if !PROVIDERS.contains(&con.provider.as_str())
            || !matches!(
                con.operation.verification,
                openemployee_domain::integrations::Verification::Read
            )
            || !allowed(&mut tx, task.seat_id, &proposed).await?
        {
            return Err(Error::Denied);
        }
        if matches!(con.provider.as_str(), "jira.cloud" | "jira.data_center")
            && issue_publication::jira_outgoing(
                &mut tx,
                con.id,
                &proposed.target.resource,
                input.confirm_upstream_id.as_deref(),
            )
            .await?
        {
            return Err(Error::Conflict(
                "Check the outgoing Jira publication before linking.",
            ));
        }
        let action = if let Some(ref expected) = input.confirm_upstream_id {
            if !Track::valid_identity(&con.provider, expected) {
                return Err(Error::Invalid("permanent tracker issue ID"));
            }
            if !crate::task_evidence::readable(&mut tx, task.id, human.id).await? {
                return Err(Error::NotFound);
            }
            if con.provider == "github.issues" {
                issue_publication::claim_identity(&mut tx, con.id, expected).await?;
            }
            let result = sqlx::query(
                "UPDATE tracker_links SET upstream_id=$4,requires_identity_review=false,
                   revision=revision+1,suspended=false,synced_at=NULL
                 WHERE task_id=$1 AND connection_id=$2 AND external_item=$3 AND requires_identity_review",
            )
            .bind(task.id).bind(con.id).bind(&proposed.target.resource).bind(expected)
            .execute(&mut *tx).await;
            match result {
                Ok(row) if row.rows_affected() == 1 => {}
                Err(e)
                    if e.as_database_error().and_then(|e| e.constraint())
                        != Some("one_task_per_tracker_issue") =>
                {
                    return Err(e.into());
                }
                _ => {
                    return Err(Error::Conflict(
                        "the original issue identity cannot be confirmed",
                    ));
                }
            }
            "tracker.identity_confirmed"
        } else {
            if con.provider == "github.issues" {
                issue_publication::claim_address(&mut tx, con.id, &proposed.target.resource)
                    .await?;
            } else if matches!(con.provider.as_str(), "jira.cloud" | "jira.data_center")
                && Track::valid_identity(&con.provider, &proposed.target.resource)
            {
                import::lock_external_id(&mut tx, &con.provider, con.id, &proposed.target.resource)
                    .await?;
            }
            let linked = sqlx::query(
                "INSERT INTO tracker_links(task_id,connection_id,external_item)
            SELECT $1,$2,$3 WHERE $4 OR NOT EXISTS(
                SELECT FROM tracker_links WHERE connection_id=$2 AND upstream_id=$3)
            ON CONFLICT DO NOTHING",
            )
            .bind(task_id)
            .bind(con.id)
            .bind(&proposed.target.resource)
            .bind(con.provider == "github.issues")
            .execute(&mut *tx)
            .await?;
            if linked.rows_affected() != 1 {
                return Err(Error::Conflict(
                    "this task or tracker item is already linked",
                ));
            }
            "tracker.linked"
        };
        if con.provider == "github.issues" && issue_publication::unsettled(&mut tx, con.id).await? {
            return Err(Error::Conflict(
                "Check the pending GitHub publication before linking.",
            ));
        }
        fence(&mut tx, &task).await?;
        sqlx::query("UPDATE tasks SET state='queued',revision=revision+1,wake_on=NULL,updated_at=clock_timestamp() WHERE id=$1")
            .bind(task_id).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            Some(task_id),
            action,
            json!({"connection_id":con.id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn bind_tracker_assignee(
        &self,
        human: &Human,
        connection: Uuid,
        input: TrackerBinding,
    ) -> Result<(), Error> {
        if !valid_resource_part(&input.external_actor) {
            return Err(Error::Invalid("tracker actor ID"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        lock_mapping(&mut tx, connection, &input.external_actor, true).await?;
        Self::save_tracker_mapping(&mut tx, human, connection, input, true).await?;
        tx.commit().await?;
        Ok(())
    }

    // The caller holds the mapping lock. First-time setup must not replace
    // an existing owner, even if another writer saves the same choice.
    async fn save_tracker_mapping(
        tx: &mut Tx<'_>,
        human: &Human,
        connection: Uuid,
        input: TrackerBinding,
        replace: bool,
    ) -> Result<(), Error> {
        let changed: bool = sqlx::query_scalar(
            "WITH eligible AS (
                 SELECT c.id,s.id AS seat_id FROM connections c CROSS JOIN seats s
                 WHERE c.id=$1 AND s.id=$3 AND c.enabled AND c.provider=ANY($4)
                   AND (c.team_id IS NULL OR c.team_id=s.team_id)
             ), saved AS (
                 INSERT INTO tracker_assignees(connection_id,external_actor,seat_id)
                 SELECT id,$2,seat_id FROM eligible
                 ON CONFLICT(connection_id,external_actor) DO UPDATE SET seat_id=excluded.seat_id
                 WHERE $5 AND tracker_assignees.seat_id<>excluded.seat_id RETURNING seat_id
             )
             SELECT EXISTS(SELECT FROM saved) FROM eligible",
        )
        .bind(connection)
        .bind(&input.external_actor)
        .bind(input.seat_id)
        .bind(PROVIDERS)
        .bind(replace)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
        if !replace && !changed {
            return Err(Error::Conflict("This assignee is already mapped."));
        }
        if changed {
            // A fresh read for the old mapping cannot authorize another step.
            // As with a provider notification, preserve any retry deadline.
            sqlx::query(
                "UPDATE tracker_links l SET revision=l.revision+1,synced_at=NULL,
                    next_sync_at=CASE WHEN l.failures=0 THEN clock_timestamp() ELSE l.next_sync_at END
                 FROM tasks t WHERE l.task_id=t.id AND l.connection_id=$1 AND l.upstream_assignee=$2
                   AND t.state NOT IN ('closed','done','canceled')",
            )
            .bind(connection)
            .bind(&input.external_actor)
            .execute(&mut **tx)
            .await?;
        }
        log(
            tx,
            human.id,
            None,
            "tracker.assignee_bound",
            json!({"connection_id":connection,"seat_id":input.seat_id}),
        )
        .await
    }

    pub async fn due_trackers(&self) -> Result<Vec<Uuid>, Error> {
        Ok(sqlx::query_scalar(
            "SELECT l.task_id FROM tracker_links l JOIN tasks t ON t.id=l.task_id
            JOIN connections c ON c.id=l.connection_id
            WHERE NOT l.requires_identity_review AND greatest(l.next_sync_at,c.tracker_retry_at)<=clock_timestamp()
            AND NOT EXISTS(SELECT FROM linear_assignment_scopes la
                           WHERE la.connection_id=c.id AND la.retired_at IS NOT NULL)
            AND t.state NOT IN ('done','closed','canceled')
            ORDER BY l.next_sync_at,l.task_id LIMIT 32",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// The poller is a trusted process. Its lease fences stale authoritative reads.
    pub async fn claim_tracker(&self, task_id: Uuid) -> Result<Option<TrackerCheck>, Error> {
        let mut tx = self.pool.begin().await?;
        let task = lock_task(&mut tx, task_id).await?;
        if matches!(task.state.as_str(), "done" | "closed" | "canceled") {
            return Ok(None);
        }
        let linked: Option<Link> = sqlx::query_as(
            "UPDATE tracker_links SET revision=revision+1,
            next_sync_at=clock_timestamp()+interval '30 seconds'
            WHERE task_id=$1 AND NOT requires_identity_review AND next_sync_at<=clock_timestamp()
            AND NOT EXISTS(SELECT FROM linear_assignment_scopes la
                           WHERE la.connection_id=tracker_links.connection_id AND la.retired_at IS NOT NULL)
            AND NOT EXISTS(SELECT 1 FROM connections c WHERE c.id=tracker_links.connection_id AND c.tracker_retry_at>clock_timestamp())
            RETURNING connection_id,external_item,upstream_id,duplicate_identity,revision,upstream_assignee,suspended",
        )
        .bind(task_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(link) = linked else {
            return Ok(None);
        };
        let probe = effect(link.connection_id, link.external_item);
        if !allowed(&mut tx, task.seat_id, &probe).await? {
            record_failure(
                &mut tx,
                task.id,
                link.revision,
                TrackerFailure::Unauthorized,
                None,
            )
            .await?;
            tx.commit().await?;
            return Ok(None);
        }
        let access = operation(&mut tx, &probe).await?;
        if !PROVIDERS.contains(&access.provider.as_str()) {
            return Err(Error::Denied);
        }
        // A completed import receipt survives restore, including when Jira
        // has removed the assignee. Legacy manual links keep username routing.
        let imported = matches!(access.provider.as_str(), "jira.data_center" | "linear")
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM issue_import_reviews WHERE task_id=$1)",
            )
            .bind(task_id)
            .fetch_one(&mut *tx)
            .await?;
        let dc_keyed = imported && access.provider == "jira.data_center";
        let linear_scope = if imported && access.provider == "linear" {
            import::linear::binding(&mut tx, access.id).await?
        } else {
            None
        };
        let contract_matches = if dc_keyed {
            *access.operation
                == openemployee_domain::presets::Preset::JiraDataCenter.operations()[0]
                && import::data_center::site(&access.endpoint).is_some()
        } else {
            linear_scope
                .as_ref()
                .is_some_and(|s| s.local_team == task.team_id && s.allows(&probe.target.resource))
                && access.operation.is_linear_issue_query()
                && import::linear::endpoint(&access.endpoint)
        };
        if imported
            && (!access.configured()
                || !contract_matches
                || !controls(&mut tx)
                    .await?
                    .allows_source(&format!("connection.{}", access.id.simple()))
                || !allowed_read(&mut tx, task.seat_id, &probe, true).await?)
        {
            record_failure(
                &mut tx,
                task.id,
                link.revision,
                TrackerFailure::Unauthorized,
                None,
            )
            .await?;
            tx.commit().await?;
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(TrackerCheck {
            task_id,
            dc_keyed,
            linear_scope,
            revision: link.revision,
            effect: probe,
            connection: access,
        }))
    }

    pub async fn observe_tracker(
        &self,
        check: TrackerCheck,
        upstream_id: &str,
        assignee: Option<String>,
    ) -> Result<TrackerUpdate, Error> {
        if !Track::valid_identity(&check.connection.provider, upstream_id)
            || (check.linear_scope.is_some()
                && assignee
                    .as_deref()
                    .is_some_and(|id| !Track::valid_identity("linear", id)))
            || assignee.as_deref().is_some_and(|a| !valid_resource_part(a))
            || (check.connection.provider == "jira.data_center"
                && assignee.as_deref().is_some_and(|a| {
                    if check.dc_keyed {
                        !import::data_center::keyed(a)
                    } else {
                        a.starts_with(import::data_center::KEY_PREFIX)
                    }
                }))
        {
            return Err(Error::Invalid("tracker observation"));
        }
        let mut tx = self.pool.begin().await?;
        if let Some(actor) = &assignee {
            lock_mapping(&mut tx, check.connection.id, actor, false).await?;
        }
        let task = lock_task(&mut tx, check.task_id).await?;
        let link: Link = sqlx::query_as(
            "SELECT connection_id,external_item,upstream_id,duplicate_identity,revision,upstream_assignee,suspended
            FROM tracker_links WHERE task_id=$1 FOR UPDATE",
        )
        .bind(task.id)
        .fetch_one(&mut *tx)
        .await?;
        if link.revision != check.revision
            || link.connection_id != check.connection.id
            || check.effect != effect(link.connection_id, link.external_item.clone())
        {
            return Err(Error::Conflict("tracker observation has been superseded"));
        }
        let strict = check.dc_keyed || check.linear_scope.is_some();
        if !allowed_read(&mut tx, task.seat_id, &check.effect, strict).await?
            || (check.linear_scope.is_some()
                && import::linear::binding(&mut tx, check.connection.id).await?
                    != check.linear_scope)
            || (strict
                && (operation(&mut tx, &check.effect).await? != check.connection
                    || !controls(&mut tx)
                        .await?
                        .allows_source(&format!("connection.{}", check.connection.id.simple()))))
        {
            if strict {
                // An in-flight read may outlive its grant. Invalidate the
                // prior successful poll rather than spending its freshness.
                record_failure(
                    &mut tx,
                    task.id,
                    link.revision,
                    TrackerFailure::Unauthorized,
                    None,
                )
                .await?;
                tx.commit().await?;
                return Ok(TrackerUpdate::Held);
            }
            return Err(Error::Denied);
        }
        if let Some(reason) = pin_issue(
            &mut tx,
            task.id,
            &link,
            &check.connection.provider,
            upstream_id,
        )
        .await?
        {
            record_failure(&mut tx, task.id, link.revision, reason, None).await?;
            tx.commit().await?;
            return Ok(TrackerUpdate::Held);
        }
        let (actor, paused): (Uuid, bool) =
            sqlx::query_as("SELECT principal_id,paused FROM seats WHERE id=$1")
                .bind(task.seat_id)
                .fetch_one(&mut *tx)
                .await?;
        let recipient: Option<Uuid> = sqlx::query_scalar(
            "SELECT b.seat_id FROM tracker_assignees b
            JOIN seats s ON s.id=b.seat_id JOIN principals p ON p.id=s.principal_id
            WHERE b.connection_id=$1 AND b.external_actor=$2 AND s.team_id=$3
              AND p.enabled AND s.mode<>'replay'",
        )
        .bind(link.connection_id)
        .bind(&assignee)
        .bind(task.team_id)
        .fetch_optional(&mut *tx)
        .await?;
        let out = if matches!(task.state.as_str(), "done" | "closed" | "canceled")
            || (recipient == Some(task.seat_id) && !link.suspended)
        {
            TrackerUpdate::Observed
        } else {
            let uncertain = unresolved(&mut tx, task.id).await?;
            if uncertain {
                sqlx::query("UPDATE attempts a SET outcome='uncertain' FROM proposals p WHERE a.proposal_id=p.id
                    AND p.task_id=$1 AND a.outcome='dispatching'").bind(task.id).execute(&mut *tx).await?;
                sqlx::query("UPDATE proposals SET state='uncertain' WHERE task_id=$1 AND state='dispatching'")
                    .bind(task.id).execute(&mut *tx).await?;
            }
            let next = match recipient {
                Some(id)
                    if !paused
                        && !uncertain
                        && allowed_read(&mut tx, id, &check.effect, strict).await? =>
                {
                    Some(id)
                }
                _ => None,
            };
            let state = if uncertain {
                "needs_reconciliation"
            } else if next.is_some() {
                "queued"
            } else {
                "waiting"
            };
            if next.is_none()
                && link.suspended
                && task.state == state
                && link.upstream_assignee == assignee
            {
                sqlx::query(
                    "UPDATE tracker_links SET revision=revision+1,synced_at=clock_timestamp(),
                        failures=0,last_failure=NULL,last_failed_at=NULL WHERE task_id=$1",
                )
                .bind(task.id)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                return Ok(TrackerUpdate::Held);
            }
            fence(&mut tx, &task).await?;
            sqlx::query(
                "UPDATE tasks SET seat_id=coalesce($2,seat_id),state=$3,wake_on=NULL,
                revision=revision+1,updated_at=clock_timestamp() WHERE id=$1",
            )
            .bind(task.id)
            .bind(next)
            .bind(state)
            .execute(&mut *tx)
            .await?;
            if let Some(destination) = next {
                // A later poll can withdraw the assignment before it is claimed.
                crate::study::interrupt(&mut tx, destination).await?;
                TrackerUpdate::Transferred
            } else {
                TrackerUpdate::Held
            }
        };
        let suspended = out == TrackerUpdate::Held;
        sqlx::query("UPDATE tracker_links SET upstream_assignee=$2,synced_at=clock_timestamp(),suspended=$3,
            revision=revision+1,failures=0,last_failure=NULL,last_failed_at=NULL WHERE task_id=$1")
            .bind(task.id).bind(&assignee).bind(suspended).execute(&mut *tx).await?;
        if out != TrackerUpdate::Observed || link.upstream_assignee != assignee {
            log(
                &mut tx,
                actor,
                Some(task.id),
                "tracker.assignment_observed",
                json!({"outcome":out,"mapped":recipient.is_some()}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(out)
    }
}
