use chrono::{DateTime, Utc};
use openemployee_domain::{
    Effect, Grant, RolePack, canonical_json, content::filter_sources, controls::CompanyControls,
    sha256, valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Lease, ModelAccess, ReplayProfile, Store,
    jobs::{lock_task, text_ok},
    live::{controls, grants_for},
    releases::{at_checkpoint, invalidate_proposed, owns},
    replay::replay_profile,
    work::{Tx, can_review, current_human, log},
};

const MAX_ACTIVE: i64 = 8;

mod coverage;
pub use desk::{Learning, LearningAction, LearningResult};

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SkillBasis {
    Receipt { attempt_id: Uuid },
    Feedback { feedback_id: Uuid },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSkill {
    pub name: String,
    pub duty: String,
    pub method: String,
    pub basis: SkillBasis,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftSkill {
    pub duty: String,
    pub basis: SkillBasis,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPin {
    pub expected: Option<Uuid>,
    pub version: Option<Uuid>,
}

#[derive(Serialize)]
pub struct SkillHint {
    pub version: Uuid,
    pub duty: String,
    pub method: String,
    #[serde(skip)]
    capability: Option<String>,
}

#[derive(Serialize, FromRow)]
pub struct SkillVersion {
    pub id: Uuid,
    pub name: String,
    pub duty: String,
    pub role_digest: String,
    pub created_at: DateTime<Utc>,
    pub active: bool,
    pub replayed: bool,
    pub generated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip)]
    seat_id: Uuid,
    #[serde(skip)]
    task_id: Uuid,
    #[serde(skip)]
    attempt_id: Option<Uuid>,
    #[serde(skip)]
    feedback_id: Option<Uuid>,
}

pub struct SkillReplay {
    pub profile: ReplayProfile,
    pub suite: Value,
    pub hint: SkillHint,
    pub coverage: Value,
    seat: Uuid,
    suite_digest: String,
    replay_digest: String,
    run_id: Uuid,
    prior_head: Option<Uuid>,
    decision_seq: Option<i64>,
    auto_at_start: bool,
    reviewer: Reviewer,
    reviewed_task: Option<(Uuid, i64)>,
}

#[derive(FromRow)]
struct Seat {
    team_id: Uuid,
    role: String,
    role_digest: String,
    primary_model: Option<Uuid>,
    fallback_model: Option<Uuid>,
    auto_promote_skills: bool,
}

macro_rules! versions {
    ($tail:literal) => {
        concat!(
            "SELECT v.id,v.seat_id,v.task_id,v.role_digest,v.name,v.duty,v.method,v.generated,
            v.attempt_id,v.feedback_id,v.created_at,
            (h.version IS NOT NULL) AS active,
            EXISTS(SELECT 1 FROM seat_skill_checks c WHERE c.skill_id=v.id AND c.state='passed') AS replayed
        FROM seat_skill_versions v LEFT JOIN seat_skill_heads h ON h.version=v.id",
            $tail
        )
    };
}

mod desk;

async fn seat(tx: &mut Tx<'_>, id: Uuid) -> Result<Seat, Error> {
    sqlx::query_as("SELECT s.team_id,s.role,s.role_digest,s.primary_model,s.fallback_model,s.auto_promote_skills
        FROM seats s JOIN principals p ON p.id=s.principal_id WHERE s.id=$1 AND p.enabled FOR UPDATE OF s")
        .bind(id).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)
}

async fn version(tx: &mut Tx<'_>, seat: Uuid, id: Uuid) -> Result<SkillVersion, Error> {
    sqlx::query_as(versions!(" WHERE v.seat_id=$1 AND v.id=$2"))
        .bind(seat)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)
}

