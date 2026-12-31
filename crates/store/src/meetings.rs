//! Explicit human authority for one visit. A calendar invitation is not a grant.
use crate::{
    Error, Human, Keyring, Store,
    jobs::lock_task,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

pub mod evidence;
pub mod promise;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authorize {
    pub id: Uuid,
    pub seat_id: Uuid,
    pub task_revision: i64,
    pub role_digest: String,
    pub origin: String,
    pub room: String,
    pub seconds: i32,
    pub listen: bool,
    pub speak: bool,
    pub present: bool,
    pub transcript_seconds: i32,
}

#[derive(Serialize, FromRow)]
pub struct Visit {
    pub id: Uuid,
    pub task_id: Uuid,
    pub seat_id: Uuid,
    pub principal_id: Uuid,
    pub room: String,
    pub origin: String,
    pub listen: bool,
    pub speak: bool,
    pub transcript_seconds: i32,
    pub expires_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    #[serde(skip)]
    #[sqlx(skip)]
    pub speech: Option<promise::Speech>,
}

#[derive(Serialize)]
pub struct Segment {
    pub at: DateTime<Utc>,
    pub text: String,
}

#[derive(Serialize)]
pub struct Desk {
    task_id: Uuid,
    seat_id: Uuid,
    revision: i64,
    worker: String,
    role_digest: String,
    pub options: Option<Options>,
    visit: Option<Attendance>,
    #[serde(skip_serializing_if = "Option::is_none")]
    promise_offer: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    promise: Option<promise::Promise>,
}

#[derive(Serialize)]
pub struct Options {
    origin: String,
    listen: bool,
    speak: bool,
    transcribe: bool,
}

#[derive(Serialize, FromRow)]
struct Attendance {
    id: Uuid,
    status: String,
    room: String,
    origin: String,
    seconds: i32,
    expires_at: DateTime<Utc>,
    listen: bool,
    speak: bool,
    transcript_seconds: i32,
}

pub fn valid_origin(origin: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    origin.len() <= 512
        && url.host_str().is_some()
        && (url.scheme() == "wss"
            || (url.scheme() == "ws" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))))
        && origin == url.origin().ascii_serialization()
}

fn validate(input: &Authorize) -> Result<(), Error> {
    if input.id.is_nil()
        || !valid_origin(&input.origin)
        || !(1..=128).contains(&input.room.len())
        || input.room.trim() != input.room
        || !input
            .room
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._- ".contains(&c))
        || !(1..=3600).contains(&input.seconds)
        || !(input.listen || input.speak)
        || input.present
        || !(0..=300).contains(&input.transcript_seconds)
        || (!input.listen && input.transcript_seconds != 0)
    {
        return Err(Error::Invalid("meeting scope"));
    }
    Ok(())
}

async fn manage(tx: &mut Tx<'_>, actor: &Human, team: Uuid) -> Result<bool, Error> {
    let kind = current_human(tx, actor).await?;
    if kind != "admin" {
        sqlx::query("SELECT FROM memberships WHERE principal_id=$1 AND team_id=$2 AND role='owner' FOR SHARE")
            .bind(actor.id()).bind(team).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)?;
    }
    Ok(kind == "admin")
}

