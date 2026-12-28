//! A reviewer can accept an existing assigned issue. Only their own words
//! enter the task; issue text must be read again as ordinary source evidence.
use super::{Track, effect};
use crate::{
    Error, Human, OperationAccess, Store, checked_endpoint, issue_publication,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use openemployee_domain::{
    Effect, canonical_json,
    presets::{Preset, github, issue_comment},
    sha256, valid_resource_part,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

pub mod data_center;
pub mod linear;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub seat_id: Uuid,
    pub connection: Uuid,
    pub number: String,
    pub title: String,
    pub instructions: String,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Preview { draft: Draft },
    Confirm { review: Uuid, digest: String },
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Review {
        review: Uuid,
        digest: String,
        expires_at: DateTime<Utc>,
        draft: Box<Draft>,
        #[serde(flatten)]
        source: Box<Source>,
        issue_id: String,
        assignee: String,
        worker: String,
    },
    Imported {
        task_id: Uuid,
    },
}

#[derive(FromRow, Serialize, PartialEq)]
struct Worker {
    name: String,
    policy_revision: i64,
    role_digest: String,
    team_id: Uuid,
    mode: String,
}

pub struct Check {
    reviewer: Uuid,
    draft: Draft,
    review: Option<(Uuid, String)>,
    worker: Worker,
    source: Source,
    connection: OperationAccess,
    effect: Effect,
}

impl Check {
    pub fn linear_scope(&self) -> Option<&linear::Scope> {
        if let Source::Linear { linear } = &self.source {
            Some(linear)
        } else {
            None
        }
    }
    pub fn read(&self) -> (&OperationAccess, &Effect) {
        (&self.connection, &self.effect)
    }
}

pub enum Start {
    Read(Box<Check>),
    Imported(Uuid),
}

/// The broker supplies only assignment metadata and a digest of the issue
/// version. Bodies, account details and other provider data are not stored.
pub struct Observation {
    pub issue_id: String,
    pub assignee: String,
    pub version: String,
}

const STALE: Error = Error::Conflict("The issue or review changed. Review the assignment again.");

// Keep the GitHub response and outstanding review digests compatible.
#[derive(PartialEq, Serialize)]
#[serde(untagged)]
pub enum Source {
    Github {
        repository: String,
    },
    JiraCloud {
        jira_cloud_id: Uuid,
        project: String,
    },
    JiraDataCenter {
        jira_dc_site: String,
        project: String,
    },
    Linear {
        linear: linear::Scope,
    },
}

fn valid_prefix(project: &str) -> bool {
    (2..=10).contains(&project.len())
        && project.as_bytes()[0].is_ascii_uppercase()
        && project
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

fn issue_prefix(key: &str) -> Option<&str> {
    let (project, number) = key.split_once('-')?;
    (valid_prefix(project) && Track::valid_identity("jira.cloud", number)).then_some(project)
}

pub(crate) fn jira_cloud_id(endpoint: &str) -> Option<Uuid> {
    let url = checked_endpoint(endpoint).ok()?;
    let path = url.path().strip_suffix('/').unwrap_or(url.path());
    let id = path.strip_prefix("/ex/jira/")?;
    let cloud = Uuid::parse_str(id).ok()?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    (!cloud.is_nil()
        && cloud.to_string() == id
        && (local || (url.host_str() == Some("api.atlassian.com") && url.port().is_none()))
        && endpoint.strip_suffix('/').unwrap_or(endpoint)
            == format!("{}{path}", url.origin().ascii_serialization()))
    .then_some(cloud)
}

fn source(
    provider: &str,
    endpoint: &str,
    number: &str,
    binding: Option<linear::Scope>,
) -> Option<Source> {
    let url = checked_endpoint(endpoint).ok()?;
    match provider {
        issue_comment::PROVIDER if github::pull_number(number).is_some() => {
            let repository = github::repository(url.path())?;
            crate::admin::comment_repository(endpoint, Some(repository)).then(|| Source::Github {
                repository: repository.to_owned(),
            })
        }
        "jira.cloud" => {
            let project = issue_prefix(number)?;
            let cloud = jira_cloud_id(endpoint)?;
            Some(Source::JiraCloud {
                jira_cloud_id: cloud,
                project: project.into(),
            })
        }
        "jira.data_center" => Some(Source::JiraDataCenter {
            jira_dc_site: data_center::site(endpoint)?,
            project: issue_prefix(number)?.to_owned(),
        }),
        "linear" if linear::endpoint(endpoint) => binding
            .filter(|s| s.allows(number))
            .map(|linear| Source::Linear { linear }),
        _ => None,
    }
}

async fn eligible_worker(
    tx: &mut Tx<'_>,
    human: &Human,
    seat: Uuid,
) -> Result<Option<Worker>, Error> {
    let kind = current_human(tx, human).await?;
    Ok(sqlx::query_as(
        "SELECT s.name,s.team_id,s.policy_revision,s.role_digest,s.mode
         FROM seats s JOIN principals p ON p.id=s.principal_id
         WHERE s.id=$1 AND p.enabled AND s.mode<>'replay' AND NOT s.paused AND NOT s.release_pending
           AND ($2='admin' OR ((s.company_requests OR seat_request_granted(s.id,$3))
             AND EXISTS (SELECT FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=$3
                         AND m.role IN ('owner','reviewer') FOR SHARE OF m)))
         FOR SHARE OF s,p",
    )
    .bind(seat)
    .bind(kind)
    .bind(human.id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn authorize(
    tx: &mut Tx<'_>,
    human: &Human,
    draft: &Draft,
) -> Result<(Worker, OperationAccess, Source), Error> {
    let worker = eligible_worker(tx, human, draft.seat_id)
        .await?
        .ok_or(Error::Denied)?;
    let read = effect(draft.connection, draft.number.clone());
    let access = super::operation(tx, &read).await?;
    let binding = if access.provider == "linear" {
        linear::binding(tx, access.id).await?
    } else {
        None
    };
    let scope =
        source(&access.provider, &access.endpoint, &draft.number, binding).ok_or(Error::Denied)?;
    let preset = match &scope {
        Source::Github { .. } => Preset::GithubIssues,
        Source::JiraCloud { .. } if access.configured() => Preset::JiraCloud,
        Source::JiraDataCenter { .. } if access.configured() => Preset::JiraDataCenter,
        Source::Linear { linear } if access.configured() && linear.local_team == worker.team_id => {
            Preset::Linear
        }
        _ => return Err(Error::Denied),
    };
    if *access.operation != preset.operations()[0]
        || !super::controls(tx)
            .await?
            .allows_source(&format!("connection.{}", access.id.simple()))
        || !super::allowed_read(tx, draft.seat_id, &read, true).await?
        || !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM tracker_assignees WHERE connection_id=$1 AND seat_id=$2
                AND (NOT $4 OR (external_actor ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                   AND external_actor <> '00000000-0000-0000-0000-000000000000'))
                AND (NOT $3 OR (external_actor ~ '^jira-key:[A-Za-z0-9_.@-]{1,128}$'
                                AND external_actor NOT IN ('jira-key:.','jira-key:..'))))",
        )
        .bind(draft.connection)
        .bind(draft.seat_id)
        .bind(matches!(&scope, Source::JiraDataCenter { .. }))
        .bind(matches!(&scope, Source::Linear { .. }))
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Denied);
    }
    ready(tx, draft.connection).await?;
    Ok((worker, access, scope))
}

async fn ready(tx: &mut Tx<'_>, id: Uuid) -> Result<(), Error> {
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM connections WHERE id=$1 AND tracker_retry_at>clock_timestamp())",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(Error::Conflict("The tracker is waiting before retrying."));
    }
    Ok(())
}

