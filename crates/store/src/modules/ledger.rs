use super::*;
use crate::{ArtifactRevision, artifacts};

/// Request-local authorization. Nothing here is a portable replay input or a file URL.
pub struct LedgerPermit {
    actor: Human,
    selected: Selection,
}

#[derive(PartialEq, Eq)]
struct Selection {
    review: permit::ReviewedTransform,
    file: ArtifactRevision,
}

impl LedgerPermit {
    pub fn file(&self) -> &ArtifactRevision {
        &self.selected.file
    }
}

async fn select(
    tx: &mut Tx<'_>,
    human: &Human,
    task: Uuid,
    module: &StagedModule,
    revision: Uuid,
) -> Result<Selection, Error> {
    let review = permit::review(tx, human, task, &module.release.name).await?;
    if &review.module != module || review.module.input != TransformKind::LedgerSumV1 {
        return Err(Error::Conflict(
            "select the current reviewed ledger transform",
        ));
    }
    // Publication and transfer lock the task before its file. Scope the lookup
    // before reading any metadata, even if the caller reviews both tasks.
    sqlx::query(
        "SELECT r.id FROM artifact_revisions r JOIN artifacts a ON a.id=r.artifact_id
         WHERE r.id=$1 AND a.task_id=$2 FOR SHARE OF r,a",
    )
    .bind(revision)
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let visible = artifacts::audiences(tx, human, task).await?;
    let file = artifacts::load(tx, revision).await?;
    if file.task_id != task || !visible.contains(&file.audience) {
        return Err(Error::NotFound);
    }
    if !(1..=openemployee_domain::transform::MAX_LEDGER_BYTES).contains(&file.byte_count) {
        return Err(Error::Invalid("ledger revision size"));
    }
    // A company restriction can be published while the file lock is held
    // by another transaction. Re-evaluate it after that wait, too.
    review.confirm(tx, human).await?;
    Ok(Selection { review, file })
}

impl Store {
    pub async fn select_ledger(
        &self,
        actor: &Human,
        task: Uuid,
        module: &StagedModule,
        revision: Uuid,
        expected_sha256: &str,
    ) -> Result<LedgerPermit, Error> {
        let mut tx = self.pool.begin().await?;
        let selected = select(&mut tx, actor, task, module, revision).await?;
        if selected.file.sha256 != expected_sha256 {
            return Err(Error::Conflict("the selected ledger digest differs"));
        }
        if selected.review.assignment.is_none() {
            log(
                &mut tx,
                actor.id,
                Some(task),
                "admin.artifact_inspected",
                json!({"revision_id":revision}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(LedgerPermit {
            actor: actor.clone(),
            selected,
        })
    }

    pub async fn recheck_ledger(&self, permit: &LedgerPermit) -> Result<(), Error> {
        self.verify_ledger(permit, false).await
    }

    pub async fn record_ledger(&self, permit: LedgerPermit) -> Result<(), Error> {
        self.verify_ledger(&permit, true).await
    }

    async fn verify_ledger(&self, permit: &LedgerPermit, record: bool) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let selection = &permit.selected;
        let file = permit.file();
        let module = &selection.review.module;
        let current = select(&mut tx, &permit.actor, file.task_id, module, file.id).await?;
        if &current != selection {
            return Err(Error::Conflict("the reviewed ledger selection changed"));
        }
        if record {
            log(&mut tx, permit.actor.id, Some(file.task_id), "module.ledger_calculated",
                json!({"revision_id":file.id,"input_sha256":file.sha256,"byte_count":file.byte_count,
                    "seat":selection.review.seat,"revision":selection.review.revision,"name":module.release.name,
                    "policy_revision":selection.review.policy_revision,
                    "company_revision":selection.review.company_revision,
                    "role_digest":module.release.role_digest,"module_sha256":module.sha256})).await?;
            selection.review.confirm(&mut tx, &permit.actor).await?;
            artifacts::load(&mut tx, file.id).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
