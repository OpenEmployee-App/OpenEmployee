//! Time-bounded standing approval, with no borrowed browser session.
use super::*;

mod runner;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    Daily,
    Weekly,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Pause,
    Resume,
    Revoke,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulePlan {
    pub revision: i64,
    pub project: String,
    pub duty: String,
    pub work_item: String,
    pub zone: String,
    pub outcome: String,
    pub cadence: Cadence,
    pub count: i32,
    pub start_at: DateTime<Utc>,
    pub check_at: DateTime<Utc>,
    pub due_at: DateTime<Utc>,
    pub reports: Vec<Report>,
}

impl SchedulePlan {
    fn plan(&self, period: &str) -> Plan {
        Plan {
            revision: 1,
            project: self.project.clone(),
            duty: self.duty.clone(),
            period: period.into(),
            work_item: self.work_item.clone(),
            zone: self.zone.clone(),
            outcome: self.outcome.clone(),
            check_at: self.check_at,
            due_at: self.due_at,
            reports: self.reports.clone(),
        }
    }
    fn normalize(&mut self) -> Result<(), Error> {
        if !(2..=52).contains(&self.count) || self.start_at >= self.check_at || self.revision < 1 {
            return Err(Error::Invalid("repeat count or start time"));
        }
        let mut plan = self.plan("calendar");
        plan.normalize()?;
        self.reports = plan.reports;
        Ok(())
    }
}

#[derive(FromRow)]
struct Schedule {
    id: Uuid,
    owner_id: Uuid,
    owner_admin: bool,
    seat_id: Uuid,
    team_id: Uuid,
    definition: Json<SchedulePlan>,
    state: String,
    revision: i64,
}

#[derive(FromRow)]
struct Participant {
    id: Uuid,
    principal_id: Uuid,
    role: String,
    role_digest: String,
    mode: String,
    name: String,
    available: bool,
    requested: bool,
}

#[derive(FromRow)]
struct Occurrence {
    period: String,
    start_at: DateTime<Utc>,
    check_at: DateTime<Utc>,
    due_at: DateTime<Utc>,
}

async fn calendar(tx: &mut Tx<'_>, d: &SchedulePlan) -> Result<Vec<Occurrence>, Error> {
    let valid: bool = sqlx::query_scalar(
        "SELECT $1>clock_timestamp()
        AND $1<=clock_timestamp()+interval '366 days' AND $2<$1+interval '8 days'
        AND EXISTS(SELECT 1 FROM pg_timezone_names WHERE name=$3)",
    )
    .bind(d.start_at)
    .bind(d.due_at)
    .bind(&d.zone)
    .fetch_one(&mut **tx)
    .await?;
    if !valid {
        return Err(Error::Invalid("business zone or future calendar"));
    }
    let days = match d.cadence {
        Cadence::Daily => 1,
        Cadence::Weekly => 7,
    };
    let rows: Vec<Occurrence> = sqlx::query_as(
        "WITH dates AS (SELECT n,
             ($1::timestamptz AT TIME ZONE $4)+n*make_interval(days=>$5) AS start_local,
             ($2::timestamptz AT TIME ZONE $4)+n*make_interval(days=>$5) AS check_local,
             ($3::timestamptz AT TIME ZONE $4)+n*make_interval(days=>$5) AS due_local
          FROM generate_series(0,$6-1) n),
         instants AS MATERIALIZED (SELECT n,to_char(start_local,'YYYY-MM-DD') period,
             round_wall_time($4,start_local) start_at,round_wall_time($4,check_local) check_at,
             round_wall_time($4,due_local) due_at,
             (start_local+make_interval(days=>$5)) AT TIME ZONE $4 AS following
          FROM dates)
         SELECT period,start_at,check_at,due_at FROM instants
          WHERE start_at<check_at AND check_at<due_at AND due_at<following ORDER BY n",
    )
    .bind(d.start_at)
    .bind(d.check_at)
    .bind(d.due_at)
    .bind(&d.zone)
    .bind(days)
    .bind(d.count)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() != d.count as usize {
        return Err(Error::Invalid(
            "ambiguous, missing or overlapping local times",
        ));
    }
    Ok(rows)
}

