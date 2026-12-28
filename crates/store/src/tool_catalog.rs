//! Manager-facing discovery of deployed connector operations. A listing
//! cannot authorize a task, load a credential or execute an operation.
use crate::{
    Error, Human, Store, live,
    work::{Tx, current_human, log, parse_mode},
};
use chrono::{DateTime, Utc};
use openemployee_domain::{
    EffectKind, Grant, Mode, RolePack, browser,
    controls::CompanyControls,
    integrations::{ModelProfile, Operation},
    presets::jobs,
    valid_id, valid_resource,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub q: Option<String>,
    pub after: Option<Uuid>,
    pub limit: Option<u32>,
}

#[derive(Serialize)]
pub struct Page {
    pub items: Vec<Tool>,
    pub next_after: Option<Uuid>,
}

#[derive(Serialize)]
pub struct Tool {
    pub id: Uuid,
    pub title: String,
    pub capability: String,
    pub provider: String,
    pub effect: EffectKind,
    pub review: &'static str,
    pub scope: &'static str,
    pub required_inputs: usize,
    pub optional_inputs: usize,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct Employee {
    team_id: Uuid,
    mode: String,
    active: bool,
    role: String,
    role_digest: String,
    pack: Json<RolePack>,
    primary_model: Option<Uuid>,
}

#[derive(FromRow)]
struct Candidate {
    id: Uuid,
    provider: String,
    grant_spec: Value,
    definition: Value,
}

impl Store {
    pub async fn seat_tools(&self, who: &Human, seat: Uuid, query: Search) -> Result<Page, Error> {
        let q = query.q.as_deref().unwrap_or_default();
        if q.len() > 128 || q.chars().any(char::is_control) {
            return Err(Error::Invalid("tool search"));
        }
        let limit = query.limit.unwrap_or(25).clamp(1, 50) as usize;
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, who).await? == "admin";
        let employee: Employee = sqlx::query_as(
            "SELECT s.team_id,s.mode,s.role,s.role_digest,s.primary_model,r.pack,
                    p.enabled AND p.kind='agent' AND NOT s.paused AND NOT s.release_pending AS active
             FROM seats s JOIN principals p ON p.id=s.principal_id
             JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
             WHERE s.id=$1 AND ($2 OR EXISTS (
                SELECT 1 FROM memberships m WHERE m.team_id=s.team_id
                 AND m.principal_id=$3 AND m.role='owner' FOR SHARE OF m))
             FOR SHARE OF s,p,r",
        )
        .bind(seat)
        .bind(admin)
        .bind(who.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let mut items = employee.tools(&mut tx, seat, query.after).await?;
        // Match public fields only, after eligibility. A hidden binding must
        // not produce a match, a count, a pagination hint or an audit ID.
        let needle = q.trim().to_ascii_lowercase();
        items.retain(|t| {
            [&t.title, &t.capability, &t.provider]
                .iter()
                .any(|text| text.to_ascii_lowercase().contains(&needle))
        });
        let next_after = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|tool| tool.id)
        } else {
            None
        };
        if admin {
            log(
                &mut tx,
                who.id,
                None,
                "admin.seat_tools_inspected",
                json!({"seat_id":seat, "bindings":items.iter().map(|t|t.id).collect::<Vec<_>>()}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Page { items, next_after })
    }
}

impl Employee {
    async fn tools(
        &self,
        tx: &mut Tx<'_>,
        seat: Uuid,
        after: Option<Uuid>,
    ) -> Result<Vec<Tool>, Error> {
        let mode = parse_mode(&self.mode)?;
        if !self.active
            || mode == Mode::Replay
            || self.pack.role != self.role
            || self.pack.validate().is_err()
            || self.pack.digest() != self.role_digest
        {
            return Ok(Vec::new());
        }
        // Inspect the primary's data policy without loading any model or
        // connector secret. This is not a task and must not pin a model.
        let profile: Option<Json<ModelProfile>> = sqlx::query_scalar(
            "SELECT profile FROM model_profiles WHERE id=$1 AND enabled
             AND (unavailable_until IS NULL OR unavailable_until<=clock_timestamp()) FOR SHARE",
        )
        .bind(self.primary_model)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(Json(model)) = profile else {
            return Ok(Vec::new());
        };
        if !model.available_to(self.team_id, seat) || !model.data.permits("human.request") {
            return Ok(Vec::new());
        }
        let candidates: Vec<Candidate> = sqlx::query_as(
            "SELECT b.id,c.provider,b.grant_spec,o.definition
             FROM grants g
             JOIN eligible_bindings b ON b.id=g.binding_id AND b.enabled AND b.grant_spec=g.grant_spec
             JOIN connections c ON c.id=b.connection_id AND c.enabled
             JOIN operations o ON o.connection_id=c.id AND o.capability=b.capability
             WHERE g.seat_id=$1 AND g.revoked_at IS NULL AND b.team_id=$2
               AND (c.team_id IS NULL OR c.team_id=$2)
               AND b.grant_spec->>'connection'=c.id::text AND b.grant_spec->>'capability'=b.capability
               AND ($3::uuid IS NULL OR b.id>$3)
             ORDER BY b.id FOR SHARE OF g,b,c,o",
        )
        .bind(seat)
        .bind(self.team_id)
        .bind(after)
        .fetch_all(&mut **tx)
        .await?;
        let controls = live::controls(tx).await?;
        if !controls.allows_source("human.request") {
            return Ok(Vec::new());
        }
        let now = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **tx)
            .await?;
        Ok(candidates
            .into_iter()
            .filter_map(|c| c.describe(&self.pack, mode, &model, &controls, now))
            .collect())
    }
}

