use super::*;
use crate::jobs::{TaskLock, finish_manual_close, text_ok};

#[derive(Serialize)]
pub struct ClosureReview {
    pub task_revision: i64,
    pub computer_generation: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseUnverified {
    pub task_revision: i64,
    pub computer_generation: i64,
    pub confirm_unverified: bool,
    pub note: String,
}

// Both read and write paths hold the seat and task locks. A later lease or
// restart must never substitute for a confirmed stop after the disputed run.
pub(super) async fn review(
    tx: &mut Tx<'_>,
    human: &Human,
    kind: &str,
    task: &TaskLock,
    job: Uuid,
) -> Result<Option<ClosureReview>, Error> {
    if task.state != "waiting" {
        return Ok(None);
    }
    if kind != "admin"
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM memberships
             WHERE team_id=$1 AND principal_id=$2 AND role='owner' FOR SHARE)",
        )
        .bind(task.team_id)
        .bind(human.id)
        .fetch_one(&mut **tx)
        .await?
    {
        return Ok(None);
    }
    let generation: Option<i64> = sqlx::query_scalar(
        "SELECT computer_generation FROM stopped_computer_reviews
         WHERE job_id=$1 AND task_id=$2 AND seat_id=$3 AND task_revision=$4 FOR SHARE",
    )
    .bind(job)
    .bind(task.id)
    .bind(task.seat_id)
    .bind(task.revision)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(generation.map(|computer_generation| ClosureReview {
        task_revision: task.revision,
        computer_generation,
    }))
}

impl Store {
    pub async fn close_unverified_code(
        &self,
        human: &Human,
        task: Uuid,
        job: Uuid,
        input: CloseUnverified,
    ) -> Result<(), Error> {
        if !input.confirm_unverified || !text_ok(&input.note, 2000) {
            return Err(Error::Invalid(
                "confirm the unverified result and provide a reason",
            ));
        }
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        crate::releases::owns(&mut tx, human, &kind, item.team_id).await?;
        if !crate::task_evidence::readable(&mut tx, task, human.id).await? {
            return Err(Error::NotFound);
        }
        let Some(current) = review(&mut tx, human, &kind, &item, job).await? else {
            return Err(Error::Conflict(
                "review the stopped computer and task again",
            ));
        };
        if current.task_revision != input.task_revision
            || current.computer_generation != input.computer_generation
        {
            return Err(Error::Conflict(
                "the task or computer changed; review again",
            ));
        }
        // Closing this run never creates evidence of success. Any independent
        // dispatch still blocks closure and rolls back this disposition.
        sqlx::query("UPDATE workspace_code_jobs SET state='unconfirmed' WHERE id=$1")
            .bind(job)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "workspace.code_unconfirmed",
            json!({"job_id":job,"review":current}),
        )
        .await?;
        finish_manual_close(&mut tx, human, &item, input.note.trim()).await?;
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(())
    }
}
