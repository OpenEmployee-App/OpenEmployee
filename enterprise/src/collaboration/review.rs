use super::*;

#[derive(Default, Serialize)]
pub(super) struct ReviewStatus {
    pub published: bool,
    gaps: usize,
    approved: usize,
    pending: usize,
    changes_requested: usize,
    unavailable: usize,
    next_expiry: Option<DateTime<Utc>>,
}

impl ReviewStatus {
    pub(super) fn ready(&self) -> bool {
        !self.published && self.approved_now()
    }

    pub(super) fn approved_now(&self) -> bool {
        self.gaps == 0
            && self.approved > 0
            && self.pending == 0
            && self.changes_requested == 0
            && self.unavailable == 0
            && self.next_expiry.is_some_and(|end| end > Utc::now())
    }
}

pub(super) async fn contributed(tx: &mut Tx<'_>, session: Uuid, actor: Uuid) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM oe_interview_history
        WHERE actor_id=$1 AND session_id=$2 AND event IN ('answered','corrected'))",
    )
    .bind(actor)
    .bind(session)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)
}

pub(super) async fn published(tx: &mut Tx<'_>, s: &Session) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM oe_interview_history
        WHERE session_id=$1 AND revision=$2 AND event='published')",
    )
    .bind(s.id)
    .bind(s.revision)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)
}

#[derive(FromRow)]
struct Reviewer {
    participant_id: Uuid,
    expires_at: DateTime<Utc>,
    decision: Option<String>,
    eligible: bool,
    source_bindings: Value,
}

// Recompute from the current invitation and revision, never from the
// most recent 100 history events that happen to be visible in the desk.
pub(super) async fn review_status(
    tx: &mut Tx<'_>,
    s: &Session,
    digest: &str,
) -> Result<ReviewStatus> {
    let mut status = ReviewStatus {
        published: published(tx, s).await?,
        gaps: s
            .state
            .draft
            .as_ref()
            .ok_or(StatusCode::CONFLICT)?
            .gaps
            .len(),
        ..ReviewStatus::default()
    };
    let reviewers=sqlx::query_as::<_,Reviewer>("SELECT i.participant_id,i.expires_at,i.source_bindings,(
        SELECT h.event FROM oe_interview_history h WHERE h.session_id=i.session_id AND h.invitation_id=i.id
        AND h.revision=$2 AND h.role_digest=$3 AND h.actor_id=i.participant_id
        AND h.event IN ('approved','changes_requested') ORDER BY h.seq DESC LIMIT 1) AS decision,
        p.enabled AND p.kind IN ('admin','employee')
        AND i.granted_by=$4 AND i.participant_revision IS NOT DISTINCT FROM p.identity_revision
        AND i.editor_revision IS NOT DISTINCT FROM e.identity_revision AND NOT EXISTS(
            SELECT 1 FROM oe_interview_history h WHERE h.session_id=i.session_id AND h.actor_id=i.participant_id
            AND h.event IN ('answered','corrected')) AS eligible
        FROM oe_interview_invitations i JOIN principals p ON p.id=i.participant_id
        JOIN principals e ON e.id=i.granted_by
        WHERE i.session_id=$1 AND i.permission='reviewer' AND i.revoked_at IS NULL
        AND i.expires_at>clock_timestamp() ORDER BY i.id FOR SHARE OF i,p")
        .bind(s.id).bind(s.revision).bind(digest).bind(s.editor_id)
        .fetch_all(&mut **tx).await.map_err(db)?;
    for r in reviewers {
        status.next_expiry = Some(status.next_expiry.unwrap_or(r.expires_at).min(r.expires_at));
        if !r.eligible || r.participant_id == s.editor_id {
            status.unavailable += 1;
            continue;
        }
        match accessible(tx, s, r.participant_id, Some(&r.source_bindings)).await {
            Ok(_) => match r.decision.as_deref() {
                Some("approved") => status.approved += 1,
                Some("changes_requested") => status.changes_requested += 1,
                _ => status.pending += 1,
            },
            Err(StatusCode::NOT_FOUND) => status.unavailable += 1,
            Err(e) => return Err(e),
        }
    }
    Ok(status)
}
