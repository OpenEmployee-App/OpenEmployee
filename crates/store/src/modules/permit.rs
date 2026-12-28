use super::*;

/// Private request context. Retain no database locks while loading the blob or running Wasm.
pub struct TransformPermit {
    pub(super) actor: Human,
    pub(super) selection: ReviewedTransform,
}

#[derive(PartialEq, Eq)]
pub(super) struct ReviewedTransform {
    pub task: Uuid,
    pub seat: Uuid,
    pub revision: i64,
    pub state: String,
    pub policy_revision: i64,
    pub company_revision: i64,
    pub assignment: Option<Uuid>,
    pub module: StagedModule,
}

impl TransformPermit {
    pub fn module(&self) -> &StagedModule {
        &self.selection.module
    }
}

pub(super) async fn review(
    tx: &mut Tx<'_>,
    actor: &Human,
    task: Uuid,
    name: &str,
) -> Result<ReviewedTransform, Error> {
    let (item, module) = task_module(tx, actor, task, name).await?;
    let (policy_revision, company_revision) = sqlx::query_as(
        "SELECT policy_revision,coalesce((SELECT max(revision) FROM company_control_versions),0)
         FROM seats WHERE id=$1",
    )
    .bind(item.seat_id)
    .fetch_one(&mut **tx)
    .await?;
    let assignment = if current_human(tx, actor).await? == "admin" {
        None
    } else {
        Some(
            sqlx::query_scalar(
                "SELECT assignment_id FROM memberships WHERE principal_id=$1 AND team_id=$2
             AND role IN ('owner','reviewer') FOR SHARE",
            )
            .bind(actor.id)
            .bind(item.team_id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?,
        )
    };
    check_authority(tx, actor).await?;
    Ok(ReviewedTransform {
        task,
        seat: item.seat_id,
        revision: item.revision,
        state: item.state,
        policy_revision,
        company_revision,
        assignment,
        module,
    })
}

pub(super) async fn check_authority(tx: &mut Tx<'_>, actor: &Human) -> Result<(), Error> {
    if !crate::live::controls(tx)
        .await?
        .allows_effect("compute.transform")
    {
        return Err(Error::Denied);
    }
    current_human(tx, actor).await?;
    Ok(())
}

impl ReviewedTransform {
    pub(super) async fn confirm(&self, tx: &mut Tx<'_>, actor: &Human) -> Result<(), Error> {
        // The journal or file lock may have delayed the original check.
        current_human(tx, actor).await?;
        if sqlx::query_scalar::<_, i64>(
            "SELECT coalesce(max(revision),0) FROM company_control_versions",
        )
        .fetch_one(&mut **tx)
        .await?
            != self.company_revision
        {
            return Err(Error::Conflict("the reviewed company policy changed"));
        }
        Ok(())
    }
}

impl Store {
    pub async fn select_transform(
        &self,
        actor: &Human,
        task: Uuid,
        name: &str,
    ) -> Result<TransformPermit, Error> {
        let mut tx = self.pool.begin().await?;
        let selection = review(&mut tx, actor, task, name).await?;
        tx.commit().await?;
        Ok(TransformPermit {
            actor: actor.clone(),
            selection,
        })
    }

    pub async fn recheck_transform(&self, permit: &TransformPermit) -> Result<(), Error> {
        self.verify_transform(permit, false).await
    }

    pub async fn record_transform(&self, permit: TransformPermit) -> Result<(), Error> {
        self.verify_transform(&permit, true).await
    }

    async fn verify_transform(&self, permit: &TransformPermit, record: bool) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let selected = &permit.selection;
        let name = &selected.module.release.name;
        if &review(&mut tx, &permit.actor, selected.task, name).await? != selected {
            return Err(Error::Conflict("the reviewed transform selection changed"));
        }
        if record {
            log(
                &mut tx,
                permit.actor.id,
                Some(selected.task),
                "module.calculated",
                json!({"seat":selected.seat,"revision":selected.revision,
                    "policy_revision":selected.policy_revision,"company_revision":selected.company_revision,"name":name,
                    "role_digest":selected.module.release.role_digest,
                    "module_sha256":selected.module.sha256,"input":selected.module.input}),
            )
            .await?;
            selected.confirm(&mut tx, &permit.actor).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