impl Candidate {
    fn describe(
        self,
        role: &RolePack,
        mode: Mode,
        model: &ModelProfile,
        controls: &CompanyControls,
        now: DateTime<Utc>,
    ) -> Option<Tool> {
        let grant: Grant = serde_json::from_value(self.grant_spec).ok()?;
        let source = format!("connection.{}", grant.connection.simple());
        if !valid_id(&self.provider)
            || !valid_resource(&grant.resource)
            || grant.expires_at.is_some_and(|at| at <= now)
            || grant.capability == jobs::confluence::RESTORE
            || !role.capabilities.contains(&grant.capability)
            || !controls.allows_effect(&grant.capability)
            || !controls.allows_source(&source)
            || !model.data.permits(&source)
        {
            return None;
        }
        let op: Operation = serde_json::from_value(self.definition).ok()?;
        op.validate().ok()?;
        Store::validate_binding(&self.provider, &op, &grant).ok()?;
        let effect = op.effect_kind();
        let write = effect == EffectKind::Write;
        let web = matches!(grant.capability.as_str(), "web.search" | "web.read");
        if op.capability != grant.capability
            || (self.provider == "mcp") != op.mcp.is_some()
            || (write && (mode == Mode::Shadow || web))
            || (grant.capability == "web.read" && self.provider != "public.web")
            || jobs::preset(&self.provider).is_some_and(|p| !p.operations().contains(&op))
            || (self.provider == browser::PROVIDER
                && (!controls.allows_effect("workspace.browser")
                    || !role
                        .browser_guides
                        .iter()
                        .any(|guide| guide.matches_operation(&op))))
        {
            return None;
        }
        let required_inputs = op
            .arguments
            .iter()
            .filter(|(key, arg)| arg.required || grant.arguments.contains_key(*key))
            .count();
        let review = if web
            || browser::requires_confirmation(role, &self.provider, &grant.capability)
            || grant.require_review
            || controls.require_review.contains(&grant.capability)
            || (write && mode == Mode::Supervised)
        {
            "required"
        } else {
            "checked_at_use"
        };
        Some(Tool {
            id: self.id,
            title: title(&grant.capability, effect),
            capability: grant.capability,
            provider: self.provider,
            effect,
            review,
            scope: if grant.include_children {
                "subtree"
            } else {
                "exact"
            },
            required_inputs,
            optional_inputs: op.arguments.len() - required_inputs,
            expires_at: grant.expires_at,
        })
    }
}

