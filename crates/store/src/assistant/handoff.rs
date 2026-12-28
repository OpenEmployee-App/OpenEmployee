use super::*;
use crate::{TaskView, work::log};
use serde_json::json;

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Destination {
    Worker,
    HumanReview,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftSelection {
    pub excerpt: String,
    pub correction: Option<String>,
}

fn valid_line(text: &str) -> bool {
    text.trim() == text && (1..=1000).contains(&text.len()) && !text.chars().any(char::is_control)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    pub request_id: Uuid,
    pub expected_revision: i64,
    pub seat: Uuid,
    pub destination: Destination,
    pub title: String,
    pub outcome: Option<String>,
    pub deadline: Option<DateTime<Utc>>,
    pub draft: Option<DraftSelection>,
    pub share: bool,
}

impl Store {
    pub async fn assistant_handoff(
        &self,
        actor: &Human,
        id: Uuid,
        req: Handoff,
        key: Option<&Keyring>,
    ) -> Result<TaskView, Error> {
        if !req.share
            || req.request_id.is_nil()
            || req.seat.is_nil()
            || req.title.trim() != req.title
            || !(1..=200).contains(&req.title.len())
            || req.title.chars().any(char::is_control)
            || req.outcome.as_deref().is_some_and(|text| !valid_line(text))
            || req.draft.as_ref().is_some_and(|draft| {
                !valid_line(&draft.excerpt)
                    || draft
                        .correction
                        .as_deref()
                        .is_some_and(|text| !valid_line(text))
            })
        {
            return Err(Error::Invalid("assistant handoff"));
        }
        let mut tx = self.pool.begin().await?;
        // Even a title-only assignment must let the owner forget the thread
        // while the destination is busy. Check the live thread after the wait;
        // intake checks the current requester grant again before submission.
        let destination = sqlx::query(
            "SELECT 1 FROM seats s JOIN assistant_threads a ON a.id=$1
             JOIN principals p ON p.id=a.owner_id AND p.enabled
             WHERE a.owner_id=$2 AND a.expires_at>clock_timestamp() AND s.id=$3
               AND (p.kind='admin' OR s.company_requests OR seat_request_granted(s.id,p.id))
             FOR SHARE OF s",
        )
        .bind(id)
        .bind(actor.id())
        .bind(req.seat)
        .fetch_optional(&mut *tx)
        .await?;
        let thread = locked(&mut tx, actor, id).await?;
        destination.ok_or(Error::Denied)?;
        if thread.revision == 0 || thread.revision != req.expected_revision {
            return Err(Error::Conflict(
                "review the current conversation before sharing",
            ));
        }
        // The revision advances only when the reply is saved. A second tab
        // must not submit new work against a turn that's being superseded.
        // A retry of an already committed task is still safe to look up.
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM assistant_turns
                WHERE thread_id=$1 AND ciphertext IS NULL
                  AND opened_at>clock_timestamp()-interval '2 minutes')
             AND NOT EXISTS(SELECT 1 FROM assistant_handoffs
                WHERE thread_id=$1 AND request_id=$2)",
        )
        .bind(id)
        .bind(req.request_id)
        .fetch_one(&mut *tx)
        .await?
        {
            return Err(Error::Conflict(
                "Wait for the reply and review the conversation before sharing.",
            ));
        }
        let sources = dependencies(&mut tx, actor, id, None).await?;
        let review = req.destination == Destination::HumanReview;
        let title = if review {
            format!("Human review: {}", req.title)
        } else {
            req.title.clone()
        };
        let intake_key = format!("assistant-{}-{}", id.simple(), req.request_id.simple());
        // Keep the original title-only fingerprint. Optional terms are the
        // requester's instructions, not a commitment made by the worker.
        let mut request = req.title;
        if let Some(draft) = &req.draft {
            // A task can outlive this thread. No part of a sourced answer
            // may become ordinary task text, even if the user edits it.
            if thread.collection_id.is_some() || !sources.is_empty() {
                return Err(Error::Denied);
            }
            let latest = history(&mut tx, &thread, key.ok_or(Error::Denied)?)
                .await?
                .pop();
            if !matches!(latest.map(|turn| turn.reply),
                Some(Reply::Draft { text }) if text.contains(&draft.excerpt))
            {
                return Err(Error::Invalid("select text from the latest private draft"));
            }
            request.push_str("\nReviewed draft text: ");
            request.push_str(draft.correction.as_deref().unwrap_or(&draft.excerpt));
        }
        if let Some(outcome) = req.outcome {
            request.push_str("\nRequested outcome: ");
            request.push_str(&outcome);
        }
        if let Some(deadline) = req.deadline {
            request.push_str("\nRequested deadline: ");
            request.push_str(&deadline.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true));
        }
        let (mut task, created) = Self::submit_in(
            &mut tx,
            actor,
            req.seat,
            &title,
            json!({"request":request,"human_review":review}),
            &intake_key,
        )
        .await?;
        if created {
            if review {
                // Return the same saved hold that a retry or the task list sees.
                (task.state, task.updated_at) = sqlx::query_as(
                    "UPDATE tasks SET state='waiting',updated_at=clock_timestamp()
                     WHERE id=$1 RETURNING state,updated_at",
                )
                .bind(task.id)
                .fetch_one(&mut *tx)
                .await?;
                log(
                    &mut tx,
                    actor.id(),
                    Some(task.id),
                    "task.human_review_requested",
                    json!({}),
                )
                .await?;
            }
            sqlx::query(
                "INSERT INTO assistant_handoffs(thread_id,request_id,task_id) VALUES($1,$2,$3)",
            )
            .bind(id)
            .bind(req.request_id)
            .bind(task.id)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query("SELECT 1 FROM assistant_handoffs WHERE thread_id=$1 AND request_id=$2 AND task_id=$3")
                .bind(id).bind(req.request_id).bind(task.id).fetch_optional(&mut *tx).await?
                .ok_or(Error::Conflict("handoff id already used"))?;
        }
        // Intake may have waited for the seat or another submission. The
        // original source proofs, session or thread can expire meanwhile.
        locked(&mut tx, actor, id).await?;
        dependencies(&mut tx, actor, id, None).await?;
        // A requester grant can change while intake waits for the seat.
        // A retry must not redirect an excerpt to a new task owner.
        if req.draft.is_some() {
            sqlx::query(
                "SELECT 1 FROM tasks t JOIN seats s ON s.id=t.seat_id
                 JOIN principals worker ON worker.id=s.principal_id AND worker.enabled
                 JOIN principals sender ON sender.id=t.requester_id AND sender.enabled
                 WHERE t.id=$1 AND t.requester_id=$2 AND t.seat_id=$3
                   AND (sender.kind='admin' OR s.company_requests OR seat_request_granted(s.id,sender.id))
                 FOR SHARE OF t,s,worker",
            )
            .bind(task.id)
            .bind(actor.id())
            .bind(req.seat)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Denied)?;
        }
        // Lock waits can outlast the deadline. A later exact retry may
        // recover a saved task, but cannot create a new overdue assignment.
        if created
            && let Some(deadline) = req.deadline
            && !sqlx::query_scalar::<_, bool>("SELECT $1::timestamptz > clock_timestamp()")
                .bind(deadline)
                .fetch_one(&mut *tx)
                .await?
        {
            return Err(Error::Invalid("requested deadline must be in the future"));
        }
        thread.commit_live(tx).await?;
        Ok(task)
    }

    pub async fn assistant_handoffs(
        &self,
        actor: &Human,
        id: Uuid,
    ) -> Result<Vec<TaskView>, Error> {
        let mut tx = self.pool.begin().await?;
        let thread = locked(&mut tx, actor, id).await?;
        dependencies(&mut tx, actor, id, None).await?;
        let items = sqlx::query_as(
            "SELECT t.id,t.seat_id,t.title,t.state,t.revision,t.created_at,t.updated_at
            FROM assistant_handoffs a JOIN tasks t ON t.id=a.task_id AND t.requester_id=$2
            WHERE a.thread_id=$1 ORDER BY a.created_at DESC LIMIT 50",
        )
        .bind(id)
        .bind(actor.id())
        .fetch_all(&mut *tx)
        .await?;
        thread.commit_live(tx).await?;
        Ok(items)
    }
}
