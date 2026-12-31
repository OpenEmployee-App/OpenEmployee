use openemployee_domain::presets::jobs::{
    MEDIAWIKI, NOTION, ZENDESK, ZENDESK_STATUS, confluence, mediawiki, zendesk_reply,
};
use openemployee_domain::{
    Authority, Decision, Effect, EffectKind, Grant, Review, RolePack, canonical_json,
    content::{Detection, DetectionMode, filter, filter_sources},
    controls::CompanyControls,
    integrations::Operation,
    presets::{
        calendar, issue_comment, issue_create, jira_comment, jira_create, linear_comment,
        linear_create,
    },
};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

mod calendar_slots;
mod interrupted_read;
mod observation;
pub(crate) mod report_retry;
pub(crate) use interrupted_read::discard_job_read;
pub(crate) mod inverse;

use crate::{
    Error, Lease, ModelAccess, OperationAccess, Step, Store,
    admin::search,
    tracker::assigned_comment,
    work::{Context, Tx, can_review, context, log, parse_mode, release, set_state},
};

#[derive(Serialize)]
pub struct ToolChoice {
    pub grant: Grant,
    pub operation: Operation,
}

pub struct Planning {
    pub peer_delegations: Vec<Value>,
    pub reservation: Uuid,
    pub model: ModelAccess,
    pub role: RolePack,
    pub input: Value,
    pub observations: Vec<Observation>,
    pub tools: Vec<ToolChoice>,
    pub feedback: Vec<crate::Feedback>,
    pub facts: Vec<crate::Fact>,
    pub skills: Vec<crate::SkillHint>,
    pub handbook: Option<Value>,
    pub knowledge: Option<Value>,
    pub(crate) whole_quantity_records: std::collections::BTreeSet<Uuid>,
    pub brief_reply_limit: Option<u32>,
    pub direct_brief_replies: bool,
    pub guided_brief_replies: bool,
    pub(crate) review_packet_findings: bool,
    pub(crate) packet_selection: Option<(Uuid, &'static str)>,
    pub content_flags: Vec<Detection>,
    pub workspace_code: bool,
    pub development: Option<crate::ProjectView>,
    pub delivery: Option<crate::DeliveryBinding>,
    pub excel_comparison: Option<Uuid>,
    pub workspace_packages: Vec<crate::PackagePin>,
    pub workspace_proof: Vec<crate::WorkspaceProof>,
}

#[derive(Serialize, FromRow)]
pub struct Observation {
    pub attempt_id: Uuid,
    pub receipt_recorded_at: chrono::DateTime<chrono::Utc>,
    pub effect: Json<Effect>,
    pub evidence: Value,
}

pub struct LivePermit {
    peer: bool,
    recovery_started_at: Option<chrono::DateTime<chrono::Utc>>,
    comment_assignee: Option<String>,
    attempt: Uuid,
    proposal: Uuid,
    effect: Effect,
    connection: OperationAccess,
    browser_etag: Option<String>,
}

impl LivePermit {
    pub fn recovery_started_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.recovery_started_at
    }
    pub fn comment_assignee(&self) -> Option<&str> {
        self.comment_assignee.as_deref()
    }
    pub fn comment_receipt(&self, comment_id: &str) -> Option<Value> {
        if jira_comment::provider(&self.effect.capability).is_some() {
            return jira_comment::receipt(&self.effect, comment_id);
        }
        if self.effect.capability == linear_comment::CAPABILITY {
            return linear_comment::receipt(&self.effect, comment_id);
        }
        issue_comment::receipt(&self.effect, self.proposal, comment_id)
    }
    pub fn issue_receipt(&self, number: &str, issue_id: &str) -> Option<Value> {
        if matches!(
            self.connection.provider.as_str(),
            jira_create::PROVIDER | jira_create::DC_PROVIDER
        ) {
            return jira_create::receipt(&self.effect, number, issue_id);
        }
        if self.connection.provider == linear_create::PROVIDER {
            return linear_create::receipt(&self.effect, number, issue_id);
        }
        issue_create::receipt(&self.effect, self.proposal, number, issue_id)
    }
    pub fn is_delegated(&self) -> bool {
        self.peer
    }
    pub fn rename_with_readback(&self) -> bool {
        matches!(
            (
                self.connection.provider.as_str(),
                self.effect.capability.as_str()
            ),
            (
                "jira.cloud" | "jira.data_center" | "github.issues",
                "tracker.issue.rename"
            ) | (
                "microsoft.graph" | "google.calendar",
                "calendar.event.rename"
            )
        )
    }
    pub fn matches_peer_item(&self, evidence: &Value) -> bool {
        if !self.peer && !self.rename_with_readback() {
            return true;
        }
        let item = &self.effect.target.resource;
        match self.connection.provider.as_str() {
            "microsoft.graph" | "google.calendar" => evidence["id"].as_str() == Some(item),
            "jira.cloud" | "jira.data_center" => {
                evidence["key"].as_str() == Some(item) || evidence["id"].as_str() == Some(item)
            }
            "github.issues" => evidence["number"]
                .as_u64()
                .is_some_and(|n| n.to_string() == *item),
            _ => false,
        }
    }
    fn valid_event_receipt(&self, evidence: &Value) -> bool {
        if self.effect.capability == zendesk_reply::REPLY {
            return self.connection.provider == ZENDESK
                && zendesk_reply::valid_receipt(&self.effect, self.attempt, evidence);
        }
        if self.connection.provider == MEDIAWIKI {
            return mediawiki::valid_receipt(&self.effect, self.attempt, evidence);
        }
        if self.connection.provider == openemployee_domain::browser::PROVIDER {
            return openemployee_domain::browser::readback(&self.effect, evidence).as_ref()
                == Some(evidence);
        }
        // A matching title on a disputed write does not identify its author.
        if self.rename_with_readback() && self.recovery_started_at.is_some() {
            return evidence["applied_attempt"] == self.attempt.to_string()
                && evidence["record_version_sha256"]
                    .as_str()
                    .is_some_and(|value| {
                        value.len() == 64
                            && value
                                .bytes()
                                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    });
        }
        if self.connection.provider == "http.openapi"
            && matches!(
                self.connection.operation.verification,
                openemployee_domain::integrations::Verification::Readback { .. }
            )
        {
            return openemployee_domain::openapi::readback(
                &self.connection.operation,
                &self.effect,
                evidence,
            )
            .as_ref()
                == Some(evidence);
        }
        if matches!(
            self.connection.operation.verification,
            openemployee_domain::integrations::Verification::McpRecord { .. }
        ) {
            return self.connection.provider == "mcp"
                && self
                    .connection
                    .operation
                    .valid_mcp_record(&self.effect, evidence);
        }
        if crate::issue_publication::creates(&self.effect.capability) {
            return evidence["number"]
                .as_str()
                .zip(evidence["issue_id"].as_str())
                .and_then(|(number, id)| self.issue_receipt(number, id))
                .as_ref()
                == Some(evidence);
        }
        if (self.connection.provider == issue_comment::PROVIDER
            && self.effect.capability == issue_comment::CAPABILITY)
            || assigned_comment::requires_live_read(&self.effect.capability)
        {
            return evidence["comment_id"]
                .as_str()
                .and_then(|id| self.comment_receipt(id))
                .as_ref()
                == Some(evidence);
        }
        if self.connection.provider == openemployee_domain::presets::jobs::CONFLUENCE
            && matches!(
                self.effect.capability.as_str(),
                confluence::REVIEW | confluence::RESTORE
            )
        {
            return confluence::receipt(&self.effect, evidence.get("confirmed_change").is_some())
                .as_ref()
                == Some(evidence);
        }
        if !calendar::invitation(&self.effect.capability) {
            return true;
        }
        let provider = self.connection.provider.as_str();
        let Some(event) = calendar::Event::parse(&self.effect, provider) else {
            return false;
        };
        if self.effect.capability == calendar::RESPONSES {
            return calendar::Snapshot::valid(&event, self.attempt, provider, evidence);
        }
        if self.effect.capability == calendar::CANCELLATION_STATUS {
            return calendar::CancellationStatus::valid(&event, self.attempt, provider, evidence);
        }
        let Some(mut expected) = (match provider {
            calendar::GOOGLE => Some(event.receipt(self.attempt)),
            calendar::GRAPH => evidence["event_id"]
                .as_str()
                .and_then(|id| event.graph_receipt(self.attempt, id)),
            _ => None,
        }) else {
            return false;
        };
        let version = calendar::Version::from_receipt(provider, evidence);
        if event
            .previous
            .is_some_and(|old| version.is_none_or(|new| !old.changed(new)))
        {
            return false;
        }
        if let Some(version) = version {
            version.record(&mut expected);
        }
        expected == *evidence
    }
    pub fn browser_etag(&self) -> Option<&str> {
        self.browser_etag.as_deref()
    }
    pub fn id(&self) -> Uuid {
        self.attempt
    }
    pub fn effect(&self) -> &Effect {
        &self.effect
    }
    pub fn connection(&self) -> &OperationAccess {
        &self.connection
    }
}

pub enum Preparation {
    InspectBrowser(Box<crate::BrowserVisit>),
    Dispatch(Box<LivePermit>),
    CalendarConflict,
    Yielded,
    WaitingReview,
    Previewed,
}

pub enum ProviderResult {
    Verified { evidence: Value },
    Uncertain,
    NotDispatched,
    WritePreflightFailed,
    WriteAccessDenied,
    WriteRateLimited,
    SearchRateLimited,
    SearchUnavailable,
    SearchIncomplete,
    SearchDenied,
    CalendarHeld(calendar::Hold),
}

pub const MAX_TOOL_STEPS: i64 = 16;

#[derive(FromRow)]
struct SeatModels {
    team_id: Uuid,
    primary_model: Option<Uuid>,
    fallback_model: Option<Uuid>,
    pinned_model: Option<Uuid>,
    role: String,
    role_digest: String,
}

#[derive(FromRow)]
struct Pending {
    revision: i64,
    policy_revision: i64,
    digest: String,
    effect: Json<Effect>,
}

