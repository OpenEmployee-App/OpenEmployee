use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cursor {
    before: Option<i64>,
}

pub(super) async fn list(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(page): Query<Cursor>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    let term = site
        .licenses
        .require_in(&mut tx)
        .await
        .map_err(crate::api::error)?;
    // The journal has its own sequence. Only a limit on the immediately
    // preceding appointment can describe the role that was suspended.
    let mut records: Vec<(i64, Value)> = sqlx::query_as(
        "WITH recent AS MATERIALIZED (
             SELECT seq,at,actor_id,(detail->>'role_id')::uuid AS role_id,
                    (detail->>'subject')::uuid AS subject_id,
                    (detail->>'revision')::bigint AS revision,detail->>'reference' AS reference
             FROM history WHERE event='access_review.emergency_suspended'
               AND ($1::bigint IS NULL OR seq<$1) ORDER BY seq DESC LIMIT 51
         )
         SELECT h.seq,jsonb_build_object(
             'at',h.at,'reference',h.reference,'actor_id',h.actor_id,'actor',actor.name,
             'subject_id',h.subject_id,'subject',subject.name,'role_id',h.role_id,
             'revision',h.revision,'label',coalesce(a.role_label,r.label),
             'prior_limit',a.limit_until,'review_reference',a.reference)
         FROM recent h JOIN principals actor ON actor.id=h.actor_id
         JOIN principals subject ON subject.id=h.subject_id
         LEFT JOIN local_roles r ON r.id=h.role_id AND NOT r.enabled AND r.revision=h.revision+1
         LEFT JOIN oe_access_reviews a ON a.role_id=h.role_id AND a.subject_id=h.subject_id
           AND a.role_revision=h.revision-1 AND a.outcome='limited'
         ORDER BY h.seq DESC",
    )
    .bind(page.before)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    let before = (records.len() > 50).then(|| records[49].0.to_string());
    records.truncate(50);
    let response = json!({
        "items": records.into_iter().map(|r|r.1).collect::<Vec<_>>(), "before":before,
        "checked_at":chrono::Utc::now(), "access_until":term.valid_until,
    });
    finish(
        &site,
        tx,
        actor,
        "admin.access_reviews_inspected",
        json!({}),
    )
    .await?;
    Ok(private_json(response))
}
