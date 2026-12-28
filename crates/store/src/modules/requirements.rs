use super::*;
use chrono::{DateTime, Utc};

#[cfg(test)]
mod tests;

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RequireTransform {
    pub revision: i64,
    pub seat_id: Uuid,
    pub policy_revision: i64,
    pub company_revision: i64,
    pub role_digest: String,
    pub name: String,
    pub sha256: String,
    pub replaces: Option<Uuid>,
}

#[derive(Serialize, FromRow)]
pub struct RequiredTransform {
    pub id: Uuid,
    pub revision: i64,
    pub role_digest: String,
    pub name: String,
    pub sha256: String,
    pub reviewed_at: DateTime<Utc>,
    pub blocked_by: Option<String>,
}

#[derive(Serialize)]
pub struct TransformRequirements {
    pub revision: i64,
    pub seat_id: Uuid,
    pub policy_revision: i64,
    pub company_revision: i64,
    pub role_digest: String,
    pub required: Vec<RequiredTransform>,
}

impl Store {
    pub async fn transform_requirements(
        &self,
        human: &Human,
        task: Uuid,
    ) -> Result<TransformRequirements, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::NotFound);
        }
        let (role_digest, policy_revision, company_revision) = sqlx::query_as(
            "SELECT role_digest,policy_revision,
             coalesce((SELECT max(revision) FROM company_control_versions),0)
             FROM seats WHERE id=$1",
        )
        .bind(item.seat_id)
        .fetch_one(&mut *tx)
        .await?;
        let required = sqlx::query_as(
            "SELECT id,revision,role_digest,name,sha256,reviewed_at,blocked_by
             FROM active_task_transforms WHERE task_id=$1 ORDER BY name",
        )
        .bind(task)
        .fetch_all(&mut *tx)
        .await?;
        current_human(&mut tx, human).await?;
        if !can_review(&mut tx, human.id, item.team_id).await? {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(TransformRequirements {
            revision: item.revision,
            seat_id: item.seat_id,
            policy_revision,
            company_revision,
            role_digest,
            required,
        })
    }

    /// Record only a dependency on the reviewed release. This cannot run code,
    /// read an artifact, authorize an action or replace an active executor.
    pub async fn require_transform(
        &self,
        human: &Human,
        task: Uuid,
        input: RequireTransform,
    ) -> Result<Uuid, Error> {
        let mut tx = self.pool.begin().await?;
        let review = permit::review(&mut tx, human, task, &input.name).await?;
        let module = &review.module;
        if review.seat != input.seat_id
            || review.revision != input.revision
            || review.policy_revision != input.policy_revision
            || review.company_revision != input.company_revision
            || module.release.role_digest != input.role_digest
            || module.sha256 != input.sha256
        {
            return Err(Error::Conflict(
                "review the current task, policy and transform",
            ));
        }
        if !crate::task_evidence::readable(&mut tx, task, human.id).await? {
            return Err(Error::NotFound);
        }
        if !matches!(
            review.state.as_str(),
            "queued" | "waiting" | "waiting_approval"
        ) || !crate::releases::at_checkpoint(&mut tx, review.seat).await?
        {
            return Err(Error::Conflict(
                "review a pending task at a safe checkpoint",
            ));
        }
        let prior: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM task_transform_requirements WHERE task_id=$1 AND name=$2
             AND superseded_at IS NULL FOR UPDATE",
        )
        .bind(task)
        .bind(&input.name)
        .fetch_optional(&mut *tx)
        .await?;
        if prior != input.replaces {
            return Err(Error::Conflict("the previous transform review changed"));
        }
        if let Some(id) = prior {
            sqlx::query("UPDATE task_transform_requirements SET superseded_at=clock_timestamp() WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
        }
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO task_transform_requirements(id,task_id,revision,seat_id,policy_revision,company_revision,
                role,role_digest,name,sha256,reviewed_by,assignment_id)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
        ).bind(id).bind(task).bind(input.revision).bind(input.seat_id).bind(input.policy_revision)
            .bind(input.company_revision).bind(&module.release.role).bind(&input.role_digest)
            .bind(&input.name).bind(&input.sha256).bind(human.id).bind(review.assignment)
            .execute(&mut *tx).await?;
        // The new requirement changes the evidence covered by a proposal.
        // A normal timer or a deliberate wait must remain a wait.
        sqlx::query(
            "WITH rejected AS (
                UPDATE proposals SET state='rejected' WHERE task_id=$1 AND state='proposed' RETURNING task_id
             ) UPDATE tasks SET state='queued',updated_at=clock_timestamp(),ready_at=clock_timestamp()
               WHERE id IN (SELECT task_id FROM rejected) AND state='waiting_approval'"
        ).bind(task).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "module.required",
            json!({"id":id,"review":input}),
        )
        .await?;
        review.confirm(&mut tx, human).await?;
        tx.commit().await?;
        Ok(id)
    }
}

// Claim and review hold the seat then the task. Share the release and
// reviewer locks through dispatch journaling, never across the external call.
pub(crate) async fn validate(tx: &mut Tx<'_>, task: Uuid) -> Result<(), Error> {
    let bindings: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT d.role,d.role_digest,d.name,d.sha256 FROM task_transform_requirements d
         JOIN tool_releases r ON (r.role,r.role_digest,r.name)=(d.role,d.role_digest,d.name)
         JOIN principals p ON p.id=d.reviewed_by
         WHERE d.task_id=$1 AND d.superseded_at IS NULL ORDER BY d.name FOR SHARE OF d,r,p",
    )
    .bind(task)
    .fetch_all(&mut **tx)
    .await?;
    if bindings.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "SELECT m.assignment_id FROM task_transform_requirements d JOIN memberships m
            ON m.principal_id=d.reviewed_by AND m.assignment_id=d.assignment_id
         WHERE d.task_id=$1 AND d.superseded_at IS NULL ORDER BY m.assignment_id FOR SHARE OF m",
    )
    .bind(task)
    .execute(&mut **tx)
    .await?;
    if sqlx::query_scalar::<_,bool>(
        "SELECT EXISTS(SELECT 1 FROM active_task_transforms WHERE task_id=$1 AND blocked_by IS NOT NULL)"
    ).bind(task).fetch_one(&mut **tx).await?
        || !crate::live::controls(tx).await?.allows_effect("compute.transform") {
        return Err(Error::Conflict("a required transform needs a current review"));
    }
    for (role, role_digest, name, sha) in bindings {
        let release = ModuleRelease {
            role,
            role_digest,
            name,
        };
        let kind = verify_binding(tx, &release, &sha).await?;
        reviewed_replay(
            tx,
            &release.role,
            &release.role_digest,
            &release.name,
            &sha,
            kind,
        )
        .await?;
    }
    Ok(())
}
