use chrono::{DateTime, Utc};
use openemployee_domain::{RolePack, canonical_json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Store,
    work::{
        Human, Lease, TaskView, Tx, can_review, context, current_human, log, release, set_state,
    },
};

#[cfg(test)]
mod request_tests;
pub(crate) mod requests;
pub(crate) mod standby;
mod takeover;

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct CommitmentView {
    pub id: Uuid,
    pub seat_id: Uuid,
    pub outcome: String,
    pub due_at: DateTime<Utc>,
    pub state: String,
    pub revision: i64,
}

#[derive(Debug, Serialize, FromRow)]
pub struct EventView {
    pub seq: i64,
    pub event: String,
    pub at: DateTime<Utc>,
}

#[derive(Debug, FromRow)]
pub(crate) struct TaskLock {
    pub(crate) id: Uuid,
    pub(crate) seat_id: Uuid,
    pub(crate) team_id: Uuid,
    pub(crate) requester_id: Uuid,
    pub(crate) revision: i64,
    pub(crate) state: String,
}

pub(crate) async fn lock_task(tx: &mut Tx<'_>, task: Uuid) -> Result<TaskLock, Error> {
    lock_task_row(tx, task, false).await
}

pub(crate) async fn lock_readback_task(tx: &mut Tx<'_>, task: Uuid) -> Result<TaskLock, Error> {
    // A demotion expires peer authority and refreshes the task's source fence.
    // Its foreign key needs KEY SHARE while reconciliation waits for the grant.
    lock_task_row(tx, task, true).await
}

async fn lock_task_row(tx: &mut Tx<'_>, task: Uuid, readback: bool) -> Result<TaskLock, Error> {
    let seat: Uuid = sqlx::query_scalar("SELECT seat_id FROM tasks WHERE id=$1")
        .bind(task)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .execute(&mut **tx)
        .await?;
    let query = if readback {
        "SELECT t.id,t.seat_id,s.team_id,t.requester_id,t.revision,t.state FROM tasks t
         JOIN seats s ON s.id=t.seat_id WHERE t.id=$1 AND s.id=$2 FOR NO KEY UPDATE OF t"
    } else {
        "SELECT t.id,t.seat_id,s.team_id,t.requester_id,t.revision,t.state FROM tasks t
         JOIN seats s ON s.id=t.seat_id WHERE t.id=$1 AND s.id=$2 FOR UPDATE OF t"
    };
    sqlx::query_as(query)
        .bind(task)
        .bind(seat)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Conflict("task ownership changed"))
}

// Publication and sharing remain consequences after expiry or withdrawal.
// Check the records, never whether the recipient can still open them.
async fn consequential(tx: &mut Tx<'_>, task: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM meeting_visits WHERE task_id=$1 AND started_at IS NOT NULL)
         OR EXISTS(SELECT 1 FROM proposals p JOIN attempts a ON a.proposal_id=p.id
         WHERE p.task_id=$1) OR EXISTS(SELECT 1 FROM workspace_code_jobs WHERE task_id=$1 AND state IN ('running','done','failed','uncertain'))
         OR EXISTS(SELECT 1 FROM tasks WHERE parent_id=$1)
         OR EXISTS(SELECT 1 FROM artifacts a JOIN artifact_revisions r ON r.artifact_id=a.id
                   WHERE a.task_id=$1 AND r.published_at IS NOT NULL)
         OR EXISTS(SELECT 1 FROM chat_cards c JOIN tasks t ON t.id=c.task_id
                   WHERE c.task_id=$1 AND c.employee_id<>t.requester_id)
         OR EXISTS(SELECT 1 FROM commitment_tasks ct JOIN commitments c
         ON c.id=ct.commitment_id WHERE ct.task_id=$1 AND c.state!='withdrawn')",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?)
}

pub(crate) async fn no_effect(tx: &mut Tx<'_>, task: Uuid) -> Result<(), Error> {
    if consequential(tx, task).await? {
        return Err(Error::Conflict(
            "work already shared, delegated, promised or dispatched needs a follow-up",
        ));
    }
    Ok(())
}

