use super::*;

/// This is a decision to prepare one written follow-up, never to send it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Select {
    pub task_revision: i64,
    pub seat_id: Uuid,
    pub moment_id: Uuid,
    pub prepare_written_update: bool,
}

#[derive(Serialize, FromRow)]
pub struct Decision {
    pub moment_id: Uuid,
    pub accepted_by: Uuid,
    pub accepted_at: DateTime<Utc>,
    pub owner_seat: Uuid,
    pub commitment_id: Uuid,
    pub due_at: DateTime<Utc>,
    pub commitment_state: String,
    pub follow_up: Uuid,
    pub follow_up_state: String,
    pub reviewed_by: Option<Uuid>,
    pub receipts: serde_json::Value,
    pub verified_outcome: bool,
}

pub(super) async fn summary(
    tx: &mut Tx<'_>,
    who: &Human,
    item: &TaskLock,
    visit: Uuid,
) -> Result<Option<Decision>, Error> {
    // The API exposes identifiers and status only. A result isn't verified
    // merely because the host submitted audio or a connector returned a 2xx.
    let row: Option<Decision> = sqlx::query_as(
        "SELECT d.moment_id,d.accepted_by,d.accepted_at,c.seat_id AS owner_seat,c.id AS commitment_id,
            c.due_at,c.state AS commitment_state,t.id AS follow_up,t.state AS follow_up_state,
            o.reviewed_by,
            coalesce((SELECT jsonb_agg(jsonb_build_object('action_id',p.id,'receipt_id',r.attempt_id,
                'capability',p.effect->>'capability','recorded_at',r.recorded_at) ORDER BY r.recorded_at)
              FROM proposals p JOIN attempts a ON a.proposal_id=p.id JOIN receipts r ON r.attempt_id=a.id
              WHERE p.task_id=t.id AND p.state='verified' AND a.outcome='verified' AND a.seat_id=t.seat_id
                AND r.verified AND r.attempt_id=ANY(o.evidence)),'[]') AS receipts,
            EXISTS(SELECT FROM meeting_verified_followups vf WHERE vf.follow_up=t.id) AS verified_outcome
         FROM meeting_decisions d JOIN meeting_followups f ON f.task_id=d.task_id
         JOIN commitments c ON c.id=f.commitment_id JOIN tasks t ON t.id=f.follow_up AND t.parent_id=f.task_id
         LEFT JOIN task_outcomes o ON o.task_id=t.id
         WHERE d.task_id=$1 AND d.visit_id=$2 AND c.seat_id=$3 AND t.seat_id=$3
           AND task_knowledge_current(t.id) AND task_knowledge_readable(t.id,$4)
         FOR SHARE OF c,t",
    ).bind(item.id).bind(visit).bind(item.seat_id).bind(who.id()).fetch_optional(&mut **tx).await?;
    if let Some(d) = &row
        && !crate::task_evidence::readable(tx, d.follow_up, who.id()).await?
    {
        return Ok(None);
    }
    Ok(row)
}

impl Store {
    pub async fn accept_meeting_decision(
        &self,
        who: &Human,
        task: Uuid,
        visit: Uuid,
        selection: Select,
        key: &Keyring,
    ) -> Result<Decision, Error> {
        let mut tx = self.pool.begin().await?;
        let item = reader(&mut tx, who, task).await?;
        let retention = access(&mut tx, who, &item, visit).await?;
        if !selection.prepare_written_update
            || selection.seat_id != item.seat_id
            || item.revision != selection.task_revision
            || !retention.ended
            || !crate::live::controls(&mut tx)
                .await?
                .allows_effect("meeting.promise")
        {
            return Err(Error::Denied);
        }
        let sealed: Vec<u8> = sqlx::query_scalar(
            "SELECT ciphertext FROM meeting_moments WHERE id=$1 AND visit_id=$2 FOR SHARE",
        )
        .bind(selection.moment_id)
        .bind(visit)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let source: Payload =
            serde_json::from_str(&key.open_extension(SCOPE, selection.moment_id, &sealed)?)?;
        if source.visit != visit || (source.grayscale.is_some() && !retention.allow_frames) {
            return Err(Error::Denied);
        }
        if let Some(existing) = summary(&mut tx, who, &item, visit).await? {
            if existing.moment_id != selection.moment_id || existing.accepted_by != who.id() {
                return Err(Error::Conflict("another meeting decision already exists"));
            }
            recheck(&mut tx, who, visit).await?;
            tx.commit().await?;
            return Ok(existing);
        }
        if !retention.can_decide
            || !matches!(item.state.as_str(), "queued" | "waiting" | "done")
            || crate::collaboration::unresolved(&mut tx, item.id).await?
        {
            return Err(Error::Conflict(
                "review this meeting's follow-up before accepting another",
            ));
        }
        let existing: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT m.commitment_id,m.follow_up FROM meeting_promises m
             JOIN commitments c ON c.id=m.commitment_id JOIN tasks t ON t.id=m.follow_up
             WHERE m.visit_id=$1 AND m.task_id=$2 AND c.seat_id=$3 AND t.seat_id=$3
               AND c.state IN ('planned','communicated') AND t.parent_id=$2 FOR SHARE OF c,t",
        )
        .bind(visit)
        .bind(task)
        .bind(item.seat_id)
        .fetch_optional(&mut *tx)
        .await?;
        let (commitment, follow_up) = if let Some(pair) = existing {
            pair
        } else {
            if !sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT FROM seats s JOIN principals p ON p.id=$1 WHERE s.id=$2
                  AND (p.kind='admin' OR s.company_requests OR seat_request_granted(s.id,p.id))
                  AND NOT EXISTS(SELECT FROM meeting_promises m WHERE m.task_id=$3 OR m.follow_up=$3)
                  AND NOT EXISTS(SELECT FROM meeting_followups f WHERE f.task_id=$3 OR f.follow_up=$3)
                  AND NOT EXISTS(SELECT FROM current_queue_members m WHERE m.seat_id=s.id AND m.max_open<=
                   (SELECT count(*) FROM tasks t WHERE t.seat_id=s.id AND t.state NOT IN ('done','closed','canceled'))))"
            ).bind(who.id()).bind(item.seat_id).bind(task).fetch_one(&mut *tx).await? {
                return Err(Error::Denied);
            }
            let (commitment, child, due) =
                promise::assign(&mut tx, who, item.seat_id, task).await?;
            log(
                &mut tx,
                who.id(),
                Some(task),
                "commitment.recorded",
                json!({"id":commitment,"due_at":due,"follow_up":child}),
            )
            .await?;
            (commitment, child)
        };
        sqlx::query(
            "INSERT INTO meeting_followups(task_id,commitment_id,follow_up) VALUES($1,$2,$3)",
        )
        .bind(task)
        .bind(commitment)
        .bind(follow_up)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO meeting_decisions(visit_id,moment_id,task_id,accepted_by) VALUES($1,$2,$3,$4)")
            .bind(visit).bind(selection.moment_id).bind(task).bind(who.id()).execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id(),
            Some(task),
            "meeting.decision_accepted",
            json!({"commitment":commitment,"follow_up":follow_up}),
        )
        .await?;
        let result = summary(&mut tx, who, &item, visit)
            .await?
            .ok_or(Error::Denied)?;
        recheck(&mut tx, who, visit).await?;
        tx.commit().await?;
        Ok(result)
    }
}