async fn current(tx: &mut Tx<'_>, id: Uuid, started: bool) -> Result<Visit, Error> {
    let (owner, session, team): (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT approved_by,approving_session,team_id FROM meeting_visits WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let approver = Human {
        id: owner,
        session: Some(session),
    };
    manage(tx, &approver, team).await?;
    let row:Visit=sqlx::query_as(
        "SELECT v.* FROM meeting_visits v
         JOIN tasks t ON t.id=v.task_id AND t.seat_id=v.seat_id AND t.revision=v.task_revision
         JOIN seats s ON s.id=v.seat_id AND s.principal_id=v.principal_id AND s.team_id=v.team_id
         JOIN principals p ON p.id=v.principal_id AND p.enabled
         WHERE v.id=$1 AND (v.started_at IS NOT NULL)=$2 AND v.ended_at IS NULL AND v.revoked_at IS NULL
           AND v.expires_at>clock_timestamp() AND NOT s.paused AND NOT s.release_pending
           AND s.mode IN ('supervised','autonomous') AND t.state IN ('queued','waiting')
           AND s.control_revision=v.control_revision AND s.policy_revision=v.policy_revision
           AND s.role_digest=v.role_digest AND task_knowledge_current(t.id)
           AND task_knowledge_readable(t.id,v.approved_by)
           AND NOT EXISTS(SELECT FROM tracker_links k WHERE k.task_id=t.id AND
              (k.suspended OR k.synced_at IS NULL OR k.synced_at<=clock_timestamp()-interval '90 seconds'))
           AND NOT EXISTS(SELECT FROM leases l WHERE l.seat_id=s.id)
           AND NOT EXISTS(SELECT FROM github_pull_watches w JOIN github_pull_reviews j ON j.watch_id=w.id
                           WHERE w.seat_id=s.id AND j.lease IS NOT NULL AND j.lease_until>clock_timestamp())
           AND NOT EXISTS(SELECT FROM proposals WHERE task_id=t.id AND state IN ('dispatching','uncertain'))
           AND NOT EXISTS(SELECT FROM browser_handoffs WHERE task_id=t.id
               AND state IN ('pending','human_active','reconciliation'))
         FOR SHARE OF s,t,p FOR UPDATE OF v")
        .bind(id).bind(started).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let controls = crate::live::controls(tx).await?;
    if (row.listen && !controls.allows_effect("meeting.listen"))
        || (row.speak && !controls.allows_effect("meeting.speak"))
        || (row.transcript_seconds > 0
            && (!controls.allows_effect("meeting.transcribe")
                || !controls.allows_source("meeting.audio")))
    {
        return Err(Error::Denied);
    }
    let mut row = row;
    row.speech = promise::plan(tx, id, controls.allows_effect("meeting.promise")).await?;
    Ok(row)
}

impl Store {
    pub async fn meeting_desk(
        &self,
        actor: &Human,
        task: Uuid,
        origin: Option<&str>,
        has_storage: bool,
    ) -> Result<Desk, Error> {
        let mut tx = self.pool.begin().await?;
        let item = lock_task(&mut tx, task).await?;
        let admin = manage(&mut tx, actor, item.team_id).await?;
        if !crate::task_evidence::readable(&mut tx, task, actor.id()).await? {
            return Err(Error::NotFound);
        }
        let (worker, role_digest, Json(role), available): (String, String, Json<openemployee_domain::RolePack>, bool) =
            sqlx::query_as("SELECT s.name,s.role_digest,r.pack,p.enabled AND NOT s.paused AND NOT s.release_pending
                AND s.mode IN ('supervised','autonomous') AND task_knowledge_current($2)
                AND NOT EXISTS(SELECT FROM meeting_reservations m WHERE m.seat_id=s.id)
                AND NOT EXISTS(SELECT FROM browser_handoffs WHERE task_id=$2
                    AND state IN ('pending','human_active','reconciliation'))
                AND NOT EXISTS(SELECT FROM leases l WHERE l.seat_id=s.id)
                FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
                JOIN principals p ON p.id=s.principal_id WHERE s.id=$1")
            .bind(item.seat_id).bind(task).fetch_one(&mut *tx).await?;
        let mut visit: Option<Attendance>=sqlx::query_as(
            "SELECT v.id,v.room,v.origin,v.expires_at,v.listen,v.speak,v.transcript_seconds,
             round(extract(epoch FROM v.expires_at-v.created_at))::int AS seconds,
             CASE WHEN v.revoked_at IS NOT NULL THEN 'revoked'
                  WHEN v.ended_at IS NOT NULL THEN 'ended'
                  WHEN v.expires_at<=clock_timestamp() THEN 'expired'
                  WHEN v.started_at IS NULL THEN 'pending' ELSE 'active' END AS status
             FROM meeting_visits v JOIN seats s ON s.id=v.seat_id AND s.principal_id=v.principal_id AND s.team_id=v.team_id
             WHERE v.task_id=$1 AND v.seat_id=$2 AND v.task_revision=$3
             ORDER BY v.created_at DESC,v.id DESC LIMIT 1 FOR UPDATE OF v")
            .bind(task).bind(item.seat_id).bind(item.revision).fetch_optional(&mut *tx).await?;
        if let Some(v) = &mut visit
            && matches!(v.status.as_str(), "pending" | "active")
        {
            match current(&mut tx, v.id, v.status == "active").await {
                Ok(_) => {}
                Err(Error::Denied | Error::NotFound) => v.status = "blocked".into(),
                Err(error) => return Err(error),
            }
        }
        let controls = crate::live::controls(&mut tx).await?;
        let allowed =
            |cap: &str| role.capabilities.iter().any(|c| c == cap) && controls.allows_effect(cap);
        let listen = allowed("meeting.listen");
        let speak = allowed("meeting.speak");
        let options = origin
            .filter(|o| {
                valid_origin(o)
                    && available
                    && (listen || speak)
                    && matches!(item.state.as_str(), "queued" | "waiting")
            })
            .map(|origin| Options {
                origin: origin.to_owned(),
                listen,
                speak,
                transcribe: listen
                    && has_storage
                    && allowed("meeting.transcribe")
                    && controls.allows_source("meeting.audio"),
            });
        let promise_offer = if let Some(v) = visit.as_ref() {
            let offer = v.status == "pending"
                && origin == Some(v.origin.as_str())
                && promise::eligible(&mut tx, actor, v.id).await?;
            offer.then_some(promise::WORDS)
        } else {
            None
        };
        current_human(&mut tx, actor).await?;
        let promise = promise::summary(&mut tx, task, visit.as_ref(), actor).await?;
        if admin && (visit.is_some() || promise.is_some()) {
            log(
                &mut tx,
                actor.id(),
                Some(task),
                "admin.meeting_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(Desk {
            task_id: task,
            seat_id: item.seat_id,
            revision: item.revision,
            worker,
            role_digest,
            options,
            visit,
            promise_offer,
            promise,
        })
    }

    pub async fn authorize_meeting(
        &self,
        actor: &Human,
        task: Uuid,
        input: Authorize,
    ) -> Result<Visit, Error> {
        validate(&input)?;
        let session = actor.session.ok_or(Error::Denied)?;
        let mut tx = self.pool.begin().await?;
        let item = lock_task(&mut tx, task).await?;
        manage(&mut tx, actor, item.team_id).await?;
        if item.seat_id != input.seat_id || item.revision != input.task_revision {
            return Err(Error::Conflict("review the current assignment"));
        }
        let Json(role):Json<openemployee_domain::RolePack>=sqlx::query_scalar(
            "SELECT r.pack FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
             WHERE s.id=$1 AND s.role_digest=$2")
            .bind(item.seat_id).bind(&input.role_digest).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        for (enabled, cap) in [
            (input.listen, "meeting.listen"),
            (input.speak, "meeting.speak"),
            (input.transcript_seconds > 0, "meeting.transcribe"),
        ] {
            if enabled && !role.capabilities.iter().any(|key| key == cap) {
                return Err(Error::Denied);
            }
        }
        sqlx::query(
            "UPDATE meeting_visits SET ended_at=clock_timestamp()
            WHERE seat_id=$1 AND ended_at IS NULL AND expires_at<=clock_timestamp()",
        )
        .bind(item.seat_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO meeting_visits(id,task_id,task_revision,seat_id,principal_id,team_id,
            control_revision,policy_revision,role_digest,approved_by,approving_session,origin,room,
            listen,speak,transcript_seconds,expires_at)
            SELECT $1,$2,$3,s.id,s.principal_id,s.team_id,s.control_revision,s.policy_revision,s.role_digest,
                $5,$6,$7,$8,$9,$10,$11,clock_timestamp()+make_interval(secs=>$12)
            FROM seats s WHERE s.id=$4 ON CONFLICT DO NOTHING RETURNING id")
            .bind(input.id).bind(task).bind(item.revision).bind(item.seat_id)
            .bind(actor.id()).bind(session).bind(&input.origin).bind(&input.room).bind(input.listen)
            .bind(input.speak).bind(input.transcript_seconds).bind(f64::from(input.seconds))
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("visit already recorded or seat occupied"))?;
        let visit = current(&mut tx, input.id, false).await?;
        crate::study::interrupt(&mut tx, item.seat_id).await?;
        log(&mut tx,actor.id(),Some(task),"meeting.authorized",json!({"visit":input.id,
            "listen":input.listen,"speak":input.speak,"transcript_seconds":input.transcript_seconds})).await?;
        tx.commit().await?;
        Ok(visit)
    }

    pub async fn revoke_meeting(&self, actor: &Human, task: Uuid, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let item = lock_task(&mut tx, task).await?;
        manage(&mut tx, actor, item.team_id).await?;
        if !crate::task_evidence::readable(&mut tx, task, actor.id()).await? {
            return Err(Error::NotFound);
        }
        let withdrawn:bool=sqlx::query_scalar(
            "SELECT revoked_at IS NOT NULL FROM meeting_visits
             WHERE id=$1 AND task_id=$2 AND seat_id=$3 AND team_id=$4 AND task_revision=$5 FOR UPDATE")
            .bind(id).bind(task).bind(item.seat_id).bind(item.team_id).bind(item.revision)
            .fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        if withdrawn {
            return Ok(());
        }
        sqlx::query("UPDATE meeting_visits SET revoked_at=clock_timestamp() WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM meeting_transcripts WHERE visit_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            actor.id(),
            Some(task),
            "meeting.revoked",
            json!({"visit":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Only a trusted controller can consume a permit. A crash cannot replay it.
    pub async fn start_meeting(&self, id: Uuid, origin: &str) -> Result<Visit, Error> {
        let mut tx = self.pool.begin().await?;
        let mut visit = current(&mut tx, id, false).await?;
        if visit.origin != origin {
            return Err(Error::Denied);
        }
        visit.started_at=Some(sqlx::query_scalar("UPDATE meeting_visits SET started_at=clock_timestamp()
            WHERE id=$1 AND started_at IS NULL AND expires_at>clock_timestamp() RETURNING started_at")
            .bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?);
        log(
            &mut tx,
            visit.principal_id,
            Some(visit.task_id),
            "meeting.started",
            json!({"visit":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(visit)
    }

    pub async fn check_meeting(&self, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current(&mut tx, id, true).await?;
        sqlx::query(
            "DELETE FROM meeting_transcripts WHERE visit_id=$1 AND expires_at<=clock_timestamp()",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    // A host can disappear without closing its visit. Expired segments are
    // already unreadable; sweep their ciphertext on the regular worker loop.
    pub(crate) async fn expire_meeting_text(&self) -> Result<(), Error> {
        sqlx::query(
            "UPDATE meeting_retention SET withdrawn_at=clock_timestamp()
             WHERE visit_id IN (SELECT visit_id FROM meeting_retention
              WHERE withdrawn_at IS NULL AND expires_at<=statement_timestamp()
              ORDER BY expires_at LIMIT 32 FOR UPDATE SKIP LOCKED)",
        )
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "DELETE FROM meeting_transcripts WHERE id IN
                (SELECT id FROM meeting_transcripts WHERE expires_at<=statement_timestamp()
                 ORDER BY expires_at LIMIT 256 FOR UPDATE SKIP LOCKED)",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn record_meeting_text(
        &self,
        id: Uuid,
        text: &str,
        key: &Keyring,
    ) -> Result<(), Error> {
        self.record_meeting_turn(id, text, None, false, key).await
    }

    pub async fn record_meeting_turn(
        &self,
        id: Uuid,
        text: &str,
        participant: Option<&str>,
        overlap: bool,
        key: &Keyring,
    ) -> Result<(), Error> {
        if text.trim().is_empty() || text.len() > 2000 || text.chars().any(char::is_control) {
            return Err(Error::Invalid("meeting transcript"));
        }
        let mut tx = self.pool.begin().await?;
        let visit = current(&mut tx, id, true).await?;
        if !visit.listen || visit.transcript_seconds == 0 {
            return Err(Error::Denied);
        }
        let segment = Uuid::new_v4();
        let sealed = key.seal_extension("meeting.transcript", segment, text)?;
        evidence::capture(&mut tx, &visit, segment, text, participant, overlap, key).await?;
        // current() locked this visit. Make room for the next turn atomically
        // so a full temporary transcript never terminates a long meeting.
        sqlx::query(
            "DELETE FROM meeting_transcripts WHERE id IN (
                SELECT id FROM meeting_transcripts WHERE visit_id=$1
                ORDER BY created_at DESC,id DESC OFFSET 63
            )",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO meeting_transcripts(id,visit_id,ciphertext,expires_at)
            SELECT $1,id,$3,least(expires_at,clock_timestamp()+make_interval(secs=>transcript_seconds))
            FROM meeting_visits WHERE id=$2 AND expires_at>clock_timestamp() RETURNING id")
            .bind(segment).bind(id).bind(sealed).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn meeting_text(
        &self,
        actor: &Human,
        task: Uuid,
        id: Uuid,
        key: &Keyring,
    ) -> Result<Vec<Segment>, Error> {
        let mut tx = self.pool.begin().await?;
        let team =
            sqlx::query_scalar("SELECT team_id FROM meeting_visits WHERE id=$1 AND task_id=$2")
                .bind(id)
                .bind(task)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        manage(&mut tx, actor, team).await?;
        if !crate::task_evidence::readable(&mut tx, task, actor.id()).await? {
            return Err(Error::Denied);
        }
        let visit = current(&mut tx, id, true).await?;
        if visit.transcript_seconds == 0 {
            return Err(Error::Denied);
        }
        let rows: Vec<(Uuid, DateTime<Utc>, Vec<u8>)> = sqlx::query_as(
            "SELECT id,created_at,ciphertext FROM meeting_transcripts
             WHERE visit_id=$1 AND expires_at>clock_timestamp() ORDER BY created_at,id LIMIT 64",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        let mut segments = Vec::new();
        for (segment, at, data) in rows {
            segments.push(Segment {
                at,
                text: key
                    .open_extension("meeting.transcript", segment, &data)?
                    .to_string(),
            });
        }
        log(
            &mut tx,
            actor.id(),
            Some(task),
            "meeting.transcript_read",
            json!({"visit":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(segments)
    }

    pub async fn end_meeting(&self, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (worker,task):(Uuid,Uuid)=sqlx::query_as("UPDATE meeting_visits SET ended_at=clock_timestamp()
            WHERE id=$1 AND started_at IS NOT NULL AND ended_at IS NULL RETURNING principal_id,task_id")
            .bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        sqlx::query(
            "DELETE FROM meeting_transcripts WHERE visit_id=$1 OR expires_at<=clock_timestamp()",
        )
        .bind(id)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            worker,
            Some(task),
            "meeting.ended",
            json!({"visit":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
