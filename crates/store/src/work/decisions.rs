//! Only offer a link to an existing decision. This view never advances a task
//! or returns an approval digest, action arguments, evidence or a delivery route.
use super::{
    FIXTURE_COMPANY, FixtureChange, Human, Store, TaskView, Tx, current_human, log, result_check,
};
use crate::{Error, live, peer_delegation, task_evidence, workspace};
use chrono::{DateTime, Utc};
use openemployee_domain::{Effect, EffectKind, Grant};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

const MAX_CHECKS: usize = 128;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Approve,
    Reconcile,
    Verify,
    Computer,
}

impl Kind {
    fn filter(self) -> &'static str {
        match self {
            Self::Approve => "waiting_approval",
            Self::Reconcile => "needs_reconciliation",
            Self::Verify => "waiting",
            Self::Computer => "computer",
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub kind: Option<Kind>,
    pub seat: Option<Uuid>,
    pub after: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct Page {
    pub items: Vec<Item>,
    pub next_after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incoming_handoffs: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub round_checks: Vec<crate::rounds::RoundCheck>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub employee_requests: Vec<crate::EmployeeRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub more_employee_requests: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct Item {
    pub task_id: Uuid,
    pub seat_id: Uuid,
    pub title: String,
    pub revision: i64,
    pub kind: Kind,
    pub requested_at: DateTime<Utc>,
    pub due_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct Candidate {
    #[sqlx(flatten)]
    task: TaskView,
    team_id: Uuid,
    mode: String,
    policy_revision: i64,
    proposal_id: Option<Uuid>,
    digest: Option<String>,
    effect: Option<Value>,
    evidence: Option<Vec<Uuid>>,
    due_at: Option<DateTime<Utc>>,
    received: bool,
    has_dependencies: bool,
    has_calendar: bool,
    has_delivery: bool,
    stopped_computer: bool,
}

// Keyset boundaries describe only a row the actor received. Undated tasks
// sort after all concrete deadlines, including when the prior row is gone.
fn cursor(item: &Item) -> String {
    let mut bytes = [0; 32];
    let due = item.due_at.map_or(i64::MAX, |time| time.timestamp_micros());
    bytes[..8].copy_from_slice(&due.to_be_bytes());
    bytes[8..16].copy_from_slice(&item.requested_at.timestamp_micros().to_be_bytes());
    bytes[16..].copy_from_slice(item.task_id.as_bytes());
    hex::encode(bytes)
}

struct Boundary {
    due: Option<DateTime<Utc>>,
    requested: DateTime<Utc>,
    id: Uuid,
}

fn parse(value: &str) -> Result<Boundary, Error> {
    let invalid = || Error::Invalid("decision cursor");
    let mut bytes = [0; 32];
    hex::decode_to_slice(value, &mut bytes).map_err(|_| invalid())?;
    let micros = |s: &[u8]| s.try_into().map(i64::from_be_bytes).map_err(|_| invalid());
    let date = |us| DateTime::from_timestamp_micros(us).ok_or_else(invalid);
    let due = micros(&bytes[..8])?;
    Ok(Boundary {
        due: (due != i64::MAX).then(|| date(due)).transpose()?,
        requested: date(micros(&bytes[8..16])?)?,
        id: Uuid::from_slice(&bytes[16..]).map_err(|_| invalid())?,
    })
}

async fn candidates(
    tx: &mut Tx<'_>,
    human: &Human,
    admin: bool,
    query: &Query,
    after: Option<&Boundary>,
    task: Option<Uuid>,
) -> Result<Vec<Candidate>, Error> {
    Ok(sqlx::query_as(include_str!("decisions/candidates.sql"))
        .bind(human.id)
        .bind(admin)
        .bind(query.seat)
        .bind(query.kind.map(Kind::filter))
        .bind(FIXTURE_COMPANY)
        .bind(after.and_then(|a| a.due))
        .bind(after.map(|a| a.requested))
        .bind(after.map(|a| a.id))
        .bind(MAX_CHECKS as i64 + 1)
        .bind(task)
        .fetch_all(&mut **tx)
        .await?)
}

// Restrict the normal inbox before pagination. An unrelated first page is
// neither evidence for this event nor a reason to notify a different task.
pub(crate) async fn matches_alert(
    tx: &mut Tx<'_>,
    human: &Human,
    target: &crate::mobile::OperatorAlertTarget,
) -> Result<bool, Error> {
    let admin = current_human(tx, human).await? == "admin";
    let rows = candidates(
        tx,
        human,
        admin,
        &Query::default(),
        None,
        Some(target.task_id),
    )
    .await?;
    let [row] = rows.as_slice() else {
        return Ok(false);
    };
    if row.task.revision != target.revision
        || row.task.updated_at != target.requested_at
        || row.proposal_id != target.proposal_id
        || row.digest != target.digest
    {
        return Ok(false);
    }
    Ok(row.visible_kind(tx, human).await? == Some(target.kind))
}

impl Store {
    pub async fn decisions(&self, human: &Human, query: Query) -> Result<Page, Error> {
        let after = query.after.as_deref().map(parse).transpose()?;
        let limit = query.limit.unwrap_or(25).clamp(1, 50) as usize;
        let mut tx = self.postgres().begin().await?;
        // One snapshot for team authority, the pending record and every proof.
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        let rows = candidates(&mut tx, human, admin, &query, after.as_ref(), None).await?;
        let truncated = rows.len() > MAX_CHECKS;
        let mut items = Vec::new();
        for row in rows.into_iter().take(MAX_CHECKS) {
            let Some(kind) = row.visible_kind(&mut tx, human).await? else {
                continue;
            };
            items.push(Item {
                task_id: row.task.id,
                seat_id: row.task.seat_id,
                title: row.task.title,
                revision: row.task.revision,
                kind,
                requested_at: row.task.updated_at,
                due_at: row.due_at,
            });
            if items.len() > limit {
                break;
            }
        }
        let next_after = if items.len() > limit || truncated {
            // Never advertise a hidden row. A short page still needs a proven
            // visible successor; otherwise ask for a narrower selection.
            if items.len() < 2 {
                return Err(Error::Conflict(
                    "narrow the decision inbox by employee or kind",
                ));
            }
            items.pop();
            items.last().map(cursor)
        } else {
            None
        };
        let overview = after.is_none() && query.kind.is_none() && query.seat.is_none();
        let incoming_handoffs = if overview {
            peer_delegation::incoming_review_count(&mut tx, human, admin).await?
        } else {
            None
        };
        let (employee_requests, more_employee_requests, round_checks) =
            if overview && human.session.is_some() {
                // The round reader restores the caller's session after decision
                // checks which can temporarily select a different evidence reader.
                let checks = crate::rounds::inbox(&mut tx, human).await?;
                let page = crate::cards::requests::inbox(&mut tx, human, None).await?;
                (page.items, page.more.then_some(true), checks)
            } else {
                (Vec::new(), None, Vec::new())
            };
        if admin {
            let mut record = json!({"task_ids":items.iter().map(|i|i.task_id).collect::<Vec<_>>()});
            if let Some(count) = incoming_handoffs {
                record["incoming_handoffs"] = json!(count);
            }
            if !round_checks.is_empty() {
                record["round_ids"] =
                    json!(round_checks.iter().map(|r| r.round_id).collect::<Vec<_>>());
            }
            log(&mut tx, human.id, None, "admin.decisions_inspected", record).await?;
        }
        tx.commit().await?;
        Ok(Page {
            items,
            next_after,
            incoming_handoffs,
            round_checks,
            employee_requests,
            more_employee_requests,
        })
    }
}

impl Candidate {
    async fn visible_kind(&self, tx: &mut Tx<'_>, who: &Human) -> Result<Option<Kind>, Error> {
        match self.check(tx, who).await {
            Ok(kind) => Ok(Some(kind)),
            Err(
                Error::Denied
                | Error::NotFound
                | Error::Conflict(_)
                | Error::Invalid(_)
                | Error::Domain(_),
            ) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn check(&self, tx: &mut Tx<'_>, who: &Human) -> Result<Kind, Error> {
        let task = &self.task;
        // Skip the expensive source graphs only when the same snapshot proves
        // this task has no such dependency. Never substitute request visibility.
        if self.has_dependencies {
            if !task_evidence::readable(tx, task.id, who.id).await? {
                return Err(Error::Denied);
            }
            task_evidence::validate(tx, task.id).await?;
        }
        if self.has_calendar && !live::reply_access(tx, task.id, task.seat_id, true).await? {
            return Err(Error::Denied);
        }
        match task.state.as_str() {
            "waiting_approval" => {
                if self.received {
                    peer_delegation::approval(tx, who, task.id).await?;
                }
                self.approval(tx, who).await?;
                Ok(Kind::Approve)
            }
            "needs_reconciliation" => {
                result_check(tx, task, self.mode != "replay", who, self.team_id)
                    .await?
                    .ok_or(Error::Denied)?;
                Ok(Kind::Reconcile)
            }
            "waiting" if self.stopped_computer => Ok(Kind::Computer),
            "waiting" => {
                let proof = self.evidence.as_deref().ok_or(Error::Denied)?;
                live::outcome_evidence(tx, task.id, task.seat_id, proof).await?;
                if self.has_delivery {
                    workspace::delivery::outcome(tx, task.id, task.seat_id, proof).await?;
                }
                if self.received {
                    peer_delegation::check_child_review(tx, who, task.id).await?;
                }
                Ok(Kind::Verify)
            }
            _ => Err(Error::Denied),
        }
    }

    async fn approval(&self, tx: &mut Tx<'_>, who: &Human) -> Result<(), Error> {
        let task = &self.task;
        let effect: Effect = serde_json::from_value(self.effect.clone().ok_or(Error::Denied)?)
            .map_err(|_| Error::Denied)?;
        effect.check()?;
        let base = effect.digest(task.id, task.revision, self.policy_revision);
        let expected = task_evidence::effect_digest(tx, task.id, &effect, base).await?;
        if !live::inverse::visible(tx, who, self.team_id, task, &effect).await? {
            return Err(Error::Denied);
        }
        let mut expected = expected;
        let grants = if self.mode == "replay" {
            FixtureChange::from_effect(&effect)?;
            sqlx::query_scalar::<_, Json<Grant>>(
                "SELECT grant_spec FROM grants WHERE seat_id=$1 AND revoked_at IS NULL",
            )
            .bind(task.seat_id)
            .fetch_all(&mut **tx)
            .await?
            .into_iter()
            .map(|g| g.0)
            .collect()
        } else {
            let policy = live::controls(tx).await?;
            if !policy.allows_effect(&effect.capability)
                || (effect.capability == crate::admin::search::CAP
                    && !policy.allows_source("egress.web.search"))
                || !policy
                    .allows_source(&format!("connection.{}", effect.target.connection.simple()))
            {
                return Err(Error::Denied);
            }
            let access = live::operation(tx, &effect).await?;
            expected = access.bind_review(expected);
            crate::issue_publication::check(tx, task.seat_id, task.id, &effect).await?;
            if self.mode == "shadow" && access.operation.effect_kind() == EffectKind::Write {
                return Err(Error::Denied);
            }
            if (access.provider == openemployee_domain::presets::issue_comment::PROVIDER
                && effect.capability == openemployee_domain::presets::issue_comment::CAPABILITY)
                || crate::tracker::assigned_comment::requires_live_read(&effect.capability)
            {
                crate::tracker::comment_assignee(tx, task.seat_id, task.id, &effect).await?;
            }
            let grants = live::grants_for(tx, task.seat_id).await?;
            if access.provider == openemployee_domain::presets::jobs::NOTION {
                let now = sqlx::query_scalar("SELECT clock_timestamp()")
                    .fetch_one(&mut **tx)
                    .await?;
                live::require_reader(
                    tx,
                    task.seat_id,
                    &effect,
                    &access.provider,
                    &grants,
                    &policy,
                    now,
                )
                .await?;
            }
            grants
        };
        if self.digest.as_ref() != Some(&expected) {
            return Err(Error::Denied);
        }
        let now = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **tx)
            .await?;
        if !grants.iter().any(|g| g.matches(&effect, now)) {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