#[derive(Serialize)]
pub struct Choice {
    connection: Uuid,
    label: String,
    #[serde(flatten)]
    source: Source,
    number: String,
}

#[derive(FromRow)]
struct Candidate {
    id: Uuid,
    label: String,
    endpoint: String,
    provider: String,
    number: String,
    linear: Option<Json<linear::Scope>>,
}

#[derive(FromRow)]
struct Review {
    draft: Option<Json<Draft>>,
    task_id: Option<Uuid>,
}

async fn review(tx: &mut Tx<'_>, actor: Uuid, id: Uuid, digest: &str) -> Result<Review, Error> {
    sqlx::query_as(
        "SELECT draft,task_id FROM issue_import_reviews WHERE id=$1 AND reviewer_id=$2
           AND digest=$3 AND (task_id IS NOT NULL OR expires_at>clock_timestamp()) FOR UPDATE",
    )
    .bind(id)
    .bind(actor)
    .bind(digest)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(STALE)
}

fn valid_draft(draft: &Draft) -> bool {
    (github::pull_number(&draft.number).is_some() || issue_prefix(&draft.number).is_some())
        && draft.title.len() <= 220
        && !draft.title.trim().is_empty()
        && !draft.title.chars().any(char::is_control)
        && draft.instructions.len() <= 4096
        && !draft.instructions.trim().is_empty()
        && !draft
            .instructions
            .chars()
            .any(|c| c.is_control() && c != '\n')
}