async fn recent_versions(
    tx: &mut Tx<'_>,
    seat: Uuid,
    config: &Seat,
    maximum: i64,
) -> Result<Vec<SkillVersion>, Error> {
    // A burst of untested drafts must not bury the current pins or every
    // rollback option. Shortlist two earlier passes per name; callers still
    // check source access and eligibility before showing or using a method.
    let retained: Vec<Uuid> = sqlx::query_scalar(
        "SELECT version FROM seat_skill_heads WHERE seat_id=$1
         UNION ALL
         SELECT prior.id FROM seat_skill_heads h
         JOIN seat_skill_versions chosen ON chosen.id=h.version
         CROSS JOIN LATERAL (
            SELECT v.id FROM seat_skill_versions v
            JOIN seat_skill_checks c ON c.skill_id=v.id AND c.model_id=$2
            JOIN model_replay_checks r ON r.profile_id=c.model_id AND r.role=$3 AND r.role_digest=$4
            WHERE v.seat_id=h.seat_id AND v.name=h.name AND v.role_digest=$4
              AND (v.created_at,v.id)<(chosen.created_at,chosen.id)
              AND c.state='passed' AND r.suite IS NOT NULL AND r.evidence->>'suite_sha256'=c.suite_digest
              AND NOT EXISTS (SELECT FROM task_feedback f WHERE f.id=v.feedback_id AND f.revoked_at IS NOT NULL)
            ORDER BY v.created_at DESC,v.id DESC LIMIT 2
         ) prior WHERE h.seat_id=$1",
    )
    .bind(seat)
    .bind(config.primary_model)
    .bind(&config.role)
    .bind(&config.role_digest)
    .fetch_all(&mut **tx)
    .await?;
    // Eight pins plus two prior passes each occupy at most 24 slots.
    // Fill the rest with the newest drafts, even when few names are pinned.
    let remaining = (maximum - retained.len() as i64).max(0);
    Ok(sqlx::query_as(versions!(
        " WHERE v.seat_id=$1 AND v.id IN (
            SELECT unnest($2::uuid[]) UNION ALL
            (SELECT id FROM seat_skill_versions WHERE seat_id=$1 AND id<>ALL($2)
             ORDER BY created_at DESC,id DESC LIMIT $3)
        ) ORDER BY v.created_at DESC,v.id DESC LIMIT $4"
    ))
    .bind(seat)
    .bind(retained)
    .bind(remaining)
    .bind(maximum)
    .fetch_all(&mut **tx)
    .await?)
}

async fn head(tx: &mut Tx<'_>, seat: Uuid, name: &str) -> Result<Option<Uuid>, Error> {
    Ok(
        sqlx::query_scalar("SELECT version FROM seat_skill_heads WHERE seat_id=$1 AND name=$2")
            .bind(seat)
            .bind(name)
            .fetch_optional(&mut **tx)
            .await?,
    )
}

// The seat lock orders these decisions and their operational history rows.
// Compare the last decision, not just its value: a rollback can restore the
// same pin, and turning automatic activation back on starts a new opt-in.
async fn last_decision(
    tx: &mut Tx<'_>,
    seat: Uuid,
    name: Option<&str>,
) -> Result<Option<i64>, Error> {
    Ok(sqlx::query_scalar(
        "SELECT seq FROM history WHERE task_id IS NULL AND detail->>'seat'=$1
         AND (event='skill.review_changed' OR
              (event='skill.pinned' AND ($2::text IS NULL OR detail->>'name'=$2)))
         ORDER BY seq DESC LIMIT 1",
    )
    .bind(seat.to_string())
    .bind(name)
    .fetch_optional(&mut **tx)
    .await?)
}

struct Evidence {
    sources: Vec<String>,
    capability: Option<String>,
}

struct Source {
    task_id: Uuid,
    seat_id: Uuid,
    attempt_id: Option<Uuid>,
    feedback_id: Option<Uuid>,
}

impl SkillVersion {
    fn source(&self) -> Source {
        Source {
            task_id: self.task_id,
            seat_id: self.seat_id,
            attempt_id: self.attempt_id,
            feedback_id: self.feedback_id,
        }
    }
}