pub(crate) async fn fence(tx: &mut Tx<'_>, task: &TaskLock) -> Result<(), Error> {
    sqlx::query(
        "WITH withdrawn AS (
        UPDATE meeting_visits SET revoked_at=clock_timestamp()
        WHERE task_id=$1 AND revoked_at IS NULL AND ended_at IS NULL RETURNING id
    ) DELETE FROM meeting_transcripts WHERE visit_id IN (SELECT id FROM withdrawn)",
    )
    .bind(task.id)
    .execute(&mut **tx)
    .await?;
    let count = sqlx::query("DELETE FROM leases WHERE task_id=$1")
        .bind(task.id)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    if count > 0 {
        sqlx::query("UPDATE seats SET generation=generation+1 WHERE id=$1")
            .bind(task.seat_id)
            .execute(&mut **tx)
            .await?;
    }
    sqlx::query("UPDATE proposals SET state='rejected' WHERE task_id=$1 AND state='proposed'")
        .bind(task.id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("WITH stopped AS (
        UPDATE workspace_browser_jobs b SET state='held',page=NULL FROM proposals p
        WHERE p.id=b.proposal_id AND p.task_id=$1 AND b.state IN ('queued','matched') RETURNING b.lease_id
    ) UPDATE workspace_leases SET closed_at=coalesce(closed_at,clock_timestamp()) WHERE id IN (SELECT lease_id FROM stopped)")
        .bind(task.id).execute(&mut **tx).await?;
    sqlx::query("WITH fenced AS (
        UPDATE workspace_code_jobs SET state='fenced' WHERE task_id=$1 AND state='queued' RETURNING lease_id
    ) UPDATE workspace_leases SET closed_at=clock_timestamp() WHERE id IN (SELECT lease_id FROM fenced)")
        .bind(task.id).execute(&mut **tx).await?;
    Ok(())
}

pub(crate) fn pending(state: &str) -> bool {
    matches!(state, "queued" | "running" | "waiting" | "waiting_approval")
}

pub(crate) fn text_ok(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.len() <= limit
}

pub(crate) async fn finish_manual_close(
    tx: &mut Tx<'_>,
    human: &Human,
    origin: &TaskLock,
    note: &str,
) -> Result<(), Error> {
    if crate::collaboration::unresolved_family(tx, origin.id).await? {
        return Err(Error::Conflict("reconcile dispatch before closing"));
    }
    fence(tx, origin).await?;
    sqlx::query("UPDATE tasks SET state='closed',revision=revision+1,wake_on=NULL,updated_at=clock_timestamp() WHERE id=$1")
        .bind(origin.id).execute(&mut **tx).await?;
    log(
        tx,
        human.id,
        Some(origin.id),
        "task.manually_closed",
        json!({"note":note,"verified":false}),
    )
    .await
}

async fn issue_token(tx: &mut Tx<'_>, person: Uuid) -> Result<String, Error> {
    let token = format!(
        "oe_{}{}",
        Uuid::new_v4().as_simple(),
        Uuid::new_v4().as_simple()
    );
    let digest = Sha256::digest(token.as_bytes()).to_vec();
    sqlx::query("INSERT INTO sessions (digest,principal_id,expires_at) VALUES ($1,$2,clock_timestamp()+interval '8 hours')")
        .bind(digest).bind(person).execute(&mut **tx).await?;
    Ok(token)
}

async fn pending_proof(
    tx: &mut Tx<'_>,
    task: Uuid,
    revision: i64,
    seat: Uuid,
) -> Result<Vec<Uuid>, Error> {
    sqlx::query_scalar(
        "SELECT o.evidence FROM task_outcomes o JOIN tasks t ON t.id=o.task_id
         JOIN seats s ON s.id=t.seat_id
         JOIN principals agent ON agent.id=s.principal_id AND agent.enabled AND agent.kind='agent'
         WHERE o.task_id=$1 AND o.revision=$2 AND o.reviewed_by IS NULL
           AND t.seat_id=$3 AND t.revision=o.revision AND t.state='waiting'
           AND o.proposed_by=agent.id AND length(trim(o.report))>0
           AND NOT EXISTS(SELECT FROM proposals p WHERE p.task_id=o.task_id
               AND p.state IN ('proposed','dispatching','uncertain'))
         FOR SHARE OF o,agent",
    )
    .bind(task)
    .bind(revision)
    .bind(seat)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict("no current outcome to review"))
}

