//! An exact published revision is independent of its private notification.
use crate::{
    ArtifactRevision, Error, Human, Store,
    artifacts::{load, require_file_review},
    jobs::{TaskLock, lock_task},
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub revision_id: Uuid,
    pub sha256: String,
    pub approval_digest: String,
}

#[derive(Debug, Serialize, Deserialize, FromRow)]
pub struct SharedFile {
    pub id: Uuid,
    pub label: String,
    pub sha256: String,
    pub byte_count: i64,
    pub expires_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notification: Option<String>,
}

#[derive(FromRow)]
struct Target {
    provider: String,
    desk_url: String,
    binding: Value,
}

// Never infer a destination from a filename, model reply or current browser.
async fn target(tx: &mut Tx<'_>, task: &TaskLock) -> Result<Option<Target>, Error> {
    if !crate::live::controls(tx)
        .await?
        .allows_effect("chat.result.deliver")
    {
        return Ok(None);
    }
    Ok(sqlx::query_as(
        "SELECT r.provider,h.desk_url,
          jsonb_build_array(r.connection_id,r.external_actor,r.channel,r.thread_id,a.realm,
                            h.revision,h.desk_url,c.endpoint,d.sender_id,d.chat_id) binding
         FROM task_reply_routes r JOIN connections c ON c.id=r.connection_id AND c.provider=r.provider
         JOIN chat_actor_directory a ON a.connection_id=c.id AND a.provider=r.provider
           AND a.external_actor=r.external_actor AND a.employee_id=$2
         JOIN chat_card_settings h ON h.connection_id=c.id
         LEFT JOIN teams_result_routes d ON d.connection_id=c.id AND d.object_id::text=r.external_actor
         WHERE r.task_id=$1 AND r.withdrawn_at IS NULL AND c.enabled AND c.secret IS NOT NULL
           AND (c.team_id IS NULL OR c.team_id=$3)
           AND ((r.provider='teams' AND d.chat_id IS NOT NULL) OR
                (r.provider='slack' AND EXISTS(SELECT FROM slack_ingress i
                    WHERE i.connection_id=c.id AND i.deliver_results)))",
    ).bind(task.id).bind(task.requester_id).bind(task.team_id).fetch_optional(&mut **tx).await?)
}

struct Offer {
    file: ArtifactRevision,
    recipient: String,
    target: Option<Target>,
    digest: String,
}

impl Offer {
    fn destination(&self) -> &str {
        self.target.as_ref().map_or("desk", |t| t.provider.as_str())
    }
}

