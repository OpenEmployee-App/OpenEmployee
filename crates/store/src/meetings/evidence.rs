//! The temporary transcript is not an archive. This independent permit is
//! checked before capture and on each search; only bounded, sealed rows are stored.
use super::{current, lock_task, manage, promise};
use crate::{
    Error, Human, Keyring, Store,
    jobs::TaskLock,
    work::{Tx, current_human, log},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

mod decisions;
pub use decisions::{Decision, Select};
#[cfg(test)]
mod tests;

const LIMIT: i64 = 512;
const SCOPE: &str = "meeting.moment";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permission {
    pub task_revision: i64,
    pub seat_id: Uuid,
    pub role_digest: String,
    pub origin: String,
    pub room: String,
    pub seconds: i32,
    pub allow_frames: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub id: Uuid,
    pub task_revision: i64,
    pub caption: String,
    pub grayscale: String,
}

#[derive(Serialize, FromRow)]
pub struct Retention {
    pub visit_id: Uuid,
    pub expires_at: DateTime<Utc>,
    pub allow_frames: bool,
    pub ended: bool,
    pub can_attach: bool,
    pub can_decide: bool,
}

#[derive(Serialize)]
pub struct Overview {
    pub task_id: Uuid,
    pub seat_id: Uuid,
    pub task_revision: i64,
    pub items: Vec<Retention>,
    pub offer: Option<Uuid>,
    pub frames: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub query: String,
    pub after: Option<Uuid>,
}

#[derive(Serialize)]
pub struct Results {
    pub retention: Retention,
    pub items: Vec<Moment>,
    pub next_after: Option<Uuid>,
    pub decision: Option<Decision>,
}

#[derive(Serialize)]
pub struct Moment {
    pub id: Uuid,
    pub captured_at: DateTime<Utc>,
    pub offset_ms: i64,
    pub text: String,
    pub attribution: &'static str,
    pub participant: Option<String>,
    pub grayscale: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    visit: Uuid,
    text: String,
    participant: Option<String>,
    overlap: bool,
    grayscale: Option<String>,
}

async fn reader(tx: &mut Tx<'_>, who: &Human, task: Uuid) -> Result<TaskLock, Error> {
    if who.session.is_none() {
        return Err(Error::Denied);
    }
    let item = lock_task(tx, task).await?;
    manage(tx, who, item.team_id).await?;
    if !crate::task_evidence::readable(tx, task, who.id()).await? {
        return Err(Error::NotFound);
    }
    crate::task_evidence::validate(tx, task).await?;
    Ok(item)
}

async fn role(tx: &mut Tx<'_>, seat: Uuid, frames: bool) -> Result<(), Error> {
    let capable:bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         WHERE s.id=$1 AND r.pack->'capabilities' ?& ARRAY['meeting.listen','meeting.transcribe','meeting.retain']
         AND (NOT $2 OR r.pack->'capabilities' ? 'meeting.frames'))",
    ).bind(seat).bind(frames).fetch_one(&mut **tx).await?;
    let rules = crate::live::controls(tx).await?;
    if !capable
        || !rules.allows_source("meeting.audio")
        || !["meeting.listen", "meeting.transcribe", "meeting.retain"]
            .into_iter()
            .all(|c| rules.allows_effect(c))
        || (frames
            && (!rules.allows_source("meeting.presentation")
                || !rules.allows_effect("meeting.frames")))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

