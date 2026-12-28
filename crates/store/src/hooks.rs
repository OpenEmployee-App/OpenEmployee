//! Scoped notifications, not an audit export or a way to authorize actions.
use crate::{
    Error, Human, Keyring, Store, checked_endpoint,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::FromRow;
use std::collections::BTreeSet;
use uuid::Uuid;

mod queue;
#[cfg(test)]
mod tests;
mod wire;
pub use queue::Delivery;
pub use wire::{Challenge, Request, Response};

pub const EVENTS: &[&str] = &[
    "task.assigned",
    "task.waiting",
    "task.held",
    "task.revised",
    "task.canceled",
    "task.outcome_proposed",
    "task.outcome_verified",
    "task.manually_closed",
    "task.human_review_requested",
    "effect.waiting_approval",
    "effect.uncertain",
    "effect.reconciled",
    "commitment.recorded",
    "commitment.fulfilled",
    "artifact.published",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    pub id: Uuid,
    pub label: String,
    pub seat_id: Uuid,
    pub endpoint: String,
    pub events: BTreeSet<String>,
    pub receiver_key: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct Hook {
    id: Uuid,
    label: String,
    seat_id: Uuid,
    team_id: Uuid,
    registered_by: Uuid,
    activated_by: Option<Uuid>,
    endpoint: String,
    events: Vec<String>,
    receiver_key: String,
    sender_key: String,
    signing_seed: Option<Vec<u8>>,
    revision: i64,
    state: String,
    expires_at: DateTime<Utc>,
}

async fn get(tx: &mut Tx<'_>, id: Uuid) -> Result<Hook, Error> {
    sqlx::query_as("SELECT * FROM event_hooks WHERE id=$1 FOR NO KEY UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)
}

async fn can_manage(tx: &mut Tx<'_>, who: &Human, team: Uuid) -> Result<bool, Error> {
    let admin = current_human(tx, who).await? == "admin";
    if !admin {
        sqlx::query("SELECT 1 FROM memberships WHERE principal_id=$1 AND team_id=$2 AND role='owner' FOR SHARE")
            .bind(who.id()).bind(team).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    }
    Ok(admin)
}

pub(crate) async fn owns_team(tx: &mut Tx<'_>, who: &Human) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM memberships WHERE principal_id=$1 AND role='owner')",
    )
    .bind(who.id())
    .fetch_one(&mut **tx)
    .await?)
}

async fn policy(tx: &mut Tx<'_>) -> Result<bool, Error> {
    let rules = crate::live::controls(tx).await?;
    Ok(rules.allows_effect("hook.deliver")
        && !rules.require_review.contains("hook.deliver")
        && rules.allows_source("task.status"))
}

async fn eligible(tx: &mut Tx<'_>, h: &Hook) -> Result<bool, Error> {
    if h.expires_at <= Utc::now() || h.state == "revoked" || !policy(tx).await? {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM seats s
        JOIN principals p ON p.id=s.principal_id AND p.enabled
        JOIN principals a ON a.id=$3 AND a.kind='admin' AND a.enabled
        WHERE s.id=$1 AND s.team_id=$2 AND NOT s.paused AND NOT s.release_pending
        AND s.mode IN ('supervised','autonomous'))",
    )
    .bind(h.seat_id)
    .bind(h.team_id)
    .bind(h.registered_by)
    .fetch_one(&mut **tx)
    .await?)
}

