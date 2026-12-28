use super::*;
use crate::jobs::TaskLock;
use openemployee_domain::integrations::ModelProfile;
use std::collections::BTreeMap;

mod find;
mod record;

#[derive(Serialize)]
pub struct Learning {
    task_id: Uuid,
    seat_id: Uuid,
    revision: i64,
    role_digest: String,
    review_token: String,
    duties: Vec<Duty>,
    evidence: Vec<Choice>,
    methods: Vec<Method>,
    primary: Option<Primary>,
    owner: bool,
    auto_promote: Option<bool>,
    replay_may_activate: bool,
    checkpoint: bool,
}

#[derive(Serialize)]
struct Duty {
    id: String,
    description: String,
}

#[derive(Serialize)]
struct Choice {
    basis: SkillBasis,
    created_at: DateTime<Utc>,
    capability: Option<String>,
}

#[derive(Serialize)]
struct Primary {
    id: Uuid,
    label: String,
    can_replay: bool,
}

#[derive(Serialize)]
struct Method {
    id: Uuid,
    name: String,
    duty: String,
    method: String,
    created_at: DateTime<Utc>,
    generated: bool,
    active: bool,
    replay: &'static str,
    can_replay: bool,
    can_pin: bool,
    can_unpin: bool,
    expected: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum LearningAction {
    Draft {
        review_token: String,
        duty: String,
        basis: SkillBasis,
    },
    Replay {
        review_token: String,
        version: Uuid,
    },
    Pin {
        review_token: String,
        name: String,
        #[serde(deserialize_with = "Option::deserialize")]
        expected: Option<Uuid>,
        #[serde(deserialize_with = "Option::deserialize")]
        version: Option<Uuid>,
    },
    Review {
        review_token: String,
        auto_promote: bool,
    },
}

pub enum LearningResult {
    Draft { id: Uuid, created: bool },
    Replay(Box<SkillReplay>),
    Updated,
}

struct Desk {
    task: TaskLock,
    config: Seat,
    pack: RolePack,
    owner: bool,
    reviewer: Reviewer,
}

impl Desk {
    async fn lock(tx: &mut Tx<'_>, human: &Human, id: Uuid) -> Result<Self, Error> {
        let kind = current_human(tx, human).await?;
        let task = lock_task(tx, id).await?;
        let config = seat(tx, task.seat_id).await?;
        let reviewer = check_reviewer(tx, human, &kind, &config).await?;
        if !crate::task_evidence::readable(tx, id, human.id).await? {
            return Err(Error::NotFound);
        }
        let owner = match owns(tx, human, &kind, config.team_id).await {
            Ok(()) => true,
            Err(Error::NotFound) => false,
            Err(e) => return Err(e),
        };
        let pack = skill_pack(tx, &config).await?;
        Ok(Self {
            task,
            config,
            pack,
            owner,
            reviewer,
        })
    }

    async fn primary(&self, tx: &mut Tx<'_>) -> Result<(Option<Primary>, Option<Baseline>), Error> {
        let Some(id) = self.config.primary_model else {
            return Ok((None, None));
        };
        let profile: Option<Json<ModelProfile>> = sqlx::query_scalar(
            "SELECT profile FROM model_profiles WHERE id=$1 AND enabled FOR SHARE",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(profile) =
            profile.filter(|p| p.available_to(self.task.team_id, self.task.seat_id))
        else {
            return Ok((None, None));
        };
        let base = match baseline(tx, self.task.seat_id, &self.config, id).await {
            Ok(base) => Some(base),
            Err(Error::Conflict(_) | Error::Denied | Error::NotFound) => None,
            Err(e) => return Err(e),
        };
        Ok((
            Some(Primary {
                id,
                label: profile.0.label,
                can_replay: base.is_some(),
            }),
            base,
        ))
    }

    async fn choices(&self, tx: &mut Tx<'_>, grants: &[Grant]) -> Result<Vec<Choice>, Error> {
        // Shortlist only references; the same eligibility check as drafting
        // verifies the actual source, current outcome, reviewer and grants.
        let candidates: Vec<(DateTime<Utc>, Uuid, bool)> = sqlx::query_as(
            "SELECT created_at,id,is_receipt FROM (
             SELECT f.created_at,f.id,false AS is_receipt FROM task_feedback f
             WHERE f.task_id=$1 AND f.seat_id=$2 AND f.scope='task' AND f.revoked_at IS NULL
             UNION ALL
             SELECT r.recorded_at,r.attempt_id,true FROM task_outcomes o
             JOIN receipts r ON r.attempt_id=ANY(o.evidence)
             WHERE o.task_id=$1 AND o.revision=$3 AND o.reviewed_by IS NOT NULL AND r.verified
             ) c ORDER BY created_at DESC,id DESC LIMIT 32",
        )
        .bind(self.task.id)
        .bind(self.task.seat_id)
        .bind(self.task.revision)
        .fetch_all(&mut **tx)
        .await?;
        let mut choices = Vec::new();
        let rules = controls(tx).await?;
        for (created_at, id, receipt) in candidates {
            let source = Source {
                task_id: self.task.id,
                seat_id: self.task.seat_id,
                attempt_id: receipt.then_some(id),
                feedback_id: (!receipt).then_some(id),
            };
            let Some(proof) = evidence_sources(tx, &source, grants, Utc::now()).await? else {
                continue;
            };
            if !proof.sources.iter().all(|s| rules.allows_source(s)) {
                continue;
            }
            let basis = if receipt {
                SkillBasis::Receipt { attempt_id: id }
            } else {
                SkillBasis::Feedback { feedback_id: id }
            };
            choices.push(Choice {
                basis,
                created_at,
                capability: proof.capability,
            });
        }
        Ok(choices)
    }