pub(crate) async fn current_review(
    tx: &mut Tx<'_>,
    lease: &Lease,
    proposal: Uuid,
    rules: &CompanyControls,
    capability: &str,
) -> Result<Option<Review>, Error> {
    let row = sqlx::query_as::<_, (Uuid, String, chrono::DateTime<chrono::Utc>, Uuid)>(
        "SELECT a.actor_id,a.digest,a.expires_at,s.team_id FROM approvals a
        JOIN seats s ON s.id=$2 WHERE a.proposal_id=$1 FOR SHARE OF a",
    )
    .bind(proposal)
    .bind(lease.seat_id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((actor, digest, expires_at, team)) = row
        && can_review(tx, actor, team).await?
        && crate::task_evidence::review_readable(tx, lease.task_id, actor, proposal).await?
        && let Some(expires_at) =
            crate::work::review_deadline(tx, rules, capability, proposal, expires_at).await?
    {
        return Ok(Some(Review {
            actor,
            digest,
            expires_at,
        }));
    }
    Ok(None)
}

pub(crate) async fn profile(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<ModelAccess>, Error> {
    Ok(sqlx::query_as::<_, ModelAccess>(
        "SELECT id,profile,secret FROM model_profiles WHERE id=$1 AND enabled AND
           (unavailable_until IS NULL OR unavailable_until<=clock_timestamp())",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?)
}

pub(crate) async fn pin_task_model(
    tx: &mut Tx<'_>,
    lease: &Lease,
    agent: Uuid,
) -> Result<ModelAccess, Error> {
    let seat: SeatModels = sqlx::query_as(
        "SELECT s.team_id,s.primary_model,s.fallback_model,t.pinned_model,s.role,s.role_digest
             FROM seats s JOIN tasks t ON t.seat_id=s.id WHERE t.id=$1",
    )
    .bind(lease.task_id)
    .fetch_one(&mut **tx)
    .await?;
    let primary = seat
        .primary_model
        .ok_or(Error::Conflict("no primary model configured"))?;
    let used = match seat.pinned_model {
        Some(pinned) => profile(tx, pinned).await?,
        None => match profile(tx, primary).await? {
            Some(current) => Some(current),
            None => match seat.fallback_model {
                Some(fallback) => profile(tx, fallback).await?,
                None => None,
            },
        },
    };
    let model = used.ok_or(Error::ModelUnavailable)?;
    // A role revision can change at a checkpoint while work keeps its pin.
    // Never send the revised job to a backup tested only on the old version.
    if seat.fallback_model == Some(model.id) && model.id != primary {
        sqlx::query(
            "SELECT 1 FROM model_replay_checks
             WHERE profile_id=$1 AND role=$2 AND role_digest=$3 FOR SHARE",
        )
        .bind(model.id)
        .bind(&seat.role)
        .bind(&seat.role_digest)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Conflict(
            "backup model needs replay for this role version",
        ))?;
    }
    if !model.profile.available_to(seat.team_id, lease.seat_id) {
        return Err(Error::Denied);
    }
    sqlx::query("UPDATE tasks SET pinned_model=$2 WHERE id=$1 AND pinned_model IS NULL")
        .bind(lease.task_id)
        .bind(model.id)
        .execute(&mut **tx)
        .await?;
    if seat.pinned_model.is_none() {
        log(
            tx,
            agent,
            Some(lease.task_id),
            "model.pinned",
            json!({"id":model.id,"fallback":model.id!=primary}),
        )
        .await?;
    }
    Ok(model)
}

pub(crate) fn valid_provider_grant(provider: &str, g: &Grant) -> bool {
    if let Some(expected) = jira_comment::provider(&g.capability) {
        return provider == expected && jira_comment::Scope::grant(g).is_some();
    }
    if g.capability == linear_comment::CAPABILITY {
        return provider == linear_comment::PROVIDER && linear_comment::Scope::grant(g).is_some();
    }
    if let Some(expected) = jira_create::provider(&g.capability) {
        return provider == expected && jira_create::Destination::grant(g).is_some();
    }
    use openemployee_domain::presets::jobs;
    if provider == MEDIAWIKI || mediawiki::reserved(&g.capability) {
        return provider == MEDIAWIKI && mediawiki::valid_grant(g);
    }
    if g.capability == search::CAP || search::preset(provider).is_some() {
        return search::grant(provider, g);
    }
    if g.capability == linear_create::CAPABILITY {
        return provider == linear_create::PROVIDER
            && linear_create::Destination::grant(g).is_some();
    }
    if g.capability == issue_create::CAPABILITY {
        return issue_create::valid_grant(provider, g);
    }
    if provider == issue_comment::PROVIDER && g.capability == issue_comment::CAPABILITY {
        return issue_comment::valid_grant(provider, g);
    }
    if g.capability == jobs::ZENDESK_STATUS {
        return jobs::zendesk_status_grant(provider, g);
    }
    if g.capability == zendesk_reply::REPLY {
        return zendesk_reply::grant(provider, g);
    }
    if calendar::invitation(&g.capability) {
        return calendar::valid_grant(provider, g);
    }
    match provider {
        openemployee_domain::presets::gitlab_delivery::PROVIDER => {
            openemployee_domain::presets::gitlab_delivery::valid_grant(g)
        }
        openemployee_domain::presets::github::PROVIDER => {
            openemployee_domain::presets::github::valid_grant(g)
        }
        jobs::FRESHDESK => jobs::freshdesk_grant(g),
        jobs::CLICKUP => jobs::clickup::valid_grant(g),
        jobs::CONFLUENCE => jobs::confluence::valid_grant(g),
        jobs::NOTION => jobs::notion::valid_grant(g),
        jobs::AIRTABLE => jobs::airtable::valid_grant(g),
        jobs::TESTRAIL => jobs::testrail::valid_grant(g),
        _ => true,
    }
}

pub(crate) async fn grants_for(tx: &mut Tx<'_>, seat: Uuid) -> Result<Vec<Grant>, Error> {
    let rows: Vec<(String, Json<Grant>)> = sqlx::query_as(
        "SELECT c.provider,g.grant_spec FROM grants g JOIN eligible_bindings b ON b.id=g.binding_id
          JOIN connections c ON c.id=b.connection_id JOIN seats s ON s.id=g.seat_id
         WHERE g.seat_id=$1 AND g.revoked_at IS NULL AND b.enabled AND c.enabled
          AND b.team_id=s.team_id AND (c.team_id IS NULL OR c.team_id=s.team_id)
          AND (c.provider NOT IN ('mcp','http.openapi') OR (b.grant_spec=g.grant_spec
              AND b.grant_spec->>'connection'=c.id::text AND b.grant_spec->>'capability'=b.capability))
          ORDER BY g.id FOR SHARE OF g,b,c",
    )
    .bind(seat)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(provider, Json(g))| valid_provider_grant(&provider, &g).then_some(g))
        .collect())
}

// An installed definition can predate stricter registration rules.
// Validate the transport and proof contract before offering or using it.
fn current_contract(provider: &str, op: &Operation) -> bool {
    (provider == "mcp") == op.mcp.is_some()
        && (!matches!(provider, "mcp" | "http.openapi") || op.validate().is_ok())
        && (provider != "http.openapi" || openemployee_domain::openapi::valid_readback(op))
}

pub(crate) async fn selected_digest(
    tx: &mut Tx<'_>,
    seat: Uuid,
    effect: &Effect,
    base: String,
) -> Result<String, Error> {
    let selected = sqlx::query_scalar::<_, bool>(
        "SELECT provider IN ('http.openapi','mcp',$2) FROM connections WHERE id=$1 FOR SHARE",
    )
    .bind(effect.target.connection)
    .bind(NOTION)
    .fetch_optional(&mut **tx)
    .await?;
    if selected != Some(true)
        && effect.capability != search::CAP
        && jira_comment::provider(&effect.capability).is_none()
        && !mediawiki::reserved(&effect.capability)
        && effect.capability != zendesk_reply::REPLY
    {
        return Ok(base);
    }
    let access = operation(tx, effect).await?;
    let controls = controls(tx).await?;
    let grants = grants_for(tx, seat).await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    require_reader(tx, seat, effect, &access.provider, &grants, &controls, now).await?;
    if !controls.allows_effect(&effect.capability)
        || (effect.capability == search::CAP && !controls.allows_source("egress.web.search"))
        || !controls.allows_source(&format!("connection.{}", effect.target.connection.simple()))
        || !grants.iter().any(|g| g.matches(effect, now))
    {
        return Err(Error::Denied);
    }
    Ok(access.bind_review(base))
}

pub(crate) async fn operation(tx: &mut Tx<'_>, effect: &Effect) -> Result<OperationAccess, Error> {
    let result: OperationAccess = sqlx::query_as(
        "SELECT c.id,c.endpoint,c.provider,c.secret,o.definition AS operation FROM connections c
         JOIN operations o ON o.connection_id=c.id WHERE c.id=$1 AND c.enabled AND o.capability=$2
         FOR SHARE OF c,o",
    )
    .bind(effect.target.connection)
    .bind(&effect.capability)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if !current_contract(&result.provider, &result.operation) {
        return Err(Error::Denied);
    }
    result.operation.validate_effect(effect)?;
    if assigned_comment::requires_live_read(&effect.capability)
        && (!result.configured()
            || assigned_comment::Scope::reviewed(effect).is_none_or(|scope| {
                !scope.matches(&result.provider, &result.endpoint, &result.operation)
            }))
    {
        return Err(Error::Denied);
    }
    if let Some(expected) = jira_create::provider(&effect.capability) {
        let scope = jira_create::Destination::reviewed(effect).ok_or(Error::Denied)?;
        if result.provider != expected
            || jira_create::contracted(&effect.capability).as_ref() != Some(&*result.operation)
            || !result.configured()
            || crate::issue_publication::jira_site(expected, &result.endpoint) != Some(scope.site)
        {
            return Err(Error::Denied);
        }
    }
    if (effect.capability == search::CAP || search::preset(&result.provider).is_some())
        && (effect.target.resource != "public"
            || !search::contract(
                &result.provider,
                &result.endpoint,
                result.configured(),
                &result.operation,
            )
            || !effect.arguments["query"].as_str().is_some_and(|q| {
                !q.trim().is_empty() && q.len() <= 2048 && !q.chars().any(char::is_control)
            }))
    {
        return Err(Error::Denied);
    }
    if effect.capability == linear_create::CAPABILITY
        && (result.provider != linear_create::PROVIDER
            || *result.operation != linear_create::operation()
            || !crate::issue_import::linear::endpoint(&result.endpoint)
            || linear_create::Destination::reviewed(effect).is_none())
    {
        return Err(Error::Denied);
    }
    if effect.capability == issue_create::CAPABILITY
        && (result.provider != issue_comment::PROVIDER
            || *result.operation != issue_create::operation()
            || !crate::admin::comment_repository(
                &result.endpoint,
                effect.arguments["repository"].as_str(),
            ))
    {
        return Err(Error::Denied);
    }
    if result.provider == issue_comment::PROVIDER
        && effect.capability == issue_comment::CAPABILITY
        && (*result.operation != issue_comment::operation()
            || !crate::admin::comment_repository(
                &result.endpoint,
                effect.arguments["repository"].as_str(),
            ))
    {
        return Err(Error::Denied);
    }
    if calendar::invitation(&effect.capability) {
        let event = calendar::Event::parse(effect, &result.provider)
            .ok_or(Error::Invalid("meeting details"))?;
        // Graph accepts local wall times without an offset. A repeated
        // clock hour cannot identify which instant the reviewer approved.
        if !calendar::registered(&result.provider,&result.operation)
            || !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_timezone_names z WHERE z.name=$1
                 AND $2::timestamptz AT TIME ZONE z.name = $3::timestamp
                 AND $4::timestamptz AT TIME ZONE z.name = $5::timestamp
                 AND (NOT $6::boolean OR NOT EXISTS (
                    SELECT FROM generate_series(-1440,1440) AS d(minutes)
                    WHERE minutes<>0 AND (
                       ($2::timestamptz+minutes * interval '1 minute') AT TIME ZONE z.name=$3::timestamp
                       OR ($4::timestamptz+minutes * interval '1 minute') AT TIME ZONE z.name=$5::timestamp
                    )
                 )))",
            )
            .bind(event.zone)
            .bind(event.start.to_utc())
            .bind(event.start.naive_local())
            .bind(event.end.to_utc())
            .bind(event.end.naive_local())
            .bind(result.provider==calendar::GRAPH)
            .fetch_one(&mut **tx)
            .await?
        {
            return Err(Error::Invalid(
                "calendar operation or UTC offset for time zone",
            ));
        }
    }
    openemployee_domain::presets::jobs::validate(&result.provider, &result.operation, effect)?;
    Ok(result)
}

// A pasted receipt is a reference, never proof of ownership. Keep this check
// on dispatch and recovery as well as proposal review.
async fn require_invitation(
    tx: &mut Tx<'_>,
    seat: Uuid,
    effect: &Effect,
    provider: &str,
) -> Result<(), Error> {
    if effect.capability != calendar::RESCHEDULE && !calendar::observation(&effect.capability) {
        return Ok(());
    }
    let old = calendar::Event::parse(effect, provider)
        .and_then(|meeting| meeting.previous)
        .ok_or(Error::Invalid("prior invitation"))?;
    let current = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (
          SELECT 1 FROM attempts a
          JOIN proposals p ON p.id=a.proposal_id
          JOIN receipts r ON r.attempt_id=a.id
          JOIN commitments c ON c.id=a.id AND c.seat_id=a.seat_id
          JOIN commitment_tasks ct ON ct.commitment_id=c.id AND ct.task_id=p.task_id
          WHERE a.id=$1 AND a.seat_id=$2 AND a.connection=$3 AND a.resource=$4
            AND a.outcome='verified' AND p.state='verified' AND r.verified AND r.evidence=$5
            AND p.effect->>'capability' IN ('calendar.event.create','calendar.event.reschedule')
            AND (c.state='communicated' OR (c.state='fulfilled' AND NOT EXISTS (
              SELECT 1 FROM attempts next JOIN receipts proof ON proof.attempt_id=next.id
              JOIN proposals move ON move.id=next.proposal_id
              WHERE next.connection=a.connection AND next.resource=a.resource
                AND next.seat_id=a.seat_id AND next.outcome='verified' AND proof.verified
                AND move.effect->>'capability'='calendar.event.reschedule'
                AND proof.evidence->'previous'->>'attempt'=a.id::text
            )))
        )",
    )
    .bind(old.attempt)
    .bind(seat)
    .bind(effect.target.connection)
    .bind(&effect.target.resource)
    .bind(&effect.arguments["previous"])
    .fetch_one(&mut **tx)
    .await?;
    if !current {
        return Err(Error::Conflict(
            "a current verified invitation for this seat and calendar is required",
        ));
    }
    Ok(())
}

// Reconciliation and private receipt access run without a lease. Re-establish
// the role and worker identity before reading or displaying source evidence.
async fn require_calendar_scope(
    tx: &mut Tx<'_>,
    seat: Uuid,
    effect: &Effect,
    provider: &str,
) -> Result<(), Error> {
    if !calendar::invitation(&effect.capability) {
        return Ok(());
    }
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM seats s
            JOIN principals p ON p.id=s.principal_id AND p.enabled
            JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            WHERE s.id=$1 AND r.pack->'capabilities' ? $2)",
    )
    .bind(seat)
    .bind(&effect.capability)
    .fetch_one(&mut **tx)
    .await?;
    if !allowed {
        return Err(Error::Denied);
    }
    require_invitation(tx, seat, effect, provider).await
}

