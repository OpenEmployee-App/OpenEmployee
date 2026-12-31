//! Signed operations share Work Desk's intake, seat controls and visibility.
use super::*;
use crate::work::{DirectoryRow, TaskView, Tx};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    seat_id: Uuid,
    request_id: Uuid,
    revision: i64,
    title: String,
    instructions: String,
}

fn intake_key(id: Uuid) -> Result<String, Error> {
    if id.is_nil() {
        return Err(Error::Invalid("assignment request id"));
    }
    Ok(format!("mobile-{id}"))
}

impl DirectoryRow {
    fn mobile(self) -> Value {
        let mut row = json!(self.seat);
        let revision = self.assignment_revision();
        let can_assign = self.seat.can_assign && revision.is_some();
        let controls = self.seat.control_revision.is_some() && !self.seat.release_pending;
        row["disabled"] = json!(self.seat.disabled);
        row["can_assign"] = json!(can_assign);
        if can_assign {
            row["assignment_revision"] = json!(revision);
        }
        row["can_pause"] = json!(controls && !self.seat.paused);
        row["can_resume"] = json!(controls && self.seat.paused);
        row
    }
}

// A read-time role check is not enough if a write was blocked in the journal.
pub(crate) async fn current_supervisor(
    tx: &mut Tx<'_>,
    human: &Human,
    seat: Uuid,
) -> Result<(), Error> {
    if current_human(tx, human).await? == "admin" {
        return Ok(());
    }
    sqlx::query(
        "SELECT 1 FROM seats s JOIN memberships m ON m.team_id=s.team_id
         WHERE s.id=$1 AND m.principal_id=$2 AND m.role IN ('owner','reviewer')
         FOR SHARE OF s,m",
    )
    .bind(seat)
    .bind(human.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(())
}

// A valid signature consumes its nonce in a separate transaction. Recheck the
// device and parent after any waits and lock both through the final commit.
pub(crate) async fn current_device(
    tx: &mut Tx<'_>,
    human: &Human,
    device: Uuid,
) -> Result<(), Error> {
    current_human(tx, human)
        .await
        .map_err(|error| match error {
            Error::Denied => Error::MobileSessionEnded,
            other => other,
        })?;
    // Check the clocks after taking the device lock: a concurrent push-token
    // registration, disconnect or nonce claim may itself have taken time.
    sqlx::query(
        "WITH device AS MATERIALIZED (
            SELECT parent_session,expires_at FROM operator_devices
            WHERE id=$1 AND parent_session=$2 AND public_key IS NOT NULL
                AND revoked_at IS NULL FOR SHARE
         )
         SELECT 1 FROM device d JOIN sessions s ON s.session_id=d.parent_session
         WHERE least(d.expires_at,s.expires_at)>clock_timestamp()",
    )
    .bind(device)
    .bind(human.session)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::MobileSessionEnded)?;
    Ok(())
}

async fn visible(tx: &mut Tx<'_>, human: &Human, seat: Uuid) -> Result<DirectoryRow, Error> {
    Store::directory_rows(tx, human, None, Some(seat), 1, true)
        .await?
        .pop()
        .ok_or(Error::NotFound)
}

impl Store {
    pub async fn mobile_directory(&self, human: &Human, device: Uuid) -> Result<Vec<Value>, Error> {
        let mut tx = self.postgres().begin().await?;
        let rows = Self::directory_rows(&mut tx, human, None, None, 1000, true).await?;
        current_device(&mut tx, human, device).await?;
        tx.commit().await?;
        Ok(rows.into_iter().map(DirectoryRow::mobile).collect())
    }

    pub async fn mobile_employee(
        &self,
        human: &Human,
        device: Uuid,
        id: Uuid,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let employee = visible(&mut tx, human, id).await?.mobile();
        let tasks = Self::list_tasks_in(&mut tx, human, None, 50, Some(id)).await?;
        current_device(&mut tx, human, device).await?;
        tx.commit().await?;
        Ok(json!({"employee":employee,"tasks":tasks}))
    }

    pub async fn mobile_set_employee_pause(
        &self,
        human: &Human,
        device: Uuid,
        id: Uuid,
        revision: i64,
        paused: bool,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let current = visible(&mut tx, human, id).await?;
        if current.seat.control_revision.is_none() {
            return Err(Error::Denied);
        }
        if current.seat.paused == paused || current.seat.release_pending {
            return Err(Error::Conflict(
                "Refresh the employee before changing its status.",
            ));
        }
        Self::set_seat_pause_in(&mut tx, human, id, paused, Some(revision)).await?;
        let employee = visible(&mut tx, human, id).await?.mobile();
        current_device(&mut tx, human, device).await?;
        tx.commit().await?;
        Ok(json!({"employee":employee}))
    }

    pub async fn mobile_assign(
        &self,
        human: &Human,
        device: Uuid,
        assignment: Assignment,
    ) -> Result<TaskView, Error> {
        let Assignment {
            seat_id,
            request_id,
            revision,
            title,
            instructions,
        } = assignment;
        let key = intake_key(request_id)?;
        if title.trim().is_empty()
            || title.len() > 220
            || title.contains(char::is_control)
            || instructions.trim().is_empty()
            || instructions.len() > 8192
            || instructions.contains('\0')
        {
            return Err(Error::Invalid("assignment title or instructions"));
        }
        let mut tx = self.postgres().begin().await?;
        current_human(&mut tx, human).await?;
        Self::lock_intake(&mut tx, human, &key).await?;
        sqlx::query(
            "SELECT s.id FROM seats s JOIN principals p ON p.id=s.principal_id
                     WHERE s.id=$1 FOR SHARE OF s,p",
        )
        .bind(seat_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let target = visible(&mut tx, human, seat_id).await?;
        if !target.seat.can_assign {
            return Err(Error::Denied);
        }
        if target.assignment_revision() != Some(revision) {
            return Err(Error::Conflict(
                "Refresh the employee before assigning work.",
            ));
        }
        let task = Self::submit_named_in(
            &mut tx,
            human,
            seat_id,
            &title,
            json!({"request":instructions}),
            &key,
        )
        .await?;
        let current = visible(&mut tx, human, seat_id).await?;
        if !current.seat.can_assign {
            return Err(Error::Denied);
        }
        if current.assignment_revision() != Some(revision) {
            return Err(Error::Conflict("The employee is no longer available."));
        }
        current_device(&mut tx, human, device).await?;
        tx.commit().await?;
        Ok(task)
    }

    // A lost response is resolved by reading the original requester's intake
    // record, never by resubmitting the work or scanning other people's tasks.
    pub async fn mobile_assignment_status(
        &self,
        human: &Human,
        device: Uuid,
        request_id: Uuid,
    ) -> Result<Option<TaskView>, Error> {
        let key = intake_key(request_id)?;
        let mut tx = self.postgres().begin().await?;
        current_human(&mut tx, human).await?;
        Self::lock_intake(&mut tx, human, &key).await?;
        let task = sqlx::query_as(
            "SELECT t.id,t.seat_id,t.title,t.state,t.revision,t.created_at,t.updated_at
             FROM intake i JOIN tasks t ON t.id=i.task_id
             WHERE i.provider='direct' AND i.connection=$1 AND i.event_id=$2 AND t.requester_id=$1",
        )
        .bind(human.id())
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?;
        current_device(&mut tx, human, device).await?;
        tx.commit().await?;
        Ok(task)
    }
}