    async fn snapshot(&self, tx: &mut Tx<'_>, human: &Human) -> Result<Learning, Error> {
        let id = self.task.seat_id;
        let (primary, base) = self.primary(tx).await?;
        let grants = grants_for(tx, id).await?;
        let evidence = self.choices(tx, &grants).await?;
        let checkpoint = method_checkpoint(tx, id).await?;
        let controls = controls(tx).await?;
        let rules = crate::content::current(tx, id).await?;
        let heads: BTreeMap<String, Uuid> = sqlx::query_as::<_, (String, Uuid)>(
            "SELECT name,version FROM seat_skill_heads WHERE seat_id=$1",
        )
        .bind(id)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .collect();
        let recent = recent_versions(tx, id, &self.config, 40).await?;
        let trials:Vec<Trial>=sqlx::query_as(
            "SELECT skill_id,state,suite_digest,run_id FROM seat_skill_checks WHERE model_id=$1 AND skill_id=ANY($2)"
        ).bind(self.config.primary_model).bind(recent.iter().map(|v|v.id).collect::<Vec<_>>()).fetch_all(&mut **tx).await?;
        let mut methods = Vec::new();
        let mut runs = Vec::new();
        for v in recent {
            let Some(proof) = evidence_sources(tx, &v.source(), &grants, Utc::now()).await? else {
                continue;
            };
            let Some(method) = v.method else { continue };
            if !readable_method(&method, &proof.sources, &controls, &rules) {
                continue;
            }
            let current = v.role_digest == self.config.role_digest;
            let eligible = current
                && base.as_ref().is_some_and(|b| {
                    proof
                        .sources
                        .iter()
                        .all(|s| b.profile.model.profile.data.permits(s))
                        && coverage::select(
                            &mut b.suite.clone(),
                            &v.duty,
                            proof.capability.as_deref(),
                        )
                        .is_ok()
                });
            let trial = trials.iter().find(|t| t.skill_id == v.id);
            let replay = match (current, eligible, base.as_ref(), trial) {
                (false, ..) => "stale",
                (_, false, ..) => "unavailable",
                (_, _, Some(b), Some(t)) if t.suite_digest != b.suite_digest => "stale",
                (_, _, _, Some(t)) => match t.state.as_str() {
                    "testing" => "running",
                    "passed" => "passed",
                    "failed" => "failed",
                    _ => "stale",
                },
                _ => "untested",
            };
            let expected = heads.get(&v.name).copied();
            let room = expected.is_some() || heads.len() < MAX_ACTIVE as usize;
            runs.push(trial.and_then(|t| t.run_id));
            methods.push(Method {
                id: v.id,
                name: v.name,
                duty: v.duty,
                method,
                created_at: v.created_at,
                generated: v.generated,
                active: v.active,
                replay,
                can_replay: eligible,
                can_pin: self.owner && checkpoint && room && !v.active && replay == "passed",
                can_unpin: self.owner && checkpoint && v.active,
                expected,
            });
        }

        // A version reference is also private when its source disappears.
        let visible = methods
            .iter()
            .filter(|m| m.active)
            .map(|m| m.id)
            .collect::<Vec<_>>();
        for m in &mut methods {
            m.expected = m.expected.filter(|id| visible.contains(id));
        }
        let mut view = Learning {
            task_id: self.task.id,
            seat_id: id,
            revision: self.task.revision,
            role_digest: self.config.role_digest.clone(),
            review_token: String::new(),
            duties: self
                .pack
                .duties
                .iter()
                .map(|d| Duty {
                    id: d.id.clone(),
                    description: d.description.clone(),
                })
                .collect(),
            evidence,
            methods,
            primary,
            owner: self.owner,
            auto_promote: self.owner.then_some(self.config.auto_promote_skills),
            replay_may_activate: self.config.auto_promote_skills,
            checkpoint,
        };
        // A comparison token, never a grant. Bind the view to the caller, the
        // actual worker, current trials and saved exercises, including any
        // inaccessible pin we may replace without revealing its identifier.
        view.review_token = sha256(&canonical_json(&json!([
            human.id,
            self.reviewer.assignment,
            view,
            heads,
            last_decision(tx, id, None).await?,
            runs,
            base.as_ref().map(|b| &b.suite_digest),
            rules.revision
        ])));
        Ok(view)
    }
}

#[derive(FromRow)]
struct Trial {
    skill_id: Uuid,
    state: String,
    suite_digest: String,
    run_id: Option<Uuid>,
}

const CHANGED: Error = Error::Conflict("Learning has changed. Refresh before continuing.");

impl Store {
    pub async fn learning(&self, human: &Human, id: Uuid) -> Result<Learning, Error> {
        let mut tx = self.pool.begin().await?;
        let desk = Desk::lock(&mut tx, human, id).await?;
        let view = desk.snapshot(&mut tx, human).await?;
        log(
            &mut tx,
            human.id,
            Some(id),
            "skill.history_inspected",
            json!({"seat":desk.task.seat_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(view)
    }

    pub async fn review_learning(
        &self,
        human: &Human,
        id: Uuid,
        action: LearningAction,
    ) -> Result<LearningResult, Error> {
        let mut tx = self.pool.begin().await?;
        let desk = Desk::lock(&mut tx, human, id).await?;
        let view = desk.snapshot(&mut tx, human).await?;
        let reviewed = match &action {
            LearningAction::Draft { review_token, .. }
            | LearningAction::Replay { review_token, .. }
            | LearningAction::Pin { review_token, .. }
            | LearningAction::Review { review_token, .. } => review_token,
        };
        if &view.review_token != reviewed {
            return Err(CHANGED);
        }
        let seat_id = desk.task.seat_id;
        let result = match action {
            LearningAction::Draft { duty, basis, .. } => {
                if !view.evidence.iter().any(|choice| choice.basis == basis) {
                    return Err(Error::Denied);
                }
                let (id, created) = record(
                    &mut tx,
                    human,
                    &desk.task,
                    &desk.config,
                    &desk.pack,
                    DraftSkill { duty, basis },
                    None,
                )
                .await?;
                LearningResult::Draft { id, created }
            }
            LearningAction::Replay { version, .. } => {
                if !view.methods.iter().any(|m| m.id == version && m.can_replay) {
                    return Err(Error::Denied);
                }
                let primary = desk.config.primary_model.ok_or(CHANGED)?;
                let mut run = start_replay(
                    &mut tx,
                    desk.reviewer,
                    seat_id,
                    &desk.config,
                    version,
                    primary,
                )
                .await?;
                run.reviewed_task = Some((id, desk.task.revision));
                LearningResult::Replay(Box::new(run))
            }
            LearningAction::Pin {
                name,
                expected,
                version,
                ..
            } => {
                if !view.owner
                    || !view.methods.iter().any(|m| {
                        m.name == name
                            && m.expected == expected
                            && match version {
                                Some(id) => m.id == id && m.can_pin,
                                None => m.can_unpin,
                            }
                    })
                {
                    return Err(Error::Denied);
                }
                // The token also binds any hidden, no-longer-readable prior
                // version. Never require the client to name that version.
                let prior = head(&mut tx, seat_id, &name).await?;
                pin_version(
                    &mut tx,
                    desk.reviewer,
                    seat_id,
                    &desk.config,
                    &name,
                    SkillPin {
                        expected: prior,
                        version,
                    },
                )
                .await?;
                LearningResult::Updated
            }
            LearningAction::Review { auto_promote, .. } => {
                if !view.owner {
                    return Err(Error::Denied);
                }
                set_review(&mut tx, human, seat_id, auto_promote).await?;
                LearningResult::Updated
            }
        };
        tx.commit().await?;
        Ok(result)
    }
}
