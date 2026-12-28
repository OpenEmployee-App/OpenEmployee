//! A repeat can only ask about the same appointments. It cannot edit them.
use super::*;
use chrono::{DateTime, Utc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Repeat {
    pub(super) every_days: i32,
    pub(super) cycles: i32,
}

impl Repeat {
    pub(super) fn validate(&self, start: i32, window: i32) -> Result<()> {
        if !(1..=90).contains(&self.every_days)
            || !(2..=12).contains(&self.cycles)
            || self.every_days * 1440 < window
            || (self.cycles - 1) * self.every_days * 1440 + start > 365 * 1440
        {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        Ok(())
    }
}

pub(super) fn validate(input: &Campaign) -> Result<()> {
    if input
        .remind_minutes
        .is_some_and(|mins| !(1..=input.review_minutes).contains(&mins))
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    if let Some(r) = &input.repeat {
        r.validate(input.start_minutes, input.review_minutes)?;
    }
    Ok(())
}

pub(super) async fn record(
    tx: &mut Tx<'_>,
    id: Uuid,
    input: &Campaign,
    end: DateTime<Utc>,
) -> Result<bool> {
    if input.repeat.is_none() && input.remind_minutes.is_none() {
        return Ok(true);
    }
    let (count, days) = input
        .repeat
        .as_ref()
        .map_or((1, 0), |r| (r.cycles, r.every_days));
    // Shift by elapsed hours, not wall-clock days (the database zone may
    // observe DST). A late run must not move future deadlines or limits.
    let inserted=sqlx::query(
        "WITH first AS (SELECT * FROM oe_access_reviews WHERE campaign_id=$1 ORDER BY seq LIMIT 1),
         planned AS (
           SELECT f.id AS anchor, f.opened_at, n, f.starts_at+d AS start_at,
                  least(f.deadline+d,$4) AS due, f.limit_until+d AS proposed
           FROM first f CROSS JOIN generate_series(1,$2::int) n
           CROSS JOIN LATERAL (SELECT make_interval(hours=>(n-1)*$3::int*24) AS d) delta
         )
         INSERT INTO oe_access_review_cycles(id,series_id,anchor,cycle_no,item_count,scheduled_for,
              deadline,limit_until,remind_at,state,recorded_at)
         SELECT CASE WHEN n=1 THEN $1 ELSE gen_random_uuid() END,$1,anchor,n,$5,start_at,due,proposed,
                CASE WHEN $6::int IS NOT NULL THEN greatest(start_at,due-make_interval(mins=>$6)) END,
                CASE WHEN n=1 THEN 'opened' ELSE 'scheduled' END,
                CASE WHEN n=1 THEN opened_at END FROM planned
         WHERE start_at<due AND NOT EXISTS (SELECT FROM oe_access_reviews a
              WHERE a.campaign_id=$1 AND a.prior_expiry<=proposed)"
    ).bind(id).bind(count).bind(days).bind(end).bind(input.grants.len() as i32)
        .bind(input.remind_minutes).execute(&mut **tx).await.map_err(db)?;
    Ok(inserted.rows_affected() == count as u64)
}

pub(super) async fn details(tx: &mut Tx<'_>, id: Uuid) -> Result<Value> {
    let windows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',c.id,'cycle',c.cycle_no,'scheduled_for',c.scheduled_for,
            'deadline',c.deadline,'limit_until',c.limit_until,'remind_at',c.remind_at,
            'state',c.state,'reason',c.reason,'recorded_at',c.recorded_at,
            'stopped_by',c.stopped_by,'evidence',c.evidence)
         FROM oe_access_review_cycles related JOIN oe_access_review_cycles c USING (series_id)
         WHERE related.id=$1 ORDER BY c.cycle_no",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    Ok(json!(windows))
}

pub(super) async fn stop_after_withdrawal(
    tx: &mut Tx<'_>,
    review: Uuid,
    actor: Uuid,
) -> Result<()> {
    sqlx::query(
        "UPDATE oe_access_review_cycles c SET state='stopped',recorded_at=clock_timestamp(),
            stopped_by=$2,evidence=a.evidence FROM oe_access_reviews a
         JOIN oe_access_review_cycles source ON source.id=a.campaign_id
         WHERE a.id=$1 AND c.series_id=source.series_id AND c.state='scheduled'",
    )
    .bind(review)
    .bind(actor)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    Ok(())
}

pub(super) async fn stop(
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
        "UPDATE oe_access_review_cycles c SET state='stopped',recorded_at=clock_timestamp(),
            stopped_by=$2,evidence=$3 FROM oe_access_review_cycles source
         JOIN oe_access_reviews a ON a.id=source.anchor
         JOIN principals p ON p.id=a.owner_id AND p.identity_revision=a.owner_revision
         JOIN oe_audit_retention t ON t.singleton AND NOT t.review_required AND t.stream_epoch=a.stream_epoch
         WHERE source.id=$1 AND a.owner_id=$2 AND a.license_id=$4 AND a.license_revision=$5
             AND c.series_id=source.series_id AND c.state='scheduled'"
    ).bind(id).bind(actor.id).bind(input.reference).bind(term.license_id).bind(i64::from(term.revision))
        .execute(&mut *tx).await.map_err(db)?.rows_affected();
    if changed == 0 {
        return refuse(
            &site,
            tx,
            &actor,
            &term,
            "access_review.stop_repeats_denied",
        )
        .await;
    }
    record_decision(
        &site,
        &mut tx,
        &actor,
        &term,
        "access_review.repeats_stopped",
        json!({"id":id,"count":changed}),
    )
    .await?;
    tx.commit().await.map_err(db)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn advance(site: &Official) -> Result<bool> {
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    let Some((id, series, group)): Option<(Uuid, Uuid, bool)> = sqlx::query_as(
        "SELECT id,series_id,is_group FROM (
            SELECT id,series_id,scheduled_for,false AS is_group FROM oe_access_review_cycles
              WHERE state='scheduled' AND scheduled_for<=statement_timestamp()
            UNION ALL
            SELECT id,series_id,scheduled_for,true FROM oe_group_review_cycles
              WHERE state='scheduled' AND scheduled_for<=statement_timestamp()
         ) jobs
         ORDER BY scheduled_for,id LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    else {
        return Ok(false);
    };
    if group {
        return group_requests::repeats::advance(site, tx, id, series).await;
    }
    // Like withdrawal and manual decisions: lock people, then local authority,
    // then re-read the window. Two replicas may discover the same candidate.
    let people: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT unnest(ARRAY[owner_id,reviewer_id,subject_id])
           FROM oe_access_reviews WHERE campaign_id=$1",
    )
    .bind(series)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    lock(&mut tx, &people).await?;
    guard_bindings(&mut tx).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let result: Option<(String, i32, i64)> = sqlx::query_as(include_str!("repeat.sql"))
        .bind(id)
        .bind(term.license_id)
        .bind(i64::from(term.revision))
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

pub(in crate::api) async fn run(site: Official) {
    loop {
        for _ in 0..16 {
            match advance(&site).await {
                Ok(true) => (),
                Ok(false) | Err(StatusCode::PAYMENT_REQUIRED) | Err(STALE) => break,
                Err(_) => {
                    eprintln!("OpenEmployee: access review schedule check unavailable");
                    break;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    }
}
