//! Private portal sign-in. Only the company workstation sees the browser.
//! No password, login frame, DOM, session cookie or arbitrary replay text crosses
//! this boundary. Even a signed check cannot grant a business operation.

use chrono::{DateTime, Utc};
use openemployee_domain::{
    Grant, browser, browser_handoff::BrowserHandoff, canonical_json, sha256,
};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    jobs::{TaskLock, lock_task},
    work::{Tx, current_human, log},
};

#[cfg(test)]
mod tests;

const CHANGED: Error = Error::Conflict("Browser sign-in authority changed. Review the task again.");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub binding_id: Uuid,
    pub role_digest: String,
    pub origin: String,
    pub public_key_hex: String,
}

#[derive(FromRow)]
struct Access {
    origin: String,
    verifier: Vec<u8>,
    epoch: Uuid,
    endpoint: String,
    role: String,
    role_digest: String,
    policy_revision: i64,
    control_revision: i64,
    grant_id: Uuid,
    grant_spec: Json<Grant>,
    definition: Value,
    host: String,
    // Never include a credential or its plaintext hash in a handoff.
    sealed: Option<Vec<u8>>,
}

impl Access {
    async fn digest(&self, tx: &mut Tx<'_>, task: &TaskLock) -> Result<String, Error> {
        let base = sha256(&canonical_json(&json!([
            "browser-sign-in.v1",
            task.id,
            task.revision,
            task.seat_id,
            self.epoch,
            self.role_digest,
            self.policy_revision,
            self.control_revision,
            self.grant_id,
            self.grant_spec.0,
            self.origin,
            self.endpoint,
            self.definition,
            self.host,
            self.sealed.as_deref().map(sha256)
        ])));
        let binding = crate::task_evidence::effect_binding(tx, task.id, None, base).await?;
        if binding.reasons.iter().any(|reason| reason == "missing") {
            return Err(CHANGED);
        }
        Ok(binding.digest)
    }
}

async fn authority(tx: &mut Tx<'_>, seat: Uuid) -> Result<Option<Access>, Error> {
    let Some(access) = sqlx::query_as::<_, Access>(
        "SELECT b.origin,b.verifier,b.epoch,c.endpoint,c.secret AS sealed,
                s.role,s.role_digest,s.policy_revision,s.control_revision,
                g.id AS grant_id,g.grant_spec,o.definition,w.host
         FROM browser_sign_in_providers b
           JOIN seats s ON s.id=b.seat_id AND s.role_digest=b.role_digest
           JOIN principals p ON p.id=s.principal_id AND p.enabled
           JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
           JOIN grants g ON g.binding_id=b.binding_id AND g.seat_id=s.id
           JOIN eligible_bindings a ON a.id=g.binding_id AND a.team_id=s.team_id
           JOIN connections c ON c.id=a.connection_id AND c.provider='browser.form'
           JOIN operations o ON o.connection_id=c.id AND o.capability=a.capability
           JOIN workspace_task_grants w ON w.seat_id=s.id AND w.purpose='browser'
           JOIN workspace_hosts h ON h.name=w.host AND h.provider='libvirt'
         WHERE b.seat_id=$1 AND s.mode IN ('supervised','autonomous')
           AND NOT s.paused AND NOT s.release_pending AND g.revoked_at IS NULL
           AND a.enabled AND c.enabled AND (c.team_id IS NULL OR c.team_id=s.team_id)
           AND g.grant_spec=a.grant_spec AND g.grant_spec->>'connection'=c.id::text
           AND g.grant_spec->>'capability'=a.capability
           AND r.pack->'capabilities' ?& ARRAY['workspace.browser',a.capability]
         ORDER BY w.host LIMIT 1 FOR SHARE OF b,p,g,a,c,o,w,h",
    )
    .bind(seat)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(None);
    };
    let grant = &access.grant_spec;
    let endpoint = crate::checked_endpoint(&access.endpoint)?;
    let rules = crate::live::controls(tx).await?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    if grant.include_children
        || grant.expires_at.is_some_and(|expiry| expiry <= now)
        || endpoint.scheme() != "https"
        || endpoint.origin().ascii_serialization() != access.origin
        || !browser::valid_operation(&serde_json::from_value(access.definition.clone())?)
        || !rules.allows_effect("workspace.browser")
        || rules.require_review.contains("workspace.browser")
        || !rules.allows_effect(&grant.capability)
        || !rules.allows_source(&format!("connection.{}", grant.connection.simple()))
    {
        return Ok(None);
    }
    Ok(Some(access))
}