async fn evidence_sources(
    tx: &mut Tx<'_>,
    v: &Source,
    grants: &[Grant],
    now: DateTime<Utc>,
) -> Result<Option<Evidence>, Error> {
    let team: Option<Uuid> = sqlx::query_scalar(
        "SELECT s.team_id FROM tasks t JOIN seats s ON s.id=t.seat_id
         WHERE t.id=$1 AND s.id=$2 AND t.state NOT IN ('canceled','closed')
         AND NOT EXISTS(SELECT 1 FROM discovered_work d WHERE d.task_id=t.id)
         AND NOT EXISTS(SELECT 1 FROM task_knowledge_dependencies d WHERE d.task_id=t.id)
         AND NOT EXISTS(SELECT 1 FROM mail_items m WHERE m.task_id=t.id)",
    )
    .bind(v.task_id)
    .bind(v.seat_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(team) = team else { return Ok(None) };
    let mut sources = vec!["learning.skill".into(), "human.request".into()];
    let route: Option<(Uuid, bool)> = sqlx::query_as(
        "SELECT r.connection_id,c.enabled AND r.withdrawn_at IS NULL FROM task_reply_routes r JOIN connections c ON c.id=r.connection_id WHERE r.task_id=$1",
    ).bind(v.task_id).fetch_optional(&mut **tx).await?;
    if let Some((connection, enabled)) = route {
        if !enabled || v.feedback_id.is_some() {
            return Ok(None);
        }
        sources.push(format!("connection.{}", connection.simple()));
    }
    let mut capability = None;
    if let Some(attempt) = v.attempt_id {
        // A successful provider operation is not proof of a successful job.
        // Both authored and generated methods need this exact reviewed outcome.
        let outcome: Option<(Json<Effect>, Uuid)> = sqlx::query_as(
            "SELECT p.effect,o.reviewed_by FROM receipts r JOIN attempts a ON a.id=r.attempt_id
             JOIN proposals p ON p.id=a.proposal_id JOIN seats s ON s.id=a.seat_id
             JOIN tasks t ON t.id=p.task_id AND t.seat_id=s.id
             JOIN task_outcomes o ON o.task_id=t.id AND o.revision=t.revision
             JOIN role_versions rv ON rv.role=s.role AND rv.digest=s.role_digest
             WHERE a.id=$1 AND a.seat_id=$2 AND p.task_id=$3 AND r.verified
             AND a.outcome='verified' AND p.state='verified'
             AND t.state='done' AND o.reviewed_by IS NOT NULL
             AND o.proposed_by=s.principal_id AND a.id=ANY(o.evidence)
             AND rv.pack->'capabilities' ? (p.effect->>'capability')",
        )
        .bind(attempt)
        .bind(v.seat_id)
        .bind(v.task_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((Json(effect), reviewer)) = outcome else {
            return Ok(None);
        };
        if !grants.iter().any(|grant| grant.matches(&effect, now))
            || !controls(tx).await?.allows_effect(&effect.capability)
            || !can_review(tx, reviewer, team).await?
        {
            return Ok(None);
        }
        capability = Some(effect.capability);
        sources.push(format!("connection.{}", effect.target.connection.simple()));
    } else {
        let author: Option<Uuid> = sqlx::query_scalar(
            "SELECT author_id FROM task_feedback WHERE id=$1 AND task_id=$2 AND seat_id=$3
             AND scope='task' AND revoked_at IS NULL",
        )
        .bind(v.feedback_id)
        .bind(v.task_id)
        .bind(v.seat_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(author) = author else {
            return Ok(None);
        };
        if !can_review(tx, author, team).await? {
            return Ok(None);
        }
        sources.push("human.feedback".into());
    }
    Ok(Some(Evidence {
        sources,
        capability,
    }))
}

async fn hint(
    tx: &mut Tx<'_>,
    v: &SkillVersion,
    model: &ModelAccess,
    grants: &[Grant],
) -> Result<Option<SkillHint>, Error> {
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    let Some(Evidence {
        sources,
        capability,
    }) = evidence_sources(tx, &v.source(), grants, now).await?
    else {
        return Ok(None);
    };
    let controls = controls(tx).await?;
    if sources
        .iter()
        .any(|source| !model.profile.data.permits(source))
    {
        return Ok(None);
    }
    let method = v
        .method
        .clone()
        .ok_or(Error::Invalid("stored skill method"))?;
    let source_rules = crate::content::current(tx, v.seat_id).await?;
    if !readable_method(&method, &sources, &controls, &source_rules) {
        return Ok(None);
    }
    Ok(Some(SkillHint {
        version: v.id,
        duty: v.duty.clone(),
        method,
        capability,
    }))
}

fn readable_method(
    method: &str,
    sources: &[String],
    controls: &CompanyControls,
    source_rules: &crate::SourceRules,
) -> bool {
    if sources.iter().any(|s| !controls.allows_source(s)) {
        return false;
    }
    // Redaction would change the method whose exact text was reviewed.
    let held = json!(method);
    let mut checked = held.clone();
    let tags = sources.iter().map(String::as_str).collect::<Vec<_>>();
    filter_sources(&mut checked, &tags, &source_rules.rules, &mut Vec::new()) && checked == held
}

async fn has_check(
    tx: &mut Tx<'_>,
    skill: Uuid,
    model: Uuid,
    role: &str,
    digest: &str,
) -> Result<bool, Error> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM seat_skill_checks c
        JOIN model_replay_checks r ON r.profile_id=c.model_id AND r.evidence->>'suite_sha256'=c.suite_digest
        WHERE c.skill_id=$1 AND c.model_id=$2 AND r.role=$3 AND r.role_digest=$4
        AND c.state='passed' AND r.suite IS NOT NULL)")
        .bind(skill).bind(model).bind(role).bind(digest).fetch_one(&mut **tx).await?)
}

