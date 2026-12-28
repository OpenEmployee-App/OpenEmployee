//! Materialize a human-authorized occurrence and all its assignments atomically.
use crate::{
    Error, Human, Store,
    jobs::pending,
    work::{Tx, can_review, current_human, log},
};
use chrono::{DateTime, Utc};
use openemployee_domain::{RolePack, canonical_json, sha256, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

mod schedule;
#[cfg(test)]
mod tests;
pub use schedule::{Cadence, Command, SchedulePlan};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub seat_id: Uuid,
    pub question: String,
    pub evidence: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub revision: i64,
    pub project: String,
    pub duty: String,
    pub period: String,
    pub work_item: String,
    pub zone: String,
    pub outcome: String,
    pub check_at: DateTime<Utc>,
    pub due_at: DateTime<Utc>,
    pub reports: Vec<Report>,
}

fn plain(s: &str, limit: usize) -> bool {
    !s.is_empty() && s.len() <= limit && s.trim() == s && !s.chars().any(char::is_control)
}

impl Plan {
    fn normalize(&mut self) -> Result<(), Error> {
        self.reports.sort_by_key(|r| r.seat_id);
        if !(1..=32).contains(&self.reports.len())
            || self
                .reports
                .windows(2)
                .any(|p| p[0].seat_id == p[1].seat_id)
            || self
                .reports
                .iter()
                .any(|r| !plain(&r.question, 220) || !plain(&r.evidence, 512))
            || [&self.project, &self.period, &self.work_item]
                .into_iter()
                .any(|v| !valid_id(v) || v.len() > 80)
            || !valid_id(&self.duty)
            || !plain(&self.zone, 80)
            || !plain(&self.outcome, 220)
            || self.check_at >= self.due_at
            || self.revision < 1
        {
            return Err(Error::Invalid("round roster, schedule or outcome"));
        }
        Ok(())
    }
}

pub(crate) async fn reader(tx: &mut Tx<'_>, who: &Human) -> Result<bool, Error> {
    let admin = current_human(tx, who).await? == "admin";
    sqlx::query(
        "SELECT 1 FROM sessions WHERE session_id=$1 AND principal_id=$2
        AND revoked_at IS NULL AND expires_at>clock_timestamp() FOR SHARE",
    )
    .bind(who.session)
    .bind(who.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(admin)
}

async fn view(
    tx: &mut Tx<'_>,
    who: &Human,
    id: Option<Uuid>,
    before: Option<Uuid>,
) -> Result<Value, Error> {
    let admin = reader(tx, who).await?;
    let mut rows: Vec<Value> = sqlx::query_scalar(concat!(
        include_str!("readable.sql"),
        include_str!("authorized.sql"),
        include_str!("page.sql"),
        include_str!("checks.sql"),
        include_str!("status.sql")
    ))
    .bind(who.id)
    .bind(admin)
    .bind(id)
    .bind(false)
    .bind(None::<Vec<Uuid>>)
    .bind(before)
    .fetch_all(&mut **tx)
    .await?;
    let next = (rows.len() > 25).then(|| rows[24]["id"].clone());
    rows.truncate(25);
    if admin && !rows.is_empty() {
        log(
            tx,
            who.id,
            None,
            "admin.rounds_inspected",
            json!({"ids":rows.iter().map(|r|&r["id"]).collect::<Vec<_>>()}),
        )
        .await?;
    }
    if id.is_some() {
        rows.pop().ok_or(Error::NotFound)
    } else {
        Ok(json!({"items":rows,"next":next}))
    }
}

#[derive(Debug, Serialize, FromRow)]
pub struct RoundCheck {
    pub round_id: Uuid,
    pub outcome: String,
    pub due_at: DateTime<Utc>,
    pub attention: i64,
}

#[derive(Debug, Serialize, FromRow)]
pub struct RoundLink {
    pub commitment_id: Uuid,
    pub round_id: Uuid,
    pub assignment: bool,
    pub expected: i64,
    pub verified: i64,
    pub attention: i64,
    pub missed: bool,
}

/// Only explain a promise on the current task page. A generic link to a
/// commitment is not proof that a task is a named part of its round.
pub(crate) async fn commitment_links(
    tx: &mut Tx<'_>,
    who: &Human,
    task: Uuid,
    items: &[crate::CommitmentView],
) -> Result<Vec<RoundLink>, Error> {
    let admin = reader(tx, who).await?;
    let ids: Vec<_> = items.iter().map(|c| c.id).collect();
    Ok(sqlx::query_as(concat!(
        include_str!("readable.sql"),
        include_str!("authorized.sql"),
        "page AS (
            SELECT * FROM authorized r
            WHERE (r.task_id=$6 OR EXISTS (
                SELECT FROM team_round_assignments a WHERE a.round_id=r.id AND a.task_id=$6))
        ),\n",
        include_str!("checks.sql"),
        "SELECT r.commitment_id,r.id AS round_id,r.task_id<>$6 AS assignment,
           count(*) AS expected,count(*) FILTER (WHERE f.verified) AS verified,
           count(*) FILTER (WHERE f.attention) AS attention,bool_or(f.missed) AS missed
         FROM page r JOIN flags f ON f.id=r.id
         GROUP BY r.commitment_id,r.id,r.task_id,r.due_at
         ORDER BY r.due_at,r.commitment_id"
    ))
    .bind(who.id)
    .bind(admin)
    .bind(None::<Uuid>)
    .bind(false)
    .bind(ids)
    .bind(task)
    .fetch_all(&mut **tx)
    .await?)
}

