use chrono::{DateTime, Utc};
use openemployee_domain::{Effect, Grant, Target, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    jobs::lock_task,
    live::grants_for,
    work::{Tx, can_review, current_human, log},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordFact {
    pub name: String,
    pub source_attempt: Uuid,
    pub pointer: String,
    #[serde(default = "retention")]
    pub days: i32,
}

fn retention() -> i32 {
    7
}

#[derive(Serialize)]
pub struct Fact {
    pub name: String,
    pub version: i64,
    pub value: Value,
    pub source_attempt: Uuid,
    pub source: Target,
    pub capability: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct Candidate {
    name: String,
    version: i64,
    source_attempt: Uuid,
    source: Json<Effect>,
    pointer: String,
    evidence: Value,
    expires_at: DateTime<Utc>,
}

fn value_at(evidence: &Value, pointer: &str) -> Option<Value> {
    let value = evidence.pointer(pointer)?;
    match value {
        Value::String(s) if s.len() <= 2048 => Some(value.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.clone()),
        _ => None,
    }
}

pub(crate) async fn facts_for(
    tx: &mut Tx<'_>,
    seat: Uuid,
    grants: &[Grant],
    now: DateTime<Utc>,
) -> Result<Vec<Fact>, Error> {
    let rows:Vec<Candidate>=sqlx::query_as("SELECT f.name,f.version,f.source_attempt,p.effect AS source,f.pointer,r.evidence,f.expires_at
        FROM (SELECT DISTINCT ON (name) * FROM seat_facts WHERE seat_id=$1 ORDER BY name,version DESC) f
        JOIN receipts r ON r.attempt_id=f.source_attempt AND r.verified
        JOIN attempts a ON a.id=f.source_attempt
        JOIN proposals p ON p.id=a.proposal_id
        WHERE f.revoked_at IS NULL AND f.expires_at>$2
          AND NOT EXISTS(SELECT 1 FROM task_knowledge_dependencies d WHERE d.task_id=p.task_id)
        ORDER BY f.created_at DESC,f.name LIMIT 32")
        .bind(seat).bind(now).fetch_all(&mut **tx).await?;
    Ok(rows
        .into_iter()
        .filter_map(|item| {
            if !grants.iter().any(|g| g.matches(&item.source, now)) {
                return None;
            }
            let value = value_at(&item.evidence, &item.pointer)?;
            Some(Fact {
                name: item.name,
                version: item.version,
                value,
                source_attempt: item.source_attempt,
                source: item.source.target.clone(),
                capability: item.source.capability.clone(),
                expires_at: item.expires_at,
            })
        })
        .collect())
}

impl Store {
    pub async fn record_fact(
        &self,
        human: &Human,
        task: Uuid,
        body: RecordFact,
    ) -> Result<Fact, Error> {
        if !valid_id(&body.name)
            || body.pointer.len() > 512
            || !body.pointer.starts_with('/')
            || !(1..=30).contains(&body.days)
        {
            return Err(Error::Invalid("verified fact"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let task = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, task.team_id).await? {
            return Err(Error::NotFound);
        }
        if task.state != "done" {
            return Err(Error::Conflict("record verified facts from completed work"));
        }
        let (evidence, effect): (Value, Json<Effect>) = sqlx::query_as(
            "SELECT r.evidence,p.effect FROM receipts r
            JOIN attempts a ON a.id=r.attempt_id JOIN proposals p ON p.id=a.proposal_id
            WHERE r.attempt_id=$1 AND p.task_id=$2 AND a.seat_id=$3 AND r.verified
              AND NOT EXISTS(SELECT 1 FROM task_knowledge_dependencies d WHERE d.task_id=p.task_id)
              AND NOT EXISTS(SELECT 1 FROM mail_items m WHERE m.task_id=p.task_id)",
        )
        .bind(body.source_attempt)
        .bind(task.id)
        .bind(task.seat_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        if !grants_for(&mut tx, task.seat_id)
            .await?
            .iter()
            .any(|g| g.matches(&effect, now))
        {
            return Err(Error::Denied);
        }
        let value = value_at(&evidence, &body.pointer).ok_or(Error::Invalid(
            "fact must cite a small scalar at the chosen pointer",
        ))?;
        let (version,expires_at)=sqlx::query_as("INSERT INTO seat_facts(seat_id,name,version,source_attempt,pointer,created_by,expires_at)
            VALUES($1,$2,(SELECT coalesce(max(version),0)+1 FROM seat_facts WHERE seat_id=$1 AND name=$2),
            $3,$4,$5,clock_timestamp()+make_interval(days=>$6)) RETURNING version,expires_at")
            .bind(task.seat_id).bind(&body.name).bind(body.source_attempt).bind(body.pointer)
            .bind(human.id).bind(body.days).fetch_one(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            Some(task.id),
            "memory.fact_recorded",
            json!({"name":body.name,"version":version}),
        )
        .await?;
        tx.commit().await?;
        Ok(Fact {
            name: body.name,
            version,
            value,
            source_attempt: body.source_attempt,
            source: effect.0.target,
            capability: effect.0.capability,
            expires_at,
        })
    }

    pub async fn seat_facts(&self, human: &Human, seat: Uuid) -> Result<Vec<Fact>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1 FOR SHARE")
            .bind(seat)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        if !can_review(&mut tx, human.id, team).await? {
            return Err(Error::NotFound);
        }
        let now = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        let grants = grants_for(&mut tx, seat).await?;
        let facts = facts_for(&mut tx, seat, &grants, now).await?;
        log(
            &mut tx,
            human.id,
            None,
            "memory.inspected",
            json!({"seat":seat}),
        )
        .await?;
        tx.commit().await?;
        Ok(facts)
    }
}
