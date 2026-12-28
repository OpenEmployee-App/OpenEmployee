//! Repeats revalidate the whole original campaign. They never change a grant.
use super::*;
use chrono::{DateTime, Utc};

pub(super) async fn record(
    tx: &mut Tx<'_>,
    series: Uuid,
    plan: &cycles::Repeat,
    end: DateTime<Utc>,
) -> Result<bool> {
    let inserted = sqlx::query(
        "WITH template AS (
           SELECT (array_agg(id ORDER BY seq))[1] AS anchor,count(*) AS items,min(starts_at) AS starts,
                  min(deadline) AS first_end,min(opened_at) AS recorded
           FROM oe_group_request_reviews WHERE campaign_id=$1
         )
         INSERT INTO oe_group_review_cycles(id,series_id,anchor,cycle_no,item_count,scheduled_for,
             deadline,company_revision,state,recorded_at)
         SELECT CASE WHEN n=1 THEN $1 ELSE gen_random_uuid() END,$1,anchor,n,items,starts+d,
             least(first_end+d,$4),coalesce((SELECT max(revision) FROM company_control_versions),0),
             CASE WHEN n=1 THEN 'opened' ELSE 'scheduled' END,CASE WHEN n=1 THEN recorded END
         FROM template CROSS JOIN generate_series(1,$2::int) n
         CROSS JOIN LATERAL (SELECT make_interval(hours=>(n-1)*$3::int*24) AS d) delta
         WHERE starts+d<$4",
    ).bind(series).bind(plan.cycles).bind(plan.every_days).bind(end)
        .execute(&mut **tx).await.map_err(db)?;
    if inserted.rows_affected() != plan.cycles as u64 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO oe_group_review_policies(series_id,seat_id,team_id,worker_id,worker_revision,policy_revision)
         SELECT $1,s.id,s.team_id,p.id,p.identity_revision,s.policy_revision
         FROM seats s JOIN principals p ON p.id=s.principal_id
         WHERE s.id IN (SELECT seat_id FROM oe_group_request_reviews WHERE campaign_id=$1)"
    ).bind(series).execute(&mut **tx).await.map_err(db)?;
    Ok(true)
}

pub(in crate::api::access_reviews) async fn details(tx: &mut Tx<'_>, id: Uuid) -> Result<Value> {
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',c.id,'cycle',c.cycle_no,'scheduled_for',c.scheduled_for,
            'deadline',c.deadline,'state',c.state,'reason',c.reason,'recorded_at',c.recorded_at,
            'stopped_by',c.stopped_by,'evidence',c.evidence)
         FROM oe_group_review_cycles related JOIN oe_group_review_cycles c USING(series_id)
         WHERE related.id=$1 ORDER BY c.cycle_no",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    Ok(json!(rows))
}

pub(super) async fn stop_after(tx: &mut Tx<'_>, campaign: Uuid, review: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE oe_group_review_cycles c SET recorded_at=clock_timestamp(),
            state=CASE WHEN a.outcome='removed' THEN 'blocked' ELSE 'stopped' END,
            reason=CASE WHEN a.outcome='removed' THEN 'route_removed' END,
            stopped_by=CASE WHEN a.outcome='withdrawn' THEN a.decided_by END,
            evidence=CASE WHEN a.outcome='withdrawn' THEN a.evidence END
         FROM oe_group_review_cycles origin JOIN oe_group_request_reviews a ON a.campaign_id=origin.id
         WHERE origin.id=$1 AND a.id=$2 AND a.outcome IN ('removed','withdrawn')
           AND c.series_id=origin.series_id AND c.state='scheduled'"
    ).bind(campaign).bind(review).execute(&mut **tx).await.map_err(db)?;
    Ok(())
}

pub(in crate::api::access_reviews) async fn stop(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Evidence>,
) -> Result<StatusCode> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    reference(&input.reference)?;
    lock(&mut tx, &[]).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let changed=sqlx::query(
        "UPDATE oe_group_review_cycles c SET state='stopped',recorded_at=clock_timestamp(),
             stopped_by=$2,evidence=$3 FROM oe_group_review_cycles origin
         JOIN oe_group_request_reviews a ON a.id=origin.anchor
         JOIN principals p ON p.id=a.owner_id AND p.identity_revision=a.owner_revision
         JOIN oe_audit_retention t ON t.singleton AND NOT t.review_required AND t.stream_epoch=a.stream_epoch
         WHERE origin.id=$1 AND a.owner_id=$2 AND a.license_id=$4 AND a.license_revision=$5
           AND c.series_id=origin.series_id AND c.state='scheduled'"
    ).bind(id).bind(actor.id).bind(input.reference).bind(term.license_id).bind(i64::from(term.revision))
        .execute(&mut *tx).await.map_err(db)?.rows_affected();
    if changed == 0 {
        return refuse(
            &site,
            tx,
            &actor,
            &term,
            "access_review.group_stop_repeats_denied",
        )
        .await;
    }
    record_decision(
        &site,
        &mut tx,
        &actor,
        &term,
        "access_review.group_repeats_stopped",
        json!({"id":id,"count":changed}),
    )
    .await?;
    tx.commit().await.map_err(db)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(in crate::api::access_reviews) async fn advance(
    site: &Official,
    mut tx: Tx<'_>,
    id: Uuid,
    series: Uuid,
) -> Result<bool> {
    let entries:Vec<(Uuid,Uuid,Uuid,Uuid)>=sqlx::query_as(
        "SELECT group_id,seat_id,owner_id,reviewer_id FROM oe_group_request_reviews WHERE campaign_id=$1"
    ).bind(series).fetch_all(&mut *tx).await.map_err(db)?;
    let owner = entries.first().ok_or(STALE)?.2;
    let mut groups = Vec::new();
    let mut seats = Vec::new();
    let mut reviewers = Vec::new();
    for (group, seat, _, reviewer) in entries {
        groups.push(group);
        seats.push(seat);
        reviewers.push(reviewer);
    }
    guard(&mut tx, &groups, &seats, owner, &reviewers).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let result: Option<(String, i32, i64)> = sqlx::query_as(include_str!("repeat.sql"))
        .bind(id)
        .bind(term.license_id)
        .bind(i64::from(term.revision))
        .bind(term.valid_until)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
    let Some((state, expected, created)) = result else {
        return Ok(false);
    };
    if created
        != if state == "opened" {
            i64::from(expected)
        } else {
            0
        }
    {
        return Err(STALE);
    }
    let live = site
        .licenses
        .require_in(&mut tx)
        .await
        .map_err(crate::api::error)?;
    if live.license_id != term.license_id || live.revision != term.revision {
        return Err(STALE);
    }
    tx.commit().await.map_err(db)?;
    Ok(true)
}