/// Use the round desk's exact roster, proof and delivery checks. Order by
/// deadline across the owner's history, not just the newest page of rounds.
pub(crate) async fn inbox(tx: &mut Tx<'_>, who: &Human) -> Result<Vec<RoundCheck>, Error> {
    let admin = reader(tx, who).await?;
    Ok(sqlx::query_as(concat!(
        include_str!("readable.sql"),
        include_str!("authorized.sql"),
        "page AS (SELECT * FROM authorized),\n",
        include_str!("checks.sql"),
        "SELECT r.id AS round_id, r.outcome, r.due_at, count(*) attention
         FROM page r JOIN flags f ON f.id=r.id WHERE f.attention
         GROUP BY r.id,r.outcome,r.due_at,r.created_at
         ORDER BY r.due_at,r.created_at,r.id LIMIT 3"
    ))
    .bind(who.id)
    .bind(admin)
    .bind(None::<Uuid>)
    .bind(true)
    .bind(None::<Vec<Uuid>>)
    .fetch_all(&mut **tx)
    .await?)
}
#[derive(FromRow)]
struct Parent {
    seat_id: Uuid,
    team_id: Uuid,
    revision: i64,
    state: String,
    role_digest: String,
    pack: Json<RolePack>,
    replay: bool,
    available: bool,
}

