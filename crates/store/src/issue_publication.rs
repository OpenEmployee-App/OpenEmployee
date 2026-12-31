//! Publishing a task never delegates control of the task to the new issue.
use crate::{
    Error, Human, Store, TaskView,
    admin::comment_binding,
    jobs::{TaskLock, lock_task},
    live::{controls, operation},
    work::{Tx, can_review, current_human, log, set_state},
};
use openemployee_domain::{
    Effect, Grant,
    content::{DetectionMode, filter, filter_sources},
    integrations::Operation,
    presets::{
        issue_comment::PROVIDER,
        issue_create::{self, CAPABILITY, Rule},
        jira_create, linear_create,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

mod jira;
mod linear;
#[cfg(test)]
mod upgrade;
pub(crate) use jira::{outgoing as jira_outgoing, site as jira_site};
pub(crate) use linear::linear_destination;

pub(crate) fn creates(capability: &str) -> bool {
    matches!(
        capability,
        CAPABILITY
            | linear_create::CAPABILITY
            | jira_create::CAPABILITY
            | jira_create::DC_CAPABILITY
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishIssue {
    pub revision: i64,
    pub connection: Uuid,
    pub title: String,
    pub body: String,
}

#[derive(Serialize)]
pub struct IssuePublication {
    pub choices: Vec<Destination>,
    pub published: Option<PublishedIssue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingIssue>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub role_draft: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role_draft_skipped: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, FromRow, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PendingIssue {
    pub id: Uuid,
    pub revision: i64,
    pub digest: String,
}

#[derive(Serialize, PartialEq, Eq)]
pub struct Destination {
    pub connection: Uuid,
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repository: String,
    pub author_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linear: Option<linear_create::Destination>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jira_cloud: Option<jira_create::Destination>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jira_data_center: Option<jira_create::Destination>,
}

#[derive(Serialize, FromRow)]
pub struct PublishedIssue {
    pub connection: Uuid,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repository: String,
    pub number: String,
    pub issue_id: String,
    pub author_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linear: Option<Json<linear_create::Destination>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jira_cloud: Option<Json<jira_create::Destination>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jira_data_center: Option<Json<jira_create::Destination>>,
}

#[derive(FromRow)]
struct Binding {
    connection: Uuid,
    label: String,
    endpoint: String,
    definition: Json<Operation>,
    grant_spec: Json<Grant>,
}

async fn scoped_bindings(
    tx: &mut Tx<'_>,
    seat: Uuid,
    provider: &str,
    capability: &str,
) -> Result<Vec<Binding>, Error> {
    Ok(sqlx::query_as(
        "SELECT c.id AS connection,c.label,c.endpoint,o.definition,g.grant_spec
         FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         JOIN principals agent ON agent.id=s.principal_id AND agent.enabled
         JOIN grants g ON g.seat_id=s.id AND g.revoked_at IS NULL
         JOIN eligible_bindings b ON b.id=g.binding_id AND b.team_id=s.team_id
           AND b.enabled AND b.grant_spec=g.grant_spec
         JOIN connections c ON c.id=b.connection_id AND c.enabled AND c.secret IS NOT NULL
           AND c.team_id=s.team_id
         JOIN operations o ON o.connection_id=c.id AND o.capability=b.capability
         WHERE s.id=$1 AND c.provider=$3 AND b.capability=$2 AND r.pack->'capabilities' ? $2
           AND s.mode IN ('supervised','autonomous') AND (c.tracker_retry_at IS NULL OR c.tracker_retry_at<=clock_timestamp())
         ORDER BY c.label,c.id,g.id FOR SHARE OF g,b,c,o,agent"
    ).bind(seat).bind(capability).bind(provider).fetch_all(&mut **tx).await?)
}

async fn direct_team(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    recovery: bool,
) -> Result<Option<Uuid>, Error> {
    let Some((team,mut input))=sqlx::query_as::<_,(Uuid,Value)>(
        "SELECT s.team_id,jsonb_build_array(t.title,t.input) FROM tasks t JOIN seats s ON s.id=t.seat_id
         JOIN principals h ON h.id=t.requester_id
         WHERE t.id=$1 AND s.id=$2 AND t.parent_id IS NULL
           AND (t.input='{}'::jsonb OR (t.input-'request'='{}'::jsonb AND jsonb_typeof(t.input->'request')='string'))
           AND EXISTS(SELECT FROM intake WHERE task_id=t.id AND provider='direct' AND connection=h.id)
           AND NOT EXISTS(SELECT FROM routed_tasks WHERE task_id=t.id)
           AND NOT EXISTS(SELECT FROM task_reply_routes WHERE task_id=t.id)
           AND ($3 OR (h.enabled AND (h.kind='admin' OR (h.kind='employee'
                AND (s.company_requests OR seat_request_granted(s.id,h.id))))))
         FOR SHARE OF s,t,h"
    ).bind(task).bind(seat).bind(recovery).fetch_optional(&mut **tx).await? else{return Ok(None)};
    let rules = crate::content::current(tx, seat).await?;
    let mut hits = Vec::new();
    if !recovery
        && (!filter(&mut input, "human.request", &rules.rules, &mut hits)
            || hits.iter().any(|h| h.mode == DetectionMode::Redact))
    {
        return Ok(None);
    }
    Ok(Some(team))
}

async fn destinations(
    tx: &mut Tx<'_>,
    seat: Uuid,
    automatic: bool,
) -> Result<Vec<Destination>, Error> {
    let policy = controls(tx).await?;
    if !policy.allows_effect(CAPABILITY) {
        return Ok(Vec::new());
    }
    let bindings: Vec<Binding> = sqlx::query_as(
        "SELECT c.id AS connection,c.label,c.endpoint,o.definition,g.grant_spec
         FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         JOIN principals agent ON agent.id=s.principal_id AND agent.enabled
         JOIN grants g ON g.seat_id=s.id AND g.revoked_at IS NULL
         JOIN eligible_bindings b ON b.id=g.binding_id AND b.team_id=s.team_id
            AND b.enabled AND b.grant_spec=g.grant_spec
         JOIN connections c ON c.id=b.connection_id AND c.enabled AND c.secret IS NOT NULL
            AND (c.team_id IS NULL OR c.team_id=s.team_id)
         JOIN operations o ON o.connection_id=c.id AND o.capability=b.capability
         WHERE s.id=$1 AND c.provider=$2 AND b.capability=$3 AND r.pack->'capabilities' ? $3
           AND s.mode IN ('supervised','autonomous')
         ORDER BY c.label,c.id,g.id FOR SHARE OF g,b,c,o,agent",
    )
    .bind(seat)
    .bind(PROVIDER)
    .bind(CAPABILITY)
    .fetch_all(&mut **tx)
    .await?;
    let now: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    let mut choices = Vec::new();
    let mut ambiguous = std::collections::BTreeSet::new();
    for binding in bindings {
        let grant = &binding.grant_spec;
        if grant.connection != binding.connection
            || !issue_create::valid_grant(PROVIDER, grant)
            || *binding.definition != issue_create::operation()
            || !comment_binding(&binding.endpoint, true, grant)
            || grant.expires_at.is_some_and(|at| at <= now)
            || !policy.allows_source(&format!("connection.{}", binding.connection.simple()))
        {
            continue;
        }
        let choice = Destination {
            connection: binding.connection,
            label: binding.label,
            linear: None,
            jira_cloud: None,
            jira_data_center: None,
            repository: grant.arguments["repository"][0]
                .as_str()
                .ok_or(Error::Denied)?
                .into(),
            author_id: grant.arguments["author_id"][0]
                .as_str()
                .ok_or(Error::Denied)?
                .into(),
        };
        // A submitted connection ID must resolve to exactly one posting account.
        if let Some(previous) = choices.last()
            && previous == &choice
        {
            continue;
        }
        if choices
            .last()
            .is_some_and(|p: &Destination| p.connection == choice.connection)
        {
            ambiguous.insert(choice.connection);
        }
        choices.push(choice);
    }
    if !automatic {
        choices.retain(|c| !ambiguous.contains(&c.connection));
    }
    Ok(choices)
}

async fn eligible(tx: &mut Tx<'_>, task: &TaskLock, provider: &str) -> Result<Option<i64>, Error> {
    if task.state != "queued" || crate::collaboration::unresolved(tx, task.id).await? {
        return Ok(None);
    }
    Ok(sqlx::query_scalar(
        "SELECT s.policy_revision FROM tasks t JOIN seats s ON s.id=t.seat_id
         WHERE t.id=$1 AND t.seat_id=$2 AND NOT s.paused AND NOT s.release_pending
           AND t.parent_id IS NULL AND t.ready_at<=clock_timestamp()
           AND NOT (t.input ?| ARRAY['research_brief','personal_research','reviewed_calculation','knowledge_citations','review_correction'])
           AND (($3='direct' AND EXISTS(SELECT FROM intake i WHERE i.task_id=t.id AND i.provider='direct'))
             OR ($3 IN ('slack','teams') AND EXISTS(
                SELECT FROM task_reply_routes r WHERE r.task_id=t.id AND r.provider=$3)))
           AND NOT EXISTS(SELECT FROM tracker_links l WHERE l.task_id=t.id)
           AND NOT EXISTS(SELECT FROM issue_publications x WHERE x.task_id=t.id AND x.issue_id IS NOT NULL)
           AND NOT EXISTS(SELECT FROM leases l WHERE l.task_id=t.id)
           AND NOT EXISTS(SELECT FROM proposals p WHERE p.task_id=t.id AND p.state IN ('proposed','dispatching','uncertain'))
           AND NOT EXISTS(SELECT FROM task_knowledge_dependencies k WHERE k.task_id=t.id)
           AND NOT EXISTS(SELECT FROM document_reviews d WHERE d.task_id=t.id)
           AND NOT EXISTS(SELECT FROM task_delegations d WHERE d.task_id=t.id)
           AND NOT EXISTS(SELECT FROM development_delivery d WHERE d.task_id=t.id)")
        .bind(task.id).bind(task.seat_id).bind(provider).fetch_optional(&mut **tx).await?)
}

async fn inspect(tx: &mut Tx<'_>, actor: &Human, id: Uuid) -> Result<TaskLock, Error> {
    let kind = current_human(tx, actor).await?;
    let task = lock_task(tx, id).await?;
    if !can_review(tx, actor.id, task.team_id).await?
        || !crate::work::recovery_sources_readable(tx, id, task.seat_id, actor.id).await?
    {
        return Err(Error::NotFound);
    }
    if kind == "admin" {
        log(
            tx,
            actor.id,
            Some(id),
            "admin.issue_publication_inspected",
            json!({}),
        )
        .await?;
    }
    Ok(task)
}

// A withdrawn posting grant can hide the draft. Retain a way to decline
// that exact request without exposing its contents or restoring access.
async fn pending(tx: &mut Tx<'_>, row: &TaskLock) -> Result<Option<PendingIssue>, Error> {
    if row.state != "waiting_approval" {
        return Ok(None);
    }
    Ok(sqlx::query_as(
        "SELECT p.id,p.revision,p.digest FROM issue_publications x
         JOIN proposals p ON p.id=x.proposal_id AND p.task_id=x.task_id
         WHERE x.task_id=$1 AND x.seat_id=$2 AND x.issue_id IS NULL
           AND p.state='proposed' AND p.revision=$3 AND p.effect->>'capability' IN ($4,$5,$6,$7)
           AND NOT EXISTS(SELECT FROM attempts a WHERE a.proposal_id=p.id)
           AND NOT EXISTS(SELECT FROM leases l WHERE l.task_id=p.task_id)
         FOR UPDATE OF p",
    )
    .bind(row.id)
    .bind(row.seat_id)
    .bind(row.revision)
    .bind(CAPABILITY)
    .bind(linear_create::CAPABILITY)
    .bind(jira_create::CAPABILITY)
    .bind(jira_create::DC_CAPABILITY)
    .fetch_optional(&mut **tx)
    .await?)
}

impl Store {
    pub async fn issue_publication(
        &self,
        actor: &Human,
        task: Uuid,
    ) -> Result<IssuePublication, Error> {
        let mut tx = self.pool.begin().await?;
        let row = inspect(&mut tx, actor, task).await?;
        let published = sqlx::query_as(
            "SELECT x.connection_id AS connection,coalesce(p.effect#>>'{arguments,repository}','') AS repository,
                CASE WHEN x.provider='linear' THEN jsonb_build_object(
                   'workspace_id',p.effect#>>'{arguments,workspace_id}','team_id',p.effect#>>'{target,resource}',
                   'author_id',p.effect#>>'{arguments,author_id}','team_key',p.effect#>>'{arguments,team_key}') END AS linear,
                CASE WHEN x.provider='jira.cloud' THEN jsonb_build_object(
                   'cloud_id',p.effect#>>'{arguments,cloud_id}','project_id',p.effect#>>'{target,resource}',
                   'project_key',p.effect#>>'{arguments,project_key}','author_id',p.effect#>>'{arguments,author_id}',
                   'issue_type_id',p.effect#>>'{arguments,issue_type_id}','issue_type',p.effect#>>'{arguments,issue_type}') END AS jira_cloud,
                CASE WHEN x.provider='jira.data_center' THEN jsonb_build_object(
                   'jira_dc_site',p.effect#>>'{arguments,jira_dc_site}','project_id',p.effect#>>'{target,resource}',
                   'project_key',p.effect#>>'{arguments,project_key}','author_id',p.effect#>>'{arguments,author_id}',
                   'issue_type_id',p.effect#>>'{arguments,issue_type_id}','issue_type',p.effect#>>'{arguments,issue_type}') END AS jira_data_center,
                x.issue_number AS number,x.issue_id,p.effect#>>'{arguments,author_id}' AS author_id
             FROM issue_publications x JOIN proposals p ON p.id=x.proposal_id
             WHERE x.task_id=$1 AND x.issue_id IS NOT NULL")
            .bind(task).fetch_optional(&mut *tx).await?;
        let choices = if published.is_none() && eligible(&mut tx, &row, "direct").await?.is_some() {
            manual_destinations(&mut tx, &row).await?
        } else {
            Vec::new()
        };
        let pending = pending(&mut tx, &row).await?;
        let role_draft = if let Some(review) = &pending {
            sqlx::query_scalar("SELECT a.kind='agent' FROM issue_publications x JOIN principals a ON a.id=x.requested_by WHERE x.proposal_id=$1")
                .bind(review.id).fetch_one(&mut *tx).await?
        } else {
            false
        };
        let role_draft_skipped = if pending.is_none() && published.is_none() {
            sqlx::query_scalar(
                "SELECT detail->>'reason' FROM history
                WHERE task_id=$1 AND event='issue.role_draft_skipped' ORDER BY seq DESC LIMIT 1",
            )
            .bind(task)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            None
        };
        tx.commit().await?;
        Ok(IssuePublication {
            choices,
            published,
            pending,
            role_draft,
            role_draft_skipped,
        })
    }

    pub async fn decline_issue(
        &self,
        actor: &Human,
        task: Uuid,
        input: PendingIssue,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let row = inspect(&mut tx, actor, task).await?;
        if pending(&mut tx, &row).await?.as_ref() != Some(&input) {
            return Err(Error::Conflict("this issue is no longer awaiting review"));
        }
        if !can_review(&mut tx, actor.id, row.team_id).await? {
            return Err(Error::NotFound);
        }
        let capability: String = sqlx::query_scalar(
            "UPDATE proposals SET state='rejected' WHERE id=$1 RETURNING effect->>'capability'",
        )
        .bind(input.id)
        .fetch_one(&mut *tx)
        .await?;
        // Invalidate previously composed requests as well as the old decision.
        sqlx::query("UPDATE tasks SET state='queued',revision=revision+1,updated_at=clock_timestamp() WHERE id=$1")
            .bind(task).execute(&mut *tx).await?;
        log(
            &mut tx,
            actor.id,
            Some(task),
            "effect.rejected",
            json!({"proposal_id":input.id,"operation":capability,"reason":"reviewer_declined"}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn propose_issue(
        &self,
        actor: &Human,
        task: Uuid,
        input: PublishIssue,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let row = inspect(&mut tx, actor, task).await?;
        let policy = eligible(&mut tx, &row, "direct")
            .await?
            .filter(|_| row.revision == input.revision)
            .ok_or(Error::Conflict(
                "this task cannot be published at this revision",
            ))?;
        let choice = manual_destinations(&mut tx, &row)
            .await?
            .into_iter()
            .find(|c| c.connection == input.connection)
            .ok_or(Error::Denied)?;
        stage(
            &mut tx,
            &row,
            actor.id,
            choice,
            policy,
            input.title,
            input.body,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn manual_destinations(tx: &mut Tx<'_>, row: &TaskLock) -> Result<Vec<Destination>, Error> {
    let mut choices = destinations(tx, row.seat_id, false).await?;
    choices.extend(
        linear::choices(
            tx,
            row.id,
            row.seat_id,
            linear::Origin::Direct { recovery: false },
        )
        .await?,
    );
    choices.extend(
        jira::choices(
            tx,
            row.id,
            row.seat_id,
            jira::Origin::Direct { recovery: false },
        )
        .await?,
    );
    Ok(choices)
}

async fn stage(
    tx: &mut Tx<'_>,
    row: &TaskLock,
    author: Uuid,
    choice: Destination,
    policy: i64,
    title: String,
    body: String,
) -> Result<(), Error> {
    let task = row.id;
    let id = Uuid::new_v4();
    let (provider, effect) = if let Some(scope) = choice.jira_cloud.or(choice.jira_data_center) {
        (
            scope.site.provider(),
            scope.proposal(id, choice.connection, title, body),
        )
    } else if let Some(scope) = choice.linear {
        (
            linear_create::PROVIDER,
            scope.proposal(choice.connection, title, body),
        )
    } else {
        (
            PROVIDER,
            issue_create::proposal(
                id,
                choice.connection,
                choice.repository,
                choice.author_id,
                title,
                body,
            ),
        )
    };
    let effect = effect.ok_or(Error::Invalid("issue title or body"))?;
    operation(tx, &effect).await?;
    let digest = crate::task_evidence::effect_digest(
        tx,
        task,
        &effect,
        effect.digest(task, row.revision, policy),
    )
    .await?;
    sqlx::query(
        "INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
             VALUES ($1,$2,$3,$4,$5,$6,'proposed')",
    )
    .bind(id)
    .bind(task)
    .bind(row.revision)
    .bind(policy)
    .bind(digest)
    .bind(Json(&effect))
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO issue_publications(proposal_id,task_id,seat_id,requested_by,connection_id,provider)
            VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(id)
    .bind(task)
    .bind(row.seat_id)
    .bind(author)
    .bind(choice.connection)
    .bind(provider)
    .execute(&mut **tx)
    .await?;
    set_state(tx, task, "waiting_approval").await?;
    log(
        tx,
        author,
        Some(task),
        "effect.waiting_approval",
        json!({"proposal_id":id,"operation":effect.capability}),
    )
    .await
}

#[derive(FromRow)]
struct Assignment {
    #[sqlx(flatten)]
    task: TaskLock,
    principal_id: Uuid,
    rule: Json<Rule>,
    channel: Option<String>,
}

// A draft is staged before the executor's first planning pass. Do not let
// that earlier point in time skip the chat source's ordinary restrictions.
async fn chat_allowed(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    provider: &str,
    capability: &str,
) -> Result<bool, Error> {
    let connection = match Store::request_connection_in(tx, task, seat).await {
        Ok(Some(id)) => id,
        Ok(None) | Err(Error::Denied | Error::NotFound) => return Ok(false),
        Err(error) => return Err(error),
    };
    let tag = format!("connection.{}", connection.simple());
    let sources = ["human.request", tag.as_str()];
    let policy = controls(tx).await?;
    if sources.iter().any(|source| !policy.allows_source(source)) {
        return Ok(false);
    }
    let Some(mut input) = sqlx::query_scalar::<_, Value>(
        "SELECT t.input FROM tasks t JOIN task_reply_routes r ON r.task_id=t.id
         JOIN seats s ON s.id=t.seat_id
         JOIN role_versions v ON v.role=s.role AND v.digest=s.role_digest
         WHERE t.id=$1 AND t.seat_id=$2 AND t.revision=1 AND t.parent_id IS NULL
           AND r.provider=$3 AND r.connection_id=$4 AND r.withdrawn_at IS NULL
           AND EXISTS(SELECT FROM intake i WHERE i.task_id=t.id AND i.provider=r.provider
                 AND i.connection=r.connection_id)
           AND v.pack#>>'{issue_publication,mode}' IN ($5,$6)
           AND (v.pack->'issue_publication')->('include_' || r.provider)='true'::jsonb
           AND t.input-'request'=jsonb_build_object('source',r.provider)
           AND jsonb_typeof(t.input->'request')='string'",
    )
    .bind(task)
    .bind(seat)
    .bind(provider)
    .bind(connection)
    .bind(issue_create::draft_mode(capability).ok_or(Error::Denied)?)
    .bind(issue_create::task_mode(capability).ok_or(Error::Denied)?)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(false);
    };
    let rules = crate::content::current(tx, seat).await?;
    let mut hits = Vec::new();
    Ok(
        filter_sources(&mut input, &sources, &rules.rules, &mut hits)
            && !hits.iter().any(|hit| hit.mode == DetectionMode::Redact),
    )
}

// Only the named-assignment and routing entry points call on_assignment
// for direct intake. Never trust a purported source in the request itself.
// GitHub all_tasks already accepts structured input. The newer modes match
// their manual publishers' plain-text limit instead.
async fn ordinary_allowed(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    capability: &str,
) -> Result<bool, Error> {
    let Some(mut fields) = sqlx::query_scalar::<_,Value>(
        "SELECT jsonb_build_array(t.title,t.input)
         FROM tasks t JOIN seats s ON s.id=t.seat_id
         JOIN role_versions v ON v.role=s.role AND v.digest=s.role_digest
         JOIN principals h ON h.id=t.requester_id
         WHERE t.id=$1 AND s.id=$2 AND t.parent_id IS NULL AND t.revision=1
           AND h.enabled AND (h.kind='admin' OR (h.kind='employee'
                AND (s.company_requests OR seat_request_granted(s.id,h.id))))
           AND v.pack#>>'{issue_publication,mode}'=$3
           AND EXISTS(SELECT FROM intake i WHERE i.task_id=t.id AND i.provider='direct' AND i.connection=h.id)
           AND NOT EXISTS(SELECT FROM task_reply_routes r WHERE r.task_id=t.id)
           AND ($3='all_tasks' OR t.input='{}'::jsonb
                OR (t.input-'request'='{}'::jsonb AND jsonb_typeof(t.input->'request')='string'))
           AND (NOT EXISTS(SELECT FROM routed_tasks WHERE task_id=t.id) OR
                (v.pack#>'{issue_publication,include_routed}'='true'::jsonb
                 AND (h.kind='admin' OR EXISTS(SELECT FROM memberships m
                      WHERE m.team_id=s.team_id AND m.principal_id=h.id FOR SHARE))
                 AND EXISTS(SELECT FROM routed_tasks r
                   JOIN current_queue_members q ON q.queue_id=r.queue_id AND q.seat_id=r.assigned_to
                   JOIN queue_members enrollment ON enrollment.seat_id=q.seat_id AND enrollment.queue_id=q.queue_id
                   WHERE r.task_id=t.id AND r.assigned_to=s.id AND q.team_id=s.team_id FOR SHARE OF enrollment)))
         FOR SHARE OF t,s,h"
    ).bind(task).bind(seat).bind(issue_create::task_mode(capability).ok_or(Error::Denied)?)
        .fetch_optional(&mut **tx).await? else {return Ok(false);};
    if !controls(tx).await?.allows_source("human.request") {
        return Ok(false);
    }
    let rules = crate::content::current(tx, seat).await?;
    let mut hits = Vec::new();
    Ok(
        filter(&mut fields, "human.request", &rules.rules, &mut hits)
            && !hits.iter().any(|h| h.mode == DetectionMode::Redact),
    )
}

/// Only new named, queue and verified chat assignments call this. Intake already
/// holds a shared seat lock; upgrading it would deadlock concurrent requests.
pub(crate) async fn on_assignment(tx: &mut Tx<'_>, task: &mut TaskView) -> Result<(), Error> {
    let Some(row) = sqlx::query_as::<_, Assignment>(
        "SELECT t.id,t.seat_id,s.team_id,t.requester_id,t.revision,t.state,
                s.principal_id,r.pack->'issue_publication' AS rule,reply.provider AS channel
         FROM tasks t JOIN seats s ON s.id=t.seat_id
         JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         LEFT JOIN task_reply_routes reply ON reply.task_id=t.id
         WHERE t.id=$1 AND t.seat_id=$2 AND t.revision=1 AND t.state='queued'
           AND r.pack#>>'{issue_publication,mode}' IN ('all_tasks','linear_chat','jira_cloud_chat','jira_data_center_chat',
                 'linear_tasks','jira_cloud_tasks','jira_data_center_tasks')",
    )
    .bind(task.id)
    .bind(task.seat_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(());
    };
    let Some(capability) = row.rule.capability() else {
        return Ok(());
    };
    let (public_title, public_body, direct, include_routed, include_slack, include_teams) =
        match row.rule.0 {
            Rule::AllTasks {
                public_title,
                public_body,
                include_routed,
                include_slack,
                include_teams,
            } => (
                public_title,
                public_body,
                true,
                include_routed,
                include_slack,
                include_teams,
            ),
            Rule::LinearChat(draft)
            | Rule::JiraCloudChat(draft)
            | Rule::JiraDataCenterChat(draft) => (
                draft.public_title,
                draft.public_body,
                false,
                false,
                draft.include_slack,
                draft.include_teams,
            ),
            Rule::LinearTasks(draft)
            | Rule::JiraCloudTasks(draft)
            | Rule::JiraDataCenterTasks(draft) => (
                draft.public_title,
                draft.public_body,
                true,
                draft.include_routed,
                draft.include_slack,
                draft.include_teams,
            ),
            Rule::Selective {} => return Ok(()),
        };
    let provider = match row.channel.as_deref() {
        Some("slack") if include_slack => "slack",
        Some("teams") if include_teams => "teams",
        None if direct => "direct",
        _ => return Ok(()),
    };
    // Only roles that request drafts need publication records. Older queues
    // predate that table. Check origin against the committed intake metadata,
    // never the requester's input.
    let allowed: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM issue_publications WHERE task_id=$1)
           AND ($2 OR NOT EXISTS(SELECT FROM routed_tasks WHERE task_id=$1))",
    )
    .bind(task.id)
    .bind(include_routed)
    .fetch_one(&mut **tx)
    .await?;
    if !allowed {
        return Ok(());
    }
    let reason = if let Some(policy) = eligible(tx, &row.task, provider).await?
        && (if provider == "direct" {
            ordinary_allowed(tx, task.id, task.seat_id, capability).await?
        } else {
            chat_allowed(tx, task.id, task.seat_id, provider, capability).await?
        }) {
        let mut choices = if jira_create::provider(capability).is_some() {
            jira::choices(
                tx,
                task.id,
                task.seat_id,
                jira::Origin::Role {
                    capability,
                    recovery: false,
                },
            )
            .await?
        } else if capability == linear_create::CAPABILITY {
            linear::choices(
                tx,
                task.id,
                task.seat_id,
                linear::Origin::Role {
                    team: row.task.team_id,
                },
            )
            .await?
        } else {
            destinations(tx, task.seat_id, true).await?
        };
        match choices.len() {
            0 => "no_destination",
            1 => {
                stage(
                    tx,
                    &row.task,
                    row.principal_id,
                    choices.remove(0),
                    policy,
                    public_title,
                    public_body,
                )
                .await?;
                (task.state, task.updated_at) =
                    sqlx::query_as("SELECT state,updated_at FROM tasks WHERE id=$1")
                        .bind(task.id)
                        .fetch_one(&mut **tx)
                        .await?;
                return Ok(());
            }
            _ => "ambiguous_destination",
        }
    } else {
        "ineligible"
    };
    log(
        tx,
        row.principal_id,
        Some(task.id),
        "issue.role_draft_skipped",
        json!({"reason":reason}),
    )
    .await
}

// Only explicit selection or a published role can create a matching row.
// A model, handoff or stale task cannot invent one.
pub(crate) async fn check(
    tx: &mut Tx<'_>,
    seat: Uuid,
    task: Uuid,
    effect: &Effect,
) -> Result<(), Error> {
    if !creates(&effect.capability) {
        return Ok(());
    }
    let (id,digest,revision,policy,automatic,channel):(Uuid,String,i64,i64,bool,Option<String>) = sqlx::query_as(
        "SELECT p.id,p.digest,p.revision,p.policy_revision,x.requested_by=s.principal_id AND p.state<>'uncertain',
                CASE WHEN p.state<>'uncertain' THEN
                  (SELECT r.provider FROM task_reply_routes r WHERE r.task_id=t.id)
                END
         FROM issue_publications x JOIN proposals p ON p.id=x.proposal_id AND p.task_id=x.task_id
         JOIN tasks t ON t.id=p.task_id AND t.revision=p.revision AND t.seat_id=x.seat_id
         JOIN seats s ON s.id=t.seat_id
         WHERE x.task_id=$1 AND x.seat_id=$2 AND x.connection_id=$3 AND x.issue_id IS NULL
           AND p.effect=$4 AND p.state IN ('proposed','dispatching','uncertain')
           AND (p.state='uncertain' OR
               (NOT s.paused AND NOT s.release_pending AND p.policy_revision=s.policy_revision
                AND (EXISTS(SELECT FROM intake i WHERE i.task_id=t.id AND i.provider='direct')
                     OR EXISTS(SELECT FROM task_reply_routes r WHERE r.task_id=t.id
                               AND r.provider IN ('slack','teams')))))
           AND NOT EXISTS(SELECT FROM tracker_links l WHERE l.task_id=t.id)
           AND NOT EXISTS(SELECT FROM issue_publications y WHERE y.task_id=t.id AND y.issue_id IS NOT NULL)
           AND NOT EXISTS(SELECT FROM task_knowledge_dependencies k WHERE k.task_id=t.id)
         FOR SHARE OF x,p,t,s")
        .bind(task).bind(seat).bind(effect.target.connection).bind(Json(effect))
        .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    // Recovery can still read back an uncertain write; it cannot resend it.
    if let Some(provider) = channel {
        if !automatic || !chat_allowed(tx, task, seat, &provider, &effect.capability).await? {
            return Err(Error::Denied);
        }
    } else if automatic && !ordinary_allowed(tx, task, seat, &effect.capability).await? {
        return Err(Error::Denied);
    }
    // Staging binds the source and resolved destination for chat assignments.
    // Recompute that same binding for review, dispatch and read-only recovery.
    let expected = crate::task_evidence::effect_digest(
        tx,
        task,
        effect,
        effect.digest(task, revision, policy),
    )
    .await?;
    if digest != expected {
        return Err(Error::Denied);
    }
    if jira_create::provider(&effect.capability).is_some() {
        if effect.arguments.get("label") != Some(&json!(jira_create::label(id))) {
            return Err(Error::Denied);
        }
        return jira::check(tx, task, seat, effect).await;
    }
    if effect.capability == linear_create::CAPABILITY {
        return linear::check(tx, task, seat, effect).await;
    }
    let choices = destinations(tx, seat, automatic).await?;
    if !issue_create::valid(effect, id)
        || (automatic && choices.len() != 1)
        || !choices.iter().any(|d| {
            d.connection == effect.target.connection
                && effect.arguments["repository"] == d.repository
                && effect.arguments["author_id"] == d.author_id
        })
    {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) async fn reserved(tx: &mut Tx<'_>, task: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM issue_publications x JOIN proposals p ON p.id=x.proposal_id
         WHERE x.task_id=$1 AND (x.issue_id IS NOT NULL OR p.state IN ('proposed','dispatching','uncertain')))")
        .bind(task).fetch_one(&mut **tx).await?)
}

// Two different tasks can race to record the same issue. Serialize just the
// local address claim, never a provider call, with the inbound tracker path.
pub(crate) async fn claim_address(
    tx: &mut Tx<'_>,
    connection: Uuid,
    number: &str,
) -> Result<(), Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("github.issue:{connection}:{number}"))
        .execute(&mut **tx)
        .await?;
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM issue_publications WHERE connection_id=$1 AND issue_number=$2)
         OR EXISTS(SELECT FROM tracker_links WHERE connection_id=$1 AND external_item=$2)",
    )
    .bind(connection)
    .bind(number)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(Error::Conflict("the issue already belongs to another task"));
    }
    Ok(())
}

// A create whose reply was lost may already exist at any issue number.
// Wait for reconciliation before accepting a new assignment source.
pub(crate) async fn unsettled(tx: &mut Tx<'_>, connection: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM issue_publications i JOIN proposals p ON p.id=i.proposal_id
         WHERE i.connection_id=$1 AND p.state IN ('dispatching','uncertain'))",
    )
    .bind(connection)
    .fetch_one(&mut **tx)
    .await?)
}

// The first poll of a manual link may discover that the issue moved.
// Serialize it with receipt persistence, even when the addresses differ.
pub(crate) async fn published_identity(
    tx: &mut Tx<'_>,
    connection: Uuid,
    issue_id: &str,
) -> Result<bool, Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("github.issue.id:{connection}:{issue_id}"))
        .execute(&mut **tx)
        .await?;
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM issue_publications WHERE connection_id=$1 AND issue_id=$2)",
    )
    .bind(connection)
    .bind(issue_id)
    .fetch_one(&mut **tx)
    .await?)
}

