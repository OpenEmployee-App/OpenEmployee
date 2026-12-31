use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    Error, Human, Lease, ModelAccess, Store,
    work::{Tx, can_review, current_human, log},
};

pub(crate) const MAX_DAY_MICROS: i64 = 1_000_000_000_000;
pub(crate) const MAX_MODEL_CALLS: i64 = 24;

#[derive(Serialize, FromRow)]
pub struct SpendView {
    pub day: chrono::NaiveDate,
    pub daily_ceiling: Option<i64>,
    pub task_reservations: i64,
    pub probe_reservations: i64,
    pub processing_reservations: i64,
}

#[derive(Deserialize, FromRow, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SeatBudget {
    pub daily_ceiling: i64,
    pub priority_reserve: i64,
    pub reserve_priority: i16,
}

pub enum BudgetGuard<T> {
    Unconditional,
    Reviewed(Option<T>),
}

impl Store {
    // After waiting for the company budget lock, the next statement must
    // see the previous holder's committed charges. A repeatable-read session
    // would otherwise keep the snapshot from before the wait.
    pub(crate) async fn begin_reservation(&self) -> Result<Tx<'static>, Error> {
        Self::reserve_on(crate::search_timing::checkout(&self.pool).await?).await
    }

    pub(crate) async fn reserve_on(
        connection: sqlx::pool::PoolConnection<sqlx::Postgres>,
    ) -> Result<Tx<'static>, Error> {
        use sqlx::SqlSafeStr;
        Ok(sqlx::Transaction::begin(
            connection,
            Some("BEGIN ISOLATION LEVEL READ COMMITTED".into_sql_str()),
        )
        .await?)
    }

    pub async fn company_spend(&self, human: &Human) -> Result<SpendView, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let row=sqlx::query_as("WITH today AS (SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date AS day)
          SELECT day,(SELECT daily_ceiling FROM company_spend WHERE singleton) AS daily_ceiling,
             (SELECT COALESCE(sum(ceiling_micros),0)::bigint FROM model_reservations r WHERE r.day=today.day) AS task_reservations,
             (SELECT COALESCE(sum(ceiling_micros),0)::bigint FROM model_probes p WHERE p.day=today.day) AS probe_reservations,
             (SELECT COALESCE(sum(ceiling_micros),0)::bigint FROM processing_reservations p WHERE p.day=today.day) AS processing_reservations
          FROM today").fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok(row)
    }

    pub async fn company_budget(&self, admin: &Human, daily_ceiling: i64) -> Result<(), Error> {
        self.set_company_budget(admin, daily_ceiling, BudgetGuard::Unconditional)
            .await
    }

    pub async fn set_company_budget(
        &self,
        admin: &Human,
        daily_ceiling: i64,
        guard: BudgetGuard<i64>,
    ) -> Result<(), Error> {
        if !(0..=MAX_DAY_MICROS).contains(&daily_ceiling) {
            return Err(Error::Invalid("daily spend ceiling"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, admin).await? != "admin" {
            return Err(Error::Denied);
        }
        // A missing budget is a distinct state: only one initial editor can create it.
        let (statement, previous) = match guard {
            BudgetGuard::Unconditional => (
                "INSERT INTO company_spend(daily_ceiling) VALUES($1)
                ON CONFLICT(singleton) DO UPDATE SET daily_ceiling=excluded.daily_ceiling",
                None,
            ),
            BudgetGuard::Reviewed(None) => (
                "INSERT INTO company_spend(daily_ceiling) VALUES($1)
                ON CONFLICT(singleton) DO NOTHING",
                None,
            ),
            BudgetGuard::Reviewed(Some(old)) => (
                "UPDATE company_spend SET daily_ceiling=$1
                WHERE singleton AND daily_ceiling=$2",
                Some(old),
            ),
        };
        let mut change = sqlx::query(statement).bind(daily_ceiling);
        if let Some(previous) = previous {
            change = change.bind(previous)
        }
        if change.execute(&mut *tx).await?.rows_affected() != 1 {
            return Err(Error::Conflict(
                "Company budget changed. Refresh before saving.",
            ));
        }
        log(
            &mut tx,
            admin.id,
            None,
            "budget.company_changed",
            json!({"daily_ceiling":daily_ceiling}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn seat_budget(
        &self,
        admin: &Human,
        seat: Uuid,
        config: SeatBudget,
    ) -> Result<(), Error> {
        self.set_seat_budget(admin, seat, config, BudgetGuard::Unconditional)
            .await
    }

    pub async fn set_seat_budget(
        &self,
        admin: &Human,
        seat: Uuid,
        config: SeatBudget,
        guard: BudgetGuard<SeatBudget>,
    ) -> Result<(), Error> {
        if !(0..=MAX_DAY_MICROS).contains(&config.daily_ceiling)
            || !(0..=MAX_DAY_MICROS - config.daily_ceiling).contains(&config.priority_reserve)
            || !(1..=100).contains(&config.reserve_priority)
        {
            return Err(Error::Invalid("seat spend policy"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, admin).await? != "admin" {
            return Err(Error::Denied);
        }
        let (statement, previous) = match guard {
            BudgetGuard::Unconditional => (
                "INSERT INTO seat_spend VALUES($1,$2,$3,$4)
            ON CONFLICT(seat_id) DO UPDATE SET daily_ceiling=excluded.daily_ceiling,
            priority_reserve=excluded.priority_reserve,reserve_priority=excluded.reserve_priority",
                None,
            ),
            BudgetGuard::Reviewed(None) => (
                "INSERT INTO seat_spend VALUES($1,$2,$3,$4)
                ON CONFLICT(seat_id) DO NOTHING",
                None,
            ),
            BudgetGuard::Reviewed(Some(old)) => (
                "UPDATE seat_spend SET daily_ceiling=$2,
                priority_reserve=$3,reserve_priority=$4 WHERE seat_id=$1
                AND daily_ceiling=$5 AND priority_reserve=$6 AND reserve_priority=$7",
                Some(old),
            ),
        };
        let mut change = sqlx::query(statement)
            .bind(seat)
            .bind(config.daily_ceiling)
            .bind(config.priority_reserve)
            .bind(config.reserve_priority);
        if let Some(previous) = previous {
            change = change
                .bind(previous.daily_ceiling)
                .bind(previous.priority_reserve)
                .bind(previous.reserve_priority);
        }
        if change.execute(&mut *tx).await?.rows_affected() != 1 {
            return Err(Error::Conflict(
                "Worker budget changed. Refresh before saving.",
            ));
        }
        log(
            &mut tx,
            admin.id,
            None,
            "budget.seat_changed",
            json!({"seat":seat,"daily_ceiling":config.daily_ceiling,
            "priority_reserve":config.priority_reserve,"reserve_priority":config.reserve_priority}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_interrupt_priority(
        &self,
        human: &Human,
        seat: Uuid,
        expected: Option<i16>,
        threshold: Option<i16>,
    ) -> Result<(), Error> {
        if threshold.is_some_and(|value| !(1..=100).contains(&value)) {
            return Err(Error::Invalid(
                "interruption priority must be 1 through 100",
            ));
        }
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let (team, current): (Uuid, Option<i16>) = sqlx::query_as(
            "SELECT team_id,interrupt_priority FROM seats WHERE id=$1 AND mode <> 'replay' FOR UPDATE",
        )
        .bind(seat)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        crate::releases::owns(&mut tx, human, &kind, team).await?;
        if expected != current {
            return Err(Error::Conflict(
                "interruption rule changed; refresh the seat",
            ));
        }
        if threshold != current {
            sqlx::query("UPDATE seats SET interrupt_priority=$2 WHERE id=$1")
                .bind(seat)
                .bind(threshold)
                .execute(&mut *tx)
                .await?;
            log(
                &mut tx,
                human.id,
                None,
                "seat.interruption_changed",
                json!({"seat":seat,"previous":current,"threshold":threshold}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_priority(
        &self,
        human: &Human,
        task: Uuid,
        revision: i64,
        priority: i16,
    ) -> Result<(), Error> {
        if !(0..=100).contains(&priority) {
            return Err(Error::Invalid("priority"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let team: Uuid = sqlx::query_scalar(
            "SELECT s.team_id FROM tasks t JOIN seats s ON s.id=t.seat_id
            WHERE t.id=$1 FOR UPDATE OF t",
        )
        .bind(task)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if !can_review(&mut tx, human.id, team).await? {
            return Err(Error::Denied);
        }
        let result = sqlx::query(
            "UPDATE tasks SET priority=$3,updated_at=clock_timestamp() WHERE id=$1 AND revision=$2
             AND state IN ('queued','running','waiting','waiting_approval')",
        )
        .bind(task)
        .bind(revision)
        .bind(priority)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(Error::Conflict(
                "task priority cannot change at this revision",
            ));
        }
        log(
            &mut tx,
            human.id,
            Some(task),
            "task.priority_changed",
            json!({"priority":priority}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

pub(crate) async fn reserve(
    tx: &mut Tx<'_>,
    lease: &Lease,
    model: &ModelAccess,
    now: DateTime<Utc>,
) -> Result<Uuid, Error> {
    let charge = model
        .profile
        .max_call_micros
        .ok_or(Error::Conflict("model has no approved call cost ceiling"))?;
    let day = now.date_naive();
    check_limits(tx, lease.seat_id, lease.task_id, day, Some(charge)).await?;
    crate::swarm::model(tx, lease.task_id, model.id, Some(charge)).await?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros,
             lease_generation,task_revision,policy_revision)
         SELECT $1,t.id,s.id,$4,$5,$6,s.generation,t.revision,s.policy_revision
         FROM tasks t JOIN seats s ON s.id=t.seat_id
         WHERE t.id=$2 AND s.id=$3 AND s.generation=$7 RETURNING id",
    )
    .bind(id)
    .bind(lease.task_id)
    .bind(lease.seat_id)
    .bind(model.id)
    .bind(day)
    .bind(charge)
    .bind(lease.generation)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(id)
}

// Existing reservations already count. Keep current limits stable until
// dispatch; serialize new charges with the company ledger.
pub(crate) async fn check_limits(
    tx: &mut Tx<'_>,
    seat_id: Uuid,
    task_id: Uuid,
    day: chrono::NaiveDate,
    new_charge: Option<i64>,
) -> Result<(), Error> {
    let lock = if new_charge.is_some() {
        "SELECT daily_ceiling FROM company_spend WHERE singleton FOR UPDATE"
    } else {
        "SELECT daily_ceiling FROM company_spend WHERE singleton FOR SHARE"
    };
    let company: i64 = sqlx::query_scalar(lock)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Conflict("company spend policy is required"))?;
    let seat: SeatBudget = sqlx::query_as(
        "SELECT daily_ceiling,priority_reserve,reserve_priority FROM seat_spend
        WHERE seat_id=$1 FOR SHARE",
    )
    .bind(seat_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict("seat spend policy is required"))?;
    let (priority, calls): (i16, i64) = sqlx::query_as(
        "SELECT priority,
        (SELECT count(*) FROM model_reservations WHERE task_id=t.id) FROM tasks t WHERE id=$1",
    )
    .bind(task_id)
    .fetch_one(&mut **tx)
    .await?;
    if new_charge.is_some() && calls >= MAX_MODEL_CALLS {
        return Err(Error::Conflict("task model call budget exhausted"));
    }
    let charge = new_charge.unwrap_or(0);
    let company_used = company_reserved(tx, day).await?;
    let seat_used: i64 = sqlx::query_scalar(
        "SELECT COALESCE(sum(ceiling_micros),0)::bigint
         FROM worker_model_reservations WHERE day=$1 AND seat_id=$2",
    )
    .bind(day)
    .bind(seat_id)
    .fetch_one(&mut **tx)
    .await?;
    let seat_limit = seat.daily_ceiling
        + if priority >= seat.reserve_priority {
            seat.priority_reserve
        } else {
            0
        };
    if company_used.saturating_add(charge) > company
        || seat_used.saturating_add(charge) > seat_limit
    {
        return Err(Error::Conflict(
            "reserved model spend would exceed a daily ceiling",
        ));
    }
    Ok(())
}

// Call after locking company_spend. All callers include reservations made
// by every kind of model request, including incomplete or failed calls.
pub(crate) async fn company_reserved(
    tx: &mut Tx<'_>,
    day: chrono::NaiveDate,
) -> Result<i64, Error> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(sum(ceiling_micros),0)::bigint FROM company_model_reservations WHERE day=$1"
    ).bind(day).fetch_one(&mut **tx).await?)
}