async fn parent(tx: &mut Tx<'_>, who: &Human, task: Uuid) -> Result<Parent, Error> {
    let item: Parent = sqlx::query_as(
        "SELECT s.id seat_id,s.team_id,t.revision,t.state,s.role_digest,r.pack,
        s.mode='replay' replay, p.enabled AND NOT s.paused available
        FROM tasks t JOIN seats s ON s.id=t.seat_id JOIN principals p ON p.id=s.principal_id
        JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
        WHERE t.id=$1 AND t.parent_id IS NULL",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    if !can_review(tx, who.id, item.team_id).await?
        || !crate::task_evidence::readable(tx, task, who.id).await?
    {
        return Err(Error::NotFound);
    }
    Ok(item)
}

#[derive(FromRow, Serialize)]
struct Seat {
    id: Uuid,
    name: String,
    role: String,
    paused: bool,
    #[serde(skip)]
    principal_id: Uuid,
}

async fn roster(
    tx: &mut Tx<'_>,
    who: &Human,
    admin: bool,
    origin: &Parent,
    ids: Option<&[Uuid]>,
) -> Result<Vec<Seat>, Error> {
    Ok(sqlx::query_as(
        "SELECT s.id,s.name,s.role,s.paused,s.principal_id FROM seats s
        JOIN principals p ON p.id=s.principal_id
        WHERE s.id<>$1 AND s.team_id=$2 AND p.enabled AND p.kind='agent' AND (s.mode='replay')=$3
        AND ($4 OR s.company_requests OR seat_request_granted(s.id,$5))
        AND ($6::uuid[] IS NULL OR s.id=ANY($6))
        ORDER BY s.name,s.id LIMIT 1000",
    )
    .bind(origin.seat_id)
    .bind(origin.team_id)
    .bind(origin.replay)
    .bind(admin)
    .bind(who.id)
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?)
}

impl Store {
    pub async fn team_rounds(&self, who: &Human, before: Option<Uuid>) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let result = view(&mut tx, who, None, before).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn team_round(&self, who: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let result = view(&mut tx, who, Some(id), None).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn round_options(&self, who: &Human, task: Uuid) -> Result<Value, Error> {
        self.round_options_for(who, task, None).await
    }

    pub async fn round_options_for(
        &self,
        who: &Human,
        task: Uuid,
        reuse: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = reader(&mut tx, who).await?;
        let origin = parent(&mut tx, who, task).await?;
        if !origin.available || !pending(&origin.state) {
            return Err(Error::Conflict("choose an active parent task"));
        }
        let seats = roster(&mut tx, who, admin, &origin, None).await?;
        let duties = origin
            .pack
            .duties
            .iter()
            .map(|d| json!({"id":d.id,"title":d.description}))
            .collect::<Vec<_>>();
        let mut schedules: Vec<Value> = sqlx::query_scalar(include_str!("schedule/reuse.sql"))
            .bind(origin.team_id)
            .bind(origin.seat_id)
            .bind(reuse)
            .bind(admin)
            .bind(who.id)
            .fetch_all(&mut *tx)
            .await?;
        let mut options = json!({"duties":duties,"seats":seats,"owner_id":who.id,
            "seat_id":origin.seat_id,"revision":origin.revision});
        if reuse.is_some() {
            options["draft"] = schedules.pop().ok_or(Error::NotFound)?;
        } else {
            options["recent_schedules"] = json!(schedules);
        }
        if admin {
            log(
                &mut tx,
                who.id,
                Some(task),
                "admin.round_options_inspected",
                json!({"reuse":reuse}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(options)
    }
    pub async fn plan_round(
        &self,
        who: &Human,
        task: Uuid,
        mut plan: Plan,
        request_key: &str,
    ) -> Result<(Value, bool), Error> {
        if !valid_id(request_key) {
            return Err(Error::Invalid("round request key"));
        }
        plan.normalize()?;
        let mut tx = self.postgres().begin().await?;
        let admin = reader(&mut tx, who).await?;
        let initial = parent(&mut tx, who, task).await?;
        let ids: Vec<_> = plan.reports.iter().map(|r| r.seat_id).collect();
        // Two managers may ask each other for help. Lock all involved seats
        // in one order before the source task, as in the lease path.
        sqlx::query(
            "SELECT id FROM seats WHERE team_id=$1 AND (id=$2 OR id=ANY($3)) ORDER BY id FOR SHARE",
        )
        .bind(initial.team_id)
        .bind(initial.seat_id)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("SELECT 1 FROM tasks WHERE id=$1 FOR UPDATE")
            .bind(task)
            .execute(&mut *tx)
            .await?;
        let origin = parent(&mut tx, who, task).await?;
        if origin.seat_id != initial.seat_id || origin.team_id != initial.team_id {
            return Err(Error::Conflict("round task changed"));
        }
        let digest = sha256(&canonical_json(&json!([
            task,
            origin.seat_id,
            origin.role_digest,
            who.id,
            plan
        ])));
        // A transport retry and a second trigger for the same occurrence
        // are separate races. Bind the request to the exact canonical plan.
        sqlx::query(
            "INSERT INTO intake(provider,connection,event_id,input_digest,task_id)
            VALUES('team_round',$1,$2,$3,$4)
            ON CONFLICT(provider,connection,event_id) DO UPDATE SET event_id=excluded.event_id
              WHERE intake.input_digest=excluded.input_digest AND intake.task_id=excluded.task_id
            RETURNING task_id",
        )
        .bind(who.id)
        .bind(request_key)
        .bind(&digest)
        .bind(task)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict(
            "round request key already used for different instructions",
        ))?;
        lock_occurrence(&mut tx, origin.team_id, &plan).await?;
        let existing: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT id,digest FROM team_rounds
            WHERE team_id=$1 AND project=$2 AND duty=$3 AND period=$4 AND work_item=$5",
        )
        .bind(origin.team_id)
        .bind(&plan.project)
        .bind(&plan.duty)
        .bind(&plan.period)
        .bind(&plan.work_item)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((id, prior)) = existing {
            if prior != digest {
                return Err(Error::Conflict(
                    "this round already has different instructions; review it",
                ));
            }
            let saved = view(&mut tx, who, Some(id), None).await?;
            tx.commit().await?;
            return Ok((saved, false));
        }
        if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM team_round_occurrences
            WHERE team_id=$1 AND project=$2 AND duty=$3 AND period=$4 AND work_item=$5 AND state<>'canceled')")
            .bind(origin.team_id).bind(&plan.project).bind(&plan.duty).bind(&plan.period).bind(&plan.work_item)
            .fetch_one(&mut *tx).await? {
            return Err(Error::Conflict("this occurrence belongs to an approved schedule"));
        }
        if !pending(&origin.state)
            || !origin.available
            || origin.revision != plan.revision
            || !origin.pack.duties.iter().any(|d| d.id == plan.duty)
            || crate::collaboration::unresolved(&mut tx, task).await?
        {
            return Err(Error::Conflict(
                "round needs the current duty and an active parent task",
            ));
        }
        let seats = roster(&mut tx, who, admin, &origin, Some(&ids)).await?;
        if seats.len() != ids.len() || seats.iter().any(|s| s.paused) {
            return Err(Error::Denied);
        }
        let zone: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_timezone_names WHERE name=$1) AND $2>clock_timestamp()",
        )
        .bind(&plan.zone)
        .bind(plan.check_at)
        .fetch_one(&mut *tx)
        .await?;
        if !zone {
            return Err(Error::Invalid("round zone or next check"));
        }
        let id = assign(
            &mut tx,
            Issuer {
                task,
                owner: who.id,
                actor: who.id,
            },
            Manager {
                seat_id: origin.seat_id,
                team_id: origin.team_id,
                replay: origin.replay,
                role_digest: &origin.role_digest,
            },
            &plan,
            &seats,
            &digest,
        )
        .await?;
        let result = view(&mut tx, who, Some(id), None).await?;
        tx.commit().await?;
        Ok((result, true))
    }
}

