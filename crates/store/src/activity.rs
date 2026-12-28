//! One rolling installation snapshot. The wire types deliberately contain
//! neither the company UUID nor a key that can link two reporting days.
use crate::{
    Error, Human, Store,
    work::{FIXTURE_COMPANY, Tx, current_human, log},
};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct ActivityReport {
    version: u8,
    pub day: NaiveDate,
    pub report_id: Uuid,
    #[serde(flatten)]
    pub counts: Option<WorkforceCounts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<TaskUsage>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct WorkforceCounts {
    pub humans: i32,
    pub agents: i32,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct TaskUsage {
    tasks_created: i32,
    tasks_completed: i32,
}

#[derive(sqlx::FromRow)]
struct Snapshot {
    report_day: NaiveDate,
    humans: Option<i32>,
    agents: Option<i32>,
    tasks_created: Option<i32>,
    tasks_completed: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityChange {
    pub revision: i64,
    // Clients predating the workforce preference can only change task totals.
    pub include_counts: Option<bool>,
    pub include_usage: bool,
}

// Scrub the optional fields but keep the same daily retry ID and schedule.
// A lost response or a later opt-in must not create a second check-in.
async fn withdraw(db: &mut sqlx::PgConnection, revision: Option<i64>) -> Result<(), Error> {
    sqlx::query(
        "UPDATE installation_activity SET include_counts=false, revision=revision+1,
         usage_since=NULL, humans=NULL, agents=NULL, tasks_created=NULL, tasks_completed=NULL
         WHERE $1::bigint IS NULL OR revision=$1 RETURNING revision",
    )
    .bind(revision)
    .fetch_optional(db)
    .await?
    .ok_or(Error::Conflict("activity preferences changed"))?;
    Ok(())
}

pub async fn reset_on_restore(db: &mut sqlx::PgConnection) -> Result<(), Error> {
    withdraw(db, None).await
}

async fn admin(tx: &mut Tx<'_>, who: &Human) -> Result<(), Error> {
    if who.session.is_none() || current_human(tx, who).await? != "admin" {
        return Err(Error::Denied);
    }
    Ok(())
}

async fn status(tx: &mut Tx<'_>) -> Result<Value, Error> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'fixture',c.id=$1,'revision',s.revision,'include_counts',s.include_counts,
            'consent_required',s.consent_required,'withheld_through',s.withheld_through,
            'include_usage',s.usage_since IS NOT NULL,
            'utc_day',(statement_timestamp() AT TIME ZONE 'UTC')::date,
            'usage_since',s.usage_since,'day',s.report_day,'attempts',s.attempts,
            'next_attempt_at',s.next_attempt_at,'delivered_at',s.delivered_at,
            'humans',s.humans,'agents',s.agents,'tasks_created',s.tasks_created,
            'tasks_completed',s.tasks_completed)
         FROM installation_activity s CROSS JOIN company c",
    )
    .bind(FIXTURE_COMPANY)
    .fetch_one(&mut **tx)
    .await?)
}

impl Store {
    /// Apply before starting any API replica. Persist the first transition so
    /// a restart neither grants consent nor revokes a later administrator choice.
    pub async fn require_activity_consent(&self) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        let changed = sqlx::query(
            "UPDATE installation_activity SET consent_required=true WHERE NOT consent_required",
        )
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 1 {
            withdraw(&mut tx, None).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn activity_settings(&self, who: &Human) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        admin(&mut tx, who).await?;
        let view = status(&mut tx).await?;
        tx.commit().await?;
        Ok(view)
    }

