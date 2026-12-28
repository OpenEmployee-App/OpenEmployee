use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    jobs::lock_task,
    work::{Tx, can_review, current_human, log, recovery_sources_readable},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capture {
    pub minutes: i32,
}

#[derive(Serialize, FromRow)]
pub struct DiagnosticWindow {
    pub id: Uuid,
    pub seat_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Serialize, FromRow)]
pub struct DiagnosticEvent {
    pub event_seq: i64,
    pub event: String,
    pub at: DateTime<Utc>,
}

async fn operator(tx: &mut Tx<'_>, human: &Human, seat: Uuid) -> Result<(), Error> {
    if human.session.is_none() {
        return Err(Error::Denied);
    }
    let kind = current_human(tx, human).await?;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
    let owner: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM memberships
        WHERE team_id=$1 AND principal_id=$2 AND role='owner' FOR SHARE)",
    )
    .bind(team)
    .bind(human.id)
    .fetch_one(&mut **tx)
    .await?;
    if kind != "admin" && !owner {
        return Err(Error::NotFound);
    }
    Ok(())
}

impl Store {
    pub async fn active_capture(
        &self,
        human: &Human,
        seat: Uuid,
    ) -> Result<Option<DiagnosticWindow>, Error> {
        let mut tx = self.pool.begin().await?;
        operator(&mut tx, human, seat).await?;
        let window = sqlx::query_as(
            "SELECT id,seat_id,started_at,expires_at FROM diagnostic_windows
             WHERE seat_id=$1 AND stopped_at IS NULL AND expires_at>clock_timestamp()
             ORDER BY started_at DESC LIMIT 1",
        )
        .bind(seat)
        .fetch_optional(&mut *tx)
        .await?;
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(window)
    }

    pub async fn start_capture(
        &self,
        human: &Human,
        seat: Uuid,
        body: Capture,
    ) -> Result<DiagnosticWindow, Error> {
        self.create_capture(human, seat, body, false)
            .await?
            .ok_or(Error::Conflict("capture already active"))
    }

    pub async fn create_capture(
        &self,
        human: &Human,
        seat: Uuid,
        body: Capture,
        only_if_idle: bool,
    ) -> Result<Option<DiagnosticWindow>, Error> {
        if !(1..=30).contains(&body.minutes) {
            return Err(Error::Invalid("diagnostic capture duration"));
        }
        let mut tx = self.pool.begin().await?;
        operator(&mut tx, human, seat).await?;
        let previous = sqlx::query(
            "UPDATE diagnostic_windows SET stopped_at=clock_timestamp()
            WHERE seat_id=$1 AND stopped_at IS NULL AND expires_at>clock_timestamp()",
        )
        .bind(seat)
        .execute(&mut *tx)
        .await?;
        if only_if_idle && previous.rows_affected() != 0 {
            tx.rollback().await?;
            return Ok(None);
        }
        let id = Uuid::new_v4();
        let config = sqlx::query_as(
            "INSERT INTO diagnostic_windows(id,seat_id,requested_by,expires_at)
            VALUES($1,$2,$3,clock_timestamp()+make_interval(mins=>$4))
            RETURNING id,seat_id,started_at,expires_at",
        )
        .bind(id)
        .bind(seat)
        .bind(human.id)
        .bind(body.minutes)
        .fetch_one(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id,
            None,
            "diagnostics.started",
            json!({"seat_id":seat,"window_id":id}),
        )
        .await?;
        // The seat, previous window and history writes may all have waited.
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(Some(config))
    }

    pub async fn stop_capture(&self, human: &Human, seat: Uuid) -> Result<(), Error> {
        self.stop_selected_capture(human, seat, None)
            .await
            .map(|_| ())
    }