async fn operator(tx: &mut Tx<'_>, who: &Human, id: Uuid) -> Result<TaskLock, Error> {
    if who.session.is_none() {
        return Err(Error::Denied);
    }
    current_human(tx, who).await?;
    let task = lock_task(tx, id).await?;
    crate::artifacts::require_file_review(tx, who, task.team_id).await?;
    if !crate::task_evidence::readable(tx, id, who.id()).await? {
        return Err(Error::Denied);
    }
    Ok(task)
}

// Re-appointing the same person must not resurrect an earlier request.
async fn appointment(tx: &mut Tx<'_>, person: Uuid, team: Uuid) -> Result<String, Error> {
    let (identity, kind): (Uuid, String) = sqlx::query_as(
        "SELECT identity_revision,kind FROM principals
         WHERE id=$1 AND enabled AND kind IN ('admin','employee') FOR SHARE",
    )
    .bind(person)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let assignment = if kind == "admin" {
        None
    } else {
        Some(
            sqlx::query_scalar::<_, Uuid>(
                "SELECT assignment_id FROM memberships WHERE principal_id=$1 AND team_id=$2
              AND role IN ('reviewer','owner') FOR SHARE",
            )
            .bind(person)
            .bind(team)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::Denied)?,
        )
    };
    Ok(sha256(&canonical_json(&json!([
        person, identity, kind, team, assignment
    ]))))
}

#[derive(FromRow)]
struct Record {
    id: Uuid,
    task_id: Uuid,
    seat_id: Uuid,
    assigned_human: Uuid,
    task_revision: i64,
    grant_digest: String,
    origin: String,
    state: String,
    human_session: Option<Uuid>,
    fill_nonce: Option<Uuid>,
    submitted_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

impl Record {
    fn signed_bytes(&self, phase: &str) -> Result<Vec<u8>, Error> {
        Ok(canonical_json(&json!([
            "openemployee.private-login.v1",
            phase,
            self.id,
            self.task_id,
            self.seat_id,
            self.assigned_human,
            self.task_revision,
            self.origin,
            self.grant_digest,
            self.fill_nonce.ok_or(Error::Denied)?
        ])))
    }
    fn verify(&self, phase: &str, signature: &str, key: &[u8]) -> Result<(), Error> {
        let mut sig = [0u8; 64];
        hex::decode_to_slice(signature, &mut sig).map_err(|_| Error::Denied)?;
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&self.signed_bytes(phase)?, &sig)
            .map_err(|_| Error::Denied)
    }
}

async fn locked(tx: &mut Tx<'_>, who: &Human, id: Uuid) -> Result<(TaskLock, Record), Error> {
    let task_id = sqlx::query_scalar("SELECT task_id FROM browser_handoffs WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
    let task = operator(tx, who, task_id).await?;
    let record = sqlx::query_as("SELECT * FROM browser_handoffs WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut **tx)
        .await?;
    Ok((task, record))
}

async fn active(
    tx: &mut Tx<'_>,
    who: &Human,
    id: Uuid,
    expected: &str,
) -> Result<(Record, Access), Error> {
    let (task, row) = locked(tx, who, id).await?;
    if row.assigned_human != who.id()
        || row.state != expected
        || (expected == "human_active" && row.human_session != who.session)
    {
        return Err(Error::Denied);
    }
    if task.revision != row.task_revision
        || task.seat_id != row.seat_id
        || task.state != "waiting"
        || !scope_available(tx, task.id).await?
    {
        return Err(CHANGED);
    }
    let stamp = appointment(tx, who.id(), task.team_id).await?;
    if !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM history WHERE task_id=$1 AND event='browser.handoff_created'
          AND detail->>'handoff'=$2 AND detail->>'appointment'=$3)",
    )
    .bind(task.id)
    .bind(id.to_string())
    .bind(stamp)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(CHANGED);
    }
    crate::task_evidence::validate(tx, task.id).await?;
    let access = authority(tx, task.seat_id).await?.ok_or(CHANGED)?;
    if access.origin != row.origin || access.digest(tx, &task).await? != row.grant_digest {
        return Err(CHANGED);
    }
    check_time(tx, who, row.expires_at).await?;
    Ok((row, access))
}

