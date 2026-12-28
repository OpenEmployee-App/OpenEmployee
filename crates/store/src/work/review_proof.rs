//! A retained condition must still hold when the executor uses the approval.
use super::{DateTime, Error, Human, Tx, Utc, Uuid};
use openemployee_domain::controls::CompanyControls;

async fn proof(
    tx: &mut Tx<'_>,
    actor: Uuid,
    session: Option<Uuid>,
    approved_at: Option<DateTime<Utc>>,
) -> Result<Option<DateTime<Utc>>, Error> {
    let Some(session) = session else {
        return Ok(None);
    };
    // The installer supplies this fixed contract. Without it, including on
    // an independent Core install, a saved condition cannot be satisfied.
    let installed: bool = sqlx::query_scalar(
        "SELECT to_regprocedure('oe_review_evidence_until(uuid,uuid,timestamp with time zone)') IS NOT NULL",
    )
    .fetch_one(&mut **tx)
    .await?;
    if !installed {
        return Ok(None);
    }
    Ok(
        sqlx::query_scalar("SELECT oe_review_evidence_until($1,$2,$3)")
            .bind(actor)
            .bind(session)
            .bind(approved_at)
            .fetch_one(&mut **tx)
            .await?,
    )
}

pub(super) async fn require(
    tx: &mut Tx<'_>,
    rules: &CompanyControls,
    capability: &str,
    human: &Human,
) -> Result<Option<DateTime<Utc>>, Error> {
    if !rules.requires_proof(capability) {
        return Ok(None);
    }
    proof(tx, human.id, human.session, None)
        .await?
        .map(Some)
        .ok_or(Error::Conflict(
            "open the work page and verify this session before approving",
        ))
}

pub(crate) async fn review_deadline(
    tx: &mut Tx<'_>,
    rules: &CompanyControls,
    capability: &str,
    proposal: Uuid,
    expires_at: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, Error> {
    if !rules.requires_proof(capability) {
        return Ok(Some(expires_at));
    }
    let (actor, session, approved_at) = sqlx::query_as(
        "SELECT actor_id,reviewer_session,created_at FROM approvals WHERE proposal_id=$1 FOR SHARE",
    )
    .bind(proposal)
    .fetch_one(&mut **tx)
    .await?;
    Ok(proof(tx, actor, session, Some(approved_at))
        .await?
        .map(|until| until.min(expires_at)))
}