impl Store {
    pub async fn register_hook(
        &self,
        who: &Human,
        mut input: Register,
        key: &Keyring,
    ) -> Result<Uuid, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        if input.id.is_nil()
            || input.label.trim() != input.label
            || input.label.is_empty()
            || input.label.len() > 160
            || input.label.chars().any(char::is_control)
            || input.endpoint.len() > 1024
            || input.endpoint.chars().any(char::is_whitespace)
            || input.events.is_empty()
            || input.events.iter().any(|e| !EVENTS.contains(&e.as_str()))
            || input.receiver_key.len() != 64
            || !input.receiver_key.bytes().all(|b| b.is_ascii_hexdigit())
            || input.receiver_key.chars().all(|c| c == '0')
            || input.expires_at <= Utc::now()
        {
            return Err(Error::Invalid("hook registration"));
        }
        input.receiver_key.make_ascii_lowercase();
        let endpoint = checked_endpoint(&input.endpoint)?.to_string();
        let team: Uuid = sqlx::query_scalar(
            "SELECT s.team_id FROM seats s JOIN principals p ON p.id=s.principal_id
            WHERE s.id=$1 AND p.enabled AND s.mode IN ('supervised','autonomous') FOR SHARE OF s,p",
        )
        .bind(input.seat_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let events = input.events.into_iter().collect::<Vec<_>>();
        let (sender, seed) = wire::generate(key, input.id)?;
        let created = sqlx::query(
            "INSERT INTO event_hooks(id,label,seat_id,team_id,registered_by,
            endpoint,events,receiver_key,sender_key,signing_seed,expires_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT DO NOTHING",
        )
        .bind(input.id)
        .bind(&input.label)
        .bind(input.seat_id)
        .bind(team)
        .bind(who.id())
        .bind(&endpoint)
        .bind(&events)
        .bind(&input.receiver_key)
        .bind(sender)
        .bind(seed)
        .bind(input.expires_at)
        .execute(&mut *tx)
        .await?;
        if created.rows_affected() == 0 {
            let old = get(&mut tx, input.id).await?;
            if old.registered_by != who.id()
                || old.seat_id != input.seat_id
                || old.team_id != team
                || old.state == "revoked"
                || old.endpoint != endpoint
                || old.label != input.label
                || old.receiver_key != input.receiver_key
                || old.events != events
                || old.expires_at.timestamp_micros() != input.expires_at.timestamp_micros()
            {
                return Err(Error::Conflict("hook ID already used"));
            }
        } else {
            log(
                &mut tx,
                who.id(),
                None,
                "hook.registered",
                json!({"hook":input.id,"seat":input.seat_id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(input.id)
    }

    pub async fn hooks(&self, who: &Human) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, who).await? == "admin";
        if !admin && !owns_team(&mut tx, who).await? {
            return Err(Error::Denied);
        }
        let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object(
            'id',h.id,'label',h.label,'seat_id',h.seat_id,'seat',s.name,'team',t.label,'endpoint',h.endpoint,
            'events',h.events,'receiver_key',h.receiver_key,'sender_key',h.sender_key,'revision',h.revision,
            'state',CASE WHEN h.state<>'revoked' AND h.expires_at<=clock_timestamp() THEN 'expired' ELSE h.state END,
            'reason',h.reason,'expires_at',h.expires_at,
            'counts',(SELECT jsonb_build_object('pending',count(*) FILTER(WHERE d.state IN ('pending','sending')),
                'verified',count(*) FILTER(WHERE d.state='verified'),'failed',count(*) FILTER(WHERE d.state='failed'),
                'canceled',count(*) FILTER(WHERE d.state='canceled')) FROM hook_deliveries d WHERE d.hook_id=h.id
                AND hook_task_visible(d.task_id,h.seat_id,$2)))
            FROM event_hooks h JOIN seats s ON s.id=h.seat_id JOIN teams t ON t.id=h.team_id
            WHERE $1 OR (s.team_id=h.team_id AND EXISTS(SELECT 1 FROM memberships m
                WHERE m.principal_id=$2 AND m.team_id=h.team_id AND m.role='owner'))
            ORDER BY h.created_at DESC,h.id")
            .bind(admin).bind(who.id()).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(json!({"items":rows,"admin":admin,"events":EVENTS,"version":1}))
    }

    pub async fn hook_challenge(
        &self,
        who: &Human,
        id: Uuid,
        expected: i64,
        key: &Keyring,
    ) -> Result<Challenge, Error> {
        let mut tx = self.pool.begin().await?;
        let (h, _) = managed(&mut tx, who, id).await?;
        if h.revision != expected || h.state != "paused" {
            return Err(Error::Conflict("refresh hook before activation"));
        }
        if !eligible(&mut tx, &h).await? {
            return Err(Error::Denied);
        }
        let nonce = Uuid::new_v4();
        let request = Request::sign(
            &h,
            key,
            nonce,
            &json!({"version":1,"kind":"challenge","hook_id":id,"delivery_id":nonce}),
        )?;
        tx.commit().await?;
        Ok(Challenge {
            request,
            hook_id: id,
            revision: expected,
            actor: who.id(),
        })
    }

    pub async fn activate_hook(
        &self,
        who: &Human,
        check: Challenge,
        response: Response,
    ) -> Result<i64, Error> {
        if who.id() != check.actor
            || !check.request.verified(&response)
            || Utc::now().timestamp().abs_diff(check.request.timestamp) > 60
        {
            return Err(Error::Conflict(
                "receiver did not verify the hook challenge",
            ));
        }
        let mut tx = self.pool.begin().await?;
        let (h, _) = managed(&mut tx, who, check.hook_id).await?;
        if h.revision != check.revision
            || h.state != "paused"
            || h.endpoint != check.request.endpoint
        {
            return Err(Error::Conflict("hook changed during verification"));
        }
        if !eligible(&mut tx, &h).await? {
            return Err(Error::Denied);
        }
        let revision = sqlx::query_scalar(
            "UPDATE event_hooks SET revision=revision+1,state='active',reason='verified',
            activated_by=$2,changed_at=clock_timestamp() WHERE id=$1 RETURNING revision",
        )
        .bind(h.id)
        .bind(who.id())
        .fetch_one(&mut *tx)
        .await?;
        log(
            &mut tx,
            who.id(),
            None,
            "hook.activated",
            json!({"hook":h.id,"revision":revision}),
        )
        .await?;
        tx.commit().await?;
        Ok(revision)
    }

    pub async fn suspend_hook(
        &self,
        who: &Human,
        id: Uuid,
        expected: i64,
        revoke: bool,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        let (h, admin) = managed(&mut tx, who, id).await?;
        if revoke && !admin {
            return Err(Error::Denied);
        }
        if h.state == "revoked" || expected != h.revision || (!revoke && h.state != "active") {
            return Err(Error::Conflict("refresh hook before changing its status"));
        }
        let status = if revoke { "revoked" } else { "paused" };
        let revision=sqlx::query_scalar("UPDATE event_hooks SET revision=revision+1,state=$2,reason=$2,activated_by=NULL,
            signing_seed=CASE WHEN $2='revoked' THEN NULL ELSE signing_seed END,changed_at=clock_timestamp()
            WHERE id=$1 RETURNING revision").bind(id).bind(status).fetch_one(&mut *tx).await?;
        log(
            &mut tx,
            who.id(),
            None,
            "hook.suspended",
            json!({"hook":id,"revision":revision,"status":status}),
        )
        .await?;
        tx.commit().await?;
        Ok(revision)
    }
}

// Membership updates can suspend the hook through a trigger. Acquire locks
// in membership-before-hook order, rechecking the immutable team binding.
async fn managed(tx: &mut Tx<'_>, who: &Human, id: Uuid) -> Result<(Hook, bool), Error> {
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM event_hooks WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
    let admin = can_manage(tx, who, team).await?;
    let h = get(tx, id).await?;
    if h.team_id != team
        || (!admin
            && !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM seats WHERE id=$1 AND team_id=$2)",
            )
            .bind(h.seat_id)
            .bind(team)
            .fetch_one(&mut **tx)
            .await?)
    {
        return Err(Error::Denied);
    }
    Ok((h, admin))
}