pub(crate) async fn claim_identity(
    tx: &mut Tx<'_>,
    connection: Uuid,
    issue_id: &str,
) -> Result<(), Error> {
    if published_identity(tx, connection, issue_id).await?
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM tracker_links WHERE connection_id=$1 AND upstream_id=$2)",
        )
        .bind(connection)
        .bind(issue_id)
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Conflict("the issue already belongs to another task"));
    }
    Ok(())
}

// A second reader for the same workspace can see an issue before the
// publisher has read it back. Its client-chosen UUID is already reserved.
pub(crate) async fn linear_publication(
    tx: &mut Tx<'_>,
    connection: Uuid,
    issue: &str,
) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
          SELECT FROM issue_publications x JOIN proposals p ON p.id=x.proposal_id
          LEFT JOIN linear_assignment_scopes r ON r.connection_id=$1
          WHERE x.provider='linear'
            AND (x.connection_id=$1 OR r.workspace_id::text=p.effect#>>'{arguments,workspace_id}')
            AND (x.issue_id=$2 OR (p.state IN ('proposed','dispatching','uncertain')
                 AND p.effect#>>'{arguments,issue_id}'=$2)))",
    )
    .bind(connection)
    .bind(issue)
    .fetch_one(&mut **tx)
    .await?)
}