// The approver's identity and team appointment must still exist, even if
// a different current owner is inspecting a completed meeting.
async fn access(
    tx: &mut Tx<'_>,
    who: &Human,
    item: &TaskLock,
    visit: Uuid,
) -> Result<Retention, Error> {
    let row:Retention=sqlx::query_as(
        "SELECT g.visit_id,g.expires_at,g.allow_frames,v.ended_at IS NOT NULL AS ended,
            g.allow_frames AND v.started_at IS NOT NULL AND v.ended_at IS NULL
              AND v.approved_by=$3 AND v.approving_session=$4 AND v.expires_at>clock_timestamp() AS can_attach,
            v.ended_at IS NOT NULL AND r.pack->'capabilities' ? 'meeting.promise'
              AND NOT EXISTS(SELECT FROM meeting_followups f WHERE f.task_id=v.task_id OR f.follow_up=v.task_id)
              AND (EXISTS(SELECT FROM meeting_promises m WHERE m.visit_id=v.id)
                OR NOT EXISTS(SELECT FROM meeting_promises m WHERE m.task_id=v.task_id OR m.follow_up=v.task_id))
              AS can_decide
         FROM meeting_retention g JOIN meeting_visits v ON v.id=g.visit_id AND v.approved_by=g.approved_by
         JOIN principals p ON p.id=g.approved_by AND p.enabled AND p.identity_revision=g.identity_revision
         JOIN seats s ON s.id=v.seat_id AND s.team_id=v.team_id AND s.principal_id=v.principal_id
         JOIN principals worker ON worker.id=s.principal_id AND worker.enabled
         JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         WHERE g.visit_id=$1 AND v.task_id=$2 AND s.id=$5 AND v.revoked_at IS NULL
           AND g.withdrawn_at IS NULL AND g.expires_at>clock_timestamp()
           AND s.role_digest=v.role_digest AND s.policy_revision=v.policy_revision AND s.control_revision=v.control_revision
           AND s.mode IN ('supervised','autonomous') AND NOT s.paused AND NOT s.release_pending
           AND ((p.kind='admin' AND g.assignment_id IS NULL) OR (p.kind='employee' AND EXISTS(
             SELECT FROM memberships m WHERE m.principal_id=p.id AND m.team_id=v.team_id
             AND m.role='owner' AND m.assignment_id=g.assignment_id FOR SHARE)))
           AND task_knowledge_current(v.task_id) AND task_knowledge_readable(v.task_id,v.approved_by)
         FOR SHARE OF v,g,p,worker",
    ).bind(visit).bind(item.id).bind(who.id()).bind(who.session).bind(item.seat_id)
    .fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)?;
    role(tx, item.seat_id, row.allow_frames).await?;
    Ok(row)
}

async fn recheck(tx: &mut Tx<'_>, who: &Human, visit: Uuid) -> Result<(), Error> {
    current_human(tx, who).await?;
    sqlx::query(
        "SELECT FROM meeting_retention WHERE visit_id=$1 AND withdrawn_at IS NULL
         AND expires_at>clock_timestamp()",
    )
    .bind(visit)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    Ok(())
}