async fn activate(
    tx: &mut Tx<'_>,
    who: Uuid,
    id: Uuid,
    name: &str,
    new: Option<Uuid>,
) -> Result<(), Error> {
    if head(tx, id, name).await? == new {
        return Ok(());
    }
    if let Some(version) = new {
        sqlx::query(
            "INSERT INTO seat_skill_heads(seat_id,name,version) VALUES($1,$2,$3)
            ON CONFLICT(seat_id,name) DO UPDATE SET version=excluded.version",
        )
        .bind(id)
        .bind(name)
        .bind(version)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query("DELETE FROM seat_skill_heads WHERE seat_id=$1 AND name=$2")
            .bind(id)
            .bind(name)
            .execute(&mut **tx)
            .await?;
    }
    invalidate_proposed(tx, id).await?;
    log(
        tx,
        who,
        None,
        "skill.pinned",
        json!({"seat":id,"name":name,"version":new}),
    )
    .await
}

async fn method_checkpoint(tx: &mut Tx<'_>, seat: Uuid) -> Result<bool, Error> {
    if !at_checkpoint(tx, seat).await? {
        return Ok(false);
    }
    // Approval releases the lease and requeues the exact proposal. Do not
    // invalidate it between approval and pickup. A held task can be replanned
    // after the owner fixes its prerequisites.
    Ok(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM tasks t JOIN proposals p ON p.task_id=t.id
            JOIN approvals a ON a.proposal_id=p.id AND a.digest=p.digest
            WHERE t.seat_id=$1 AND t.state='queued' AND p.state='proposed'
              AND p.revision=t.revision AND a.expires_at>clock_timestamp())",
    )
    .bind(seat)
    .fetch_one(&mut **tx)
    .await?)
}

async fn version_allowed(
    tx: &mut Tx<'_>,
    seat: &Seat,
    v: &SkillVersion,
    model: &ModelAccess,
    grants: &[Grant],
) -> Result<Option<SkillHint>, Error> {
    if v.role_digest != seat.role_digest
        || !model.profile.available_to(seat.team_id, v.seat_id)
        || !has_check(tx, v.id, model.id, &seat.role, &seat.role_digest).await?
    {
        return Ok(None);
    }
    hint(tx, v, model, grants).await
}

pub(crate) async fn for_plan(
    tx: &mut Tx<'_>,
    lease: &Lease,
    model: &ModelAccess,
    grants: &[Grant],
) -> Result<Vec<SkillHint>, Error> {
    let candidates: Vec<SkillVersion> = sqlx::query_as(versions!(
        " WHERE v.seat_id=$1 AND h.version IS NOT NULL ORDER BY v.name LIMIT $2"
    ))
    .bind(lease.seat_id)
    .bind(MAX_ACTIVE)
    .fetch_all(&mut **tx)
    .await?;
    let mut skills = Vec::new();
    if !candidates.is_empty() {
        let config = seat(tx, lease.seat_id).await?;
        for v in candidates {
            if let Some(hint) = version_allowed(tx, &config, &v, model, grants).await? {
                skills.push(hint);
            }
        }
    }
    sqlx::query(
        "UPDATE tasks SET plan_skills=$2 WHERE id=$1
            AND (plan_skills=$2 OR NOT EXISTS (SELECT 1 FROM proposals p
                WHERE p.task_id=$1 AND p.state IN ('proposed','dispatching','uncertain')))
            RETURNING id",
    )
    .bind(lease.task_id)
    .bind(skills.iter().map(|s| s.version).collect::<Vec<_>>())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict(
        "the pending action has different skill inputs",
    ))?;
    Ok(skills)
}

