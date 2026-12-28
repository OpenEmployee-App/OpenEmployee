use chrono::{DateTime, Utc};
use openemployee_domain::content::{DetectionMode, filter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    Error, Human, Lease, Store,
    jobs::{fence, lock_task, text_ok},
    live::controls,
    work::{Tx, can_review, context, current_human, log, release, set_state},
};

const CAPABILITY: &str = "document.read";
const SOURCE: &str = "artifact.document";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentRequest {
    pub revision: i64,
    pub revision_id: Uuid,
    pub question: String,
    pub minutes: i32,
    pub specialist_id: Option<Uuid>,
}

#[derive(Serialize, FromRow)]
pub struct DocumentReview {
    pub id: Uuid,
    pub revision_id: Uuid,
    pub question: String,
    pub expires_at: DateTime<Utc>,
    pub report: Option<String>,
    pub model_id: Option<Uuid>,
}

#[derive(FromRow)]
pub struct DocumentAccess {
    pub id: Uuid,
    pub label: String,
    pub sha256: String,
    pub byte_count: i64,
    pub specialist_id: Option<Uuid>,
}

async fn authorized(tx: &mut Tx<'_>, lease: &Lease, model: Uuid) -> Result<(), Error> {
    let ctx = context(tx, lease).await?;
    let controls = controls(tx).await?;
    let current = crate::live::profile(tx, model)
        .await?
        .ok_or(Error::Denied)?;
    let team: Uuid = sqlx::query_scalar(
        "SELECT s.team_id FROM seats s JOIN tasks t ON t.seat_id=s.id
        WHERE t.id=$1 AND t.pinned_model=$2",
    )
    .bind(lease.task_id)
    .bind(model)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if ctx.mode == "replay"
        || !ctx.role.capabilities.iter().any(|cap| cap == CAPABILITY)
        || !controls.allows_effect(CAPABILITY)
        || !current.profile.available_to(team, lease.seat_id)
        || ![SOURCE, "human.request"]
            .iter()
            .all(|key| current.profile.data.permits(key) && controls.allows_source(key))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Store {
    pub async fn can_request_document_review(
        &self,
        human: &Human,
        task: Uuid,
    ) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let rules = controls(&mut tx).await?;
        let available:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM tasks t JOIN seats s ON s.id=t.seat_id
            JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            JOIN principals p ON p.id=s.principal_id JOIN principals h ON h.id=$2
            WHERE t.id=$1 AND t.state IN ('waiting','queued') AND t.wake_on IS NULL
            AND task_knowledge_readable(t.id,h.id)
            AND s.mode<>'replay' AND NOT s.paused AND p.enabled AND r.pack->'capabilities' ? $3
            AND (h.kind='admin' OR EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id
                 AND m.principal_id=h.id AND m.role IN ('owner','reviewer')))
            AND NOT EXISTS(SELECT 1 FROM task_outcomes o WHERE o.task_id=t.id AND o.revision=t.revision)
            AND NOT EXISTS(SELECT 1 FROM proposals q WHERE q.task_id=t.id AND q.state IN ('proposed','dispatching','uncertain')))")
            .bind(task).bind(human.id).bind(CAPABILITY).fetch_one(&mut *tx).await?;
        tx.commit().await?;
        Ok(available && rules.allows_source(SOURCE) && rules.allows_effect(CAPABILITY))
    }

    pub(crate) async fn expire_document_reviews(&self) -> Result<(), Error> {
        sqlx::query(
            "WITH expired AS (SELECT id FROM document_reviews
            WHERE revoked_at IS NULL AND expires_at<=statement_timestamp()
            ORDER BY expires_at LIMIT 100 FOR UPDATE SKIP LOCKED)
            UPDATE document_reviews SET revoked_at=clock_timestamp(),question='',report=NULL
            WHERE id IN (SELECT id FROM expired)",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn document_review(
        &self,
        human: &Human,
        task: Uuid,
    ) -> Result<Option<DocumentReview>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await? {
            return Err(Error::NotFound);
        }
        if !crate::task_evidence::readable(&mut tx, task, human.id).await? {
            return Err(Error::NotFound);
        }
        let row=sqlx::query_as("SELECT id,revision_id,question,expires_at,report,model_id FROM current_document_reviews WHERE task_id=$1")
            .bind(task).fetch_optional(&mut *tx).await?;
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.document_review_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(row)
    }

    pub async fn revoke_document_review(
        &self,
        human: &Human,
        task: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await? {
            return Err(Error::NotFound);
        }
        let revision:i64=sqlx::query_scalar("UPDATE document_reviews SET revoked_at=clock_timestamp(),question='',report=NULL
            WHERE task_id=$1 AND id=$2 AND seat_id=$3 AND revoked_at IS NULL RETURNING task_revision")
            .bind(task).bind(id).bind(item.seat_id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        if item.revision == revision
            && matches!(item.state.as_str(), "running" | "queued" | "waiting")
        {
            fence(&mut tx, &item).await?;
            sqlx::query("UPDATE tasks SET revision=revision+1,state='waiting',updated_at=clock_timestamp() WHERE id=$1")
                .bind(task).execute(&mut *tx).await?;
        }
        log(
            &mut tx,
            human.id,
            Some(task),
            "document.revoked",
            json!({"review":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn document_access(&self, lease: &Lease) -> Result<Option<DocumentAccess>, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let grant: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM document_reviews WHERE task_id=$1 AND task_revision=$2",
        )
        .bind(lease.task_id)
        .bind(ctx.revision)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(id) = grant else {
            return Ok(None);
        };
        let access=sqlx::query_as("SELECT v.id,v.label,v.sha256,v.byte_count,d.specialist_id FROM current_document_reviews v
            JOIN document_reviews d ON d.id=v.id WHERE v.id=$1 AND v.report IS NULL")
            .bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        tx.commit().await?;
        Ok(Some(access))
    }

    pub async fn document_prompt(
        &self,
        lease: &Lease,
        access: &DocumentAccess,
        model: Uuid,
        excerpt: String,
    ) -> Result<Value, Error> {
        if access.specialist_id.is_some() {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        authorized(&mut tx, lease, model).await?;
        let (question, revision): (String, Uuid) = sqlx::query_as(
            "SELECT question,revision_id FROM current_document_reviews
            WHERE id=$1 AND task_id=$2 AND sha256=$3 AND report IS NULL AND label=$4",
        )
        .bind(access.id)
        .bind(lease.task_id)
        .bind(&access.sha256)
        .bind(&access.label)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        if !text_ok(&excerpt, 49_000) {
            return Err(Error::Invalid("document text"));
        }
        let rules = crate::content::current(&mut tx, lease.seat_id).await?;
        let mut findings = Vec::new();
        let mut text = json!(excerpt);
        let mut request = json!(question);
        let allowed = filter(&mut text, SOURCE, &rules.rules, &mut findings)
            && filter(&mut request, "human.request", &rules.rules, &mut findings);
        let actor = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(lease.seat_id)
            .fetch_one(&mut *tx)
            .await?;
        crate::content::log_detections(&mut tx, actor, lease.task_id, &findings).await?;
        if !allowed {
            tx.commit().await?;
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            actor,
            Some(lease.task_id),
            "document.review_dispatched",
            json!({"review":access.id,"model":model,"revision":revision}),
        )
        .await?;
        tx.commit().await?;
        let flags: Vec<_> = findings
            .into_iter()
            .filter(|f| f.mode == DetectionMode::Flag)
            .collect();
        Ok(
            json!({"request":request,"untrusted_document":{"excerpt":text,"revision_id":revision,"sha256":access.sha256},"content_flags":flags}),
        )
    }

    pub async fn finish_document(
        &self,
        lease: &Lease,
        access: DocumentAccess,
        model: Uuid,
        report: &str,
    ) -> Result<(), Error> {
        if !text_ok(report, 8192) {
            return Err(Error::Invalid("document report"));
        }
        let mut tx = self.pool.begin().await?;
        if let Some(id) = access.specialist_id {
            if model != id {
                return Err(Error::Denied);
            }
            crate::vision::authorized(&mut tx, lease, &access, id).await?;
        } else {
            authorized(&mut tx, lease, model).await?;
        }
        let row = sqlx::query(
            "UPDATE document_reviews d SET report=$1,model_id=$2 FROM current_document_reviews v
            WHERE d.id=$3 AND v.id=d.id AND v.task_id=$4 AND v.report IS NULL AND v.sha256=$5",
        )
        .bind(report)
        .bind(model)
        .bind(access.id)
        .bind(lease.task_id)
        .bind(access.sha256)
        .execute(&mut *tx)
        .await?;
        if row.rows_affected() != 1 {
            return Err(Error::Denied);
        }
        set_state(&mut tx, lease.task_id, "waiting").await?;
        release(&mut tx, lease).await?;
        let actor = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(lease.seat_id)
            .fetch_one(&mut *tx)
            .await?;
        log(
            &mut tx,
            actor,
            Some(lease.task_id),
            "document.reviewed",
            json!({"review":access.id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn request_document_review(
        &self,
        human: &Human,
        task: Uuid,
        request: DocumentRequest,
    ) -> Result<Uuid, Error> {
        if !(1..=1440).contains(&request.minutes) || !text_ok(&request.question, 2000) {
            return Err(Error::Invalid("document review request"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await? {
            return Err(Error::NotFound);
        }
        if !crate::task_evidence::readable(&mut tx, task, human.id).await? {
            return Err(Error::NotFound);
        }
        if item.revision != request.revision
            || !matches!(item.state.as_str(), "queued" | "waiting")
            || crate::collaboration::unresolved(&mut tx, task).await?
        {
            return Err(Error::Conflict(
                "document review requires a current task at a safe checkpoint",
            ));
        }
        let file = crate::artifacts::load(&mut tx, request.revision_id).await?;
        if file.task_id != task || file.seat_id != item.seat_id {
            return Err(Error::NotFound);
        }
        let policy:i64=sqlx::query_scalar("SELECT s.policy_revision FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            JOIN principals p ON p.id=s.principal_id AND p.enabled WHERE s.id=$1 AND s.mode<>'replay' AND NOT s.paused AND r.pack->'capabilities' ? $2")
            .bind(item.seat_id).bind(CAPABILITY).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let rules = controls(&mut tx).await?;
        if !rules.allows_effect(CAPABILITY) {
            return Err(Error::Denied);
        }
        let image = file.label.to_ascii_lowercase().ends_with(".png");
        if let Some(model) = request.specialist_id {
            if !image || file.byte_count > 1_048_576 {
                return Err(Error::Invalid("expected a PNG up to 1 MiB"));
            }
            crate::vision::configured(&mut tx, item.seat_id, model).await?;
        } else if image || !rules.allows_source(SOURCE) {
            return Err(Error::Denied);
        }
        let idle:bool=sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM proposals WHERE task_id=$1 AND state='proposed')
            AND NOT EXISTS(SELECT 1 FROM task_outcomes WHERE task_id=$1 AND revision=$2)
            AND NOT EXISTS(SELECT 1 FROM workspace_code_jobs WHERE task_id=$1 AND state='queued')
            AND NOT EXISTS(SELECT 1 FROM excel_jobs WHERE task_id=$1 AND state IN ('queued','running'))
            AND NOT EXISTS(SELECT 1 FROM tasks WHERE id=$1 AND wake_on IS NOT NULL)")
            .bind(task).bind(item.revision).fetch_one(&mut *tx).await?;
        if !idle {
            return Err(Error::Conflict(
                "finish pending work before a document review",
            ));
        }
        let id = Uuid::new_v4();
        sqlx::query("UPDATE document_reviews SET revoked_at=clock_timestamp(),question='',report=NULL WHERE task_id=$1 AND revoked_at IS NULL")
            .bind(task).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO document_reviews(id,task_id,task_revision,seat_id,policy_revision,revision_id,issued_by,question,expires_at,specialist_id)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,least($9,clock_timestamp()+make_interval(mins=>$10)),$11)")
            .bind(id).bind(task).bind(item.revision+1).bind(item.seat_id).bind(policy).bind(file.id)
            .bind(human.id).bind(request.question).bind(file.expires_at).bind(request.minutes).bind(request.specialist_id).execute(&mut *tx).await?;
        sqlx::query("UPDATE tasks SET revision=revision+1,state='queued',ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1")
            .bind(task).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "document.authorized",
            json!({"review":id,"file":file.id,"sha256":file.sha256}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }
}