impl Store {
    pub async fn retain_meeting(
        &self,
        who: &Human,
        task: Uuid,
        visit: Uuid,
        scope: Permission,
    ) -> Result<Retention, Error> {
        if !(60..=2_592_000).contains(&scope.seconds) {
            return Err(Error::Invalid("meeting evidence lifetime"));
        }
        let mut tx = self.pool.begin().await?;
        let item = reader(&mut tx, who, task).await?;
        if item.revision != scope.task_revision || item.seat_id != scope.seat_id {
            return Err(Error::Conflict("review the current assignment"));
        }
        let pending = current(&mut tx, visit, false).await?;
        if pending.task_id != task
            || pending.room != scope.room
            || pending.origin != scope.origin
            || pending.transcript_seconds == 0
        {
            return Err(Error::Denied);
        }
        role(&mut tx, scope.seat_id, scope.allow_frames).await?;
        sqlx::query(
            "INSERT INTO meeting_retention(visit_id,approved_by,identity_revision,assignment_id,expires_at,allow_frames)
             SELECT v.id,p.id,p.identity_revision,
               CASE WHEN p.kind='admin' THEN NULL ELSE m.assignment_id END,
               clock_timestamp()+make_interval(secs=>$4),$5
             FROM meeting_visits v JOIN principals p ON p.id=v.approved_by
             LEFT JOIN memberships m ON m.principal_id=p.id AND m.team_id=v.team_id AND m.role='owner'
             WHERE v.id=$1 AND p.id=$2 AND v.approving_session=$3 AND v.role_digest=$6
               AND v.started_at IS NULL AND v.expires_at>clock_timestamp()
             ON CONFLICT DO NOTHING RETURNING visit_id"
        ).bind(visit).bind(who.id()).bind(who.session).bind(f64::from(scope.seconds)).bind(scope.allow_frames)
         .bind(&scope.role_digest).fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("review the visit and its retention approval"))?;
        let grant = access(&mut tx, who, &item, visit).await?;
        log(
            &mut tx,
            who.id(),
            Some(task),
            "meeting.retention_approved",
            json!({"visit":visit,"expires_at":grant.expires_at,"allow_frames":scope.allow_frames}),
        )
        .await?;
        recheck(&mut tx, who, visit).await?;
        tx.commit().await?;
        Ok(grant)
    }

    pub async fn withdraw_meeting_evidence(
        &self,
        who: &Human,
        task: Uuid,
        visit: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let item = lock_task(&mut tx, task).await?;
        if who.session.is_none() {
            return Err(Error::Denied);
        }
        manage(&mut tx, who, item.team_id).await?;
        // Erasure must still be possible if the provider or credential key disappeared.
        sqlx::query(
            "UPDATE meeting_retention g SET withdrawn_at=coalesce(g.withdrawn_at,clock_timestamp())
            FROM meeting_visits v WHERE v.id=g.visit_id AND v.id=$1 AND v.task_id=$2
            AND v.team_id=$3 AND v.seat_id=$4 RETURNING g.visit_id",
        )
        .bind(visit)
        .bind(task)
        .bind(item.team_id)
        .bind(item.seat_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        log(
            &mut tx,
            who.id(),
            Some(task),
            "meeting.retention_withdrawn",
            json!({"visit":visit}),
        )
        .await?;
        current_human(&mut tx, who).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn meeting_evidence_list(&self, who: &Human, task: Uuid) -> Result<Overview, Error> {
        let mut tx = self.pool.begin().await?;
        let item = reader(&mut tx, who, task).await?;
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT g.visit_id FROM meeting_retention g JOIN meeting_visits v ON v.id=g.visit_id
            WHERE v.task_id=$1 AND g.withdrawn_at IS NULL AND g.expires_at>clock_timestamp()
            ORDER BY g.approved_at DESC LIMIT 32",
        )
        .bind(task)
        .fetch_all(&mut *tx)
        .await?;
        let mut retained = vec![];
        for id in ids {
            match access(&mut tx, who, &item, id).await {
                Ok(grant) => retained.push(grant),
                Err(Error::NotFound | Error::Denied) => {}
                Err(e) => return Err(e),
            }
        }
        let mut offer:Option<Uuid>=sqlx::query_scalar(
            "SELECT v.id FROM meeting_visits v WHERE v.task_id=$1 AND v.seat_id=$2 AND v.task_revision=$3
             AND v.approved_by=$4 AND v.approving_session=$5 AND v.transcript_seconds>0
             AND v.started_at IS NULL AND v.revoked_at IS NULL AND v.ended_at IS NULL
             AND v.expires_at>clock_timestamp() AND NOT EXISTS(SELECT FROM meeting_retention g WHERE g.visit_id=v.id)"
        ).bind(task).bind(item.seat_id).bind(item.revision).bind(who.id()).bind(who.session)
          .fetch_optional(&mut *tx).await?;
        if offer.is_some() {
            match role(&mut tx, item.seat_id, false).await {
                Ok(()) => {}
                Err(Error::Denied) => offer = None,
                Err(e) => return Err(e),
            }
        }
        let frames = if offer.is_some() {
            match role(&mut tx, item.seat_id, true).await {
                Ok(()) => true,
                Err(Error::Denied) => false,
                Err(e) => return Err(e),
            }
        } else {
            false
        };
        current_human(&mut tx, who).await?;
        tx.commit().await?;
        Ok(Overview {
            task_id: task,
            seat_id: item.seat_id,
            task_revision: item.revision,
            items: retained,
            offer,
            frames,
        })
    }

    pub async fn attach_meeting_frame(
        &self,
        who: &Human,
        task: Uuid,
        visit: Uuid,
        input: Frame,
        key: &Keyring,
    ) -> Result<(), Error> {
        if input.id.is_nil()
            || input.caption.trim().is_empty()
            || input.caption.len() > 512
            || input.caption.chars().any(char::is_control)
            || input.grayscale.len() != 12288
            || !STANDARD
                .decode(&input.grayscale)
                .is_ok_and(|v| v.len() == 9216)
        {
            return Err(Error::Invalid("presentation frame"));
        }
        let mut tx = self.pool.begin().await?;
        let item = reader(&mut tx, who, task).await?;
        let grant = access(&mut tx, who, &item, visit).await?;
        if item.revision != input.task_revision || !grant.can_attach {
            return Err(Error::Denied);
        }
        current(&mut tx, visit, true).await?;
        insert(
            &mut tx,
            input.id,
            Payload {
                visit,
                text: input.caption,
                participant: None,
                overlap: false,
                grayscale: Some(input.grayscale),
            },
            key,
        )
        .await?;
        log(
            &mut tx,
            who.id(),
            Some(task),
            "meeting.frame_added",
            json!({"visit":visit}),
        )
        .await?;
        recheck(&mut tx, who, visit).await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn insert(tx: &mut Tx<'_>, id: Uuid, payload: Payload, key: &Keyring) -> Result<(), Error> {
    let sealed = key.seal_extension(SCOPE, id, &serde_json::to_string(&payload)?)?;
    sqlx::query(
        "INSERT INTO meeting_moments(id,visit_id,ciphertext)
         SELECT $1,g.visit_id,$3 FROM meeting_retention g
         WHERE g.visit_id=$2 AND g.withdrawn_at IS NULL AND g.expires_at>clock_timestamp()
         AND (SELECT count(*) FROM meeting_moments WHERE visit_id=$2)<$4
         ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(id)
    .bind(payload.visit)
    .bind(sealed)
    .bind(LIMIT)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict(
        "meeting moment was already captured, expired, or full",
    ))?;
    Ok(())
}

pub(super) async fn capture(
    tx: &mut Tx<'_>,
    visit: &super::Visit,
    id: Uuid,
    text: &str,
    participant: Option<&str>,
    overlap: bool,
    key: &Keyring,
) -> Result<(), Error> {
    let live: Option<bool> = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM meeting_moments WHERE visit_id=$1)<$2
         FROM meeting_retention WHERE visit_id=$1 AND withdrawn_at IS NULL
         AND expires_at>clock_timestamp() FOR UPDATE",
    )
    .bind(visit.id)
    .bind(LIMIT)
    .fetch_optional(&mut **tx)
    .await?;
    if live != Some(true) {
        return Ok(());
    }
    role(tx, visit.seat_id, false).await?;
    let participant = participant.filter(|sid| {
        sid.starts_with("PA_")
            && (4..=128).contains(&sid.len())
            && sid
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    });
    insert(
        tx,
        id,
        Payload {
            visit: visit.id,
            text: text.to_owned(),
            participant: participant.filter(|_| !overlap).map(str::to_owned),
            overlap,
            grayscale: None,
        },
        key,
    )
    .await
}