// Always take participants in seat order, then lock the schedule. Seat
// pause, permission withdrawal and the ordinary claim paths lock seats first.
async fn participants(tx: &mut Tx<'_>, s: &Schedule) -> Result<Vec<Participant>, Error> {
    let mut ids: Vec<_> = s.definition.reports.iter().map(|r| r.seat_id).collect();
    ids.push(s.seat_id);
    let rows = sqlx::query_as(
        "SELECT s.id,s.name,s.principal_id,s.role,s.role_digest,s.mode,
            NOT s.paused AND NOT s.release_pending AND p.enabled AND p.kind='agent' AS available,
            ($4 OR s.company_requests OR seat_request_granted(s.id,$3)) AS requested
         FROM seats s JOIN principals p ON p.id=s.principal_id
         WHERE s.id=ANY($1) AND s.team_id=$2 ORDER BY s.id FOR SHARE OF s,p",
    )
    .bind(&ids)
    .bind(s.team_id)
    .bind(s.owner_id)
    .bind(s.owner_admin)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows)
}

async fn holder(tx: &mut Tx<'_>, s: &Schedule) -> Result<bool, Error> {
    Ok(sqlx::query(
        "SELECT 1 FROM principals p WHERE p.id=$1 AND p.enabled
        AND (($2 AND p.kind='admin') OR (NOT $2 AND p.kind='employee'
        AND EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=$3 AND m.principal_id=p.id
            AND m.role IN ('owner','reviewer') FOR SHARE OF m))) FOR SHARE OF p",
    )
    .bind(s.owner_id)
    .bind(s.owner_admin)
    .bind(s.team_id)
    .fetch_optional(&mut **tx)
    .await?
    .is_some())
}

async fn read(
    tx: &mut Tx<'_>,
    who: &Human,
    admin: bool,
    id: Option<Uuid>,
    before: Option<Uuid>,
) -> Result<Value, Error> {
    let mut rows: Vec<Value> = sqlx::query_scalar(include_str!("schedule/status.sql"))
        .bind(who.id())
        .bind(admin)
        .bind(id)
        .bind(before)
        .fetch_all(&mut **tx)
        .await?;
    let next = (rows.len() > 25).then(|| rows[24]["id"].clone());
    rows.truncate(25);
    if admin && !rows.is_empty() {
        log(
            tx,
            who.id(),
            None,
            "admin.round_schedules_inspected",
            json!({
                "ids":rows.iter().map(|r|&r["id"]).collect::<Vec<_>>()
            }),
        )
        .await?;
    }
    if id.is_some() {
        rows.pop().ok_or(Error::NotFound)
    } else {
        Ok(json!({"items":rows,"next":next}))
    }
}