// The report can quote invitation status and replies, so gate it with the receipts. A human may
// still publish a separate, deliberately shared result through normal review.
pub(crate) async fn reply_access(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    eligible: bool,
) -> Result<bool, Error> {
    let reads: Vec<(Uuid, Json<Effect>, String)> = sqlx::query_as(
        "SELECT a.seat_id,p.effect,c.provider FROM proposals p
         JOIN attempts a ON a.proposal_id=p.id JOIN connections c ON c.id=a.connection
         WHERE p.task_id=$1 AND p.effect->>'capability' IN ($2,$3) AND a.outcome='verified'",
    )
    .bind(task)
    .bind(calendar::RESPONSES)
    .bind(calendar::CANCELLATION_STATUS)
    .fetch_all(&mut **tx)
    .await?;
    if reads.is_empty() {
        return Ok(true);
    }
    if !eligible {
        return Ok(false);
    }
    let rules = controls(tx).await?;
    let grants = grants_for(tx, seat).await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    for (original, Json(effect), provider) in reads {
        if original != seat
            || !rules.allows_effect(&effect.capability)
            || !rules.allows_source(&format!("connection.{}", effect.target.connection.simple()))
            || !grants.iter().any(|grant| grant.matches(&effect, now))
        {
            return Ok(false);
        }
        match require_calendar_scope(tx, seat, &effect, &provider).await {
            Ok(()) => {}
            Err(Error::Denied | Error::Conflict(_)) => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

async fn settle_invitation(
    tx: &mut Tx<'_>,
    permit: &LivePermit,
    verified: bool,
) -> Result<(), Error> {
    if !calendar::scheduling(&permit.effect.capability) {
        return Ok(());
    }
    sqlx::query(
        "UPDATE commitments SET state=$2, revision=revision+1 WHERE id=$1 AND state='planned'",
    )
    .bind(permit.attempt)
    .bind(if verified {
        "communicated"
    } else {
        "withdrawn"
    })
    .execute(&mut **tx)
    .await?;
    if !verified {
        calendar_slots::release(tx, permit.attempt).await?;
    }
    // Only a proven move replaces the old promise. Never reopen or rewrite
    // a commitment already fulfilled by a human.
    if verified
        && let Some(previous) = calendar::Event::parse(&permit.effect, &permit.connection.provider)
            .and_then(|meeting| meeting.previous)
    {
        calendar_slots::release(tx, previous.attempt).await?;
        sqlx::query("UPDATE commitments SET state='withdrawn',revision=revision+1 WHERE id=$1 AND state='communicated'")
            .bind(previous.attempt).execute(&mut **tx).await?;
    }
    Ok(())
}

pub(crate) async fn controls(tx: &mut Tx<'_>) -> Result<CompanyControls, Error> {
    let latest: Option<Json<CompanyControls>> = sqlx::query_scalar(
        "SELECT rules FROM company_control_versions ORDER BY revision DESC LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await?;
    Ok(latest.map(|rules| rules.0).unwrap_or_default())
}

/// Initial source selection and planning must see the same permitted request.
pub(crate) async fn request_input(
    tx: &mut Tx<'_>,
    lease: &Lease,
    model: &ModelAccess,
    controls: &CompanyControls,
    rules: &crate::SourceRules,
    detections: &mut Vec<Detection>,
) -> Result<Option<Value>, Error> {
    if !model.profile.data.permits("human.request") || !controls.allows_source("human.request") {
        return Err(Error::Conflict("model data policy excludes this request"));
    }
    let source = Store::request_connection_in(tx, lease.task_id, lease.seat_id).await?;
    if source.is_some_and(|id| {
        let source = format!("connection.{}", id.simple());
        !model.profile.data.permits(&source) || !controls.allows_source(&source)
    }) {
        return Err(Error::Conflict(
            "model data policy excludes the intake source",
        ));
    }
    let mut input = lease.input.clone();
    let mail = crate::mail::record(tx, lease).await?;
    let connection_source = source
        .or_else(|| mail.as_ref().map(|(id, _)| *id))
        .map(|id| format!("connection.{}", id.simple()));
    let mut sources = vec!["human.request"];
    sources.extend(connection_source.as_deref());
    if let Some((_, evidence)) = mail {
        sources.push(crate::mail::SOURCE);
        if sources
            .iter()
            .any(|tag| !model.profile.data.permits(tag) || !controls.allows_source(tag))
        {
            return Err(Error::Conflict("model data policy excludes this mailbox"));
        }
        input["untrusted_email"] = evidence;
    }
    if let Some(record) = crate::discovery::record(tx, lease).await? {
        let source = crate::discovery::SOURCE;
        if !model.profile.data.permits(source) || !controls.allows_source(source) {
            return Err(Error::Conflict("model data policy excludes the commitment"));
        }
        input["commitment"] = record;
        sources.push(source);
    }
    Ok(filter_sources(&mut input, &sources, &rules.rules, detections).then_some(input))
}

pub(crate) async fn visible_feedback(
    tx: &mut Tx<'_>,
    task: Uuid,
    model: &ModelAccess,
    controls: &CompanyControls,
    rules: &crate::SourceRules,
    detections: &mut Vec<Detection>,
) -> Result<Vec<crate::Feedback>, Error> {
    if !model.profile.data.permits("human.feedback") || !controls.allows_source("human.feedback") {
        return Ok(Vec::new());
    }
    let mut feedback = crate::collaboration::feedback_for(tx, task).await?;
    feedback.retain_mut(|f| {
        let mut note = Value::String(f.note.clone());
        if !filter(&mut note, "human.feedback", &rules.rules, detections) {
            return false;
        }
        let Value::String(note) = note else {
            return false;
        };
        f.note = note;
        true
    });
    Ok(feedback)
}

const NOTION_READ: &str = "knowledge.page.read";
const NOTION_REVIEW: &str = "knowledge.page.review";

fn required_read(effect: &Effect) -> Result<(Effect, &'static str), Error> {
    let (capability, provider, arguments) = match effect.capability.as_str() {
        mediawiki::AMEND | NOTION_REVIEW => {
            let (read, provider) = if effect.capability == mediawiki::AMEND {
                (mediawiki::READ, MEDIAWIKI)
            } else {
                (NOTION_READ, NOTION)
            };
            let workflow = effect.arguments.get("workflow").ok_or(Error::Denied)?;
            (
                read,
                provider,
                [("workflow".into(), workflow.clone())].into(),
            )
        }
        zendesk_reply::REPLY => (ZENDESK_STATUS, ZENDESK, Default::default()),
        _ => return Err(Error::Denied),
    };
    Ok((
        Effect {
            capability: capability.into(),
            target: effect.target.clone(),
            arguments,
        },
        provider,
    ))
}

// A write grant never authorizes the preflight or recovery read. Recheck
// both role capabilities even when a human is reconciling an old attempt.
pub(crate) async fn require_reader(
    tx: &mut Tx<'_>,
    seat: Uuid,
    effect: &Effect,
    writer: &str,
    grants: &[Grant],
    controls: &CompanyControls,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<(), Error> {
    let paired = matches!(
        effect.capability.as_str(),
        mediawiki::AMEND | zendesk_reply::REPLY
    ) || (writer == NOTION && effect.capability == NOTION_REVIEW);
    if !paired {
        return Ok(());
    }
    let (read, provider) = required_read(effect)?;
    if !controls.allows_effect(&read.capability)
        || !grants.iter().any(|grant| grant.matches(&read, now))
        || operation(tx, &read).await?.provider != provider
    {
        return Err(Error::Denied);
    }
    let role: Option<Json<RolePack>> = sqlx::query_scalar(
        "SELECT r.pack FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         WHERE s.id=$1 FOR SHARE OF s,r",
    ).bind(seat).fetch_optional(&mut **tx).await?;
    if !role.is_some_and(|pack| {
        pack.capabilities.contains(&read.capability)
            && pack.capabilities.contains(&effect.capability)
    }) {
        return Err(Error::Denied);
    }
    Ok(())
}

// Reject a fabricated or borrowed base document before presenting it to
// a reviewer. The next external request rechecks the provider independently.
pub(crate) async fn paired_observation(
    tx: &mut Tx<'_>,
    lease: &Lease,
    effect: &Effect,
    ctx: &Context,
) -> Result<(), Error> {
    match effect.capability.as_str() {
        mediawiki::AMEND | zendesk_reply::REPLY => {}
        // Confluence uses the same capability with independent review evidence.
        NOTION_REVIEW if operation(tx, effect).await?.provider == NOTION => {}
        _ => return Ok(()),
    }
    let args = &effect.arguments;
    let (read, provider) = required_read(effect)?;
    let expected = if provider == ZENDESK {
        zendesk_reply::prior(effect)
    } else if provider == NOTION {
        observation::notion_prior(effect)
    } else {
        mediawiki::observation(
            &read,
            args["page_title"].as_str().ok_or(Error::Denied)?,
            mediawiki::revision(&args["revision"]).ok_or(Error::Denied)?,
            args["original"].as_str().ok_or(Error::Denied)?,
        )
    }
    .ok_or(Error::Denied)?;
    let matched: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM receipts r JOIN attempts a ON a.id=r.attempt_id
         JOIN proposals p ON p.id=a.proposal_id
         WHERE p.task_id=$1 AND a.seat_id=$2 AND p.effect=$3 AND r.evidence=$4
           AND p.policy_revision=$5 AND p.revision=$6::bigint-1
           AND r.verified AND a.outcome='verified' AND p.state='verified')",
    )
    .bind(lease.task_id)
    .bind(lease.seat_id)
    .bind(Json(&read))
    .bind(expected)
    .bind(ctx.policy_revision)
    .bind(ctx.revision)
    .fetch_one(&mut **tx)
    .await?;
    if !matched {
        return Err(Error::Conflict(if provider == ZENDESK {
            "check the open Zendesk ticket on this task before replying"
        } else if provider == NOTION {
            "read the current Notion page on this task before changing its status"
        } else {
            "read the current MediaWiki page on this task before amending it"
        }));
    }
    Ok(())
}

fn airtable_read(effect: &Effect) -> Effect {
    Effect {
        capability: "project.task.read".into(),
        target: effect.target.clone(),
        arguments: [("transition".into(), effect.arguments["transition"].clone())].into(),
    }
}

async fn require_airtable_read(
    tx: &mut Tx<'_>,
    seat: Uuid,
    effect: &Effect,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<(), Error> {
    let read = airtable_read(effect);
    if !controls(tx).await?.allows_effect(&read.capability)
        || !grants_for(tx, seat)
            .await?
            .iter()
            .any(|g| g.matches(&read, now))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

// The read attempt ID becomes an external record marker. Neither a
// caller-selected UUID nor another task's observation may be substituted.
async fn airtable_observation(
    tx: &mut Tx<'_>,
    lease: &Lease,
    effect: &Effect,
    ctx: &Context,
) -> Result<(), Error> {
    let args = &effect.arguments;
    let proof = args
        .get("proof")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(Error::Denied)?;
    let previous = airtable_read(effect);
    if !ctx.role.capabilities.contains(&previous.capability) {
        return Err(Error::Denied);
    }
    require_airtable_read(tx, lease.seat_id, effect, ctx.now).await?;
    let record: Option<Value> = sqlx::query_scalar(
        "SELECT r.evidence FROM receipts r JOIN attempts a ON a.id=r.attempt_id
         JOIN proposals p ON p.id=a.proposal_id
         WHERE a.id=$1 AND p.task_id=$2 AND a.seat_id=$3 AND p.effect=$4
         AND p.revision=$5::bigint-1 AND p.policy_revision=$6
         AND a.outcome='verified' AND p.state='verified' AND r.verified
         AND NOT EXISTS(SELECT 1 FROM attempts n WHERE n.connection=a.connection
             AND n.resource=a.resource AND n.started_at>a.started_at AND n.id<>a.id)",
    )
    .bind(proof)
    .bind(lease.task_id)
    .bind(lease.seat_id)
    .bind(Json(&previous))
    .bind(ctx.revision)
    .bind(ctx.policy_revision)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(record) = record else {
        return Err(Error::Conflict("current Airtable record read required"));
    };
    if record["eligible"] != true
        || record["proposed_fields"] != args["fields"]
        || [
            "title",
            "previous_actor",
            "previous_time",
            "created_time",
            "schema_sha256",
        ]
        .iter()
        .any(|&k| record.get(k) != args.get(k))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

// The seat and current task are locked. A pending proposal is durable, but no
// dispatch permit or browser observation may be consumed before this decision.
async fn yield_to_urgent(tx: &mut Tx<'_>, lease: &Lease, actor: Uuid) -> Result<bool, Error> {
    let next: Option<Uuid> = sqlx::query_scalar(
        "SELECT q.id FROM seats s JOIN tasks running ON running.seat_id=s.id
         JOIN tasks q ON q.seat_id=s.id
         WHERE s.id=$1 AND running.id=$2 AND s.interrupt_priority IS NOT NULL
           AND q.state='queued' AND q.ready_at<=clock_timestamp()
           AND q.priority >= s.interrupt_priority AND q.priority > running.priority
           AND NOT EXISTS(SELECT 1 FROM tracker_links k WHERE k.task_id=q.id AND
             (k.suspended OR k.synced_at IS NULL OR k.synced_at<=clock_timestamp()-interval '90 seconds'))
           AND NOT EXISTS(SELECT 1 FROM attempts a JOIN proposals p ON p.id=a.proposal_id
             WHERE p.task_id=running.id AND a.outcome IN ('dispatching','uncertain'))
         ORDER BY q.priority DESC,q.ready_at,q.id LIMIT 1 FOR UPDATE OF q SKIP LOCKED",
    )
    .bind(lease.seat_id)
    .bind(lease.task_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(next) = next else { return Ok(false) };
    set_state(tx, lease.task_id, "queued").await?;
    release(tx, lease).await?;
    log(
        tx,
        actor,
        Some(lease.task_id),
        "task.yielded",
        json!({"next":next,"generation":lease.generation}),
    )
    .await?;
    Ok(true)
}

pub(crate) async fn outcome_evidence(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    evidence: &[Uuid],
) -> Result<crate::OutcomeCheck, Error> {
    if !(1..=16).contains(&evidence.len()) {
        return Err(Error::Denied);
    }
    let (distinct, receipts, runs, handoffs): (i32, i32, i32, i32) = sqlx::query_as(
        "SELECT count(DISTINCT id)::int, count(*) FILTER (WHERE kind='receipt')::int,
                count(*) FILTER (WHERE kind='run')::int, count(*) FILTER (WHERE kind='handoff')::int FROM (
         SELECT r.attempt_id id,'receipt' kind FROM receipts r JOIN attempts a ON a.id=r.attempt_id JOIN proposals p ON p.id=a.proposal_id
         WHERE r.verified AND p.task_id=$1 AND r.attempt_id=ANY($2) AND a.seat_id=$3
           AND a.outcome='verified' AND p.state='verified'
         UNION ALL SELECT j.id,'run' FROM workspace_code_jobs j WHERE j.task_id=$1 AND j.state='done' AND j.id=ANY($2) AND j.seat_id=$3
         UNION ALL SELECT d.id,'handoff' FROM peer_delegations d JOIN tasks child ON child.id=d.child_id
              WHERE d.task_id=$1 AND d.id=ANY($2) AND d.source_seat=$3 AND child.state='done'
                AND d.verified_at IS NOT NULL AND d.revoked_at IS NULL) proof")
        .bind(task).bind(evidence).bind(seat).fetch_one(&mut **tx).await?;
    if distinct != evidence.len() as i32 || receipts + runs + handoffs != distinct {
        return Err(Error::Denied);
    }
    Ok(crate::OutcomeCheck::Ready {
        receipts,
        runs,
        handoffs,
    })
}

impl Store {
    pub async fn pending_proposal(&self, lease: &Lease) -> Result<Option<Uuid>, Error> {
        let mut tx = self.pool.begin().await?;
        context(&mut tx, lease).await?;
        let id =
            sqlx::query_scalar("SELECT id FROM proposals WHERE task_id=$1 AND state='proposed'")
                .bind(lease.task_id)
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(id)
    }

    // Keep the reviewer call metered and pinned to the exact prepared sources.
    pub async fn reserve_support_review_call(
        &self,
        lease: &Lease,
        request: &crate::QuantityRequest,
    ) -> Result<crate::QuantityPermit, Error> {
        let (original, profile_id) = (request.original, request.profile);
        let mut tx = self.begin_reservation().await?;
        let ctx = context(&mut tx, lease).await?;
        if ctx.mode == "replay" || lease.private_review() || !lease.research_only() {
            return Err(Error::Denied);
        }
        let model = pin_task_model(&mut tx, lease, ctx.agent).await?;
        if model.id != profile_id {
            return Err(Error::Denied);
        }
        let controls = controls(&mut tx).await?;
        if !model.profile.data.permits("human.request") || !controls.allows_source("human.request")
        {
            return Err(Error::Denied);
        }
        crate::task_evidence::validate(&mut tx, lease.task_id).await?;
        crate::knowledge::brief::check_guidance(&mut tx, original, profile_id).await?;
        let parent_ready: bool = sqlx::query_scalar(
            "SELECT EXISTS(
                SELECT 1 FROM model_reservations r
                JOIN research_call_evidence e ON e.reservation_id=r.id
                JOIN model_calls c ON c.reservation_id=r.id AND c.profile_id=r.profile_id
                    AND c.purpose='task' AND c.status='success'
                WHERE r.id=$1 AND r.task_id=$2 AND r.seat_id=$3 AND r.profile_id=$4
                    AND e.task_id=r.task_id AND e.revision=$5 AND e.generation=$6
                    AND e.principal_id=$7
                    AND e.context_sha256=$8 AND e.brief_sha256=$9 AND e.policy_revision=$10
                    AND e.feedback_sha256 IS NOT DISTINCT FROM $11
                    AND NOT EXISTS(SELECT 1 FROM research_quantity_reviews q WHERE q.reservation_id=r.id)
            )",
        )
        .bind(original)
        .bind(lease.task_id)
        .bind(lease.seat_id)
        .bind(profile_id)
        .bind(ctx.revision)
        .bind(lease.generation)
        .bind(ctx.agent)
        .bind(&request.context_sha256)
        .bind(&request.brief_sha256)
        .bind(ctx.policy_revision)
        .bind(&request.feedback_sha256)
        .fetch_one(&mut *tx)
        .await?;
        if !parent_ready {
            return Err(Error::Denied);
        }
        // context() holds the task row across the lookup and reservation.
        // A retry gets the same single-use meter or the exact saved verdict.
        let previous: Option<(Uuid, String, Option<i32>, Option<String>)> = sqlx::query_as(
            "SELECT reservation_id,request_sha256,supported_mask,result_sha256
             FROM research_quantity_reviews WHERE original_id=$1",
        )
        .bind(original)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((id, digest, mask, result)) = previous {
            if digest != request.request_sha256 {
                return Err(Error::Conflict("the quantity review request changed"));
            }
            let completed = if let Some(mask) = mask {
                let (review, expected) = request.result(id, mask)?;
                if result.as_ref() != Some(&expected) {
                    return Err(Error::Finding(crate::FindingIssue::Support));
                }
                Some(review)
            } else {
                None
            };
            tx.commit().await?;
            return Ok(crate::QuantityPermit {
                reservation_id: id,
                completed,
            });
        }
        let review_context = crate::knowledge::brief::support_review_context_sha256(
            &request.context_sha256,
            &request.request_sha256,
        );
        let reservation = crate::spend::reserve(&mut tx, lease, &model, ctx.now).await?;
        let copied = sqlx::query(
            "INSERT INTO research_call_evidence
                (reservation_id,task_id,revision,generation,principal_id,context_sha256,passages,feedback_sha256,brief_sha256,policy_revision)
             SELECT $1,task_id,revision,generation,principal_id,$7,passages,feedback_sha256,brief_sha256,policy_revision
             FROM research_call_evidence
             WHERE reservation_id=$2 AND task_id=$3 AND revision=$4 AND generation=$5 AND principal_id=$6",
        )
        .bind(reservation)
        .bind(original)
        .bind(lease.task_id)
        .bind(ctx.revision)
        .bind(lease.generation)
        .bind(ctx.agent)
        .bind(review_context)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if copied != 1 {
            return Err(Error::Denied);
        }
        sqlx::query(
            "INSERT INTO research_quantity_reviews(original_id,reservation_id,request_sha256)
            VALUES ($1,$2,$3)",
        )
        .bind(original)
        .bind(reservation)
        .bind(&request.request_sha256)
        .execute(&mut *tx)
        .await?;
        let calculation_fence = sqlx::query(
            "INSERT INTO calculation_reservations
             SELECT $1,task_revision,lease_generation,policy_revision,rules_revision,receipt_digest
             FROM calculation_reservations WHERE reservation_id=$2",
        )
        .bind(reservation)
        .bind(original)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if lease.input.get("reviewed_calculation").is_some() && calculation_fence != 1 {
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "model.call_reserved",
            json!({"reservation_id":reservation,"support_review":true}),
        )
        .await?;
        tx.commit().await?;
        Ok(crate::QuantityPermit {
            reservation_id: reservation,
            completed: None,
        })
    }

    pub async fn plan_live(&self, lease: &Lease) -> Result<Planning, Error> {
        if lease.private_review() {
            return Err(Error::Denied);
        }
        let mut tx = self.begin_reservation().await?;
        let ctx = context(&mut tx, lease).await?;
        if ctx.mode == "replay"
            || lease.input.get("review_correction").is_some()
            || !reply_access(&mut tx, lease.task_id, lease.seat_id, true).await?
        {
            return Err(Error::Denied);
        }
        let controls = controls(&mut tx).await?;
        let model = pin_task_model(&mut tx, lease, ctx.agent).await?;
        let rules = crate::content::current(&mut tx, lease.seat_id).await?;
        let mut detections = Vec::new();
        let Some(input) =
            request_input(&mut tx, lease, &model, &controls, &rules, &mut detections).await?
        else {
            crate::content::log_detections(&mut tx, ctx.agent, lease.task_id, &detections).await?;
            tx.commit().await?;
            return Err(Error::Conflict("required content was blocked"));
        };
        let mut tools = Vec::new();
        let mut notion_connections = std::collections::BTreeSet::new();
        let mut completed_publications = Vec::new();
        let mut current_grants = grants_for(&mut tx, lease.seat_id).await?;
        let scoped =
            crate::swarm::restrict_grants(&mut tx, lease, &mut current_grants, ctx.now).await?;
        for grant in current_grants.iter().cloned() {
            if grant.capability == confluence::RESTORE
                || grant.expires_at.is_some_and(|at| at <= ctx.now)
                || !ctx.role.capabilities.contains(&grant.capability)
                || !controls.allows_effect(&grant.capability)
            {
                continue;
            }
            let op: Option<(String,Json<Operation>,String,bool)> = sqlx::query_as(
                "SELECT c.provider,o.definition,c.endpoint,c.secret IS NOT NULL FROM operations o JOIN connections c ON c.id=o.connection_id
                 WHERE o.connection_id=$1 AND o.capability=$2",
            )
            .bind(grant.connection)
            .bind(&grant.capability)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((provider, op, endpoint, configured)) = op {
                if provider == NOTION {
                    notion_connections.insert(grant.connection);
                }
                if grant.capability == search::CAP
                    && !search::contract(&provider, &endpoint, configured, &op)
                {
                    continue;
                }
                if matches!(
                    grant.capability.as_str(),
                    linear_create::CAPABILITY
                        | jira_create::CAPABILITY
                        | jira_create::DC_CAPABILITY
                ) {
                    // Direct publication is a human action, never a model tool.
                    continue;
                }
                if grant.capability == issue_create::CAPABILITY {
                    // A worker can cite the receipt but cannot initiate a publication.
                    if provider == issue_comment::PROVIDER
                        && *op == issue_create::operation()
                        && crate::admin::comment_binding(&endpoint, configured, &grant)
                    {
                        completed_publications.push(grant);
                    }
                    continue;
                }
                if !current_contract(&provider, &op)
                    || (matches!(provider.as_str(), "mcp" | "http.openapi")
                        && (op.capability != grant.capability
                            || Self::validate_binding(&provider, &op, &grant).is_err()))
                {
                    continue;
                }
                // These grants embed names of company properties, statuses
                // and groups. Treat those as source data, even before a read.
                if matches!(provider.as_str(), "mcp" | "http.openapi")
                    || grant.capability == search::CAP
                    || (provider == issue_comment::PROVIDER
                        && grant.capability == issue_comment::CAPABILITY)
                    || assigned_comment::requires_live_read(&grant.capability)
                    || matches!(
                        grant.capability.as_str(),
                        ZENDESK_STATUS | zendesk_reply::REPLY
                    )
                    || calendar::invitation(&grant.capability)
                    || matches!(
                        provider.as_str(),
                        MEDIAWIKI
                            | openemployee_domain::presets::jobs::NOTION
                            | openemployee_domain::presets::jobs::AIRTABLE
                            | openemployee_domain::presets::jobs::TESTRAIL
                    )
                {
                    let source = format!("connection.{}", grant.connection.simple());
                    if !model.profile.data.permits(&source) || !controls.allows_source(&source) {
                        continue;
                    }
                }
                if assigned_comment::requires_live_read(&grant.capability) {
                    let Some(scope) = assigned_comment::Scope::grant(&grant) else {
                        continue;
                    };
                    if !configured || !scope.matches(&provider, &endpoint, &op) {
                        continue;
                    }
                    let target = openemployee_domain::Target {
                        connection: grant.connection,
                        resource: grant.resource.clone(),
                    };
                    match assigned_comment::posted(
                        &mut tx,
                        lease.seat_id,
                        lease.task_id,
                        &target,
                        &scope,
                    )
                    .await
                    {
                        Ok(false) => tools.push(ToolChoice {
                            grant,
                            operation: scope.proposal_operation(),
                        }),
                        Ok(true) => completed_publications.push(grant),
                        Err(Error::Denied | Error::Conflict(_)) => {}
                        Err(error) => return Err(error),
                    }
                    continue;
                }
                if provider == issue_comment::PROVIDER
                    && grant.capability == issue_comment::CAPABILITY
                {
                    if *op != issue_comment::operation()
                        || !crate::admin::comment_binding(&endpoint, configured, &grant)
                    {
                        continue;
                    }
                    let target = openemployee_domain::Target {
                        connection: grant.connection,
                        resource: grant.resource.clone(),
                    };
                    match crate::tracker::comment_destination(
                        &mut tx,
                        lease.seat_id,
                        lease.task_id,
                        &target,
                        grant
                            .arguments
                            .get("issue_id")
                            .and_then(|ids| ids.first())
                            .and_then(Value::as_str)
                            .ok_or(Error::Denied)?,
                    )
                    .await
                    {
                        Ok((_, false)) => {}
                        Ok((_, true)) => {
                            // Keep the authorized receipt available for the outcome, not a second POST.
                            completed_publications.push(grant);
                            continue;
                        }
                        Err(Error::Denied | Error::Conflict(_)) => continue,
                        Err(error) => return Err(error),
                    }
                }
                tools.push(ToolChoice {
                    grant,
                    operation: op.0,
                });
            }
        }
        // A write may carry the original document or its status. A remaining
        // write grant cannot expose that information after losing the reader.
        let readers: Vec<_> = tools
            .iter()
            .filter(|tool| {
                matches!(
                    tool.grant.capability.as_str(),
                    mediawiki::READ | ZENDESK_STATUS | NOTION_READ
                )
            })
            .map(|tool| tool.grant.clone())
            .collect();
        tools.retain(|tool| {
            let grant = &tool.grant;
            let required = match grant.capability.as_str() {
                mediawiki::AMEND => mediawiki::READ,
                zendesk_reply::REPLY => ZENDESK_STATUS,
                NOTION_REVIEW if notion_connections.contains(&grant.connection) => NOTION_READ,
                _ => return true,
            };
            readers.iter().any(|reader| {
                reader.capability == required
                    && reader.connection == grant.connection
                    && reader.resource == grant.resource
                    && (required == ZENDESK_STATUS
                        || reader.arguments.get("workflow") == grant.arguments.get("workflow"))
            })
        });
        let history: Vec<Observation>=sqlx::query_as(
            "SELECT r.attempt_id,r.recorded_at AS receipt_recorded_at,p.effect,r.evidence FROM receipts r JOIN attempts a ON r.attempt_id=a.id
            JOIN proposals p ON a.proposal_id=p.id WHERE p.task_id=$1 AND r.verified ORDER BY recorded_at DESC LIMIT 16")
            .bind(lease.task_id).fetch_all(&mut *tx).await?;
        let visible: Vec<Observation> = history
            .into_iter()
            .filter(|e| lease.report_receipt().is_none_or(|id| id == e.attempt_id))
            .filter(|e| {
                let source = format!("connection.{}", e.effect.target.connection.simple());
                tools
                    .iter()
                    .map(|t| &t.grant)
                    .chain(&completed_publications)
                    .any(|grant| grant.matches(&e.effect, ctx.now))
                    && model.profile.data.permits(&source)
                    && controls.allows_source(&source)
            })
            .filter_map(|mut item| {
                let source = format!("connection.{}", item.effect.target.connection.simple());
                if assigned_comment::requires_live_read(&item.effect.capability) {
                    item.effect.arguments.remove("body");
                    item.effect.arguments.remove("document");
                }
                if crate::issue_publication::creates(&item.effect.capability) {
                    item.effect.arguments.remove("title");
                    item.effect.arguments.remove("body");
                    item.effect.arguments.remove("document");
                }
                let mut arguments = serde_json::to_value(&item.effect.arguments).ok()?;
                if !filter(&mut item.evidence, &source, &rules.rules, &mut detections)
                    || !filter(&mut arguments, &source, &rules.rules, &mut detections)
                {
                    return None;
                }
                item.effect.arguments = serde_json::from_value(arguments).ok()?;
                Some(item)
            })
            .collect();

        let feedback = visible_feedback(
            &mut tx,
            lease.task_id,
            &model,
            &controls,
            &rules,
            &mut detections,
        )
        .await?;
        let facts = crate::memory::facts_for(&mut tx, lease.seat_id, &current_grants, ctx.now)
            .await?
            .into_iter()
            .filter(|fact| {
                let source = format!("connection.{}", fact.source.connection.simple());
                ctx.role.capabilities.contains(&fact.capability)
                    && controls.allows_effect(&fact.capability)
                    && model.profile.data.permits(&source)
                    && controls.allows_source(&source)
            })
            .filter_map(|mut fact| {
                let source = format!("connection.{}", fact.source.connection.simple());
                filter(&mut fact.value, &source, &rules.rules, &mut detections).then_some(fact)
            })
            .collect();
        let excel_comparison =
            crate::workspace::excel::available(&mut tx, lease, &ctx, &controls).await?;
        let workspace_code = ctx
            .role
            .capabilities
            .iter()
            .any(|name| name == "workspace.code")
            && controls.allows_effect("workspace.code")
            && !controls.require_review.contains("workspace.code")
            && crate::workspace::code::code_host(&mut tx, lease.seat_id)
                .await?
                .is_some();
        let workspace_data = workspace_code
            && controls.allows_source("workspace.code")
            && model.profile.data.permits("workspace.code");
        let delivery = crate::workspace::delivery::for_plan(&mut tx, lease, &model).await?;
        if scoped
            && delivery.as_ref().is_some_and(|view| {
                !tools.iter().any(|tool| {
                    tool.grant.capability == "development.change.read"
                        && tool.grant.connection == view.policy.connection
                        && tool.grant.resource == view.policy.change
                })
            })
        {
            return Err(Error::Denied);
        }
        let project = if workspace_data
            && controls.allows_source("workspace.develop")
            && model.profile.data.permits("workspace.develop")
            && controls.allows_effect("workspace.develop")
            && !controls.require_review.contains("workspace.develop")
        {
            crate::workspace::projects::current(&mut tx, lease.task_id, lease.seat_id).await?
        } else {
            None
        };
        let workspace_packages = if workspace_data {
            crate::workspace::packages::available(&mut tx, lease.seat_id).await?
        } else {
            Vec::new()
        };
        let mut workspace_proof = if workspace_data {
            crate::workspace::code::proof_for(&mut tx, lease.task_id, lease.seat_id).await?
        } else {
            Vec::new()
        };
        workspace_proof.retain_mut(|proof| {
            if let Some(id) = proof.project_id
                && project.as_ref().is_none_or(|p| p.project.id != id)
            {
                return false;
            }
            proof.result.as_mut().is_some_and(|result| {
                filter(result, "workspace.code", &rules.rules, &mut detections)
                    && (proof.project_id.is_none()
                        || filter(result, "workspace.develop", &rules.rules, &mut detections))
            })
        });
        let skills = crate::skills::for_plan(&mut tx, lease, &model, &current_grants).await?;
        let peer_delegations = if ctx
            .role
            .capabilities
            .iter()
            .any(|cap| cap == "task.delegate")
            && model.profile.data.permits("peer.assignment")
            && controls.allows_source("peer.assignment")
        {
            crate::peer_delegation::options(&mut tx, lease, ctx.revision).await?
        } else {
            Vec::new()
        };
        let handbook = crate::handbook::for_plan(
            &mut tx,
            lease,
            &model,
            &controls,
            &rules.rules,
            &mut detections,
        )
        .await?;
        let knowledge = crate::knowledge::research::for_plan(
            &mut tx,
            lease,
            &ctx,
            &model,
            crate::knowledge::research::Inputs {
                procedures: &handbook.procedures,
                filtered: &input,
            },
            &rules.rules,
            &mut detections,
        )
        .await?;
        crate::content::log_detections(&mut tx, ctx.agent, lease.task_id, &detections).await?;
        let reservation = crate::spend::reserve(&mut tx, lease, &model, ctx.now).await?;
        report_retry::reserve(&mut tx, lease, &ctx, &visible, reservation).await?;
        let brief_reply_limit = knowledge.as_ref().and_then(|k| k.brief_reply_limit);
        let direct_brief_replies = knowledge.as_ref().is_some_and(|k| k.direct_brief_replies);
        let guided_brief_replies = knowledge.as_ref().is_some_and(|k| k.guided_brief_replies);
        let review_packet_findings = knowledge.as_ref().is_some_and(|k| k.review_packet_findings);
        let whole_quantity_records = match &knowledge {
            Some(prepared) => prepared.whole_quantity_records(&mut tx, &input).await?,
            None => Default::default(),
        };
        let knowledge = match knowledge {
            Some(prepared) => Some(
                prepared
                    .reserve(&mut tx, lease, &ctx, reservation, &feedback, &input)
                    .await?,
            ),
            None => None,
        };
        crate::knowledge::calculation::handoff::fence(
            &mut tx,
            lease,
            &ctx,
            rules.revision,
            reservation,
        )
        .await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "model.call_reserved",
            json!({"reservation_id":reservation}),
        )
        .await?;
        tx.commit().await?;
        Ok(Planning {
            peer_delegations,
            reservation,
            model,
            role: ctx.role.0,
            input,
            observations: visible,
            tools,
            feedback,
            facts,
            skills,
            handbook: handbook.guidance,
            knowledge,
            whole_quantity_records,
            brief_reply_limit,
            direct_brief_replies,
            guided_brief_replies,
            review_packet_findings,
            packet_selection: None,
            workspace_code,
            development: project,
            delivery,
            excel_comparison,
            workspace_packages,
            workspace_proof,
            content_flags: detections
                .into_iter()
                .filter(|d| d.mode == DetectionMode::Flag)
                .take(64)
                .collect(),
        })
    }

    pub async fn hold(&self, lease: &Lease, code: &str) -> Result<(), Error> {
        self.hold_with_handoff(lease, code, None).await
    }

    pub async fn hold_unspent_handoff(&self, lease: &Lease, id: Uuid) -> Result<(), Error> {
        self.hold_with_handoff(lease, "handoff_interrupted", Some(id))
            .await
    }

    async fn hold_with_handoff(
        &self,
        lease: &Lease,
        code: &str,
        handoff: Option<Uuid>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = crate::work::assigned_context(&mut tx, lease).await?;
        let lost_read = discard_job_read(&mut tx, lease.task_id).await?;
        let dispatched = sqlx::query(
            "UPDATE attempts a SET outcome='uncertain' FROM proposals p
             WHERE p.id=a.proposal_id AND p.task_id=$1 AND a.outcome='dispatching'",
        )
        .bind(lease.task_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let mut details = json!({"reason":code});
        if let Some(id) = handoff {
            details["handoff_id"] = json!(id);
        }
        if dispatched > 0 {
            sqlx::query(
                "UPDATE proposals SET state='uncertain' WHERE task_id=$1 AND state='dispatching'",
            )
            .bind(lease.task_id)
            .execute(&mut *tx)
            .await?;
            set_state(&mut tx, lease.task_id, "needs_reconciliation").await?;
        } else {
            if lost_read {
                details["reason"] = json!("job_read_interrupted");
            }
            details["wait_started"] = crate::work::hold_for_review(&mut tx, lease.task_id).await?;
        }
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "task.held",
            details,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn model_unavailable(&self, id: Uuid) -> Result<(), Error> {
        sqlx::query("UPDATE model_profiles SET unavailable_until=clock_timestamp()+interval '30 seconds' WHERE id=$1")
            .bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn prepare_live(&self, lease: &Lease, id: Uuid) -> Result<Preparation, Error> {
        if lease.report_receipt().is_some() {
            return Err(Error::Denied);
        }
        if lease.private_review() || lease.research_only() {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        Store::request_connection_in(&mut tx, lease.task_id, lease.seat_id).await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM attempts a JOIN proposals p ON a.proposal_id=p.id WHERE p.task_id=$1",
        )
        .bind(lease.task_id)
        .fetch_one(&mut *tx)
        .await?;
        if count >= MAX_TOOL_STEPS {
            return Err(Error::Conflict("task action budget exhausted"));
        }
        let row:Pending=sqlx::query_as(
            "SELECT revision,policy_revision,digest,effect FROM proposals WHERE task_id=$1 AND id=$2 AND state='proposed' FOR UPDATE")
            .bind(lease.task_id).bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        let effect = row.effect.0;
        let controls = controls(&mut tx).await?;
        let email_intake = crate::mail::record(&mut tx, lease).await?.is_some();
        if crate::discovery::record(&mut tx, lease).await?.is_some()
            && !controls.allows_source(crate::discovery::SOURCE)
        {
            return Err(Error::Denied);
        }
        if !controls.allows_effect(&effect.capability)
            || ((mediawiki::reserved(&effect.capability)
                || calendar::observation(&effect.capability)
                || matches!(
                    effect.capability.as_str(),
                    ZENDESK_STATUS | zendesk_reply::REPLY
                ))
                && !controls
                    .allows_source(&format!("connection.{}", effect.target.connection.simple())))
        {
            return Err(Error::Denied);
        }
        let connection = operation(&mut tx, &effect).await?;
        let binding = crate::task_evidence::effect_binding(
            &mut tx,
            lease.task_id,
            Some(&effect),
            effect.digest(lease.task_id, ctx.revision, row.policy_revision),
        )
        .await?;
        let source_review =
            binding.review() && connection.operation.effect_kind() == EffectKind::Write;
        if row.revision != ctx.revision
            || connection.bind_review(binding.digest) != row.digest
            || !ctx.role.capabilities.contains(&effect.capability)
        {
            return Err(Error::Conflict(
                "the proposal does not match the current task",
            ));
        }
        crate::issue_publication::check(&mut tx, lease.seat_id, lease.task_id, &effect).await?;
        let comment_assignee = if assigned_comment::requires_live_read(&effect.capability) {
            Some(assigned_comment::review(&mut tx, lease.seat_id, lease.task_id, &effect).await?)
        } else if connection.provider == issue_comment::PROVIDER
            && effect.capability == issue_comment::CAPABILITY
        {
            if !issue_comment::valid(&effect, id) {
                return Err(Error::Denied);
            }
            Some(
                crate::tracker::comment_assignee(&mut tx, lease.seat_id, lease.task_id, &effect)
                    .await?,
            )
        } else {
            None
        };
        if (matches!(
            connection.provider.as_str(),
            "mcp" | "http.openapi" | NOTION
        ) || observation::workplace_read(&connection))
            && !controls.allows_source(&format!("connection.{}", effect.target.connection.simple()))
        {
            return Err(Error::Denied);
        }
        if calendar::scheduling(&effect.capability)
            && calendar::Event::parse(&effect, &connection.provider).is_none_or(|meeting| {
                meeting.start <= ctx.now || meeting.previous.is_some_and(|old| old.start <= ctx.now)
            })
        {
            return Err(Error::Invalid("meeting must start in the future"));
        }
        require_invitation(&mut tx, lease.seat_id, &effect, &connection.provider).await?;
        paired_observation(&mut tx, lease, &effect, &ctx).await?;
        if connection.provider == openemployee_domain::presets::jobs::AIRTABLE
            && effect.capability == "project.risk.update"
        {
            airtable_observation(&mut tx, lease, &effect, &ctx).await?;
        }
        let delivery_review =
            crate::workspace::delivery::dispatch(&mut tx, lease, &effect, &connection).await?;
        let page = effect.capability == "web.read";
        let known_egress = effect.capability == "web.search" || page;
        if known_egress {
            if connection.operation.method.kind() != EffectKind::Read
                || !controls
                    .allows_source(&format!("connection.{}", effect.target.connection.simple()))
                || !controls.allows_source(if page {
                    "egress.web.read"
                } else {
                    "egress.web.search"
                })
            {
                return Err(Error::Denied);
            }
            let sources = crate::content::current(&mut tx, lease.seat_id).await?;
            let original = if page {
                if connection.provider != "public.web" {
                    return Err(Error::Denied);
                }
                let url = crate::page_url(&effect)?;
                let decoded: Vec<_> =
                    url::form_urlencoded::parse(url.as_str().as_bytes()).collect();
                json!({"arguments":effect.arguments,"normalized":url.as_str(),"decoded":decoded})
            } else {
                serde_json::to_value(&effect.arguments)?
            };
            let mut checked = original.clone();
            let mut findings = Vec::new();
            let passes = filter(
                &mut checked,
                if page {
                    "egress.web.read"
                } else {
                    "egress.web.search"
                },
                &sources.rules,
                &mut findings,
            );
            crate::content::log_detections(&mut tx, ctx.agent, lease.task_id, &findings).await?;
            if !passes || checked != original {
                tx.commit().await?;
                return Err(Error::Denied);
            }
        }
        let review = current_review(&mut tx, lease, id, &controls, &effect.capability).await?;
        inverse::check(
            &mut tx,
            lease.seat_id,
            lease.task_id,
            &effect,
            review.as_ref().map(|_| id),
        )
        .await?;
        let mut grants = grants_for(&mut tx, lease.seat_id).await?;
        require_reader(
            &mut tx,
            lease.seat_id,
            &effect,
            &connection.provider,
            &grants,
            &controls,
            ctx.now,
        )
        .await?;
        let skills = crate::skills::for_dispatch(&mut tx, lease, &grants, None).await?;
        let handbook = crate::handbook::for_dispatch(&mut tx, lease, &controls).await?;
        // A different grant on the receiving worker can block the full lookup.
        // Evaluate the sending team's authority after those waits as well.
        let peer = crate::peer_delegation::check_action(&mut tx, lease, &effect, None).await?;
        let confirm_portal = openemployee_domain::browser::requires_confirmation(
            &ctx.role,
            &connection.provider,
            &effect.capability,
        );
        let swarm_review = crate::swarm::check_action(&mut tx, lease, &effect, Some(id)).await?;
        for grant in &mut grants {
            grant.require_review |= source_review
                || swarm_review
                || delivery_review
                || known_egress
                || confirm_portal
                || (peer && connection.operation.effect_kind() == EffectKind::Write)
                || (email_intake && connection.operation.effect_kind() == EffectKind::Write)
                || controls.require_review.contains(&grant.capability);
        }
        let decision = openemployee_domain::authorize(
            &effect,
            Authority {
                mode: parse_mode(&ctx.mode)?,
                effect_kind: connection.operation.effect_kind(),
                fixture_tool: false,
                policy_revision: row.policy_revision,
                current_policy_revision: ctx.policy_revision,
                digest: &row.digest,
                grants: &grants,
                review: review.as_ref(),
                now: ctx.now,
            },
        )?;
        match decision {
            Decision::Preview | Decision::AwaitReview => {
                let preview = decision == Decision::Preview;
                if preview {
                    sqlx::query("UPDATE proposals SET state='previewed' WHERE id=$1")
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                }
                set_state(
                    &mut tx,
                    lease.task_id,
                    if preview {
                        "waiting"
                    } else {
                        "waiting_approval"
                    },
                )
                .await?;
                release(&mut tx, lease).await?;
                log(
                    &mut tx,
                    ctx.agent,
                    Some(lease.task_id),
                    if preview {
                        "effect.previewed"
                    } else {
                        "effect.waiting_approval"
                    },
                    json!({"proposal_id":id}),
                )
                .await?;
                tx.commit().await?;
                return Ok(if preview {
                    Preparation::Previewed
                } else {
                    Preparation::WaitingReview
                });
            }
            Decision::Simulate => return Err(Error::Denied),
            Decision::Dispatch => {}
        }
        if yield_to_urgent(&mut tx, lease, ctx.agent).await? {
            tx.commit().await?;
            return Ok(Preparation::Yielded);
        }
        if connection.operation.effect_kind() == EffectKind::Write {
            let repeated:bool=sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM proposals WHERE task_id=$1 AND state='verified' AND effect=$2)")
                .bind(lease.task_id).bind(Json(&effect)).fetch_one(&mut *tx).await?;
            if repeated {
                return Err(Error::Conflict(
                    "the same live effect was already verified for this task",
                ));
            }
        }
        let browser_etag = if connection.provider == openemployee_domain::browser::PROVIDER {
            if !ctx
                .role
                .browser_guides
                .iter()
                .any(|guide| guide.matches_operation(&connection.operation))
            {
                return Err(Error::Denied);
            }
            let host = crate::workspace::browser::host(&mut tx, lease.seat_id).await?;
            let matched = crate::workspace::browser::consume(&mut tx, id, lease.seat_id).await?;
            if matched.is_none() {
                tx.commit().await?;
                return Ok(Preparation::InspectBrowser(Box::new(crate::BrowserVisit {
                    proposal: id,
                    host,
                    effect,
                    connection,
                })));
            }
            matched
        } else {
            None
        };
        let attempt = Uuid::new_v4();
        let meeting = if calendar::scheduling(&effect.capability) {
            let meeting = calendar::Event::parse(&effect, &connection.provider)
                .ok_or(Error::Invalid("meeting details"))?;
            if !calendar_slots::reserve(&mut tx, attempt, &meeting).await? {
                // Do not disclose another team's meeting, participant or task.
                sqlx::query("UPDATE proposals SET state='rejected' WHERE id=$1")
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                set_state(&mut tx, lease.task_id, "waiting").await?;
                release(&mut tx, lease).await?;
                log(
                    &mut tx,
                    ctx.agent,
                    Some(lease.task_id),
                    calendar::Hold::Availability.event(),
                    json!({"proposal_id":id}),
                )
                .await?;
                tx.commit().await?;
                return Ok(Preparation::CalendarConflict);
            }
            Some(meeting)
        } else {
            None
        };
        let scope = crate::qualification::run_fingerprint(&mut tx, lease.seat_id).await?;
        let model_id: Option<Uuid> =
            sqlx::query_scalar("SELECT pinned_model FROM tasks WHERE id=$1")
                .bind(lease.task_id)
                .fetch_one(&mut *tx)
                .await?;
        let started = sqlx::query(
            "INSERT INTO attempts(id,proposal_id,seat_id,generation,outcome,connection,resource,run_scope,model_id,skill_versions,affected_fields,handbook_version)
             VALUES ($1,$2,$3,$4,'dispatching',$5,$6,$7,$8,$9,$10,$11) ON CONFLICT DO NOTHING",
        )
        .bind(attempt)
        .bind(id)
        .bind(lease.seat_id)
        .bind(lease.generation)
        .bind(effect.target.connection)
        .bind(&effect.target.resource)
        .bind(scope)
        .bind(model_id)
        .bind(&skills)
        .bind(connection.operation.affected_fields())
        .bind(handbook)
        .execute(&mut *tx)
        .await?;
        if started.rows_affected() != 1 {
            return Err(Error::Conflict("an overlapping effect is pending"));
        }
        if let Some(meeting) = meeting {
            sqlx::query("INSERT INTO commitments(id,seat_id,created_by,outcome,due_at)
                VALUES ($1,$2,$3,'Verify the reviewed calendar invitation with the approved guests',$4)")
                .bind(attempt).bind(lease.seat_id).bind(ctx.agent).bind(meeting.start.to_utc())
                .execute(&mut *tx).await?;
            sqlx::query("INSERT INTO commitment_tasks(commitment_id,task_id) VALUES ($1,$2)")
                .bind(attempt)
                .bind(lease.task_id)
                .execute(&mut *tx)
                .await?;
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
            json!({"attempt_id":attempt,"skill_versions":skills}),
        )
        .await?;
        tx.commit().await?;
        Ok(Preparation::Dispatch(Box::new(LivePermit {
            peer,
            recovery_started_at: None,
            comment_assignee,
            browser_etag,
            attempt,
            proposal: id,
            effect,
            connection,
        })))
    }

    /// The journal reserves a mutation, but a remote preflight may outlast
    /// its lease or approval. Revalidate immediately before the write.
    pub async fn recheck_write_dispatch(
        &self,
        lease: &Lease,
        permit: &LivePermit,
    ) -> Result<(), Error> {
        if permit.connection.operation.effect_kind() != EffectKind::Write {
            return Err(Error::Denied);
        }
        self.recheck_attempt(lease, permit).await.map(|_| ())
    }

    /// Preset adapters additionally require a recognized job or calendar operation.
    pub async fn recheck_job_dispatch(
        &self,
        lease: &Lease,
        permit: &LivePermit,
    ) -> Result<(), Error> {
        if openemployee_domain::presets::jobs::preset(&permit.connection.provider).is_none()
            && !calendar::scheduling(&permit.effect.capability)
        {
            return Err(Error::Denied);
        }
        self.recheck_write_dispatch(lease, permit).await
    }

    /// Deployments can persist a restriction against using ordinary app
    /// credentials. The guard exposes no identity or provider configuration.
    pub async fn direct_source_allowed(
        &self,
        lease: &Lease,
        capability: &str,
    ) -> Result<bool, Error> {
        let installed: bool =
            sqlx::query_scalar("SELECT to_regclass('public.oe_managed_source_guards') IS NOT NULL")
                .fetch_one(&self.pool)
                .await?;
        if !installed {
            return Ok(true);
        }
        Ok(sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT FROM public.oe_managed_source_guards
                WHERE seat_id=$1 AND capability=$2)",
        )
        .bind(lease.seat_id)
        .bind(capability)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Some job reads observe identity, scope and record separately. A single
    /// journaled operation must still be authorized at every request.
    pub async fn recheck_record(&self, lease: &Lease, permit: &LivePermit) -> Result<(), Error> {
        let teams_channel = permit.connection.provider == "teams"
            && *permit.connection.operation
                == openemployee_domain::presets::Preset::Teams.operations()[0];
        if !permit.peer
            && !teams_channel
            && !permit.rename_with_readback()
            && permit.effect.capability != search::CAP
            && permit.comment_assignee.is_none()
            && !crate::issue_publication::creates(&permit.effect.capability)
            && openemployee_domain::presets::jobs::preset(&permit.connection.provider).is_none()
            && !calendar::invitation(&permit.effect.capability)
            && !matches!(
                permit.connection.provider.as_str(),
                "http.openapi" | openemployee_domain::browser::PROVIDER
            )
        {
            return Err(Error::Denied);
        }
        self.recheck_attempt(lease, permit).await.map(|_| ())
    }

    /// A delivery read spans multiple provider requests. Fence every step and return
    /// only the current admin-approved scope, never model-supplied arguments.
    pub async fn native_delivery(
        &self,
        lease: &Lease,
        permit: &LivePermit,
    ) -> Result<crate::DeliveryBinding, Error> {
        if !matches!(
            permit.connection.provider.as_str(),
            openemployee_domain::presets::github::PROVIDER
                | openemployee_domain::presets::gitlab_delivery::PROVIDER
        ) || permit.effect.capability != crate::workspace::delivery::READ
            || permit.connection.operation.effect_kind() != EffectKind::Read
        {
            return Err(Error::Denied);
        }
        self.recheck_attempt(lease, permit)
            .await?
            .ok_or(Error::Denied)
    }

    async fn recheck_attempt(
        &self,
        lease: &Lease,
        permit: &LivePermit,
    ) -> Result<Option<crate::DeliveryBinding>, Error> {
        let mut tx = self.pool.begin().await?;
        let binding = Self::check_attempt(&mut tx, lease, permit).await?;
        tx.commit().await?;
        Ok(binding)
    }

    async fn check_attempt(
        tx: &mut Tx<'_>,
        lease: &Lease,
        permit: &LivePermit,
    ) -> Result<Option<crate::DeliveryBinding>, Error> {
        let ctx = context(tx, lease).await?;
        Store::request_connection_in(tx, lease.task_id, lease.seat_id).await?;
        let row: Pending = sqlx::query_as(
            "SELECT p.revision,p.policy_revision,p.digest,p.effect
            FROM proposals p JOIN attempts a ON p.id=a.proposal_id
            WHERE p.id=$1 AND p.task_id=$2 AND p.state='dispatching' AND a.id=$3
            AND a.outcome='dispatching' AND a.generation=$4 AND a.seat_id=$5 FOR SHARE OF p,a",
        )
        .bind(permit.proposal)
        .bind(lease.task_id)
        .bind(permit.attempt)
        .bind(lease.generation)
        .bind(lease.seat_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        let effect = &permit.effect;
        let rules = controls(tx).await?;
        let binding = crate::task_evidence::effect_binding(
            tx,
            lease.task_id,
            Some(effect),
            effect.digest(lease.task_id, ctx.revision, row.policy_revision),
        )
        .await?;
        let source_review =
            binding.review() && permit.connection.operation.effect_kind() == EffectKind::Write;
        if effect.capability == search::CAP
            && (!rules.allows_source("egress.web.search")
                || !rules
                    .allows_source(&format!("connection.{}", effect.target.connection.simple())))
        {
            return Err(Error::Denied);
        }
        if row.revision != ctx.revision
            || &row.effect.0 != effect
            || !ctx.role.capabilities.contains(&effect.capability)
            || !rules.allows_effect(&effect.capability)
            || ((matches!(
                permit.connection.provider.as_str(),
                "mcp" | "http.openapi" | NOTION | openemployee_domain::browser::PROVIDER
            ) || observation::workplace_read(&permit.connection)
                || calendar::observation(&effect.capability)
                || matches!(
                    effect.capability.as_str(),
                    ZENDESK_STATUS | zendesk_reply::REPLY
                )
                || mediawiki::reserved(&effect.capability))
                && !rules
                    .allows_source(&format!("connection.{}", effect.target.connection.simple())))
            || operation(tx, effect).await? != permit.connection
            || permit.connection.bind_review(binding.digest) != row.digest
            || (crate::discovery::record(tx, lease).await?.is_some()
                && !rules.allows_source(crate::discovery::SOURCE))
        {
            return Err(Error::Denied);
        }
        require_invitation(tx, lease.seat_id, effect, &permit.connection.provider).await?;
        let review = current_review(tx, lease, permit.proposal, &rules, &effect.capability).await?;
        inverse::check(
            tx,
            lease.seat_id,
            lease.task_id,
            effect,
            Some(permit.proposal),
        )
        .await?;
        let mut grants = grants_for(tx, lease.seat_id).await?;
        crate::skills::for_dispatch(tx, lease, &grants, Some(permit.id())).await?;
        crate::issue_publication::check(tx, lease.seat_id, lease.task_id, effect).await?;
        if let Some(expected) = permit.comment_assignee()
            && crate::tracker::comment_assignee(tx, lease.seat_id, lease.task_id, effect).await?
                != expected
        {
            return Err(Error::Denied);
        }
        require_reader(
            tx,
            lease.seat_id,
            effect,
            &permit.connection.provider,
            &grants,
            &rules,
            ctx.now,
        )
        .await?;
        if permit.connection.provider == openemployee_domain::presets::jobs::AIRTABLE
            && effect.capability == "project.risk.update"
        {
            let previous = airtable_read(effect);
            if !rules.allows_effect(&previous.capability)
                || !ctx.role.capabilities.contains(&previous.capability)
                || !grants.iter().any(|g| g.matches(&previous, ctx.now))
            {
                return Err(Error::Denied);
            }
        }
        let peer =
            crate::peer_delegation::check_action(tx, lease, effect, Some(permit.attempt)).await?;
        if peer != permit.peer {
            return Err(Error::Denied);
        }
        if crate::swarm::check_action(tx, lease, effect, Some(permit.proposal)).await?
            || source_review
            || effect.capability == search::CAP
            || openemployee_domain::browser::requires_confirmation(
                &ctx.role,
                &permit.connection.provider,
                &effect.capability,
            )
            || (peer && permit.connection.operation.effect_kind() == EffectKind::Write)
            || crate::mail::record(tx, lease).await?.is_some()
            || rules.require_review.contains(&effect.capability)
        {
            for grant in &mut grants {
                grant.require_review = true;
            }
        }
        let decision = openemployee_domain::authorize(
            effect,
            Authority {
                mode: parse_mode(&ctx.mode)?,
                effect_kind: permit.connection.operation.effect_kind(),
                fixture_tool: false,
                policy_revision: row.policy_revision,
                current_policy_revision: ctx.policy_revision,
                digest: &row.digest,
                grants: &grants,
                review: review.as_ref(),
                now: sqlx::query_scalar(
                    "SELECT clock_timestamp() FROM leases WHERE task_id=$1 AND generation=$2
                     AND expires_at>clock_timestamp()",
                )
                .bind(lease.task_id)
                .bind(lease.generation)
                .fetch_optional(&mut **tx)
                .await?
                .ok_or(Error::Conflict("the task lease is no longer current"))?,
            },
        )?;
        if decision != Decision::Dispatch {
            return Err(Error::Denied);
        }
        let binding = if matches!(
            permit.connection.provider.as_str(),
            openemployee_domain::presets::github::PROVIDER
                | openemployee_domain::presets::gitlab_delivery::PROVIDER
        ) {
            crate::workspace::delivery::dispatch(tx, lease, effect, &permit.connection).await?;
            crate::workspace::delivery::binding(tx, lease.task_id).await?
        } else {
            None
        };
        Ok(binding)
    }

    /// Return the outcome committed under the lease, not the preliminary
    /// result of the remote request.
    pub async fn finish_live(
        &self,
        lease: &Lease,
        permit: LivePermit,
        result: ProviderResult,
    ) -> Result<Step, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = crate::work::leased_context(&mut tx, lease).await?;
        let current:bool=sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM attempts a JOIN proposals p ON a.proposal_id=p.id
             WHERE a.id=$1 AND p.id=$2 AND p.task_id=$3 AND a.generation=$4 AND a.outcome='dispatching')")
            .bind(permit.attempt).bind(permit.proposal).bind(lease.task_id).bind(lease.generation).fetch_one(&mut *tx).await?;
        if !current {
            return Err(Error::Conflict("dispatch is no longer current"));
        }
        // Permission may have changed while the tool handled the request.
        // Hold the checked grant through receipt insertion, never across I/O.
        let provider = permit.connection.provider.as_str();
        let write = permit.connection.operation.effect_kind() == EffectKind::Write;
        let typed_job = openemployee_domain::presets::jobs::preset(provider).is_some();
        let public_search =
            !write && permit.effect.capability == search::CAP && search::preset(provider).is_some();
        let result = if matches!(result, ProviderResult::Verified { .. })
            && (typed_job
                || public_search
                || observation::workplace_read(&permit.connection)
                || assigned_comment::requires_live_read(&permit.effect.capability)
                || provider == "http.openapi"
                || (write && matches!(provider, "mcp" | openemployee_domain::browser::PROVIDER)))
        {
            match Self::check_attempt(&mut tx, lease, &permit).await {
                Ok(_) => result,
                Err(Error::Denied | Error::Invalid(_) | Error::Domain(_) | Error::Conflict(_)) => {
                    if write {
                        ProviderResult::Uncertain
                    } else if public_search {
                        ProviderResult::SearchDenied
                    } else {
                        ProviderResult::NotDispatched
                    }
                }
                Err(error) => return Err(error),
            }
        } else {
            result
        };
        let correction = permit.effect.capability == confluence::RESTORE;
        let result = if correction && matches!(result, ProviderResult::Verified { .. }) {
            match inverse::check(
                &mut tx,
                lease.seat_id,
                lease.task_id,
                &permit.effect,
                Some(permit.proposal),
            )
            .await
            {
                Ok(()) => result,
                Err(Error::Denied | Error::Invalid(_) | Error::Domain(_) | Error::Conflict(_)) => {
                    ProviderResult::Uncertain
                }
                Err(error) => return Err(error),
            }
        } else {
            result
        };
        let hold = match &result {
            ProviderResult::SearchDenied | ProviderResult::NotDispatched if public_search => {
                Some("search_denied")
            }
            ProviderResult::SearchRateLimited if public_search => Some("search_rate_limited"),
            ProviderResult::SearchIncomplete if public_search => Some("search_incomplete"),
            ProviderResult::SearchUnavailable if public_search => Some("search_unavailable"),
            ProviderResult::WritePreflightFailed if typed_job && write => {
                Some("job_write_preflight")
            }
            ProviderResult::WriteAccessDenied if typed_job && write => Some("job_write_denied"),
            ProviderResult::WriteRateLimited if typed_job && write => {
                Some("job_write_rate_limited")
            }
            ProviderResult::Verified { evidence }
                if (typed_job && !write) || observation::native_file(&permit.connection) =>
            {
                (!observation::consistent(&mut tx, lease, &permit, evidence).await?)
                    .then_some("job_read_conflict")
            }
            _ => None,
        };
        let (state, outcome) = match result {
            _ if hold.is_some() => ("waiting", "rejected"),
            ProviderResult::Verified { evidence }
                if canonical_json(&evidence).len() <= 64_000
                    && permit.matches_peer_item(&evidence)
                    && permit.valid_event_receipt(&evidence) =>
            {
                if permit.effect.capability == calendar::CANCELLATION_STATUS {
                    calendar_slots::observe(&mut tx, &permit, &evidence).await?;
                }
                crate::issue_publication::confirm(&mut tx, &permit, lease.task_id, &evidence)
                    .await?;
                sqlx::query(
                    "INSERT INTO receipts (attempt_id,verified,evidence) VALUES ($1,true,$2)",
                )
                .bind(permit.attempt)
                .bind(evidence)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "UPDATE tasks SET revision=revision+1,ready_at=clock_timestamp() WHERE id=$1",
                )
                .bind(lease.task_id)
                .execute(&mut *tx)
                .await?;
                if correction {
                    inverse::outcome(&mut tx, lease.task_id, permit.attempt).await?;
                    ("waiting", "verified")
                } else {
                    ("queued", "verified")
                }
            }
            ProviderResult::CalendarHeld(reason)
                if calendar::invitation(&permit.effect.capability) =>
            {
                log(
                    &mut tx,
                    ctx.agent,
                    Some(lease.task_id),
                    reason.event(),
                    json!({"attempt_id": permit.attempt}),
                )
                .await?;
                ("waiting", "rejected")
            }
            ProviderResult::NotDispatched => ("waiting", "rejected"),
            _ => ("needs_reconciliation", "uncertain"),
        };
        if outcome != "uncertain" {
            settle_invitation(&mut tx, &permit, outcome == "verified").await?;
        }
        sqlx::query("UPDATE attempts SET outcome=$2 WHERE id=$1")
            .bind(permit.attempt)
            .bind(outcome)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE proposals SET state=$2 WHERE id=$1")
            .bind(permit.proposal)
            .bind(outcome)
            .execute(&mut *tx)
            .await?;
        if outcome == "verified" {
            crate::swarm::advance_receipt(&mut tx, permit.attempt).await?;
        }
        if let Some(reason) = hold {
            let started = crate::work::hold_for_review(&mut tx, lease.task_id).await?;
            log(
                &mut tx,
                ctx.agent,
                Some(lease.task_id),
                "task.held",
                json!({"reason":reason,"wait_started":started}),
            )
            .await?;
        } else {
            set_state(&mut tx, lease.task_id, state).await?;
        }
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            &format!("effect.{outcome}"),
            json!({"attempt_id":permit.attempt}),
        )
        .await?;
        tx.commit().await?;
        let task_id = lease.task_id;
        let attempt_id = permit.attempt;
        Ok(match outcome {
            "verified" => Step::Verified {
                task_id,
                attempt_id,
            },
            "rejected" => Step::Held { task_id },
            _ => Step::Reconciliation {
                task_id,
                attempt_id,
            },
        })
    }

    pub async fn propose_outcome(
        &self,
        lease: &Lease,
        report: &str,
        evidence: &[Uuid],
    ) -> Result<(), Error> {
        if !openemployee_domain::valid_outcome_report(report)
            || evidence.is_empty()
            || evidence.len() > 16
        {
            return Err(Error::Invalid("task outcome evidence"));
        }
        let mut tx = self.pool.begin().await?;
        let ctx: Context = context(&mut tx, lease).await?;
        report_retry::check_outcome(&mut tx, lease, &ctx, evidence).await?;
        crate::workspace::delivery::outcome(&mut tx, lease.task_id, lease.seat_id, evidence)
            .await?;
        outcome_evidence(&mut tx, lease.task_id, lease.seat_id, evidence).await?;
        let pending:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM proposals WHERE task_id=$1 AND state IN ('proposed','dispatching','uncertain'))")
            .bind(lease.task_id).fetch_one(&mut *tx).await?;
        if pending {
            return Err(Error::Conflict("cannot complete with an unresolved effect"));
        }
        sqlx::query(
            "INSERT INTO task_outcomes(task_id,revision,report,evidence,proposed_by)
             VALUES($1,$2,$3,$4,$5) ON CONFLICT(task_id) DO UPDATE
             SET revision=excluded.revision,report=excluded.report,evidence=excluded.evidence,
                 proposed_by=excluded.proposed_by,reviewed_by=NULL,shared_result=NULL",
        )
        .bind(lease.task_id)
        .bind(ctx.revision)
        .bind(report)
        .bind(evidence)
        .bind(ctx.agent)
        .execute(&mut *tx)
        .await?;
        set_state(&mut tx, lease.task_id, "waiting").await?;
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "task.outcome_proposed",
            json!({"receipts":evidence}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// One readback policy for the reviewer's task, the provider request and
/// receipt persistence. A response-only identifier is unavailable after a crash.
pub(crate) async fn readback_connection(
    tx: &mut Tx<'_>,
    human: &crate::Human,
    task: Uuid,
    seat: Uuid,
    effect: &Effect,
) -> Result<(OperationAccess, bool), Error> {
    use openemployee_domain::integrations::{Segment, Verification};
    let grants = grants_for(tx, seat).await?;
    let connection = operation(tx, effect).await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    let rules = controls(tx).await?;
    if !rules.allows_effect(&effect.capability)
        || (connection.provider == openemployee_domain::browser::PROVIDER
            && !rules.allows_source(&format!("connection.{}", effect.target.connection.simple())))
        || !grants.iter().any(|grant| grant.matches(effect, now))
    {
        return Err(Error::Denied);
    }
    require_reader(tx, seat, effect, &connection.provider, &grants, &rules, now).await?;
    if matches!(
        connection.provider.as_str(),
        "http.openapi" | MEDIAWIKI | NOTION
    ) || effect.capability == zendesk_reply::REPLY
        || jira_comment::provider(&effect.capability).is_some()
    {
        let (revision, policy, expected): (i64, i64, String) = sqlx::query_as(
            "SELECT revision,policy_revision,digest FROM proposals
             WHERE task_id=$1 AND state='uncertain' AND effect=$2 FOR SHARE",
        )
        .bind(task)
        .bind(Json(effect))
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        let base = crate::task_evidence::effect_digest(
            tx,
            task,
            effect,
            effect.digest(task, revision, policy),
        )
        .await?;
        if !rules.allows_source(&format!("connection.{}", effect.target.connection.simple()))
            || connection.bind_review(base) != expected
        {
            return Err(Error::Denied);
        }
    }
    if assigned_comment::requires_live_read(&effect.capability) {
        assigned_comment::recovery(tx, seat, effect).await?;
    }
    if connection.provider == issue_comment::PROVIDER
        && effect.capability == issue_comment::CAPABILITY
    {
        crate::tracker::comment_reader(tx, seat, &effect.target).await?;
    }
    require_calendar_scope(tx, seat, effect, &connection.provider).await?;
    if connection.provider == openemployee_domain::presets::jobs::AIRTABLE {
        require_airtable_read(tx, seat, effect, now).await?;
    }
    // Recovery has lost the PATCH response. Without an attempt identifier
    // at the provider, another writer can produce indistinguishable state.
    if (connection.operation.shared_patch() && connection.operation.idempotency_header.is_none())
        || !matches!(&connection.operation.verification, Verification::Readback { path, .. }
        if !path.iter().any(|piece| matches!(piece, Segment::Response { .. })))
    {
        return Err(Error::Conflict(
            "this effect has no independent readback path",
        ));
    }
    crate::issue_publication::check(tx, seat, task, effect).await?;
    let peer = crate::peer_delegation::reconciliation(tx, human, task, seat, effect).await?;
    Ok((connection, peer))
}

impl Store {
    pub async fn prepare_live_reconciliation(
        &self,
        human: &crate::Human,
        id: Uuid,
    ) -> Result<LivePermit, Error> {
        self.reconciliation_permit(human, id, true).await
    }

    pub async fn recheck_record_reconciliation(
        &self,
        human: &crate::Human,
        permit: &LivePermit,
    ) -> Result<(), Error> {
        if !permit.rename_with_readback()
            && permit.effect.capability != zendesk_reply::REPLY
            && !calendar::scheduling(&permit.effect.capability)
            && !crate::issue_publication::creates(&permit.effect.capability)
            && !(permit.connection.provider == issue_comment::PROVIDER
                && permit.effect.capability == issue_comment::CAPABILITY)
            && !assigned_comment::requires_live_read(&permit.effect.capability)
            && !matches!(
                permit.connection.provider.as_str(),
                "http.openapi"
                    | openemployee_domain::browser::PROVIDER
                    | MEDIAWIKI
                    | openemployee_domain::presets::jobs::NOTION
                    | openemployee_domain::presets::jobs::AIRTABLE
            )
        {
            return Err(Error::Denied);
        }
        let fresh = self
            .reconciliation_permit(human, permit.attempt, false)
            .await?;
        if fresh.connection != permit.connection
            || fresh.recovery_started_at != permit.recovery_started_at
            || fresh.proposal != permit.proposal
            || fresh.effect != permit.effect
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    async fn reconciliation_permit(
        &self,
        human: &crate::Human,
        id: Uuid,
        audit: bool,
    ) -> Result<LivePermit, Error> {
        use crate::jobs::lock_readback_task;
        use crate::work::current_human;
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let (task, proposal, effect, started_at): (
            Uuid,
            Uuid,
            Json<Effect>,
            chrono::DateTime<chrono::Utc>,
        ) = sqlx::query_as(
            "SELECT p.task_id,p.id,p.effect,a.started_at
            FROM attempts a JOIN proposals p ON p.id=a.proposal_id
            WHERE a.id=$1 AND a.outcome='uncertain' AND p.state='uncertain'",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let row = lock_readback_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, row.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::NotFound);
        }
        if row.state != "needs_reconciliation" {
            return Err(Error::Conflict("the task is not awaiting reconciliation"));
        }
        let effect = effect.0;
        if effect.capability == confluence::RESTORE {
            inverse::require_owner(&mut tx, human, row.team_id).await?;
            inverse::check(&mut tx, row.seat_id, task, &effect, None).await?;
        }
        let (connection, peer) =
            readback_connection(&mut tx, human, task, row.seat_id, &effect).await?;
        if connection.provider == issue_comment::PROVIDER
            && effect.capability == issue_comment::CAPABILITY
            && !issue_comment::valid(&effect, proposal)
        {
            return Err(Error::Denied);
        }
        if audit {
            log(
                &mut tx,
                human.id,
                Some(task),
                "effect.reconciliation_requested",
                json!({"attempt_id":id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(LivePermit {
            peer,
            recovery_started_at: Some(started_at),
            comment_assignee: None,
            browser_etag: None,
            attempt: id,
            proposal,
            effect,
            connection,
        })
    }

    pub async fn confirm_live_reconciliation(
        &self,
        human: &crate::Human,
        permit: LivePermit,
        evidence: Value,
    ) -> Result<(), Error> {
        use crate::jobs::lock_readback_task;
        use crate::work::current_human;
        use openemployee_domain::integrations::Verification;
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let task: Uuid = sqlx::query_scalar("SELECT task_id FROM proposals WHERE id=$1")
            .bind(permit.proposal)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let row = lock_readback_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, row.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::NotFound);
        }
        if row.state != "needs_reconciliation" {
            return Err(Error::Conflict("the effect is no longer uncertain"));
        }
        if permit.effect.capability == confluence::RESTORE {
            inverse::require_owner(&mut tx, human, row.team_id).await?;
            inverse::check(&mut tx, row.seat_id, task, &permit.effect, None).await?;
        }
        let (operation, peer) =
            readback_connection(&mut tx, human, task, row.seat_id, &permit.effect).await?;
        if peer != permit.peer || operation != permit.connection {
            return Err(Error::Denied);
        }
        match &operation.operation.verification {
            Verification::Readback {
                pointer, argument, ..
            } if permit.matches_peer_item(&evidence)
                && permit.valid_event_receipt(&evidence)
                && evidence.pointer(pointer) == permit.effect.arguments.get(argument)
                && canonical_json(&evidence).len() <= 64_000 => {}
            _ => return Err(Error::Invalid("readback evidence")),
        }
        let changed=sqlx::query("UPDATE attempts SET outcome='verified' WHERE id=$1 AND proposal_id=$2 AND outcome='uncertain'")
            .bind(permit.attempt).bind(permit.proposal).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict("the effect is no longer uncertain"));
        }
        settle_invitation(&mut tx, &permit, true).await?;
        crate::issue_publication::confirm(&mut tx, &permit, task, &evidence).await?;
        sqlx::query("INSERT INTO receipts(attempt_id,verified,evidence) VALUES($1,true,$2)")
            .bind(permit.attempt)
            .bind(evidence)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE proposals SET state='verified' WHERE id=$1")
            .bind(permit.proposal)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE tasks SET state='queued',revision=revision+1,ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1")
            .bind(task).execute(&mut *tx).await?;
        crate::swarm::advance_receipt(&mut tx, permit.attempt).await?;
        if permit.effect.capability == confluence::RESTORE {
            inverse::outcome(&mut tx, task, permit.attempt).await?;
        }
        log(
            &mut tx,
            human.id,
            Some(task),
            "effect.reconciled",
            json!({"attempt_id":permit.attempt}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