async fn check_time(tx: &mut Tx<'_>, human: &Human, expires: DateTime<Utc>) -> Result<(), Error> {
    current_human(tx, human).await?;
    if sqlx::query_scalar::<_, bool>("SELECT $1<=clock_timestamp()")
        .bind(expires)
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::Conflict("Private sign-in expired"));
    }
    Ok(())
}

#[derive(Serialize)]
pub struct Challenge {
    pub id: Uuid,
    pub task_id: Uuid,
    pub seat_id: Uuid,
    pub assigned_human: Uuid,
    pub task_revision: i64,
    pub origin: String,
    pub grant_digest: String,
    pub role: String,
    pub capability: String,
    pub resource: String,
    pub nonce: Uuid,
    pub expires_at: DateTime<Utc>,
}

impl Store {
    pub async fn configure_browser_sign_in(
        &self,
        who: &Human,
        seat: Uuid,
        provider: Option<Provider>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if who.session.is_none() || current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
            .bind(seat)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        sqlx::query("DELETE FROM browser_sign_in_providers WHERE seat_id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        let enable = provider.is_some();
        if let Some(config) = provider {
            let mut key = [0u8; 32];
            hex::decode_to_slice(&config.public_key_hex, &mut key)
                .map_err(|_| Error::Invalid("workstation verifier"))?;
            if key == [0; 32]
                || !config.origin.starts_with("https://")
                || config.origin.len() > 512
                || crate::checked_endpoint(&config.origin)?
                    .origin()
                    .ascii_serialization()
                    != config.origin
            {
                return Err(Error::Invalid("workstation verifier or origin"));
            }
            sqlx::query("INSERT INTO browser_sign_in_providers (seat_id,binding_id,role_digest,origin,verifier)
                SELECT $1,id,$3,$4,$5 FROM eligible_bindings WHERE id=$2")
                .bind(seat).bind(config.binding_id).bind(config.role_digest).bind(config.origin).bind(key.as_slice())
                .execute(&mut *tx).await?;
            authority(&mut tx, seat).await?.ok_or(Error::Denied)?;
        }
        log(
            &mut tx,
            who.id(),
            None,
            "browser.provider_changed",
            json!({"seat_id":seat,"enabled":enable}),
        )
        .await?;
        current_human(&mut tx, who).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn create_browser_handoff(
        &self,
        who: &Human,
        handoff: BrowserHandoff,
    ) -> Result<BrowserHandoff, Error> {
        handoff.validate(Utc::now())?;
        let mut tx = self.pool.begin().await?;
        let task = operator(&mut tx, who, handoff.task_id).await?;
        if task.revision != handoff.task_revision
            || task.seat_id != handoff.seat_id
            || !matches!(task.state.as_str(), "queued" | "running" | "waiting")
            || !crate::task_evidence::readable(&mut tx, task.id, handoff.assigned_human).await?
            || !eligible(&mut tx, task.id).await?
        {
            return Err(CHANGED);
        }
        let stamp = appointment(&mut tx, handoff.assigned_human, task.team_id).await?;
        crate::task_evidence::validate(&mut tx, task.id).await?;
        let access = authority(&mut tx, task.seat_id)
            .await?
            .ok_or(Error::Denied)?;
        if handoff.origin != access.origin
            || handoff.grant_digest != access.digest(&mut tx, &task).await?
            || access
                .grant_spec
                .expires_at
                .is_some_and(|end| handoff.expires_at > end)
        {
            return Err(CHANGED);
        }
        // Freeze at request, before the human opens the private browser.
        sqlx::query("DELETE FROM leases WHERE task_id=$1")
            .bind(task.id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE tasks SET state='waiting',wake_on=NULL,updated_at=clock_timestamp() WHERE id=$1")
             .bind(task.id).execute(&mut *tx).await?;
        let inserted = sqlx::query("INSERT INTO browser_handoffs(id,task_id,seat_id,assigned_human,task_revision,origin,grant_digest,expires_at,state)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,'pending') ON CONFLICT DO NOTHING")
            .bind(handoff.id).bind(task.id).bind(task.seat_id).bind(handoff.assigned_human)
            .bind(task.revision).bind(&handoff.origin).bind(&handoff.grant_digest).bind(handoff.expires_at)
            .execute(&mut *tx).await?;
        if inserted.rows_affected() != 1 {
            return Err(CHANGED);
        }
        log(
            &mut tx,
            who.id(),
            Some(task.id),
            "browser.handoff_created",
            json!({"handoff":handoff.id,"appointment":stamp}),
        )
        .await?;
        check_time(&mut tx, who, handoff.expires_at).await?;
        tx.commit().await?;
        Ok(handoff)
    }

    pub async fn take_over_browser_handoff(&self, who: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (record, _) = active(&mut tx, who, id, "pending").await?;
        sqlx::query("UPDATE browser_handoffs SET state='human_active',human_session=$2,updated_at=clock_timestamp() WHERE id=$1")
            .bind(id).bind(who.session).execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id(),
            Some(record.task_id),
            "browser.private_step",
            json!({"handoff":id}),
        )
        .await?;
        check_time(&mut tx, who, record.expires_at).await?;
        tx.commit().await?;
        Ok(())
    }

    /// The workstation requests a single fill. Losing the response never
    /// authorizes another fill; a reviewer can stop and start a new handoff.
    pub async fn authorize_browser_fill(&self, who: &Human, id: Uuid) -> Result<Challenge, Error> {
        let mut tx = self.pool.begin().await?;
        let (row, access) = active(&mut tx, who, id, "human_active").await?;
        if row.fill_nonce.is_some() {
            return Err(Error::Conflict("Sign-in was already requested"));
        }
        let nonce = Uuid::new_v4();
        sqlx::query("UPDATE browser_handoffs SET fill_nonce=$2 WHERE id=$1")
            .bind(id)
            .bind(nonce)
            .execute(&mut *tx)
            .await?;
        check_time(&mut tx, who, row.expires_at).await?;
        tx.commit().await?;
        Ok(Challenge {
            id,
            task_id: row.task_id,
            seat_id: row.seat_id,
            assigned_human: row.assigned_human,
            task_revision: row.task_revision,
            origin: row.origin,
            grant_digest: row.grant_digest,
            role: access.role,
            capability: access.grant_spec.0.capability,
            resource: access.grant_spec.0.resource,
            nonce,
            expires_at: row.expires_at,
        })
    }

    pub async fn check_browser_control(&self, who: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        active(&mut tx, who, id, "human_active").await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn begin_browser_submission(
        &self,
        who: &Human,
        id: Uuid,
        proof: &str,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (row, access) = active(&mut tx, who, id, "human_active").await?;
        if row.submitted_at.is_some() {
            return Err(Error::Conflict("Do not repeat a sign-in attempt"));
        }
        row.verify("submit", proof, &access.verifier)?;
        sqlx::query("UPDATE browser_handoffs SET submitted_at=clock_timestamp() WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        check_time(&mut tx, who, row.expires_at).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn stop_browser_handoff(
        &self,
        who: &Human,
        id: Uuid,
        stop: Stop,
    ) -> Result<&'static str, Error> {
        let mut tx = self.pool.begin().await?;
        let (task, row) = locked(&mut tx, who, id).await?;
        if row.state != "human_active" && row.state != "pending" {
            return Err(Error::Conflict("The browser session has ended"));
        }
        if !matches!(stop, Stop::Revoke)
            && (row.state != "human_active"
                || row.assigned_human != who.id()
                || who.session != row.human_session)
        {
            return Err(Error::Denied);
        }
        let (state, event) = if row.submitted_at.is_some() || matches!(stop, Stop::Uncertain) {
            ("reconciliation", "browser.handoff_uncertain")
        } else if matches!(stop, Stop::Blocked) {
            ("revoked", "browser.navigation_blocked")
        } else if row.expires_at <= Utc::now() {
            ("expired", "browser.handoff_expired")
        } else {
            ("revoked", "browser.handoff_revoked")
        };
        sqlx::query(
            "UPDATE browser_handoffs SET state=$2,updated_at=clock_timestamp(),
                      fill_nonce=NULL,human_session=NULL WHERE id=$1",
        )
        .bind(id)
        .bind(state)
        .execute(&mut *tx)
        .await?;
        if state == "reconciliation" {
            sqlx::query(
                "UPDATE tasks SET state='needs_reconciliation',updated_at=clock_timestamp()
                         WHERE id=$1 AND state='waiting'",
            )
            .bind(task.id)
            .execute(&mut *tx)
            .await?;
        }
        log(
            &mut tx,
            who.id(),
            Some(task.id),
            event,
            json!({"handoff":id}),
        )
        .await?;
        current_human(&mut tx, who).await?;
        tx.commit().await?;
        Ok(state)
    }

    /// This only releases the manual hold. The task stays waiting; a fresh
    /// assignment/retry is separate from the private check and must be explicit.
    pub async fn reconcile_browser_handoff(
        &self,
        who: &Human,
        id: Uuid,
        revision: i64,
        reference: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (task, row) = locked(&mut tx, who, id).await?;
        if task.revision != revision
            || task.state != "needs_reconciliation"
            || row.state != "reconciliation"
            || row.task_revision != revision
            || row.seat_id != task.seat_id
            || reference.is_nil()
            || crate::collaboration::unresolved(&mut tx, task.id).await?
        {
            return Err(CHANGED);
        }
        let proof: Option<(Uuid,String)> = sqlx::query_as(
            "SELECT a.id,ar.sha256 FROM artifacts a JOIN artifact_revisions ar ON ar.artifact_id=a.id
             WHERE a.task_id=$1 AND ar.id=$2 AND ar.created_at >= $3 AND ar.published_at >= $3
               AND a.seat_id=$4 AND ar.audience IN ('team','requester')
               AND ar.expires_at>clock_timestamp() FOR SHARE OF a,ar",
        )
        .bind(task.id)
        .bind(reference)
        .bind(row.submitted_at.unwrap_or(row.created_at))
        .bind(task.seat_id)
        .fetch_optional(&mut *tx).await?;
        let Some((artifact, digest)) = proof else {
            return Err(Error::Conflict(
                "Provide a current published result check revision for this task",
            ));
        };
        sqlx::query("UPDATE browser_handoffs SET state='revoked',updated_at=clock_timestamp(),human_session=NULL,fill_nonce=NULL WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        sqlx::query("UPDATE tasks SET state='waiting',updated_at=clock_timestamp() WHERE id=$1")
            .bind(task.id)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            who.id(),
            Some(task.id),
            "browser.handoff_reviewed",
            json!({"handoff":id,"artifact":artifact,"revision":reference,"sha256":digest}),
        )
        .await?;
        current_human(&mut tx, who).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn browser_handoff_desk(&self, who: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let task = operator(&mut tx, who, id).await?;
        let active: Option<Value>=sqlx::query_scalar(
            "SELECT jsonb_build_object('id',id,'assigned_human',assigned_human,'state',state,
               'origin',origin,'expires_at',expires_at,'expired',expires_at<=clock_timestamp(),
               'is_assigned',assigned_human=$2,'in_this_session',human_session IS NOT DISTINCT FROM $3)
             FROM browser_handoffs WHERE task_id=$1 AND state IN ('pending','human_active','reconciliation')")
            .bind(id).bind(who.id()).bind(who.session).fetch_optional(&mut *tx).await?;
        let mut options = None;
        if active.is_none()
            && matches!(task.state.as_str(), "queued" | "running" | "waiting")
            && eligible(&mut tx, id).await?
            && let Some(access) = authority(&mut tx, task.seat_id).await?
        {
            let now = Utc::now();
            let expires = (now + chrono::Duration::minutes(10)).min(
                access
                    .grant_spec
                    .expires_at
                    .unwrap_or(DateTime::<Utc>::MAX_UTC),
            );
            if expires > now {
                options = Some(
                    json!({"origin":access.origin,"role":access.role,"capability":access.grant_spec.capability,
                    "resource":access.grant_spec.resource, "grant_digest":access.digest(&mut tx,&task).await?,
                    "expires_at":expires,"assigned_human":who.id()}),
                );
            }
        }
        // A bounded allowlist of labels and times, never history.detail, the
        // URL path, DOM, form values, artifacts themselves or session handles.
        let events: Vec<Value>=sqlx::query_scalar(
            "SELECT jsonb_build_object('event',event,'at',at) FROM history
             WHERE task_id=$1 AND at>clock_timestamp()-interval '7 days'
             AND event IN ('browser.handoff_created','browser.private_step','browser.handoff_returned',
               'browser.navigation_blocked','browser.handoff_expired','browser.handoff_revoked',
               'browser.handoff_uncertain','browser.handoff_reviewed','browser.inspection_queued',
               'browser.matched','browser.needs_review','effect.waiting_approval','effect.approved',
               'effect.rejected','effect.dispatch_journaled','effect.uncertain','effect.verified',
               'effect.reconciled','artifact.published','task.canceled','task.manually_closed')
             ORDER BY seq DESC LIMIT 100")
            .bind(id).fetch_all(&mut *tx).await?;
        current_human(&mut tx, who).await?;
        tx.commit().await?;
        Ok(
            json!({"task_id":task.id,"task_revision":task.revision,"seat_id":task.seat_id,
            "options":options,"handoff":active,"events":events.into_iter().rev().collect::<Vec<_>>()}),
        )
    }

    pub async fn resume_browser_handoff(
        &self,
        who: &Human,
        id: Uuid,
        revision: i64,
        grant_digest: &str,
        origin: &str,
        proof: &str,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (row, access) = active(&mut tx, who, id, "human_active").await?;
        if row.submitted_at.is_none()
            || revision != row.task_revision
            || grant_digest != row.grant_digest
            || origin != row.origin
        {
            return Err(CHANGED);
        }
        row.verify("verified-return", proof, &access.verifier)?;
        sqlx::query(
            "UPDATE browser_handoffs SET state='returned',human_session=NULL,fill_nonce=NULL,
            readback_digest=$2,updated_at=clock_timestamp() WHERE id=$1",
        )
        .bind(id)
        .bind(sha256(proof.as_bytes()))
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE tasks SET state='queued',ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1")
            .bind(row.task_id).execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id(),
            Some(row.task_id),
            "browser.handoff_returned",
            json!({"handoff":id}),
        )
        .await?;
        check_time(&mut tx, who, row.expires_at).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Stop {
    Uncertain,
    Blocked,
    Revoke,
}

async fn eligible(tx: &mut Tx<'_>, id: Uuid) -> Result<bool, Error> {
    Ok(scope_available(tx, id).await?
        && sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT FROM browser_handoffs WHERE task_id=$1 AND state
             IN ('pending','human_active','reconciliation'))",
        )
        .bind(id)
        .fetch_one(&mut **tx)
        .await?)
}

async fn scope_available(tx: &mut Tx<'_>, id: Uuid) -> Result<bool, Error> {
    // Sign-in is not a retry mechanism for a task already sent for action,
    // nor a way to discard a wait for someone else's approval.
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM swarm_children WHERE task_id=$1)
         AND NOT EXISTS(SELECT FROM swarm_plans p JOIN swarm_runs r
             ON r.plan_id=p.id AND r.plan_revision=p.revision WHERE p.task_id=$1
             AND r.status IN ('queued','running','paused','canceling'))
         AND NOT EXISTS(SELECT FROM proposals WHERE task_id=$1 AND state IN ('proposed','dispatching','uncertain'))
         AND NOT EXISTS(SELECT FROM workspace_code_jobs WHERE task_id=$1 AND state IN ('running','queued','uncertain'))
         AND NOT EXISTS(SELECT FROM meeting_visits WHERE task_id=$1 AND revoked_at IS NULL AND ended_at IS NULL)
         AND NOT EXISTS(SELECT FROM tasks WHERE id=$1 AND (wake_on IS NOT NULL OR input ? 'personal_research'))
         AND NOT EXISTS(SELECT FROM tracker_links WHERE task_id=$1 AND
             (suspended OR synced_at IS NULL OR synced_at<=clock_timestamp()-interval '90 seconds'))"
    ).bind(id).fetch_one(&mut **tx).await?)
}