impl Store {
    pub async fn create_round_schedule(
        &self,
        who: &Human,
        task: Uuid,
        mut input: SchedulePlan,
        key: &str,
    ) -> Result<(Value, bool), Error> {
        if !valid_id(key) {
            return Err(Error::Invalid("schedule request key"));
        }
        input.normalize()?;
        let mut tx = self.postgres().begin().await?;
        let admin = reader(&mut tx, who).await?;
        let digest = sha256(&canonical_json(&json!([task, who.id(), input])));
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(format!("schedule-request:{}:{key}", who.id()))
            .execute(&mut *tx)
            .await?;
        if let Some((id, prior)) = sqlx::query_as::<_, (Uuid, String)>(
            "SELECT id,digest FROM team_round_schedules WHERE owner_id=$1 AND request_key=$2",
        )
        .bind(who.id())
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?
        {
            if prior != digest {
                return Err(Error::Conflict("schedule request changed"));
            }
            let saved = read(&mut tx, who, admin, Some(id), None).await?;
            tx.commit().await?;
            return Ok((saved, false));
        }
        let first = parent(&mut tx, who, task).await?;
        let schedule = Schedule {
            id: Uuid::new_v4(),
            owner_id: who.id(),
            owner_admin: admin,
            seat_id: first.seat_id,
            team_id: first.team_id,
            definition: Json(input),
            state: "active".into(),
            revision: 1,
        };
        let d = &schedule.definition;
        if !holder(&mut tx, &schedule).await? {
            return Err(Error::Denied);
        }
        let seats = participants(&mut tx, &schedule).await?;
        if seats.len() != d.reports.len() + 1
            || seats
                .iter()
                .any(|s| !s.available || !s.requested || (s.mode == "replay") != first.replay)
        {
            return Err(Error::Denied);
        }
        sqlx::query("SELECT 1 FROM tasks WHERE id=$1 FOR UPDATE")
            .bind(task)
            .execute(&mut *tx)
            .await?;
        let now = parent(&mut tx, who, task).await?;
        if now.seat_id != first.seat_id
            || now.team_id != first.team_id
            || now.role_digest != first.role_digest
            || !now.available
            || !pending(&now.state)
            || now.revision != d.revision
            || !now.pack.duties.iter().any(|item| item.id == d.duty)
            || crate::collaboration::unresolved(&mut tx, task).await?
        {
            return Err(Error::Conflict("choose the current duty and parent task"));
        }
        let dates = calendar(&mut tx, d).await?;
        sqlx::query(
            "INSERT INTO team_round_schedules(id,task_id,team_id,seat_id,owner_id,owner_admin,
            request_key,digest,definition) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(schedule.id)
        .bind(task)
        .bind(now.team_id)
        .bind(now.seat_id)
        .bind(who.id())
        .bind(admin)
        .bind(key)
        .bind(&digest)
        .bind(d)
        .execute(&mut *tx)
        .await?;
        for seat in seats {
            sqlx::query("INSERT INTO team_round_schedule_seats(schedule_id,seat_id,principal_id,name,mode,role_digest)
                VALUES($1,$2,$3,$4,$5,$6)").bind(schedule.id).bind(seat.id).bind(seat.principal_id)
                .bind(seat.name).bind(seat.mode).bind(seat.role_digest).execute(&mut *tx).await?;
        }
        for date in dates {
            lock_occurrence(&mut tx, now.team_id, &d.plan(&date.period)).await?;
            sqlx::query("INSERT INTO team_round_occurrences(schedule_id,team_id,project,duty,period,work_item,start_at,check_at,due_at)
                SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9 WHERE NOT EXISTS(
                    SELECT 1 FROM team_rounds WHERE team_id=$2 AND project=$3 AND duty=$4 AND period=$5 AND work_item=$6)
                ON CONFLICT DO NOTHING RETURNING period")
                .bind(schedule.id).bind(now.team_id).bind(&d.project).bind(&d.duty).bind(date.period)
                .bind(&d.work_item).bind(date.start_at).bind(date.check_at).bind(date.due_at)
                .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("an occurrence already exists for this team and period"))?;
        }
        log(&mut tx,who.id(),Some(task),"round_schedule.approved",
            json!({"schedule":schedule.id,"count":d.count,"expected":d.reports.len(),"digest":digest})).await?;
        let saved = read(&mut tx, who, admin, Some(schedule.id), None).await?;
        tx.commit().await?;
        Ok((saved, true))
    }

    pub async fn round_schedules(&self, who: &Human, before: Option<Uuid>) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = reader(&mut tx, who).await?;
        let result = read(&mut tx, who, admin, None, before).await?;
        tx.commit().await?;
        Ok(result)
    }
    pub async fn round_schedule(&self, who: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = reader(&mut tx, who).await?;
        let schedule = read(&mut tx, who, admin, Some(id), None).await?;
        let occurrences:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object(
            'period',period,'start_at',start_at,'check_at',check_at,'due_at',due_at,
            'state',CASE WHEN state='planned' AND check_at<=statement_timestamp() THEN 'missed' ELSE state END,
            'round_id',round_id,'task_id',task_id)
            FROM team_round_occurrences WHERE schedule_id=$1 ORDER BY start_at")
            .bind(id).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(json!({"schedule":schedule,"occurrences":occurrences}))
    }
}