struct Issuer {
    task: Uuid,
    owner: Uuid,
    actor: Uuid,
}

struct Manager<'a> {
    seat_id: Uuid,
    team_id: Uuid,
    replay: bool,
    role_digest: &'a str,
}

async fn assign(
    tx: &mut Tx<'_>,
    issuer: Issuer,
    origin: Manager<'_>,
    plan: &Plan,
    seats: &[Seat],
    digest: &str,
) -> Result<Uuid, Error> {
    let task = issuer.task;
    let id = Uuid::new_v4();
    let commitment = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO commitments(id,seat_id,created_by,outcome,due_at) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(commitment)
    .bind(origin.seat_id)
    .bind(issuer.owner)
    .bind(&plan.outcome)
    .bind(plan.due_at)
    .execute(&mut **tx)
    .await?;
    sqlx::query("INSERT INTO commitment_tasks VALUES($1,$2)")
        .bind(commitment)
        .bind(task)
        .execute(&mut **tx)
        .await?;
    sqlx::query("INSERT INTO team_rounds(id,task_id,revision,team_id,commitment_id,project,duty,period,work_item,zone,
            check_at,digest,role_digest) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)")
            .bind(id).bind(task).bind(plan.revision).bind(origin.team_id).bind(commitment).bind(&plan.project).bind(&plan.duty)
            .bind(&plan.period).bind(&plan.work_item).bind(&plan.zone).bind(plan.check_at).bind(digest).bind(origin.role_digest)
            .execute(&mut **tx).await?;
    for report in &plan.reports {
        let seat = seats
            .iter()
            .find(|s| s.id == report.seat_id)
            .ok_or(Error::Denied)?;
        let child = Uuid::new_v4();
        let input = if origin.replay {
            json!({"resource":format!("demo/{}/{}",seat.role,child),"field":"status","value":"verified","expected_revision":0})
        } else {
            json!({"assignment":{"question":report.question,"evidence_required":report.evidence,
                    "due_at":plan.due_at,"round_id":id}})
        };
        sqlx::query(
            "INSERT INTO tasks(id,seat_id,requester_id,title,input,state,parent_id)
                VALUES($1,$2,$3,$4,$5,'queued',$6)",
        )
        .bind(child)
        .bind(seat.id)
        .bind(issuer.owner)
        .bind(&report.question)
        .bind(input)
        .bind(task)
        .execute(&mut **tx)
        .await?;
        sqlx::query("INSERT INTO team_round_assignments(round_id,seat_id,principal_id,task_id,question,evidence)
                VALUES($1,$2,$3,$4,$5,$6)")
                .bind(id).bind(seat.id).bind(seat.principal_id).bind(child).bind(&report.question).bind(&report.evidence)
                .execute(&mut **tx).await?;
        sqlx::query("INSERT INTO commitment_tasks VALUES($1,$2)")
            .bind(commitment)
            .bind(child)
            .execute(&mut **tx)
            .await?;
        log(
            tx,
            issuer.actor,
            Some(child),
            "task.assigned",
            json!({"seat_id":seat.id,"round":id}),
        )
        .await?;
    }
    log(
        tx,
        issuer.actor,
        Some(task),
        "commitment.recorded",
        json!({"id":commitment,"due_at":plan.due_at,"round":id,"expected":plan.reports.len()}),
    )
    .await?;
    Ok(id)
}

async fn lock_occurrence(tx: &mut Tx<'_>, team: Uuid, plan: &Plan) -> Result<(), Error> {
    let key = json!([team, plan.project, plan.duty, plan.period, plan.work_item]);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
        .bind(format!("team-round:{key}"))
        .execute(&mut **tx)
        .await?;
    Ok(())
}