pub(crate) async fn confirm(
    tx: &mut Tx<'_>,
    permit: &crate::LivePermit,
    task: Uuid,
    evidence: &Value,
) -> Result<(), Error> {
    let effect = permit.effect();
    if !creates(&effect.capability) {
        return Ok(());
    }
    let number = evidence["number"].as_str().ok_or(Error::Denied)?;
    let issue_id = evidence["issue_id"].as_str().ok_or(Error::Denied)?;
    claim_address(tx, effect.target.connection, number).await?;
    claim_identity(tx, effect.target.connection, issue_id).await?;
    let changed = sqlx::query(
        "UPDATE issue_publications x SET issue_number=$3,issue_id=$4
         FROM attempts a JOIN proposals p ON p.id=a.proposal_id
         WHERE a.id=$1 AND x.proposal_id=a.proposal_id AND x.task_id=p.task_id
           AND x.task_id=$2 AND x.seat_id=a.seat_id AND x.connection_id=a.connection
           AND x.issue_id IS NULL AND p.effect=$5
           AND NOT EXISTS(SELECT FROM tracker_links l WHERE l.task_id=$2
              OR (l.connection_id=x.connection_id AND l.upstream_id=$4))",
    )
    .bind(permit.id())
    .bind(task)
    .bind(number)
    .bind(issue_id)
    .bind(Json(effect))
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(Error::Conflict("issue publication could not be confirmed"));
    }
    Ok(())
}
