//! A lost reply can be checked by its original reviewer, without a history grant.
use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Direct,
    GroupRole,
    GroupRequest,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    id: Uuid,
    kind: Kind,
    decision: String,
    reference: String,
}

pub(super) async fn check(
    State(site): State<Official>,
    headers: HeaderMap,
    Json(input): Json<Receipt>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = reviewer(&site, &headers).await?;
    reference(&input.reference)?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let outcome = match input.decision.as_str() {
        "keep" => "kept",
        "limit" => "limited",
        "suspend" => "suspended",
        "remove" => "removed",
        _ => return Err(StatusCode::UNPROCESSABLE_ENTITY),
    };
    // A successful removal no longer has a current grant. Match only the
    // committed appointment and acting reviewer; do not infer success from
    // the current grant, a missing inbox item or an owner's withdrawal.
    macro_rules! receipt_query {
        ($table:literal) => {
            concat!("SELECT r.deadline,r.stream_epoch FROM ", $table, " r
         JOIN principals p ON p.id=r.reviewer_id AND p.identity_revision=r.reviewer_revision
         JOIN local_passkey_accounts k ON k.principal_id=p.id AND k.revision=r.account_revision
         JOIN oe_audit_retention t ON t.singleton AND NOT t.review_required AND t.stream_epoch=r.stream_epoch
         WHERE r.id=$1 AND r.reviewer_id=$2 AND r.decided_by=$2
           AND r.outcome=$3 AND r.evidence COLLATE \"C\"=$4
           AND r.license_id=$5 AND r.license_revision=$6 AND r.deadline>clock_timestamp()")
        };
    }
    let query = match input.kind {
        Kind::Direct => receipt_query!("oe_access_reviews"),
        Kind::GroupRole => receipt_query!("oe_group_role_reviews"),
        Kind::GroupRequest => receipt_query!("oe_group_request_reviews"),
    };
    let (deadline, epoch): (chrono::DateTime<chrono::Utc>, Uuid) = sqlx::query_as(query)
        .bind(input.id)
        .bind(actor.id)
        .bind(outcome)
        .bind(input.reference)
        .bind(term.license_id)
        .bind(i64::from(term.revision))
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or(MISSING)?;
    record_decision(
        &site,
        &mut tx,
        &actor,
        &term,
        "access_review.inspected",
        json!({}),
    )
    .await?;
    // A delayed audit write must not extend the right to confirm a vote.
    sqlx::query(
        "SELECT 1 FROM oe_audit_retention WHERE singleton AND NOT review_required
                 AND stream_epoch=$1 AND $2::timestamptz>clock_timestamp()",
    )
    .bind(epoch)
    .bind(deadline)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(MISSING)?;
    tx.commit().await.map_err(db)?;
    Ok(private_json(json!({"confirmed":true})))
}