pub(crate) async fn review_status(
    tx: &mut Tx<'_>,
    task: &TaskView,
    human: &Human,
    pending: &crate::work::OutcomeReview,
) -> Result<crate::OutcomeCheck, Error> {
    use crate::OutcomeCheck;
    // Only return categories. A recipient's private work and proof content
    // are not part of the source team's review.
    let mut blocked = OutcomeCheck::ReviewUnavailable;
    let status = async {
        let proof = pending_proof(tx, task.id, task.revision, task.seat_id).await?;
        if proof != pending.evidence {
            return Err(Error::Denied);
        }
        blocked = OutcomeCheck::ProofUnavailable;
        crate::task_evidence::validate(tx, task.id).await?;
        let checked = crate::live::outcome_evidence(tx, task.id, task.seat_id, &proof).await?;
        blocked = OutcomeCheck::DeliveryPending;
        crate::workspace::delivery::outcome(tx, task.id, task.seat_id, &proof).await?;
        blocked = OutcomeCheck::ReviewUnavailable;
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM peer_delegations WHERE child_id=$1)",
        )
        .bind(task.id)
        .fetch_one(&mut **tx)
        .await?
        {
            crate::peer_delegation::check_child_review(tx, human, task.id).await?;
        }
        Ok(checked)
    }
    .await;
    match status {
        Err(Error::Denied | Error::Conflict(_) | Error::NotFound | Error::Invalid(_)) => {
            Ok(blocked)
        }
        other => other,
    }
}

impl Store {
    pub async fn verify_outcome(
        &self,
        human: &Human,
        task: Uuid,
        revision: i64,
        shared_result: Option<&str>,
    ) -> Result<(), Error> {
        self.verify_selected_outcome(human, task, revision, shared_result, None)
            .await
    }

    pub async fn verify_selected_outcome(
        &self,
        human: &Human,
        task: Uuid,
        revision: i64,
        shared_result: Option<&str>,
        file: Option<&crate::result_files::Selection>,
    ) -> Result<(), Error> {
        self.verify_outcome_from(human, None, task, revision, shared_result, file)
            .await
    }

    pub async fn verify_mobile_outcome(
        &self,
        human: &Human,
        device: Uuid,
        task: Uuid,
        revision: i64,
    ) -> Result<(), Error> {
        self.verify_outcome_from(human, Some(device), task, revision, None, None)
            .await
    }