async fn offer(tx: &mut Tx<'_>, task: &TaskLock, reviewer: Uuid, id: Uuid) -> Result<Offer, Error> {
    let file = load(tx, id).await?;
    if file.task_id != task.id
        || file.audience != "requester"
        || !crate::task_evidence::readable(tx, task.id, reviewer).await?
        || !crate::task_evidence::readable(tx, task.id, task.requester_id).await?
    {
        return Err(Error::NotFound);
    }
    let recipient: String = sqlx::query_scalar(
        "SELECT name FROM principals WHERE id=$1 AND enabled AND kind IN ('employee','admin')",
    )
    .bind(task.requester_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let target = target(tx, task).await?;
    let digest = sha256(&canonical_json(&json!([
        "result-file-v1",
        task.id,
        task.revision,
        task.seat_id,
        task.requester_id,
        recipient,
        reviewer,
        file.id,
        file.sha256,
        file.label,
        file.byte_count,
        file.expires_at,
        target.as_ref().map(|t| (&t.provider, &t.binding)),
    ])));
    Ok(Offer {
        file,
        recipient,
        target,
        digest,
    })
}

impl Store {
    pub async fn preview_result_file(
        &self,
        human: &Human,
        task: Uuid,
        id: Uuid,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if item.state!="waiting" || !sqlx::query_scalar::<_,bool>(
            "SELECT EXISTS(SELECT FROM task_outcomes WHERE task_id=$1 AND revision=$2 AND reviewed_by IS NULL)"
        ).bind(task).bind(item.revision).fetch_one(&mut *tx).await? {
            return Err(Error::NotFound);
        }
        require_file_review(&mut tx, human, item.team_id).await?;
        if !crate::live::reply_access(&mut tx, task, item.seat_id, true).await? {
            return Err(Error::NotFound);
        }
        let view = offer(&mut tx, &item, human.id(), id).await?;
        log(
            &mut tx,
            human.id(),
            Some(task),
            "artifact.result_inspected",
            json!({"revision_id":id}),
        )
        .await?;
        if !crate::live::reply_access(&mut tx, task, item.seat_id, true).await?
            || offer(&mut tx, &item, human.id(), id).await?.digest != view.digest
        {
            return Err(Error::NotFound);
        }
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(
            json!({"task_id":task,"revision":item.revision,"revision_id":id,
            "recipient": view.recipient,"destination":view.destination(),
            "desk_url":view.target.as_ref().map(|t| &t.desk_url),
            "label":view.file.label,"byte_count":view.file.byte_count,
            "sha256":view.file.sha256,"expires_at":view.file.expires_at,
            "approval_digest":view.digest}),
        )
    }
}

pub(crate) async fn record(
    tx: &mut Tx<'_>,
    human: &Human,
    task: &TaskLock,
    selection: &Selection,
) -> Result<(), Error> {
    sqlx::query("SELECT id FROM artifact_revisions WHERE id=$1 FOR SHARE")
        .bind(selection.revision_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
    let view = offer(tx, task, human.id(), selection.revision_id).await?;
    if view.digest != selection.approval_digest || selection.sha256 != view.file.sha256 {
        return Err(Error::Conflict(
            "The file, recipient or delivery route changed. Review it again.",
        ));
    }
    let destination = view.destination();
    sqlx::query(
        "INSERT INTO reviewed_result_files(task_id,task_revision,revision_id,sha256,
        requester_id,reviewer_id,destination,approval_digest) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(task.id)
    .bind(task.revision)
    .bind(view.file.id)
    .bind(&view.file.sha256)
    .bind(task.requester_id)
    .bind(human.id())
    .bind(destination)
    .bind(&view.digest)
    .execute(&mut **tx)
    .await?;
    match destination {
        "slack" => crate::slack_delivery::enqueue(tx, task.id, task.revision).await?,
        "teams" => crate::teams_delivery::enqueue(tx, task.id, task.revision).await?,
        _ => {}
    }
    log(
        tx,
        human.id(),
        Some(task.id),
        "artifact.result_selected",
        json!({
            "revision_id":view.file.id,"sha256":view.file.sha256,"requester_id":task.requester_id,
            "destination":destination,"task_revision":task.revision,
        }),
    )
    .await?;
    require_file_review(tx, human, task.team_id).await?;
    let final_view = offer(tx, task, human.id(), selection.revision_id).await?;
    if final_view.digest != view.digest {
        return Err(Error::Conflict("The approved delivery changed."));
    }
    Ok(())
}

// The queued message is only a sign-in link. It never carries the file,
// its name, the reviewer's report or an independently usable access token.
pub(crate) async fn notice(
    tx: &mut Tx<'_>,
    task: Uuid,
    provider: &str,
) -> Result<Option<String>, Error> {
    let Some((id,reviewer,digest))=sqlx::query_as::<_,(Uuid,Uuid,String)>(
        "SELECT f.revision_id,f.reviewer_id,f.approval_digest
         FROM reviewed_result_files f JOIN tasks t ON t.id=f.task_id AND t.revision=f.task_revision
         JOIN task_outcomes o ON o.task_id=t.id AND o.revision=t.revision
         JOIN seats s ON s.id=t.seat_id JOIN principals p ON p.id=s.principal_id
         WHERE t.id=$1 AND f.destination=$2 AND t.requester_id=f.requester_id AND t.state='done'
           AND p.enabled AND NOT s.paused AND o.reviewed_by=f.reviewer_id AND o.shared_result IS NULL"
    ).bind(task).bind(provider).fetch_optional(&mut **tx).await? else {return Ok(None)};
    let item = sqlx::query_as::<_, TaskLock>(
        "SELECT t.id,t.seat_id,s.team_id,t.requester_id,t.revision,t.state
         FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?;
    let active = match offer(tx, &item, reviewer, id).await {
        Ok(value) => value,
        Err(Error::NotFound | Error::Denied | Error::Conflict(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(approved) = active
        .target
        .filter(|t| t.provider == provider && active.digest == digest)
    else {
        return Ok(None);
    };
    Ok(Some(format!(
        "A reviewed file is available. Sign in to view it: {}?task={task}",
        approved.desk_url
    )))
}

pub(crate) async fn shared_file(
    tx: &mut Tx<'_>,
    task: Uuid,
    viewer: Uuid,
    reviewer: bool,
) -> Result<Option<SharedFile>, Error> {
    Ok(sqlx::query_as(
        "SELECT r.id,a.label,r.sha256,r.byte_count,r.expires_at,
          CASE WHEN $3 THEN f.destination END AS destination,
          CASE WHEN $3 THEN COALESCE(sd.state,td.state) END AS notification
         FROM reviewed_result_files f
         JOIN tasks t ON t.id=f.task_id AND t.revision=f.task_revision AND t.requester_id=f.requester_id
         JOIN task_outcomes o ON o.task_id=t.id AND o.revision=t.revision AND o.reviewed_by=f.reviewer_id
         JOIN artifact_revisions r ON r.id=f.revision_id AND r.sha256=f.sha256
         JOIN artifacts a ON a.id=r.artifact_id AND a.task_id=t.id
         LEFT JOIN slack_deliveries sd ON sd.task_id=t.id AND sd.revision=t.revision AND f.destination='slack'
         LEFT JOIN teams_deliveries td ON td.task_id=t.id AND td.revision=t.revision AND f.destination='teams'
         WHERE t.id=$1 AND t.state='done' AND ($3 OR t.requester_id=$2) AND r.audience='requester'
         AND r.expires_at>clock_timestamp() AND task_knowledge_readable(t.id,$2)"
    ).bind(task).bind(viewer).bind(reviewer).fetch_optional(&mut **tx).await?)
}