// A manual link by numeric ID may not have been polled yet. Serialize it
// with the import by key, before either path examines existing links.
pub(super) async fn lock_external_id(
    tx: &mut Tx<'_>,
    provider: &str,
    connection: Uuid,
    id: &str,
) -> Result<(), Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("{provider}.issue.id:{connection}:{id}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

impl Store {
    /// A reviewer may never return. Drop abandoned drafts in small batches
    /// without waiting for an in-flight confirmation or deleting its receipt.
    pub(crate) async fn expire_issue_import_reviews(&self) -> Result<(), Error> {
        sqlx::query(
            "DELETE FROM issue_import_reviews WHERE id IN (
                SELECT id FROM issue_import_reviews
                WHERE task_id IS NULL AND expires_at<=statement_timestamp()
                ORDER BY expires_at,id FOR UPDATE SKIP LOCKED LIMIT 256
            )",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Only show explicitly bound addresses. Loading a local assignment
    /// form must not send the employee's credential to any tracker.
    pub async fn issue_import_choices(
        &self,
        human: &Human,
        seat: Uuid,
    ) -> Result<Vec<Choice>, Error> {
        let mut tx = self.pool.begin().await?;
        if eligible_worker(&mut tx, human, seat).await?.is_none() {
            return Ok(Vec::new());
        }
        let rules = crate::live::controls(&mut tx).await?;
        if !rules.allows_effect(super::CAP) || rules.require_review.contains(super::CAP) {
            return Ok(Vec::new());
        }
        let candidates: Vec<Candidate> = sqlx::query_as(
            "SELECT DISTINCT c.id,c.label,c.endpoint,c.provider,g.grant_spec->>'resource' AS number,
                    CASE WHEN x.connection_id IS NOT NULL THEN jsonb_build_object('local_team',x.local_team,
                        'workspace_id',x.workspace_id,'reader_id',x.reader_id,'team_id',x.team_id,'team_key',x.team_key) END AS linear
             FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
             JOIN grants g ON g.seat_id=s.id
             JOIN eligible_bindings b ON b.id=g.binding_id AND b.team_id=s.team_id
             JOIN connections c ON c.id=b.connection_id
             JOIN operations o ON o.connection_id=c.id AND o.capability=$2
             LEFT JOIN linear_assignment_scopes x ON x.connection_id=c.id AND x.local_team=c.team_id AND x.retired_at IS NULL
             WHERE s.id=$1 AND c.enabled AND b.enabled AND g.revoked_at IS NULL
               AND (c.team_id IS NULL OR c.team_id=s.team_id)
               AND (c.tracker_retry_at IS NULL OR c.tracker_retry_at<=clock_timestamp())
               AND ((c.provider=$3 AND o.definition=$4)
                    OR (c.provider='jira.cloud' AND c.secret IS NOT NULL AND o.definition=$5)
                    OR (c.provider='jira.data_center' AND c.secret IS NOT NULL AND o.definition=$6)
                    OR (c.provider='linear' AND c.secret IS NOT NULL AND o.definition=$7 AND x.connection_id IS NOT NULL))
               AND r.pack->'capabilities' ? $2 AND g.grant_spec->>'capability'=$2
               AND EXISTS(SELECT FROM tracker_assignees a WHERE a.connection_id=c.id AND a.seat_id=s.id
                  AND (c.provider<>'linear' OR (a.external_actor ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                       AND a.external_actor <> '00000000-0000-0000-0000-000000000000'))
                  AND (c.provider<>'jira.data_center' OR
                       (a.external_actor ~ '^jira-key:[A-Za-z0-9_.@-]{1,128}$'
                        AND a.external_actor NOT IN ('jira-key:.','jira-key:..'))))
               AND NOT EXISTS(SELECT FROM tracker_links l
                   WHERE l.connection_id=c.id AND l.external_item=g.grant_spec->>'resource')
               AND NOT EXISTS(SELECT FROM issue_publications i JOIN proposals p ON p.id=i.proposal_id
                   WHERE i.connection_id=c.id AND (i.issue_number=g.grant_spec->>'resource'
                      OR p.state IN ('dispatching','uncertain')))
             ORDER BY c.label,c.id,number LIMIT 128",
        )
        .bind(seat)
        .bind(super::CAP)
        .bind(issue_comment::PROVIDER)
        .bind(Json(&Preset::GithubIssues.operations()[0]))
        .bind(Json(&Preset::JiraCloud.operations()[0]))
        .bind(Json(&Preset::JiraDataCenter.operations()[0]))
        .bind(Json(&Preset::Linear.operations()[0]))
        .fetch_all(&mut *tx)
        .await?;
        let grants = crate::live::grants_for(&mut tx, seat).await?;
        let now = Utc::now();
        let mut choices = Vec::new();
        for Candidate {
            id: connection,
            label,
            endpoint,
            provider,
            number,
            linear,
        } in candidates
        {
            let read = effect(connection, number.clone());
            let Some(source) = source(&provider, &endpoint, &number, linear.map(|v| v.0)) else {
                continue;
            };
            if rules.allows_source(&format!("connection.{}", connection.simple()))
                && super::matches_grants(&grants, &read, now)
                && grants
                    .iter()
                    .any(|g| !g.include_children && g.matches(&read, now))
            {
                choices.push(Choice {
                    connection,
                    label,
                    source,
                    number,
                });
            }
        }
        if !choices.is_empty() {
            log(
                &mut tx,
                human.id,
                None,
                "tracker.import_choices_inspected",
                json!({"seat_id":seat}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(choices)
    }

    pub async fn issue_import_failed(
        &self,
        check: Check,
        failure: super::TrackerFailure,
        retry: Option<i32>,
    ) -> Result<(), Error> {
        self.delay_issue_reads(check.connection.id, failure, retry)
            .await
    }

    async fn delay_issue_reads(
        &self,
        id: Uuid,
        failure: super::TrackerFailure,
        retry: Option<i32>,
    ) -> Result<(), Error> {
        let delay = retry.unwrap_or(0).clamp(0, 86_400);
        if matches!(failure, super::TrackerFailure::Throttled)
            || (matches!(failure, super::TrackerFailure::Unavailable) && delay > 0)
        {
            sqlx::query(
                "UPDATE connections SET tracker_retry_at=greatest(tracker_retry_at,
                    clock_timestamp()+make_interval(secs=>$2::integer)) WHERE id=$1",
            )
            .bind(id)
            .bind(delay.max(30))
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    pub async fn start_issue_import(
        &self,
        human: &Human,
        request: Request,
    ) -> Result<Start, Error> {
        let mut tx = self.pool.begin().await?;
        let (draft, pending) = match request {
            Request::Preview { draft } => (draft, None),
            Request::Confirm { review: id, digest } => {
                current_human(&mut tx, human).await?;
                let row = review(&mut tx, human.id, id, &digest).await?;
                if let Some(task) = row.task_id {
                    return Ok(Start::Imported(task));
                }
                (row.draft.ok_or(STALE)?.0, Some((id, digest)))
            }
        };
        if !valid_draft(&draft) {
            return Err(Error::Invalid("issue import draft"));
        }
        let (worker, connection, source) = authorize(&mut tx, human, &draft).await?;
        let effect = effect(draft.connection, draft.number.clone());
        log(
            &mut tx,
            human.id,
            None,
            "tracker.import_read_requested",
            json!({"seat_id": draft.seat_id, "connection_id": draft.connection, "number": draft.number}),
        )
        .await?;
        tx.commit().await?;
        Ok(Start::Read(Box::new(Check {
            reviewer: human.id,
            draft,
            review: pending,
            worker,
            source,
            connection,
            effect,
        })))
    }

    /// No database locks span the read. Check the session, mapping, exact
    /// grant and operation again, then serialize with local publication.
    pub async fn finish_issue_import(
        &self,
        human: &Human,
        check: Check,
        observation: Observation,
    ) -> Result<Outcome, Error> {
        let Observation {
            issue_id,
            assignee,
            version,
        } = observation;
        if check.reviewer != human.id
            || !Track::valid_identity(&check.connection.provider, &issue_id)
            || !valid_resource_part(&assignee)
            || (check.connection.provider == "jira.data_center" && !data_center::keyed(&assignee))
            || (check.connection.provider == "linear"
                && !Track::valid_identity("linear", &assignee))
            || version.len() != 64
            || !version.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Denied);
        }
        let draft = check.draft;
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        if let Some((id, digest)) = &check.review
            && let Some(task_id) = review(&mut tx, human.id, *id, digest).await?.task_id
        {
            return Ok(Outcome::Imported { task_id });
        }
        let (worker, access, source) = authorize(&mut tx, human, &draft).await?;
        if worker != check.worker || access != check.connection || source != check.source {
            return Err(STALE);
        }
        let mapped: Option<Uuid> = sqlx::query_scalar(
            "SELECT seat_id FROM tracker_assignees WHERE connection_id=$1 AND external_actor=$2 FOR SHARE",
        )
        .bind(draft.connection)
        .bind(&assignee)
        .fetch_optional(&mut *tx)
        .await?;
        if mapped != Some(draft.seat_id) {
            return Err(STALE);
        }
        let (schema, scope) = match &source {
            Source::Github { repository } => ("github.issue.import.v1", json!(repository)),
            Source::JiraCloud { .. } => ("jira.cloud.issue.import.v1", json!(&source)),
            Source::JiraDataCenter { .. } => ("jira.data_center.issue.import.v1", json!(&source)),
            Source::Linear { .. } => ("linear.issue.import.v1", json!(&source)),
        };
        let digest = sha256(&canonical_json(&json!([
            schema, human.id, draft, worker, scope, issue_id, assignee, version
        ])));
        if check.review.as_ref().is_some_and(|(_, old)| *old != digest) {
            return Err(STALE);
        }
        if matches!(
            &source,
            Source::JiraCloud { .. } | Source::JiraDataCenter { .. } | Source::Linear { .. }
        ) {
            lock_external_id(&mut tx, &access.provider, draft.connection, &issue_id).await?;
            if matches!(access.provider.as_str(), "jira.cloud" | "jira.data_center")
                && issue_publication::jira_outgoing(
                    &mut tx,
                    draft.connection,
                    &draft.number,
                    Some(&issue_id),
                )
                .await?
            {
                return Err(Error::Conflict(
                    "Check the outgoing Jira publication before importing.",
                ));
            }
            if access.provider == "linear"
                && issue_publication::linear_publication(&mut tx, draft.connection, &issue_id)
                    .await?
            {
                return Err(Error::Conflict(
                    "The issue belongs to an outgoing publication.",
                ));
            }
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM tracker_links WHERE connection_id=$1
                   AND (external_item IN ($2,$3) OR upstream_id=$3))",
            )
            .bind(draft.connection)
            .bind(&draft.number)
            .bind(&issue_id)
            .fetch_one(&mut *tx)
            .await?
            {
                return Err(Error::Conflict(
                    "The issue is already linked to another task.",
                ));
            }
        } else {
            issue_publication::claim_address(&mut tx, draft.connection, &draft.number).await?;
            issue_publication::claim_identity(&mut tx, draft.connection, &issue_id).await?;
            if issue_publication::unsettled(&mut tx, draft.connection).await? {
                return Err(Error::Conflict(
                    "Check the pending GitHub publication before importing.",
                ));
            }
        }
        let Some((id, _)) = check.review else {
            Self::lock_intake(&mut tx, human, "tracker-issue-previews").await?;
            sqlx::query(
                "DELETE FROM issue_import_reviews WHERE id IN (SELECT id FROM issue_import_reviews
                   WHERE reviewer_id=$1 AND task_id IS NULL AND expires_at<=clock_timestamp()
                   FOR UPDATE SKIP LOCKED)",
            )
            .bind(human.id)
            .execute(&mut *tx)
            .await?;
            let review = Uuid::new_v4();
            let expires_at = sqlx::query_scalar(
                "INSERT INTO issue_import_reviews(id,reviewer_id,digest,draft)
                 SELECT $1,$2,$3,$4 WHERE
                  (SELECT count(*) FROM issue_import_reviews WHERE reviewer_id=$2 AND task_id IS NULL)<32
                 RETURNING expires_at",
            )
            .bind(review)
            .bind(human.id)
            .bind(&digest)
            .bind(Json(&draft))
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("Too many open reviews. Try again in ten minutes."))?;
            tx.commit().await?;
            return Ok(Outcome::Review {
                review,
                digest,
                expires_at,
                draft: Box::new(draft),
                source: Box::new(source),
                issue_id,
                assignee,
                worker: worker.name,
            });
        };
        // This is a human assignment, but never a new publication. Only
        // submit(), the separate direct assignment entry point, drafts issues.
        let intake = match &source {
            Source::Github { .. } => format!("github-issue-{id}"),
            Source::JiraCloud { .. } => format!("jira-cloud-issue-{id}"),
            Source::JiraDataCenter { .. } => format!("jira-dc-issue-{id}"),
            Source::Linear { .. } => format!("linear-issue-{id}"),
        };
        let (task, created) = Self::submit_in(
            &mut tx,
            human,
            draft.seat_id,
            &draft.title,
            json!({"request":draft.instructions,
                   "tracker":{"connection":draft.connection,"number":draft.number}}),
            &intake,
        )
        .await?;
        if !created {
            return Err(STALE);
        }
        // Require a poll after commit. A notification can arrive during the
        // final read, before a link even exists for that notification to fence.
        let result = sqlx::query(
            "INSERT INTO tracker_links(task_id,connection_id,external_item,upstream_id,upstream_assignee)
             VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
        )
        .bind(task.id)
        .bind(draft.connection)
        .bind(&draft.number)
        .bind(&issue_id)
        .bind(&assignee)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(STALE);
        }
        let result = sqlx::query(
            "UPDATE issue_import_reviews SET task_id=$2,draft=NULL WHERE id=$1
               AND task_id IS NULL AND expires_at>clock_timestamp()",
        )
        .bind(id)
        .bind(task.id)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(STALE);
        }
        log(
            &mut tx,
            human.id,
            Some(task.id),
            "tracker.issue_imported",
            json!({"review":id, "digest":digest, "connection_id":draft.connection,
                   "number":draft.number, "issue_id":issue_id, "seat_id":draft.seat_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(Outcome::Imported { task_id: task.id })
    }
}