// A name such as "ticket.read" is not evidence of a read. Classify the
// operation first; never display provider-supplied descriptions or templates.
fn title(capability: &str, effect: EffectKind) -> String {
    use EffectKind::{Read, Write};
    match (effect, capability) {
        (Read, "web.read") => "Read a public web page",
        (Read, "web.search") => "Search the web",
        (Read, "mail.message.read") => "Read an email",
        (Read, "chat.channel.read") => "Look up a chat channel",
        (Read, "file.metadata.read") => "Check file details",
        (Read, "calendar.event.read") => "Check a calendar event",
        (Read, "calendar.event.responses") => "Check invitation responses",
        (Read, "calendar.event.cancellation_status") => "Check whether a meeting was canceled",
        (Write, "calendar.event.create") => "Schedule a meeting",
        (Write, "calendar.event.reschedule") => "Reschedule a meeting",
        (Write, "calendar.event.rename") => "Rename a calendar event",
        (Read, "knowledge.page.read") => "Read a knowledge page",
        (Read, "knowledge.wiki.read") => "Read a MediaWiki text page",
        (Write, "knowledge.wiki.amend") => "Correct text on a MediaWiki page",
        (Write, "knowledge.page.review") => "Update a page review",
        (Read, "tracker.issue.read" | "development.issue.read") => "Read an issue",
        (Write, "tracker.issue.rename") => "Rename an issue",
        (Write, "tracker.issue.comment") => "Comment on an issue",
        (Write, "tracker.linear.issue.comment") => "Comment on an assigned Linear issue",
        (Write, "tracker.jira.cloud.issue.comment") => "Comment on an assigned Jira Cloud issue",
        (Write, "tracker.jira.data_center.issue.comment") => {
            "Comment on an assigned Jira Data Center issue"
        }
        (Write, "tracker.issue.create") => "Create a GitHub issue for review",
        (Write, "tracker.linear.issue.create") => "Create a Linear issue for review",
        (Write, "tracker.jira.data_center.issue.create") => {
            "Create a Jira Data Center issue for review"
        }
        (Write, "tracker.jira.cloud.issue.create") => "Create a Jira Cloud issue for review",
        (Write, "development.issue.assign") => "Assign an issue",
        (Read, "development.change.read") => "Check a proposed code change",
        (Write, "development.change.merge") => "Merge a code change",
        (Write, "development.change.submit") => "Submit a code change",
        (Write, "development.deploy") => "Deploy a release",
        (Write, "development.agent.request") => "Request coding help",
        (Read, "project.task.read") => "Read a project task",
        (Write, "project.task.assign") => "Assign a project task",
        (Write, "project.task.estimate") => "Update a time estimate",
        (Write, "project.risk.update") => "Update project risk",
        (Read, "support.case.read") => "Read a support ticket",
        (Read, "support.case.status") => "Check a ticket's current status",
        (Write, "support.case.assign") => "Assign a support ticket",
        (Write, "support.case.classify") => "Classify a support ticket",
        (Write, "support.case.reply") => "Post a public reply on an open ticket",
        (Write, "support.case.pending") => "Mark a support ticket pending",
        (Read, "accounting.invoice.read") => "Read an invoice",
        (Write, "accounting.invoice.annotate") => "Add an invoice note",
        (Read, "payment.intent.read") => "Check a payment",
        (Write, "payment.intent.link") => "Link a payment to an invoice",
        (Read, "hr.profile.read") => "Read an employee profile",
        (Read, "hr.employment.read") => "Check employment details",
        (Write, "hr.profile.preferred_name") => "Update a preferred name",
        (Read, "crm.opportunity.read") => "Read a sales opportunity",
        (Write, "crm.opportunity.assign") => "Assign a sales opportunity",
        (Write, "crm.forecast.update") => "Update a sales forecast",
        (Write, "crm.order.handoff") => "Hand off an order",
        (Read, "reliability.deployment.read") => "Check a deployment",
        (Write, "reliability.deployment.link") => "Link an incident to a deployment",
        (Read, "qa.retest.record") => "Check retest results",
        (Read, _) => "Read from an approved integration",
        (Write, _) => "Make a change through an approved integration",
    }
    .to_owned()
}
