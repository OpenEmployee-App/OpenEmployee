use super::{WorkspaceController, WorkspacePurpose, WorkspaceRequest, new_lease};
use crate::{
    Error, Human, Lease, Store,
    live::controls,
    work::{Context, Tx, context, current_human, log, release, set_state},
};
use openemployee_domain::{controls::CompanyControls, valid_id};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{Acquire, FromRow};
use uuid::Uuid;

#[derive(Serialize, FromRow)]
pub struct ExcelJob {
    pub id: Uuid,
    #[serde(skip)]
    task_id: Uuid,
    seat_id: Uuid,
    host: String,
    target: String,
    generation: i64,
    workbook: String,
    sha256: String,
    sheet: String,
    left_cell: String,
    right_cell: String,
}

impl WorkspaceController {
    pub async fn claim_excel(&mut self) -> Result<Option<ExcelJob>, Error> {
        self.prepare_excel().await?.commit().await
    }

    pub async fn prepare_excel(&mut self) -> Result<super::PendingClaim<'_, ExcelJob>, Error> {
        let mut tx = self.connection.begin().await?;
        // A single controller owns the host lock. A running row left behind by
        // a previous controller must not be retried after a lost response.
        let permitted = allowed(&controls(&mut tx).await?);
        sqlx::query("WITH stopped AS (UPDATE excel_jobs j SET state=CASE WHEN j.state='running' THEN 'unconfirmed' ELSE 'fenced' END
            FROM excel_comparisons c,windows_bindings b WHERE j.comparison_id=c.id AND b.seat_id=c.seat_id AND b.host=$1
            AND (j.state='running' OR (j.state='queued' AND (NOT $2 OR NOT EXISTS(SELECT 1 FROM current_excel_jobs v WHERE v.id=j.id
                AND v.expires_at>clock_timestamp()+interval '15 seconds')))) RETURNING j.lease_id)
            UPDATE workspace_leases SET closed_at=COALESCE(closed_at,clock_timestamp()) WHERE id IN (SELECT lease_id FROM stopped)")
            .bind(&self.host).bind(permitted).execute(&mut *tx).await?;
        let job:Option<ExcelJob>=sqlx::query_as("SELECT v.* FROM current_excel_jobs v JOIN excel_jobs j ON j.id=v.id
            WHERE v.host=$1 AND v.state='queued' AND v.workspace_state='running' AND v.expires_at>clock_timestamp()+interval '15 seconds'
            ORDER BY j.created_at,j.id LIMIT 1 FOR UPDATE OF j")
            .bind(&self.host).fetch_optional(&mut *tx).await?;
        if let Some(job) = &job {
            sqlx::query("UPDATE excel_jobs SET state='running',generation=$2 WHERE id=$1")
                .bind(job.id)
                .bind(job.generation)
                .execute(&mut *tx)
                .await?;
        }
        Ok(super::PendingClaim { tx, job })
    }

    /// Only before contacting the bridge. An ambiguous result is unconfirmed.
    pub async fn defer_excel(&mut self, job: ExcelJob) -> Result<(), Error> {
        sqlx::query(
            "UPDATE excel_jobs SET state='queued',generation=NULL
                     WHERE id=$1 AND generation=$2 AND state='running'",
        )
        .bind(job.id)
        .bind(job.generation)
        .execute(&mut *self.connection)
        .await?;
        Ok(())
    }