pub(crate) async fn for_dispatch(
    tx: &mut Tx<'_>,
    lease: &Lease,
    grants: &[Grant],
    attempt: Option<Uuid>,
) -> Result<Vec<Uuid>, Error> {
    let (ids, model_id): (Vec<Uuid>, Option<Uuid>) =
        sqlx::query_as("SELECT t.plan_skills,t.pinned_model FROM tasks t WHERE t.id=$1
            AND ($2::uuid IS NULL OR EXISTS(SELECT 1 FROM attempts a WHERE a.id=$2
              AND a.skill_versions=t.plan_skills
              AND (cardinality(a.skill_versions)=0 OR a.model_id IS NOT DISTINCT FROM t.pinned_model)))")
            .bind(lease.task_id)
            .bind(attempt)
            .fetch_optional(&mut **tx)
            .await?.ok_or(Error::Conflict("the recorded skill inputs changed"))?;
    if !ids.is_empty() {
        let config = seat(tx, lease.seat_id).await?;
        let model: ModelAccess = sqlx::query_as(
            "SELECT id,profile,secret FROM model_profiles WHERE id=$1 AND enabled FOR SHARE",
        )
        .bind(model_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        for id in &ids {
            let v = version(tx, lease.seat_id, *id).await?;
            if !v.active
                || version_allowed(tx, &config, &v, &model, grants)
                    .await?
                    .is_none()
            {
                return Err(Error::Conflict(
                    "a skill used in the proposal no longer has valid evidence",
                ));
            }
        }
    }
    Ok(ids)
}

async fn capacity(tx: &mut Tx<'_>, seat: Uuid, prior: Option<Uuid>) -> Result<bool, Error> {
    if prior.is_some() {
        return Ok(true);
    }
    Ok(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM seat_skill_heads WHERE seat_id=$1")
            .bind(seat)
            .fetch_one(&mut **tx)
            .await?
            < MAX_ACTIVE,
    )
}

#[derive(Clone, Copy, PartialEq)]
struct Reviewer {
    actor: Uuid,
    assignment: Option<Uuid>,
}

// current_human holds the principal and session locks. A team role can end
// and be granted again while a replay is outside the transaction.
async fn check_reviewer(
    tx: &mut Tx<'_>,
    human: &Human,
    kind: &str,
    seat: &Seat,
) -> Result<Reviewer, Error> {
    let assignment = if kind == "admin" {
        None
    } else {
        Some(
            sqlx::query_scalar(
                "SELECT assignment_id FROM memberships WHERE team_id=$1 AND principal_id=$2
             AND role IN ('owner','reviewer') FOR SHARE",
            )
            .bind(seat.team_id)
            .bind(human.id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?,
        )
    };
    Ok(Reviewer {
        actor: human.id,
        assignment,
    })
}

struct Baseline {
    profile: ReplayProfile,
    suite: Value,
    suite_digest: String,
}

async fn baseline(
    tx: &mut Tx<'_>,
    id: Uuid,
    config: &Seat,
    model: Uuid,
) -> Result<Baseline, Error> {
    let profile = replay_profile(tx, model, &config.role, &config.role_digest).await?;
    if !profile.model.profile.available_to(config.team_id, id) {
        return Err(Error::Denied);
    }
    let (suite, suite_digest): (Value, String) = sqlx::query_as(
        "SELECT suite,evidence->>'suite_sha256' FROM model_replay_checks
         WHERE profile_id=$1 AND role=$2 AND role_digest=$3 AND suite IS NOT NULL",
    )
    .bind(model)
    .bind(&config.role)
    .bind(&config.role_digest)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict(
        "run the complete role replay before testing a skill",
    ))?;
    if suite_digest != sha256(&canonical_json(&suite)) {
        return Err(Error::Conflict(
            "the saved replay suite failed integrity verification",
        ));
    }
    Ok(Baseline {
        profile,
        suite,
        suite_digest,
    })
}

async fn skill_replay(
    tx: &mut Tx<'_>,
    reviewer: Reviewer,
    id: Uuid,
    config: &Seat,
    v: &SkillVersion,
    model: Uuid,
) -> Result<SkillReplay, Error> {
    if v.role_digest != config.role_digest
        || ![config.primary_model, config.fallback_model].contains(&Some(model))
    {
        return Err(Error::Conflict(
            "skill replay must use the seat's current role and model",
        ));
    }
    let Baseline {
        profile,
        mut suite,
        suite_digest,
    } = baseline(tx, id, config, model).await?;
    let grants = grants_for(tx, id).await?;
    let hint = hint(tx, v, &profile.model, &grants)
        .await?
        .ok_or(Error::Denied)?;
    let coverage = coverage::select(&mut suite, &v.duty, hint.capability.as_deref())?;
    let replay_digest = sha256(&canonical_json(&suite));
    Ok(SkillReplay {
        profile,
        suite,
        hint,
        coverage,
        seat: id,
        suite_digest,
        replay_digest,
        run_id: Uuid::new_v4(),
        prior_head: head(tx, id, &v.name).await?,
        decision_seq: last_decision(tx, id, Some(&v.name)).await?,
        auto_at_start: config.auto_promote_skills,
        reviewer,
        reviewed_task: None,
    })
}

// Do not turn a customer's answer, a correction's free text or a provider
// payload into standing instructions. Reuse only the published duty and the
// operation independently confirmed for this seat.
fn draft_method(
    duty: &openemployee_domain::Duty,
    capability: Option<&str>,
) -> Result<(String, String), Error> {
    let proof = duty
        .evidence
        .first()
        .ok_or(Error::Invalid("duty has no expected evidence"))?;
    let action = match capability {
        Some(cap) => format!(
            "Before using {cap}, confirm the current target and request. Afterward, verify the provider's receipt against the intended change."
        ),
        None => "Cross-check against current records. If the evidence conflicts, ask the reviewer to resolve the discrepancy.".to_owned(),
    };
    let method = format!(
        "{action} Check all evidence for duty {}, starting with: {proof} Hold if required evidence or an authorized tool is missing.",
        duty.id
    );
    let family = sha256(&canonical_json(&json!([duty.id, capability])));
    let name = format!(
        "verify-{}-{}",
        &duty.id[..duty.id.len().min(64)],
        &family[..12]
    );
    Ok((name, method))
}

impl Store {
    pub async fn suggest_skill(
        &self,
        human: &Human,
        task: Uuid,
        input: NewSkill,
    ) -> Result<Uuid, Error> {
        if !valid_id(&input.name) || !valid_id(&input.duty) || !text_ok(&input.method, 2000) {
            return Err(Error::Invalid("skill method or duty"));
        }
        let draft = DraftSkill {
            duty: input.duty,
            basis: input.basis,
        };
        self.record_skill(human, task, draft, Some((input.name, input.method)))
            .await
            .map(|v| v.0)
    }

    pub async fn draft_skill(
        &self,
        human: &Human,
        task: Uuid,
        input: DraftSkill,
    ) -> Result<(Uuid, bool), Error> {
        self.record_skill(human, task, input, None).await
    }

    async fn record_skill(
        &self,
        human: &Human,
        task: Uuid,
        input: DraftSkill,
        authored: Option<(String, String)>,
    ) -> Result<(Uuid, bool), Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let task = lock_task(&mut tx, task).await?;
        let config = seat(&mut tx, task.seat_id).await?;
        check_reviewer(&mut tx, human, &kind, &config).await?;
        let pack = skill_pack(&mut tx, &config).await?;
        let result = record(&mut tx, human, &task, &config, &pack, input, authored).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn seat_skills(&self, human: &Human, id: Uuid) -> Result<Vec<SkillVersion>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let config = seat(&mut tx, id).await?;
        check_reviewer(&mut tx, human, &kind, &config).await?;
        let mut history = recent_versions(&mut tx, id, &config, 100).await?;
        let grants = grants_for(&mut tx, id).await?;
        let controls = controls(&mut tx).await?;
        let rules = crate::content::current(&mut tx, id).await?;
        for v in &mut history {
            let proof = evidence_sources(&mut tx, &v.source(), &grants, Utc::now()).await?;
            if !v
                .method
                .as_deref()
                .zip(proof)
                .is_some_and(|(method, proof)| {
                    readable_method(method, &proof.sources, &controls, &rules)
                })
            {
                v.method = None;
            }
        }
        log(
            &mut tx,
            human.id,
            None,
            "skill.history_inspected",
            json!({"seat":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(history)
    }

    pub async fn set_skill_review(&self, human: &Human, id: Uuid, auto: bool) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let config = seat(&mut tx, id).await?;
        check_reviewer(&mut tx, human, &kind, &config).await?;
        owns(&mut tx, human, &kind, config.team_id).await?;
        set_review(&mut tx, human, id, auto).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn prepare_skill_replay(
        &self,
        human: &Human,
        id: Uuid,
        skill: Uuid,
        model: Uuid,
    ) -> Result<SkillReplay, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let config = seat(&mut tx, id).await?;
        let reviewer = check_reviewer(&mut tx, human, &kind, &config).await?;
        let replay = start_replay(&mut tx, reviewer, id, &config, skill, model).await?;
        tx.commit().await?;
        Ok(replay)
    }

    pub async fn finish_skill_replay(
        &self,
        human: &Human,
        run: &SkillReplay,
        evidence: &Value,
    ) -> Result<bool, Error> {
        let passed = coverage::verdict(run, evidence)?;
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        if let Some((id, revision)) = run.reviewed_task {
            let task = lock_task(&mut tx, id).await?;
            if !crate::task_evidence::readable(&mut tx, id, human.id).await? {
                return Err(Error::NotFound);
            }
            if task.seat_id != run.seat || task.revision != revision {
                return Err(Error::Conflict("the reviewed task changed during replay"));
            }
        }
        let config = seat(&mut tx, run.seat).await?;
        let reviewer = check_reviewer(&mut tx, human, &kind, &config).await?;
        if run.reviewer != reviewer {
            return Err(Error::Denied);
        }
        if run.reviewed_task.is_some() && config.primary_model != Some(run.profile.model.id) {
            return Err(Error::Conflict("the primary model changed during replay"));
        }
        let v = version(&mut tx, run.seat, run.hint.version).await?;
        let fresh = skill_replay(
            &mut tx,
            reviewer,
            run.seat,
            &config,
            &v,
            run.profile.model.id,
        )
        .await?;
        if fresh.suite_digest != run.suite_digest
            || fresh.replay_digest != run.replay_digest
            || sha256(&canonical_json(&run.suite)) != run.replay_digest
            || fresh.coverage != run.coverage
            || fresh.hint.method != run.hint.method
            || fresh.hint.duty != run.hint.duty
        {
            return Err(Error::Conflict("inputs changed during skill replay"));
        }
        sqlx::query(
            "UPDATE seat_skill_checks SET state=CASE WHEN $4 THEN 'passed' ELSE 'failed' END,
            verified_at=CASE WHEN $4 THEN clock_timestamp() END
            WHERE skill_id=$1 AND model_id=$2 AND run_id=$3 AND state='testing' RETURNING skill_id",
        )
        .bind(v.id)
        .bind(run.profile.model.id)
        .bind(run.run_id)
        .bind(passed)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict(
            "a newer skill replay superseded this trial",
        ))?;
        log(
            &mut tx,
            human.id,
            None,
            if passed {
                "skill.replay_verified"
            } else {
                "skill.replay_failed"
            },
            json!({"version":v.id,"model":run.profile.model.id,"suite_sha256":run.suite_digest,
                "replay_sha256":run.replay_digest,"coverage":run.coverage}),
        )
        .await?;
        let promoted = passed
            && run.auto_at_start
            && config.auto_promote_skills
            && config.primary_model == Some(run.profile.model.id)
            && fresh.prior_head == run.prior_head
            && fresh.decision_seq == run.decision_seq
            && method_checkpoint(&mut tx, run.seat).await?
            && capacity(&mut tx, run.seat, run.prior_head).await?;
        if promoted {
            activate(&mut tx, human.id, run.seat, &v.name, Some(v.id)).await?;
        }
        tx.commit().await?;
        Ok(promoted)
    }

    pub async fn pin_skill(
        &self,
        human: &Human,
        id: Uuid,
        name: &str,
        pin: SkillPin,
    ) -> Result<(), Error> {
        if !valid_id(name) {
            return Err(Error::Invalid("skill name"));
        }
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let config = seat(&mut tx, id).await?;
        let reviewer = check_reviewer(&mut tx, human, &kind, &config).await?;
        owns(&mut tx, human, &kind, config.team_id).await?;
        pin_version(&mut tx, reviewer, id, &config, name, pin).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn skill_pack(tx: &mut Tx<'_>, config: &Seat) -> Result<RolePack, Error> {
    let pack: Json<RolePack> =
        sqlx::query_scalar("SELECT pack FROM role_versions WHERE role=$1 AND digest=$2")
            .bind(&config.role)
            .bind(&config.role_digest)
            .fetch_one(&mut **tx)
            .await?;
    pack.validate()?;
    if pack.digest() != config.role_digest {
        return Err(Error::Conflict(
            "role version failed integrity verification",
        ));
    }
    Ok(pack.0)
}

async fn record(
    tx: &mut Tx<'_>,
    human: &Human,
    task: &crate::jobs::TaskLock,
    config: &Seat,
    pack: &RolePack,
    input: DraftSkill,
    authored: Option<(String, String)>,
) -> Result<(Uuid, bool), Error> {
    let duty = pack
        .duties
        .iter()
        .find(|d| d.id == input.duty)
        .ok_or(Error::Invalid("skill must improve an existing role duty"))?;
    let (attempt, feedback) = match input.basis {
        SkillBasis::Receipt { attempt_id } => (Some(attempt_id), None),
        SkillBasis::Feedback { feedback_id } => (None, Some(feedback_id)),
    };
    let id = Uuid::new_v4();
    // Look up the source before inserting; accepting an ID alone is not evidence.
    let mut v = SkillVersion {
        id,
        name: String::new(),
        duty: input.duty,
        method: None,
        generated: authored.is_none(),
        role_digest: config.role_digest.clone(),
        seat_id: task.seat_id,
        task_id: task.id,
        attempt_id: attempt,
        feedback_id: feedback,
        created_at: Utc::now(),
        active: false,
        replayed: false,
    };
    let grants = grants_for(tx, task.seat_id).await?;
    let evidence = evidence_sources(tx, &v.source(), &grants, Utc::now())
        .await?
        .ok_or(Error::Denied)?;
    let controls = controls(tx).await?;
    let rules = crate::content::current(tx, task.seat_id).await?;
    let require_readable = |method: &str| {
        readable_method(method, &evidence.sources, &controls, &rules)
            .then_some(())
            .ok_or(Error::Denied)
    };
    let (name, method) = if let Some(authored) = authored {
        authored
    } else {
        // The task and seat are locked. A retry must recheck authority
        // before returning a prior candidate, even after it was pinned.
        if let Some((existing, method)) = sqlx::query_as::<_, (Uuid, String)>(
            "SELECT id,method FROM seat_skill_versions
                WHERE generated AND seat_id=$1 AND role_digest=$2 AND duty=$3 AND task_id=$4
                AND attempt_id IS NOT DISTINCT FROM $5 AND feedback_id IS NOT DISTINCT FROM $6",
        )
        .bind(v.seat_id)
        .bind(&v.role_digest)
        .bind(&v.duty)
        .bind(v.task_id)
        .bind(attempt)
        .bind(feedback)
        .fetch_optional(&mut **tx)
        .await?
        {
            require_readable(&method)?;
            return Ok((existing, false));
        }
        draft_method(duty, evidence.capability.as_deref())?
    };
    require_readable(&method)?;
    v.name = name;
    v.method = Some(method);
    sqlx::query(
            "INSERT INTO seat_skill_versions(id,seat_id,task_id,role_digest,name,duty,method,
            attempt_id,feedback_id,proposed_by,generated) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
        )
        .bind(id)
        .bind(task.seat_id)
        .bind(task.id)
        .bind(&v.role_digest)
        .bind(&v.name)
        .bind(&v.duty)
        .bind(v.method)
        .bind(attempt)
        .bind(feedback)
        .bind(human.id)
        .bind(v.generated)
        .execute(&mut **tx)
        .await?;
    log(
        tx,
        human.id,
        Some(task.id),
        "skill.suggested",
        json!({"version":id,"receipt_id":attempt,"feedback_id":feedback,"generated":v.generated}),
    )
    .await?;
    Ok((id, true))
}

async fn set_review(tx: &mut Tx<'_>, human: &Human, id: Uuid, auto: bool) -> Result<(), Error> {
    let changed = sqlx::query(
        "UPDATE seats SET auto_promote_skills=$2 WHERE id=$1 AND auto_promote_skills<>$2",
    )
    .bind(id)
    .bind(auto)
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() == 0 {
        return Ok(());
    }
    log(
        tx,
        human.id,
        None,
        "skill.review_changed",
        json!({"seat":id,"auto_promote":auto}),
    )
    .await?;
    Ok(())
}

async fn start_replay(
    tx: &mut Tx<'_>,
    reviewer: Reviewer,
    id: Uuid,
    config: &Seat,
    skill: Uuid,
    model: Uuid,
) -> Result<SkillReplay, Error> {
    let v = version(tx, id, skill).await?;
    let replay = skill_replay(tx, reviewer, id, config, &v, model).await?;
    // Begin under the seat lock, then release it before contacting the
    // model. A stale response cannot overwrite a newer trial's result.
    sqlx::query(
        "INSERT INTO seat_skill_checks
            (skill_id,model_id,suite_digest,verified_at,state,run_id,replay_digest,coverage)
            VALUES($1,$2,$3,NULL,'testing',$4,$5,$6)
            ON CONFLICT(skill_id,model_id) DO UPDATE SET state='testing',verified_at=NULL,
            suite_digest=excluded.suite_digest,run_id=excluded.run_id,
            replay_digest=excluded.replay_digest,coverage=excluded.coverage",
    )
    .bind(skill)
    .bind(model)
    .bind(&replay.suite_digest)
    .bind(replay.run_id)
    .bind(&replay.replay_digest)
    .bind(&replay.coverage)
    .execute(&mut **tx)
    .await?;
    Ok(replay)
}

async fn pin_version(
    tx: &mut Tx<'_>,
    reviewer: Reviewer,
    id: Uuid,
    config: &Seat,
    name: &str,
    pin: SkillPin,
) -> Result<(), Error> {
    if head(tx, id, name).await? != pin.expected || !method_checkpoint(tx, id).await? {
        return Err(Error::Conflict(
            "skill changed or the seat has not reached a safe checkpoint",
        ));
    }
    if let Some(target) = pin.version {
        let v = version(tx, id, target).await?;
        if v.name != name || !capacity(tx, id, pin.expected).await? {
            return Err(Error::Conflict(
                "skill name or seat capacity does not match",
            ));
        }
        let model = config
            .primary_model
            .ok_or(Error::Conflict("no primary model"))?;
        let scoped = skill_replay(tx, reviewer, id, config, &v, model).await?;
        if !has_check(tx, target, model, &scoped.profile.role.role, &v.role_digest).await? {
            return Err(Error::Conflict(
                "skill needs passing replay for the current role and model",
            ));
        }
    }
    activate(tx, reviewer.actor, id, name, pin.version).await?;
    Ok(())
}
