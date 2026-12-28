use super::*;
use sqlx::Acquire;

#[cfg(test)]
mod tests;

impl Store {
    /// A second calendar can report a reinstated booking during the remote
    /// availability check. Revalidate the whole local audience at send time.
    pub async fn recheck_calendar_dispatch(
        &self,
        lease: &Lease,
        permit: &LivePermit,
    ) -> Result<(), calendar::Hold> {
        use calendar::Hold;
        if !calendar::scheduling(&permit.effect.capability) {
            return Err(Hold::Authorization);
        }
        self.recheck_job_dispatch(lease, permit)
            .await
            .map_err(|_| Hold::Authorization)?;
        let meeting = calendar::Event::parse(&permit.effect, &permit.connection.provider)
            .ok_or(Hold::Authorization)?;
        let people = std::iter::once(meeting.organizer)
            .chain(meeting.attendees.iter().copied())
            .collect::<Vec<_>>();
        let (current, available): (bool, bool) = sqlx::query_as(
            "WITH expected AS (
               SELECT sha256(convert_to(address,'UTF8')) AS participant,
                      tstzrange($3,$4,'[)') AS occupied
               FROM unnest($2::text[]) AS people(address)
             )
             SELECT EXISTS (
               SELECT FROM commitments c
               JOIN commitment_tasks ct ON ct.commitment_id=c.id
               JOIN seats s ON s.id=c.seat_id AND s.principal_id=c.created_by
               JOIN leases l ON l.task_id=ct.task_id AND l.seat_id=s.id
               JOIN attempts a ON a.id=c.id AND a.seat_id=s.id AND a.generation=l.generation
               JOIN approvals approval ON approval.proposal_id=a.proposal_id
               WHERE c.id=$1 AND c.state='planned' AND c.revision=1 AND c.due_at=$3
                 AND ct.task_id=$5 AND l.generation=$6 AND l.expires_at>clock_timestamp()
                 AND a.outcome='dispatching' AND approval.expires_at>clock_timestamp()
                 AND task_knowledge_current(ct.task_id)
             ), NOT EXISTS (
               SELECT FROM expected e
               WHERE NOT EXISTS (SELECT FROM calendar_participant_slots own
                   WHERE own.attempt_id=$1 AND own.participant=e.participant
                     AND own.occupied=e.occupied AND NOT own.inherited)
                  OR EXISTS (SELECT FROM calendar_participant_slots other
                   WHERE other.inherited AND other.attempt_id<>$1
                     AND other.participant=e.participant AND other.occupied && e.occupied)
             )",
        )
        .bind(permit.id())
        .bind(people)
        .bind(meeting.start.to_utc())
        .bind(meeting.end.to_utc())
        .bind(lease.task_id)
        .bind(lease.generation)
        .fetch_one(self.postgres())
        .await
        .map_err(|_| Hold::Authorization)?;
        if !current {
            return Err(Hold::Authorization);
        }
        if !available {
            return Err(Hold::Availability);
        }
        Ok(())
    }
}

/// Hold the whole audience or none of it. The deferred attempt reference
/// permits a refusal before the journal or a promise is created.
pub(super) async fn reserve(
    tx: &mut Tx<'_>,
    attempt: Uuid,
    meeting: &calendar::Event<'_>,
) -> Result<bool, Error> {
    let people = std::iter::once(meeting.organizer)
        .chain(meeting.attendees.iter().copied())
        .collect::<Vec<_>>();
    let mut savepoint = tx.begin().await?;
    let saved = sqlx::query(
        "WITH requested AS (
           SELECT sha256(convert_to(address,'UTF8')) AS participant,
                  tstzrange($3,$4,'[)') AS occupied
           FROM unnest($2::text[]) AS people(address)
         )
         INSERT INTO calendar_participant_slots(attempt_id,participant,occupied)
         SELECT $1,q.participant,q.occupied FROM requested q
         WHERE NOT EXISTS (SELECT FROM calendar_participant_slots old
             WHERE old.inherited AND old.participant=q.participant AND old.occupied && q.occupied)
         ORDER BY q.participant ON CONFLICT DO NOTHING",
    )
    .bind(attempt)
    .bind(&people)
    .bind(meeting.start.to_utc())
    .bind(meeting.end.to_utc())
    .execute(&mut *savepoint)
    .await?;
    if saved.rows_affected() != people.len() as u64 {
        savepoint.rollback().await?;
        return Ok(false);
    }
    savepoint.commit().await?;
    Ok(true)
}

pub(super) async fn release(tx: &mut Tx<'_>, attempt: Uuid) -> Result<(), Error> {
    sqlx::query("DELETE FROM calendar_participant_slots WHERE attempt_id=$1")
        .bind(attempt)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

// Called only after validating the complete status receipt against the
// original invitation. The original promise is still a human decision.
pub(super) async fn observe(
    tx: &mut Tx<'_>,
    permit: &LivePermit,
    evidence: &Value,
) -> Result<(), Error> {
    let meeting = calendar::Event::parse(permit.effect(), &permit.connection.provider)
        .ok_or(Error::Denied)?;
    let invite = meeting.previous.ok_or(Error::Denied)?.attempt;
    if evidence["status"] == "cancelled" {
        return release(tx, invite).await;
    }
    // An organizer may reinstate a previously cancelled meeting externally.
    // Keep that fact even if a different booking was made in the meantime.
    let people = std::iter::once(meeting.organizer)
        .chain(meeting.attendees.iter().copied())
        .collect::<Vec<_>>();
    sqlx::query(
        "INSERT INTO calendar_participant_slots(attempt_id,participant,occupied,inherited)
         SELECT $1,sha256(convert_to(address,'UTF8')),tstzrange($3,$4,'[)'),true
         FROM unnest($2::text[]) AS people(address)
         WHERE $4>statement_timestamp()
         ON CONFLICT (attempt_id,participant) DO NOTHING",
    )
    .bind(invite)
    .bind(&people)
    .bind(meeting.start.to_utc())
    .bind(meeting.end.to_utc())
    .execute(&mut **tx)
    .await?;
    Ok(())
}