    pub async fn finish_excel(
        &mut self,
        job: ExcelJob,
        matched: Option<bool>,
    ) -> Result<(), Error> {
        let mut tx = self.connection.begin().await?;
        crate::jobs::lock_task(&mut tx, job.task_id).await?;
        let current:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM current_excel_jobs WHERE id=$1 AND host=$2 AND generation=$3 AND workspace_state='running')")
            .bind(job.id).bind(&self.host).bind(job.generation).fetch_one(&mut *tx).await?;
        let state = if !current || !allowed(&controls(&mut tx).await?) {
            "fenced"
        } else {
            match matched {
                Some(true) => "matched",
                Some(false) => "different",
                None => "unconfirmed",
            }
        };
        let lease:Uuid=sqlx::query_scalar("UPDATE excel_jobs SET state=$3 WHERE id=$1 AND generation=$2 AND state='running' RETURNING lease_id")
            .bind(job.id).bind(job.generation).bind(state).fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("comparison is not running"))?;
        sqlx::query("UPDATE workspace_leases SET closed_at=COALESCE(closed_at,clock_timestamp()) WHERE id=$1").bind(lease).execute(&mut *tx).await?;
        let actor = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(job.seat_id)
            .fetch_one(&mut *tx)
            .await?;
        log(
            &mut tx,
            actor,
            Some(job.task_id),
            "excel.finished",
            json!({"job":job.id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExcelComparison {
    pub workbook: String,
    pub sha256: String,
    pub sheet: String,
    pub left_cell: String,
    pub right_cell: String,
}

fn cell(value: &str) -> bool {
    let letters = value.bytes().take_while(u8::is_ascii_uppercase).count();
    if !(1..=3).contains(&letters) || value.len() > 10 {
        return false;
    }
    let (col, row) = value.split_at(letters);
    (letters < 3 || col <= "XFD")
        && !row.starts_with('0')
        && row.bytes().all(|b| b.is_ascii_digit())
        && row
            .parse::<u32>()
            .is_ok_and(|n| (1..=1_048_576).contains(&n))
}

impl ExcelComparison {
    fn valid(&self) -> bool {
        valid_id(&self.workbook)
            && valid_id(&self.sheet)
            && self.sheet.len() <= 31
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && self.left_cell != self.right_cell
            && cell(&self.left_cell)
            && cell(&self.right_cell)
    }
}

fn allowed(rules: &CompanyControls) -> bool {
    ["workspace.desktop", "workspace.excel.compare"]
        .iter()
        .all(|cap| rules.allows_effect(cap) && !rules.require_review.contains(*cap))
}

pub(crate) async fn available(
    tx: &mut Tx<'_>,
    lease: &Lease,
    ctx: &Context,
    rules: &CompanyControls,
) -> Result<Option<Uuid>, Error> {
    if !matches!(ctx.mode.as_str(), "supervised" | "autonomous")
        || !allowed(rules)
        || !["workspace.desktop", "workspace.excel.compare"]
            .iter()
            .all(|cap| ctx.role.capabilities.iter().any(|name| name == cap))
    {
        return Ok(None);
    }
    Ok(sqlx::query_scalar("SELECT c.id FROM excel_comparisons c JOIN windows_bindings b ON b.seat_id=c.seat_id
        JOIN workspace_task_grants g ON g.seat_id=c.seat_id AND g.host=b.host AND g.purpose='desktop'
        WHERE c.seat_id=$1 AND c.enabled AND b.enabled AND NOT EXISTS(
           SELECT 1 FROM excel_jobs WHERE task_id=$2 AND task_revision=$3)")
        .bind(lease.seat_id).bind(lease.task_id).bind(ctx.revision).fetch_optional(&mut **tx).await?)
}

impl Store {
    pub async fn configure_excel(
        &self,
        human: &Human,
        seat: Uuid,
        spec: Option<ExcelComparison>,
    ) -> Result<Option<Uuid>, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        sqlx::query("SELECT s.id FROM seats s JOIN windows_bindings b ON b.seat_id=s.id WHERE s.id=$1 AND (b.enabled OR NOT $2) FOR UPDATE OF s")
            .bind(seat).bind(spec.is_some()).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        sqlx::query("UPDATE excel_comparisons SET enabled=false WHERE seat_id=$1 AND enabled")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        let id = if let Some(spec) = spec {
            if !spec.valid() {
                return Err(Error::Invalid("Excel comparison"));
            }
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO excel_comparisons(id,seat_id,workbook,sha256,sheet,left_cell,right_cell) VALUES($1,$2,$3,$4,$5,$6,$7)")
                .bind(id).bind(seat).bind(spec.workbook).bind(spec.sha256).bind(spec.sheet).bind(spec.left_cell).bind(spec.right_cell).execute(&mut *tx).await?;
            Some(id)
        } else {
            None
        };
        sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            None,
            "excel.comparison_changed",
            json!({"seat":seat,"id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn submit_excel(&self, lease: &Lease, comparison: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let rules = controls(&mut tx).await?;
        if available(&mut tx, lease, &ctx, &rules).await? != Some(comparison) {
            return Err(Error::Denied);
        }
        let host =
            sqlx::query_scalar("SELECT host FROM windows_bindings WHERE seat_id=$1 AND enabled")
                .bind(lease.seat_id)
                .fetch_one(&mut *tx)
                .await?;
        let desktop = new_lease(
            &mut tx,
            ctx.agent,
            lease.seat_id,
            WorkspaceRequest {
                host,
                purpose: WorkspacePurpose::Desktop,
                seconds: 300,
            },
            None,
        )
        .await?;
        crate::swarm::workspace(&mut tx, lease.task_id(), desktop.id).await?;
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO excel_jobs(id,task_id,task_revision,policy_revision,comparison_id,lease_id,state)
                VALUES($1,$2,$3,$4,$5,$6,'queued')")
            .bind(id).bind(lease.task_id).bind(ctx.revision).bind(ctx.policy_revision).bind(comparison).bind(desktop.id).execute(&mut *tx).await?;
        set_state(&mut tx, lease.task_id, "waiting").await?;
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "excel.queued",
            json!({"job":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