    pub async fn change_activity_settings(
        &self,
        who: &Human,
        input: ActivityChange,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        admin(&mut tx, who).await?;
        let include_counts = match input.include_counts {
            Some(choice) => choice,
            None => sqlx::query_scalar(
                "SELECT include_counts FROM installation_activity WHERE revision=$1 FOR UPDATE",
            )
            .bind(input.revision)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("activity preferences changed"))?,
        };
        if !include_counts {
            if input.include_usage {
                return Err(Error::Invalid("task totals require workforce counts"));
            }
            withdraw(&mut tx, Some(input.revision)).await?;
        } else {
            sqlx::query(
                "UPDATE installation_activity SET revision=revision+1, include_counts=true,
               usage_since=CASE WHEN $1 THEN coalesce(usage_since,clock_timestamp()) END,
               tasks_created=CASE WHEN $1 THEN tasks_created END,
               tasks_completed=CASE WHEN $1 THEN tasks_completed END
             WHERE revision=$2 RETURNING revision",
            )
            .bind(input.include_usage)
            .bind(input.revision)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("activity preferences changed"))?;
        }
        log(
            &mut tx,
            who.id(),
            None,
            "installation.activity_preferences",
            json!({"include_counts":include_counts,"include_usage":input.include_usage}),
        )
        .await?;
        let view = status(&mut tx).await?;
        // Another replica can hold the snapshot row past sign-in expiry.
        admin(&mut tx, who).await?;
        tx.commit().await?;
        Ok(view)
    }

    /// Reserve a dispatch before network I/O. Replicas share one daily ID
    /// and retry window. No retries or unsent usage carry into the next day.
    pub async fn claim_activity(&self) -> Result<Option<Uuid>, Error> {
        let mut tx = self.postgres().begin().await?;
        sqlx::query("SET LOCAL statement_timeout='3s'")
            .execute(&mut *tx)
            .await?;
        let candidate: Option<(NaiveDate, bool, bool, bool)> = sqlx::query_as(
            "SELECT today, (s.report_day IS NULL OR s.report_day<today), s.include_counts,
                coalesce(s.usage_since <= (today-1)::timestamp AT TIME ZONE 'UTC',false)
             FROM installation_activity s CROSS JOIN company c
             CROSS JOIN (SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date today) d
             WHERE c.id<>$1 AND (s.withheld_through IS NULL OR s.withheld_through<today)
               AND (s.report_day IS NULL OR s.report_day<today OR
                  (s.report_day=today AND s.delivered_at IS NULL AND s.attempts<3
                    AND s.next_attempt_at<=statement_timestamp()))
             FOR UPDATE OF s SKIP LOCKED",
        )
        .bind(FIXTURE_COMPANY)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((today, new_day, include_counts, include_usage)) = candidate else {
            tx.commit().await?;
            return Ok(None);
        };
        if new_day {
            let workforce = if include_counts {
                let mut savepoint = sqlx::Acquire::begin(&mut *tx).await?;
                let result = sqlx::query_as::<_, (i32, i32)>(
                    "SELECT
                    (SELECT count(*)::int FROM principals WHERE enabled AND kind IN ('admin','employee')),
                    (SELECT count(*)::int FROM seats s JOIN principals p ON p.id=s.principal_id
                      WHERE p.enabled AND p.kind='agent')",
                )
                .fetch_one(&mut *savepoint)
                .await;
                match result {
                    Ok(pair) => {
                        savepoint.commit().await?;
                        Some(pair)
                    }
                    Err(_) => {
                        savepoint.rollback().await?;
                        None
                    }
                }
            } else {
                None
            };
            let usage = if workforce.is_some() && include_usage {
                let mut savepoint = sqlx::Acquire::begin(&mut *tx).await?;
                let result = sqlx::query_as::<_, (i32, i32)>(
                    "WITH period AS (SELECT (($1::date-1)::timestamp AT TIME ZONE 'UTC') AS lo,
                      ($1::date::timestamp AT TIME ZONE 'UTC') AS hi)
                     SELECT
                      (SELECT count(*)::int FROM tasks,period WHERE created_at>=lo AND created_at<hi),
                      (SELECT count(DISTINCT task_id)::int FROM history,period
                       WHERE event='task.outcome_verified' AND at>=lo AND at<hi)",
                )
                .bind(today)
                .fetch_one(&mut *savepoint)
                .await;
                match result {
                    Ok(pair) => {
                        savepoint.commit().await?;
                        Some(pair)
                    }
                    Err(_) => {
                        savepoint.rollback().await?;
                        None
                    }
                }
            } else {
                None
            };
            sqlx::query(
                "UPDATE installation_activity SET report_day=$1,report_id=$2,humans=$3,agents=$4,
                 tasks_created=$5,tasks_completed=$6,attempts=0,delivered_at=NULL,next_attempt_at=NULL",
            )
            .bind(today)
            .bind(Uuid::new_v4())
            .bind(workforce.map(|p| p.0))
            .bind(workforce.map(|p| p.1))
            .bind(usage.map(|v| v.0))
            .bind(usage.map(|v| v.1))
            .execute(&mut *tx)
            .await?;
        }
        let id = sqlx::query_scalar(
            "UPDATE installation_activity SET attempts=attempts+1,
                 next_attempt_at=CASE attempts WHEN 0 THEN clock_timestamp()+interval '15 minutes'
                    WHEN 1 THEN clock_timestamp()+interval '2 hours' END RETURNING report_id",
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(id))
    }

    /// Re-read consent at dispatch. Disabling optional usage erases it
    /// from pending retries, even if the first response was lost.
    pub async fn activity_payload(&self, id: Uuid) -> Result<Option<ActivityReport>, Error> {
        let row = sqlx::query_as::<_, Snapshot>(
            "SELECT report_day,humans,agents,tasks_created,tasks_completed
             FROM installation_activity WHERE report_id=$1 AND delivered_at IS NULL
             AND report_day=(statement_timestamp() AT TIME ZONE 'UTC')::date",
        )
        .bind(id)
        .fetch_optional(self.postgres())
        .await?;
        Ok(row.map(|snapshot| ActivityReport {
            day: snapshot.report_day,
            counts: snapshot
                .humans
                .zip(snapshot.agents)
                .map(|(humans, agents)| WorkforceCounts { humans, agents }),
            version: 1,
            report_id: id,
            usage: snapshot.tasks_created.zip(snapshot.tasks_completed).map(
                |(tasks_created, tasks_completed)| TaskUsage {
                    tasks_created,
                    tasks_completed,
                },
            ),
        }))
    }

    pub async fn acknowledge_activity(&self, id: Uuid) -> Result<(), Error> {
        sqlx::query(
            "UPDATE installation_activity SET delivered_at=clock_timestamp(),next_attempt_at=NULL
            WHERE report_id=$1 AND delivered_at IS NULL",
        )
        .bind(id)
        .execute(self.postgres())
        .await?;
        Ok(())
    }
}