    pub async fn stop_selected_capture(
        &self,
        human: &Human,
        seat: Uuid,
        expected: Option<Uuid>,
    ) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        operator(&mut tx, human, seat).await?;
        let stopped = sqlx::query(
            "UPDATE diagnostic_windows SET stopped_at=clock_timestamp()
            WHERE seat_id=$1 AND stopped_at IS NULL AND expires_at>clock_timestamp()
            AND ($2::uuid IS NULL OR id=$2)",
        )
        .bind(seat)
        .bind(expected)
        .execute(&mut *tx)
        .await?;
        if expected.is_some() && stopped.rows_affected() == 0 {
            return Ok(false);
        }
        log(
            &mut tx,
            human.id,
            None,
            "diagnostics.stopped",
            json!({"seat_id":seat}),
        )
        .await?;
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn diagnostic_export(
        &self,
        human: &Human,
        task: Uuid,
    ) -> Result<Vec<DiagnosticEvent>, Error> {
        Ok(self.export_diagnostics(human, task, None).await?.0)
    }

    pub async fn export_diagnostics(
        &self,
        human: &Human,
        task: Uuid,
        seat: Option<Uuid>,
    ) -> Result<(Vec<DiagnosticEvent>, String), Error> {
        self.trace(human, task, seat, true).await
    }

    pub async fn diagnostic_tag(
        &self,
        human: &Human,
        task: Uuid,
        seat: Option<Uuid>,
    ) -> Result<String, Error> {
        Ok(self.trace(human, task, seat, false).await?.1)
    }

    async fn trace(
        &self,
        human: &Human,
        task: Uuid,
        seat: Option<Uuid>,
        export: bool,
    ) -> Result<(Vec<DiagnosticEvent>, String), Error> {
        if human.session.is_none() {
            return Err(Error::Denied);
        }
        // A wait for the task or trace must not pin a revoked grant.
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        current_human(&mut tx, human).await?;
        let locked = lock_task(&mut tx, task).await?;
        if seat.is_some_and(|id| id != locked.seat_id)
            || !can_review(&mut tx, human.id, locked.team_id).await?
        {
            return Err(Error::NotFound);
        }
        // A transfer preserves the task ID, not the previous seat's diagnostic
        // scope. Expiry ends capture, not access to valid historical metadata.
        let records = sqlx::query_as(
            "SELECT d.event_seq,d.event,d.at FROM run_diagnostics d
             JOIN diagnostic_windows w ON w.id=d.window_id
             WHERE d.task_id=$1 AND w.seat_id=$2
               AND d.at>=w.started_at AND d.at<w.expires_at
               AND (w.stopped_at IS NULL OR d.at<w.stopped_at)
             ORDER BY d.event_seq DESC LIMIT 500",
        )
        .bind(task)
        .bind(locked.seat_id)
        .fetch_all(&mut *tx)
        .await?;
        // Do the potentially blocking audit write before the final checks.
        // A refusal rolls back the entry along with the rest of the read.
        if export {
            log(
                &mut tx,
                human.id,
                Some(task),
                "diagnostics.exported",
                json!({}),
            )
            .await?;
        }
        // Even event names and timing are task derivatives. Check the pinned
        // worker and processor, then the actual viewer, including admins.
        match crate::task_evidence::validate(&mut tx, task).await {
            Err(Error::Denied | Error::Conflict(_)) => return Err(Error::NotFound),
            result => result?,
        }
        let reviewer: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM memberships WHERE team_id=$1 AND principal_id=$2
             AND role IN ('owner','reviewer') FOR SHARE)",
        )
        .bind(locked.team_id)
        .bind(human.id)
        .fetch_one(&mut *tx)
        .await?;
        if (current_human(&mut tx, human).await? != "admin" && !reviewer)
            || !recovery_sources_readable(&mut tx, task, locked.seat_id, human.id).await?
        {
            return Err(Error::NotFound);
        }
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        let snapshot = json!([task, locked.seat_id, records]);
        let tag = openemployee_domain::sha256(&openemployee_domain::canonical_json(&snapshot));
        Ok((records, format!("\"{tag}\"")))
    }
}