    async fn verify_outcome_from(
        &self,
        human: &Human,
        device: Option<Uuid>,
        task: Uuid,
        revision: i64,
        shared_result: Option<&str>,
        file: Option<&crate::result_files::Selection>,
    ) -> Result<(), Error> {
        if shared_result.is_some() && file.is_some() {
            return Err(Error::Invalid("choose a file or a text result"));
        }
        let shared = shared_result.is_some() || file.is_some();
        if shared_result.is_some_and(|text| !text_ok(text, 8192)) {
            return Err(Error::Invalid("shared result"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
            || !crate::live::reply_access(&mut tx, task, item.seat_id, true).await?
            || (shared && !crate::task_evidence::readable(&mut tx, task, item.requester_id).await?)
        {
            return Err(Error::Denied);
        }
        crate::task_evidence::validate(&mut tx, task).await?;
        if item.state != "waiting" || item.revision != revision {
            return Err(Error::Conflict("the outcome has changed"));
        }
        // A reviewer can leave the drawer open while proof changes. The
        // inbox check is advisory; decide from the current journal here.
        let proof = pending_proof(&mut tx, task, revision, item.seat_id).await?;
        crate::live::outcome_evidence(&mut tx, task, item.seat_id, &proof).await?;
        crate::workspace::delivery::outcome(&mut tx, task, item.seat_id, &proof).await?;
        crate::peer_delegation::review_child(&mut tx, human, task, shared).await?;
        let changed = sqlx::query(
            "UPDATE task_outcomes SET reviewed_by=$3,shared_result=$4 WHERE task_id=$1 AND revision=$2 AND reviewed_by IS NULL",
        )
        .bind(task)
        .bind(revision)
        .bind(human.id)
        .bind(shared_result)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict("no pending outcome"));
        }
        set_state(&mut tx, task, "done").await?;
        if shared_result.is_some() {
            crate::slack_delivery::enqueue(&mut tx, task, revision).await?;
            crate::teams_delivery::enqueue(&mut tx, task, revision).await?;
        }
        log(
            &mut tx,
            human.id,
            Some(task),
            "task.outcome_verified",
            json!({"revision":revision}),
        )
        .await?;
        if let Some(file) = file {
            crate::result_files::record(&mut tx, human, &item, file).await?;
        }
        if let Some(device) = device {
            crate::mobile::current_supervisor(&mut tx, human, item.seat_id).await?;
            crate::mobile::current_device(&mut tx, human, device).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Initialise a fresh, non-fixture site. This is a DB-admin CLI path, never an HTTP route.
    pub async fn bootstrap(&self, company: &str, administrator: &str) -> Result<String, Error> {
        if !text_ok(company, 160) || !text_ok(administrator, 160) {
            return Err(Error::Invalid("company or administrator name"));
        }
        let mut tx = self.pool.begin().await?;
        let org =
            sqlx::query("INSERT INTO company (id,name) VALUES ($1,$2) ON CONFLICT DO NOTHING")
                .bind(Uuid::new_v4())
                .bind(company)
                .execute(&mut *tx)
                .await?;
        if org.rows_affected() != 1 {
            return Err(Error::Conflict("this database already has a company"));
        }
        let person = Uuid::new_v4();
        sqlx::query("INSERT INTO principals (id,name,kind) VALUES ($1,$2,'admin')")
            .bind(person)
            .bind(administrator)
            .execute(&mut *tx)
            .await?;
        let secret = issue_token(&mut tx, person).await?;
        log(&mut tx, person, None, "company.initialized", json!({})).await?;
        tx.commit().await?;
        Ok(secret)
    }

    /// Issue a local recovery session from the DB-admin CLI, never on behalf of an HTTP requester.
    pub async fn recovery_session(&self, administrator: Uuid) -> Result<String, Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT id FROM principals WHERE id=$1 FOR UPDATE")
            .bind(administrator)
            .execute(&mut *tx)
            .await?;
        let kind = current_human(&mut tx, &Human::internal(administrator)).await?;
        if kind != "admin" {
            return Err(Error::Denied);
        }
        if let Some(code) = crate::passkeys::operator_recovery(&mut tx, administrator).await? {
            tx.commit().await?;
            return Ok(code);
        }
        let token = issue_token(&mut tx, administrator).await?;
        log(
            &mut tx,
            administrator,
            None,
            "identity.local_recovery",
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(token)
    }

    pub async fn publish_role(&self, human: &Human, pack: RolePack) -> Result<String, Error> {
        pack.validate()?;
        let digest = pack.digest();
        let mut tx = self.pool.begin().await?;
        crate::local_access::require(
            &mut tx,
            human,
            crate::local_access::Permission::PublishRoles,
        )
        .await?;
        // Publishing a pack binds no grants and activates no executable modules.
        sqlx::query(
            "INSERT INTO role_versions (role,digest,pack) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
        )
        .bind(&pack.role)
        .bind(&digest)
        .bind(Json(&pack))
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id,
            None,
            "role.published",
            json!({"role":pack.role,"digest":digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(digest)
    }

    pub async fn revise(
        &self,
        human: &Human,
        task: Uuid,
        expected_revision: i64,
        title: &str,
        input: Value,
    ) -> Result<TaskView, Error> {
        let mut tx = self.pool.begin().await?;
        let task = Self::revise_in(&mut tx, human, task, expected_revision, title, input).await?;
        tx.commit().await?;
        Ok(task)
    }

    /// Combine a requester revision and its dependent records atomically.
    /// The caller must roll back the transaction if any check fails.
    pub async fn revise_in(
        tx: &mut Tx<'_>,
        human: &Human,
        task: Uuid,
        expected_revision: i64,
        title: &str,
        input: Value,
    ) -> Result<TaskView, Error> {
        if !text_ok(title, 220) || !input.is_object() || canonical_json(&input).len() > 128_000 {
            return Err(Error::Invalid("task revision"));
        }
        // Only a new, verified direct submission can derive a personal grant.
        if input.get("personal_research").is_some() {
            return Err(Error::Invalid("submit a new request for a private review"));
        }
        current_human(tx, human).await?;
        let origin = lock_task(tx, task).await?;
        if origin.requester_id != human.id {
            return Err(Error::Denied);
        }
        if !pending(&origin.state) || origin.revision != expected_revision {
            return Err(Error::Conflict(
                "task is no longer pending at this revision",
            ));
        }
        requests::check_revision_access(tx, human, &origin).await?;
        no_effect(tx, task).await?;
        fence(tx, &origin).await?;
        sqlx::query("DELETE FROM task_requested_sources WHERE task_id=$1")
            .bind(task)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM task_calculations WHERE task_id=$1")
            .bind(task)
            .execute(&mut **tx)
            .await?;
        crate::knowledge::research::record_request(tx, human, task, &input).await?;
        let row=sqlx::query_as(
            "UPDATE tasks SET title=$2,input=$3,state='queued',wake_on=NULL,ready_at=clock_timestamp(),
                revision=revision+1,updated_at=clock_timestamp() WHERE id=$1
             RETURNING id,seat_id,title,state,revision,created_at,updated_at")
            .bind(task).bind(title).bind(input).fetch_one(&mut **tx).await?;
        // A revision makes an old wait runnable, even if the requester
        // cancels it before an executor can claim the new revision.
        crate::study::interrupt(tx, origin.seat_id).await?;
        log(
            tx,
            human.id,
            Some(task),
            "task.revised",
            json!({"previous_revision":expected_revision}),
        )
        .await?;
        // A sign-in can expire while waiting on the seat or its evidence.
        current_human(tx, human).await?;
        Ok(row)
    }

    pub async fn cancel(
        &self,
        human: &Human,
        task: Uuid,
        expected_revision: i64,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let origin = lock_task(&mut tx, task).await?;
        if origin.requester_id != human.id {
            return Err(Error::Denied);
        }
        if !pending(&origin.state) || origin.revision != expected_revision {
            return Err(Error::Conflict(
                "task is no longer pending at this revision",
            ));
        }
        no_effect(&mut tx, task).await?;
        fence(&mut tx, &origin).await?;
        sqlx::query("UPDATE tasks SET state='canceled',revision=revision+1,wake_on=NULL,updated_at=clock_timestamp() WHERE id=$1")
            .bind(task).execute(&mut *tx).await?;
        log(&mut tx, human.id, Some(task), "task.canceled", json!({})).await?;
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn close_manually(
        &self,
        human: &Human,
        task: Uuid,
        expected_revision: i64,
        note: &str,
    ) -> Result<(), Error> {
        if !text_ok(note, 2000) {
            return Err(Error::Invalid("closure note"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let origin = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, origin.team_id).await? {
            return Err(Error::Denied);
        }
        if origin.revision != expected_revision || !pending(&origin.state) {
            return Err(Error::Conflict("task is no longer open at this revision"));
        }
        finish_manual_close(&mut tx, human, &origin, note).await?;
        current_human(&mut tx, human).await?;
        if !can_review(&mut tx, human.id, origin.team_id).await? {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn pause_seat(&self, human: &Human, seat: Uuid, paused: bool) -> Result<(), Error> {
        self.set_seat_pause(human, seat, paused, None).await
    }

    pub async fn set_seat_pause(
        &self,
        human: &Human,
        seat: Uuid,
        paused: bool,
        expected_revision: Option<i64>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        Self::set_seat_pause_in(&mut tx, human, seat, paused, expected_revision).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn set_seat_pause_in(
        tx: &mut Tx<'_>,
        human: &Human,
        seat: Uuid,
        paused: bool,
        expected_revision: Option<i64>,
    ) -> Result<(), Error> {
        let kind = current_human(tx, human).await?;
        let (team, release_pending, revision, enabled): (Uuid, bool, i64, bool) = sqlx::query_as(
            "SELECT s.team_id,s.release_pending,s.control_revision,p.enabled
                FROM seats s JOIN principals p ON p.id=s.principal_id
                WHERE s.id=$1 FOR UPDATE OF s FOR SHARE OF p",
        )
        .bind(seat)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
        if kind != "admin" {
            sqlx::query(
                "SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2
                AND role IN ('owner','reviewer') FOR SHARE",
            )
            .bind(team)
            .bind(human.id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::Denied)?;
        }
        if !enabled {
            return Err(Error::Conflict("this AI employee is disabled"));
        }
        if expected_revision.is_some_and(|expected| expected != revision) {
            return Err(Error::Conflict(
                "the employee changed; refresh and review the current status",
            ));
        }
        if !paused && release_pending {
            return Err(Error::Conflict("company policy requires release signoff"));
        }
        sqlx::query("UPDATE seats SET paused=$2 WHERE id=$1")
            .bind(seat)
            .bind(paused)
            .execute(&mut **tx)
            .await?;
        if paused {
            // Resuming must not revive a study reservation or an in-flight reply.
            crate::study::interrupt(tx, seat).await?;
            sqlx::query("UPDATE leases SET expires_at=clock_timestamp() WHERE seat_id=$1")
                .bind(seat)
                .execute(&mut **tx)
                .await?;
        }
        log(
            tx,
            human.id,
            None,
            if paused {
                "seat.paused"
            } else {
                "seat.resumed"
            },
            json!({"seat_id":seat}),
        )
        .await?;
        current_human(tx, human).await?;
        Ok(())
    }

    /// A same-team transfer preserves the task and its requester. Commitments keep their original owner.
    pub async fn transfer(
        &self,
        human: &Human,
        task: Uuid,
        destination: Uuid,
        expected_revision: i64,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let origin = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, origin.team_id).await? {
            return Err(Error::Denied);
        }
        if origin.revision != expected_revision
            || !pending(&origin.state)
            || destination == origin.seat_id
            || crate::live::report_retry::restricted(&mut tx, task).await?
        {
            return Err(Error::Conflict(
                "task cannot be transferred at this revision",
            ));
        }
        let tracker_owned: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM tracker_links WHERE task_id=$1)")
                .bind(task)
                .fetch_one(&mut *tx)
                .await?;
        if tracker_owned {
            return Err(Error::Conflict(
                "reassign this task in its authoritative tracker",
            ));
        }
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM task_calculations WHERE task_id=$1)",
        )
        .bind(task)
        .fetch_one(&mut *tx)
        .await?
        {
            return Err(Error::Conflict(
                "the requester must remove the named calculation before transfer",
            ));
        }
        crate::peer_delegation::require_unbound(&mut tx, task).await?;
        takeover::authorize(&mut tx, human, &origin, destination).await?;
        if crate::collaboration::unresolved_family(&mut tx, task).await? {
            return Err(Error::Conflict("reconcile dispatch before transferring"));
        }
        fence(&mut tx, &origin).await?;
        sqlx::query(
            "UPDATE tasks SET seat_id=$2,state='queued',revision=revision+1,wake_on=NULL,
                ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(task)
        .bind(destination)
        .execute(&mut *tx)
        .await?;
        crate::task_evidence::rebind_owner(&mut tx, task).await?;
        // An existing task can move again before the new owner claims it.
        // Remember the assignment even when it predates the current study.
        crate::study::interrupt(&mut tx, destination).await?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "task.transferred",
            json!({"from":origin.seat_id,"to":destination}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn create_commitment(
        &self,
        human: &Human,
        task: Uuid,
        outcome: &str,
        due_at: DateTime<Utc>,
    ) -> Result<CommitmentView, Error> {
        if !text_ok(outcome, 2000) || due_at <= Utc::now() {
            return Err(Error::Invalid("commitment"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let origin = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, origin.team_id).await? || !pending(&origin.state) {
            return Err(Error::Denied);
        }
        let id = Uuid::new_v4();
        let row = sqlx::query_as(
            "INSERT INTO commitments (id,seat_id,created_by,outcome,due_at) VALUES ($1,$2,$3,$4,$5)
             RETURNING id,seat_id,outcome,due_at,state,revision",
        )
        .bind(id)
        .bind(origin.seat_id)
        .bind(human.id)
        .bind(outcome)
        .bind(due_at)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO commitment_tasks VALUES ($1,$2)")
            .bind(id)
            .bind(task)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "commitment.recorded",
            json!({"id":id,"due_at":due_at}),
        )
        .await?;
        tx.commit().await?;
        Ok(row)
    }

    pub async fn commitments(&self, human: &Human) -> Result<Vec<CommitmentView>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let hits:Vec<CommitmentView>=sqlx::query_as(
            "SELECT c.id,c.seat_id,c.outcome,c.due_at,c.state,c.revision FROM commitments c JOIN seats s ON s.id=c.seat_id
             WHERE $2='admin' OR EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=$1)
             ORDER BY c.due_at,c.id LIMIT 100")
            .bind(human.id).bind(&kind).fetch_all(&mut *tx).await?;
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                None,
                "admin.commitments_inspected",
                json!({"ids":hits.iter().map(|c|c.id).collect::<Vec<_>>()}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(hits)
    }

    pub async fn events_after(
        &self,
        human: &Human,
        task: Uuid,
        after: i64,
    ) -> Result<Vec<EventView>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let allowed:bool=sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1 AND (
             $3='admin' OR t.requester_id=$2 OR EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=$2)))")
            .bind(task).bind(human.id).bind(&kind).fetch_one(&mut *tx).await?;
        if !allowed {
            return Err(Error::NotFound);
        }
        // The public feed contains status events, not private tool arguments or operator notes.
        let rows = sqlx::query_as(
            "SELECT stream_seq AS seq,event,at FROM history WHERE task_id=$1 AND stream_seq>$2
             AND event NOT LIKE 'admin.%' ORDER BY stream_seq LIMIT 100",
        )
        .bind(task)
        .bind(after.max(0))
        .fetch_all(&mut *tx)
        .await?;
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.events_inspected",
                json!({"after":after}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn wait_until(&self, lease: &Lease, when: DateTime<Utc>) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        let task = lease.task_id();
        if when <= ctx.now {
            return Err(Error::Invalid("wake time"));
        }
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM proposals p JOIN attempts a ON a.proposal_id=p.id
             WHERE p.task_id=$1 AND a.outcome IN ('dispatching','uncertain'))",
        )
        .bind(task)
        .fetch_one(&mut *tx)
        .await?;
        if busy {
            return Err(Error::Conflict("cannot wait with dispatch in progress"));
        }
        sqlx::query(
            "UPDATE tasks SET state='waiting',wake_on=$2,updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(task)
        .bind(when)
        .execute(&mut *tx)
        .await?;
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(task),
            "task.waiting",
            json!({"wake_on":when}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(crate) async fn release_due_waits(&self, replay: Option<bool>) -> Result<(), Error> {
        // A live poll must not clear a replay checkpoint before the
        // deterministic executor reads it back (or vice versa). Interrupt
        // study when the wait wakes, even if a different task wins the
        // claim and someone closes the reminder before another poll.
        sqlx::query(
            "WITH ready AS (
               UPDATE tasks t SET state='queued',ready_at=t.wake_on,wake_on=NULL,updated_at=clock_timestamp()
               FROM seats s WHERE s.id=t.seat_id AND t.state='waiting' AND t.wake_on<=clock_timestamp()
               AND ($1::boolean IS NULL OR (s.mode='replay')=$1) RETURNING t.seat_id
             ) UPDATE seat_studies SET state='interrupted'
               WHERE state='reading' AND seat_id IN (SELECT seat_id FROM ready)",
        )
        .bind(replay)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
