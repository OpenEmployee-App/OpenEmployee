use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use openemployee_domain::{RolePack, canonical_json, sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    jobs::text_ok,
    work::{Tx, current_human, log},
};

mod observation;
#[cfg(test)]
mod tests;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialKind {
    Duty,
    TimeCommitment,
    Decision,
    Project,
    Exception,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialWork {
    pub id: String,
    pub kind: MaterialKind,
    pub description: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartQualification {
    pub minimum_days: i32,
    pub maximum_intervention_minutes: i32,
    #[serde(default)]
    pub other_material_work: Vec<MaterialWork>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DutyEvidence {
    pub item: String,
    pub receipt: Option<Uuid>,
    pub quality_met: bool,
    pub on_time: bool,
    pub intervention_minutes: i32,
    pub normal_dependency_minutes: i32,
    pub note: String,
}

#[derive(FromRow, Serialize)]
pub struct Qualification {
    pub id: Uuid,
    pub seat_id: Uuid,
    pub scope: String,
    pub configuration: Value,
    pub requirements: Json<Vec<MaterialWork>>,
    pub outcome_checks: Value,
    pub minimum_days: i32,
    pub maximum_intervention_minutes: i32,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub result: Option<Value>,
    #[sqlx(skip)]
    pub stale: bool,
}

macro_rules! report_query {
    ($tail:literal) => {
        concat!("SELECT id,seat_id,scope,configuration,requirements,minimum_days,maximum_intervention_minutes,
    started_at,ended_at,result,
    COALESCE((SELECT jsonb_object_agg(d->>'id',d->'evidence')
        FROM role_versions r CROSS JOIN LATERAL jsonb_array_elements(r.pack->'duties') d
        WHERE r.role=q.configuration->>'role' AND r.digest=q.configuration->>'role_digest'),'{}')
        AS outcome_checks
    FROM qualification_reports q WHERE q.id=$1", $tail)
    };
}

const REPORT: &str = report_query!("");

async fn read_scope(tx: &mut Tx<'_>, seat: Uuid) -> Result<Value, Error> {
    sqlx::query_scalar("SELECT jsonb_build_object(
         'role',s.role,'role_digest',s.role_digest,'policy_revision',s.policy_revision,
         'mode',s.mode,'primary_model',s.primary_model,'fallback_model',s.fallback_model,
         'primary_enabled',COALESCE((SELECT enabled FROM model_profiles WHERE id=s.primary_model),false),
         'agent_principal',s.principal_id,
         'grants',COALESCE((SELECT jsonb_agg(g.grant_spec ORDER BY g.id) FROM grants g
               LEFT JOIN eligible_bindings b ON b.id=g.binding_id LEFT JOIN connections c ON c.id=b.connection_id
               WHERE g.seat_id=s.id AND g.revoked_at IS NULL
                 AND (g.binding_id IS NULL OR (b.enabled AND c.enabled))
                 AND ((g.grant_spec->>'expires_at') IS NULL OR (g.grant_spec->>'expires_at')::timestamptz>clock_timestamp())), '[]'),
         'modules',COALESCE((SELECT jsonb_agg(m.sha256 ORDER BY m.name) FROM tool_releases m
               WHERE m.role=s.role AND m.role_digest=s.role_digest AND m.revoked_at IS NULL AND m.approved_by IS NOT NULL),'[]'),
         'budget',(SELECT to_jsonb(b) FROM seat_spend b WHERE b.seat_id=s.id),
         'company_ceiling',(SELECT daily_ceiling FROM company_spend WHERE singleton)
      ) || CASE WHEN s.interrupt_priority IS NULL THEN '{}'::jsonb
                ELSE jsonb_build_object('interrupt_priority',s.interrupt_priority) END
        || COALESCE((SELECT jsonb_build_object('discovery_author',d.enabled_by)
             FROM seat_discovery d WHERE d.seat_id=s.id AND d.role_digest=s.role_digest),'{}')
        || COALESCE((SELECT jsonb_build_object('inboxes',jsonb_agg(m.id ORDER BY m.id))
             FROM mail_sources m JOIN connections c ON c.id=m.connection_id
             JOIN principals a ON a.id=m.approved_by
             WHERE m.seat_id=s.id AND m.role_digest=s.role_digest AND c.enabled
                AND a.enabled AND a.kind='admin' AND NOT m.paused HAVING count(*)>0),'{}')
        || COALESCE((SELECT jsonb_build_object('skills',jsonb_agg(h.version ORDER BY h.name))
             FROM seat_skill_heads h WHERE h.seat_id=s.id HAVING count(*)>0),'{}')
        || COALESCE((SELECT jsonb_build_object('handbook_revision',h.revision,
                'handbook_id',CASE WHEN h.entries<>'[]'::jsonb THEN h.id END)
             FROM seat_handbook_versions h WHERE h.seat_id=s.id ORDER BY h.revision DESC LIMIT 1),'{}')
      FROM seats s WHERE s.id=$1")
      .bind(seat).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)
}

pub(crate) async fn run_fingerprint(tx: &mut Tx<'_>, seat: Uuid) -> Result<String, Error> {
    Ok(sha256(&canonical_json(&read_scope(tx, seat).await?)))
}

enum Access {
    Admin,
    Owner,
    Reviewer,
}

impl Access {
    fn restrict(&self, report: &mut Qualification) {
        if let Some(scope) = report.configuration.as_object_mut() {
            if !matches!(self, Self::Admin) {
                scope.remove("company_ceiling");
            }
            if matches!(self, Self::Reviewer) {
                scope.remove("budget");
            }
        }
        if matches!(self, Self::Reviewer) {
            observation::restrict_report(report);
        }
    }
}

async fn review_seat(tx: &mut Tx<'_>, human: &Human, seat: Uuid) -> Result<Access, Error> {
    let admin = current_human(tx, human).await? == "admin";
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
    if admin {
        return Ok(Access::Admin);
    }
    let owner: bool = sqlx::query_scalar(
        "SELECT role='owner' FROM memberships WHERE principal_id=$1 AND team_id=$2
        AND role IN ('owner','reviewer') FOR SHARE",
    )
    .bind(human.id)
    .bind(team)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    Ok(if owner {
        Access::Owner
    } else {
        Access::Reviewer
    })
}

#[derive(FromRow, Serialize)]
struct Outcome {
    receipt: Uuid,
    task_id: Uuid,
    title: String,
    capability: String,
    recorded_at: DateTime<Utc>,
    corrected: bool,
}

// Use exactly the same proof for discovery and close. A verified effect
// alone is not a completed outcome, except in the deterministic replay.
async fn eligible(
    tx: &mut Tx<'_>,
    human: &Human,
    report: &Qualification,
    selected: Option<&[Uuid]>,
    before: Option<Uuid>,
    as_of: DateTime<Utc>,
) -> Result<Vec<Outcome>, Error> {
    Ok(sqlx::query_as(
        "SELECT r.attempt_id AS receipt,t.id AS task_id,t.title,
                p.effect->>'capability' AS capability,r.recorded_at,
                EXISTS(SELECT 1 FROM qualification_corrections f WHERE f.task_id=t.id AND f.seat_id=q.seat_id
                     AND f.created_at>=q.started_at AND f.created_at<$6) AS corrected
         FROM qualification_reports q
         JOIN attempts a ON a.seat_id=q.seat_id AND a.run_scope=q.scope
         JOIN receipts r ON r.attempt_id=a.id
         JOIN proposals p ON p.id=a.proposal_id
         JOIN tasks t ON t.id=p.task_id AND t.seat_id=q.seat_id
         WHERE q.id=$1 AND q.ended_at IS NULL AND t.state='done'
           AND a.outcome='verified' AND p.state='verified' AND r.verified
           AND t.created_at>=q.started_at AND a.started_at>=q.started_at AND r.recorded_at<$6
           AND a.model_id IS NOT DISTINCT FROM (q.configuration->>'primary_model')::uuid
           AND a.handbook_version IS NOT DISTINCT FROM (q.configuration->>'handbook_id')::uuid
           AND (q.configuration->>'mode'='replay' OR EXISTS(
             SELECT 1 FROM task_outcomes o WHERE o.task_id=t.id AND o.revision=t.revision
               AND o.reviewed_by IS NOT NULL AND a.id=ANY(o.evidence)))
           AND task_knowledge_readable(t.id,$2) AND task_knowledge_current(t.id)
           AND ($3::uuid[] IS NULL OR a.id=ANY($3))
           AND ($4::uuid IS NULL OR (r.recorded_at,r.attempt_id) < (
             SELECT prior.recorded_at,prior.attempt_id FROM receipts prior
             JOIN attempts prev ON prev.id=prior.attempt_id
             WHERE prior.attempt_id=$4 AND prev.seat_id=q.seat_id AND prev.run_scope=q.scope))
         ORDER BY r.recorded_at DESC,r.attempt_id DESC LIMIT $5",
    )
    .bind(report.id)
    .bind(human.id)
    .bind(selected)
    .bind(before)
    .bind(selected.map_or(51, |ids| ids.len() as i64))
    .bind(as_of)
    .fetch_all(&mut **tx)
    .await?)
}

impl Store {
    pub async fn qualification_history(
        &self,
        human: &Human,
        seat: Uuid,
        before: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        review_seat(&mut tx, human, seat).await?;
        let fingerprint = run_fingerprint(&mut tx, seat).await?;
        let duties: Value = sqlx::query_scalar(
            "SELECT r.pack->'duties' FROM seats s JOIN role_versions r
             ON r.role=s.role AND r.digest=s.role_digest WHERE s.id=$1",
        )
        .bind(seat)
        .fetch_one(&mut *tx)
        .await?;
        let mut items: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',id,'started_at',started_at,'ended_at',ended_at,
                'mode',configuration->>'mode','stale',scope<>$2,
                'coverage_complete',result->'coverage_complete')
             FROM qualification_reports WHERE seat_id=$1
               AND ($3::uuid IS NULL OR (started_at,id)<(SELECT started_at,id
                    FROM qualification_reports WHERE id=$3 AND seat_id=$1))
             ORDER BY started_at DESC,id DESC LIMIT 21",
        )
        .bind(seat)
        .bind(&fingerprint)
        .bind(before)
        .fetch_all(&mut *tx)
        .await?;
        let next = (items.len() > 20).then(|| items[19]["id"].clone());
        items.truncate(20);
        log(
            &mut tx,
            human.id,
            None,
            "qualification.listed",
            json!({"seat_id":seat}),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"items":items,"next":next,"duties":duties,"scope":fingerprint}))
    }

    pub async fn qualification_outcomes(
        &self,
        human: &Human,
        id: Uuid,
        before: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let report: Qualification = sqlx::query_as(REPORT)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let access = review_seat(&mut tx, human, report.seat_id).await?;
        if report.ended_at.is_some() {
            return Err(Error::Conflict("qualification report is already closed"));
        }
        let now = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        let mut items = eligible(&mut tx, human, &report, None, before, now).await?;
        let mut observation = json!(observation::snapshot(&mut tx, &report, now).await?);
        if matches!(access, Access::Reviewer) {
            observation::restrict(&mut observation);
        }
        let next = (items.len() > 50).then(|| items[49].receipt);
        items.truncate(50);
        log(
            &mut tx,
            human.id,
            None,
            "qualification.outcomes",
            json!({
                "report_id":id,"tasks":items.iter().map(|o|o.task_id).collect::<Vec<_>>()
            }),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"items":items,"next":next,"observation":observation}))
    }

    pub async fn start_qualification(
        &self,
        human: &Human,
        seat: Uuid,
        input: StartQualification,
    ) -> Result<Qualification, Error> {
        self.start_qualification_for_scope(human, seat, input, None)
            .await
    }

    pub async fn start_qualification_for_scope(
        &self,
        human: &Human,
        seat: Uuid,
        input: StartQualification,
        expected: Option<&str>,
    ) -> Result<Qualification, Error> {
        if !(1..=366).contains(&input.minimum_days)
            || !(0..=525_600).contains(&input.maximum_intervention_minutes)
            || input.other_material_work.len() > 128
            || input
                .other_material_work
                .iter()
                .any(|item| !valid_id(&item.id) || !text_ok(&item.description, 4000))
        {
            return Err(Error::Invalid("qualification period or material duties"));
        }
        let mut tx = self.pool.begin().await?;
        let access = review_seat(&mut tx, human, seat).await?;
        let configuration = read_scope(&mut tx, seat).await?;
        let pack: Json<RolePack> = sqlx::query_scalar(
            "SELECT r.pack FROM seats s
            JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest WHERE s.id=$1",
        )
        .bind(seat)
        .fetch_one(&mut *tx)
        .await?;
        let mut requirements: Vec<_> = pack
            .duties
            .iter()
            .map(|duty| MaterialWork {
                id: duty.id.clone(),
                kind: MaterialKind::Duty,
                description: duty.description.clone(),
            })
            .collect();
        requirements.extend(input.other_material_work);
        let names = requirements.iter().map(|r| &r.id).collect::<BTreeSet<_>>();
        if names.len() != requirements.len() {
            return Err(Error::Invalid("duplicate material work ID"));
        }
        let id = Uuid::new_v4();
        let signature = sha256(&canonical_json(&configuration));
        if expected.is_some_and(|provided| provided != signature) {
            return Err(Error::Conflict(
                "review the changed seat before starting an observation",
            ));
        }
        sqlx::query("INSERT INTO qualification_reports(id,seat_id,created_by,scope,configuration,requirements,
            minimum_days,maximum_intervention_minutes) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(id).bind(seat).bind(human.id).bind(signature).bind(configuration).bind(Json(requirements))
            .bind(input.minimum_days).bind(input.maximum_intervention_minutes).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "qualification.started",
            json!({"report_id":id,"seat_id":seat}),
        )
        .await?;
        let mut report = sqlx::query_as(REPORT).bind(id).fetch_one(&mut *tx).await?;
        access.restrict(&mut report);
        tx.commit().await?;
        Ok(report)
    }

    pub async fn qualification(&self, human: &Human, id: Uuid) -> Result<Qualification, Error> {
        let mut tx = self.pool.begin().await?;
        let mut report: Qualification = sqlx::query_as(REPORT)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let access = review_seat(&mut tx, human, report.seat_id).await?;
        report.stale = run_fingerprint(&mut tx, report.seat_id).await? != report.scope;
        access.restrict(&mut report);
        // Preserve the historical score, but never let a saved report
        // become a second route to an outcome after access is withdrawn.
        if let Some(checks) = report
            .result
            .as_mut()
            .and_then(|r| r["checks"].as_array_mut())
        {
            let receipts: Vec<Uuid> = checks
                .iter()
                .filter_map(|c| c["receipt"].as_str()?.parse().ok())
                .collect();
            let readable: Vec<Uuid> = sqlx::query_scalar(
                "SELECT a.id FROM attempts a JOIN proposals p ON p.id=a.proposal_id
                 JOIN tasks t ON t.id=p.task_id WHERE a.id=ANY($1)
                   AND t.seat_id=$2 AND task_knowledge_readable(t.id,$3)",
            )
            .bind(&receipts)
            .bind(report.seat_id)
            .bind(human.id)
            .fetch_all(&mut *tx)
            .await?;
            let allowed: BTreeSet<_> = readable.into_iter().collect();
            for check in checks {
                if let Some(receipt) = check["receipt"].as_str()
                    && !receipt
                        .parse::<Uuid>()
                        .is_ok_and(|id| allowed.contains(&id))
                {
                    check["receipt"] = Value::Null;
                    check["task_id"] = Value::Null;
                    check["note"] = Value::Null;
                    check["corrected"] = Value::Null;
                    check["withheld"] = json!(true);
                }
            }
        }
        log(
            &mut tx,
            human.id,
            None,
            "qualification.inspected",
            json!({"report_id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(report)
    }

    pub async fn finish_qualification(
        &self,
        human: &Human,
        id: Uuid,
        evidence: Vec<DutyEvidence>,
    ) -> Result<Qualification, Error> {
        if evidence.len() > 256
            || evidence.iter().any(|e| {
                !valid_id(&e.item)
                    || !(0..=525_600).contains(&e.intervention_minutes)
                    || !(0..=525_600).contains(&e.normal_dependency_minutes)
                    || e.note.len() > 2000
            })
        {
            return Err(Error::Invalid("qualification evidence"));
        }
        let mut tx = self.pool.begin().await?;
        let mut report: Qualification = sqlx::query_as(REPORT)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let access = review_seat(&mut tx, human, report.seat_id).await?;
        report = sqlx::query_as(report_query!(" FOR UPDATE"))
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
        if report.ended_at.is_some() {
            return Err(Error::Conflict("qualification report is already closed"));
        }
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        let stale = run_fingerprint(&mut tx, report.seat_id).await? != report.scope;
        let expected = report
            .requirements
            .iter()
            .map(|r| r.id.clone())
            .collect::<BTreeSet<_>>();
        let mut gaps = expected.clone();
        let mut checked = BTreeSet::new();
        let mut results = Vec::new();
        let mut intervention = 0i64;
        let mut normal_dependency = 0i64;
        let mut missing_correction_time = false;
        let ids: Vec<_> = evidence.iter().filter_map(|e| e.receipt).collect();
        let outcomes: BTreeMap<_, _> = eligible(&mut tx, human, &report, Some(&ids), None, now)
            .await?
            .into_iter()
            .map(|o| (o.receipt, o))
            .collect();
        let mut used_tasks = BTreeSet::new();
        for item in evidence {
            if !expected.contains(&item.item) || !checked.insert(item.item.clone()) {
                return Err(Error::Invalid("unknown or duplicate material work"));
            }
            intervention += i64::from(item.intervention_minutes);
            normal_dependency += i64::from(item.normal_dependency_minutes);
            let outcome = item.receipt.and_then(|receipt| outcomes.get(&receipt));
            let task = outcome.map(|o| o.task_id);
            if item.receipt.is_some() && task.is_none() {
                return Err(Error::Conflict("a selected outcome is no longer eligible"));
            }
            if task.is_some_and(|id| !used_tasks.insert(id)) {
                return Err(Error::Conflict(
                    "choose a distinct completed task for each item",
                ));
            }
            let verified = task.is_some();
            let corrected = outcome.is_some_and(|o| o.corrected);
            missing_correction_time |= corrected && item.intervention_minutes == 0;
            if verified && !corrected && item.quality_met && item.on_time {
                gaps.remove(&item.item);
            }
            results.push(json!({"item":item.item,"receipt":item.receipt,"task_id":task,
                "verified":verified,"corrected":corrected,"quality_met":verified && item.quality_met,"on_time":verified && item.on_time,
                "intervention_minutes":item.intervention_minutes,"normal_dependency_minutes":item.normal_dependency_minutes,"note":item.note}));
        }
        let observation = observation::snapshot(&mut tx, &report, now).await?;
        // The reviewer accounts for the whole period by duty, including
        // corrections on work other than the chosen example for each duty.
        missing_correction_time |= observation.corrections > 0 && intervention == 0;
        let time_complete = checked.len() == expected.len() && !missing_correction_time;
        let period_met =
            now - report.started_at >= chrono::Duration::days(i64::from(report.minimum_days));
        let replay =
            report.configuration["mode"] == "replay" || report.configuration["mode"] == "shadow";
        let coverage_complete = !replay
            && !stale
            && observation.assigned_cost_complete
            && time_complete
            && period_met
            && gaps.is_empty()
            && intervention <= i64::from(report.maximum_intervention_minutes);
        let result = json!({"coverage_complete":coverage_complete,"fixture_or_shadow":replay,"period_met":period_met,
            "stale_at_close":stale,"gaps":gaps,"checks":results,"intervention_minutes":intervention,
            "normal_dependency_minutes":normal_dependency,
            "time_complete":time_complete,"missing_correction_time":missing_correction_time,
            "reserved_model_micros":observation.reserved(),"observation":observation,"closed_by":human.id});
        sqlx::query("UPDATE qualification_reports SET ended_at=$2,result=$3 WHERE id=$1")
            .bind(id)
            .bind(now)
            .bind(result)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            None,
            "qualification.closed",
            json!({"report_id":id,"coverage_complete":coverage_complete}),
        )
        .await?;
        let mut out: Qualification = sqlx::query_as(REPORT).bind(id).fetch_one(&mut *tx).await?;
        out.stale = stale;
        access.restrict(&mut out);
        tx.commit().await?;
        Ok(out)
    }
}