impl Store {
    pub async fn search_meeting_moments(
        &self,
        who: &Human,
        task: Uuid,
        visit: Uuid,
        search: Search,
        key: &Keyring,
    ) -> Result<Results, Error> {
        if search.query.len() > 256 || search.query.chars().any(char::is_control) {
            return Err(Error::Invalid("meeting search"));
        }
        let mut tx = self.pool.begin().await?;
        let item = reader(&mut tx, who, task).await?;
        let retention = access(&mut tx, who, &item, visit).await?;
        let terms = search.query.to_lowercase();
        let mut items = vec![];
        let mut next_after = None;
        // At most 512 small records per visit. No plaintext search index,
        // operation logs, query parameters, external embeddings or public URLs.
        let rows:Vec<(Uuid,DateTime<Utc>,i64,Vec<u8>)>=sqlx::query_as(
            "SELECT m.id,m.captured_at,greatest(0,floor(extract(epoch FROM m.captured_at-v.started_at)*1000))::bigint,m.ciphertext
             FROM meeting_moments m JOIN meeting_visits v ON v.id=m.visit_id
             WHERE m.visit_id=$1 AND ($2::uuid IS NULL OR (m.captured_at,m.id)>(
               SELECT a.captured_at,a.id FROM meeting_moments a WHERE a.visit_id=$1 AND a.id=$2))
             ORDER BY m.captured_at,m.id LIMIT $3",
        ).bind(visit).bind(search.after).bind(LIMIT).fetch_all(&mut *tx).await?;
        for (id, captured_at, offset_ms, sealed) in rows {
            let p: Payload = serde_json::from_str(&key.open_extension(SCOPE, id, &sealed)?)?;
            if p.visit != visit || (p.grayscale.is_some() && !retention.allow_frames) {
                return Err(Error::Denied);
            }
            let text = p.text.to_lowercase();
            if !terms.split_whitespace().all(|t| text.contains(t)) {
                continue;
            }
            if items.len() == 20 {
                next_after = items.last().map(|m: &Moment| m.id);
                break;
            }
            let attribution = if p.grayscale.is_some() {
                "presentation"
            } else if p.overlap {
                "overlap"
            } else if p.participant.is_some() {
                "microphone"
            } else {
                "unknown"
            };
            items.push(Moment {
                id,
                captured_at,
                offset_ms,
                text: p.text,
                participant: p.participant,
                attribution,
                grayscale: p.grayscale,
            });
        }
        let decision = decisions::summary(&mut tx, who, &item, visit).await?;
        log(
            &mut tx,
            who.id(),
            Some(task),
            "meeting.evidence_read",
            json!({"visit":visit}),
        )
        .await?;
        recheck(&mut tx, who, visit).await?;
        tx.commit().await?;
        Ok(Results {
            retention,
            items,
            next_after,
            decision,
        })
    }
}
