//! A grant uses its full reserved interval, including an unopened invitation.
use crate::{Error, work::Tx};
use chrono::{DateTime, Utc};
use uuid::Uuid;

pub(super) const MAX_SECONDS: i32 = 256 * 86_400;

pub(super) async fn reserve(tx: &mut Tx<'_>, service: Uuid, lease: Uuid) -> Result<(), Error> {
    let (limit, start, end): (Option<i32>, DateTime<Utc>, DateTime<Utc>) = sqlx::query_as(
        "SELECT p.daily_viewer_seconds,l.requested_at,l.expires_at
         FROM preview_services p JOIN workspace_leases l ON l.seat_id=p.seat_id
         WHERE p.id=$1 AND l.id=$2 AND l.purpose='viewer'",
    )
    .bind(service)
    .bind(lease)
    .fetch_one(&mut **tx)
    .await?;
    if let Some(seconds) = limit {
        charge(tx, service, seconds, start, end).await?;
    }
    Ok(())
}

pub(super) async fn charge(
    tx: &mut Tx<'_>,
    service: Uuid,
    seconds: i32,
    mut start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<(), Error> {
    if end <= start || end - start > chrono::Duration::hours(1) {
        return Err(Error::Conflict("Preview visit expired before reservation."));
    }
    let cap = i64::from(seconds) * 1_000_000;
    // Lock in calendar order. A rejection rolls both days and the uncommitted
    // workspace request back together, before any controller can observe it.
    while start < end {
        let day = start.date_naive();
        let midnight = day
            .succ_opt()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .ok_or(Error::Invalid("preview date"))?
            .and_utc();
        let until = midnight.min(end);
        let micros = until.timestamp_micros() - start.timestamp_micros();
        let accepted = sqlx::query(
            "INSERT INTO preview_visit_days AS d(service_id,day,reserved_micros)
             SELECT $1,$2,$3::bigint WHERE $3::bigint <= $4
             ON CONFLICT(service_id,day) DO UPDATE
                SET reserved_micros=d.reserved_micros+excluded.reserved_micros
                WHERE d.reserved_micros+excluded.reserved_micros <= $4",
        )
        .bind(service)
        .bind(day)
        .bind(micros)
        .bind(cap)
        .execute(&mut **tx)
        .await?;
        if accepted.rows_affected() != 1 {
            return Err(Error::Conflict("Daily preview time budget exhausted."));
        }
        start = until;
    }
    Ok(())
}

impl super::Store {
    pub async fn preview_budget(
        &self,
        human: &super::Human,
        service: Uuid,
    ) -> Result<serde_json::Value, Error> {
        let mut tx = self.pool.begin().await?;
        if super::current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let snapshot = sqlx::query_scalar(
            "WITH today AS (SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date AS utc_day)
             SELECT jsonb_build_object(
               'day',utc_day,'daily_viewer_seconds',p.daily_viewer_seconds,
               'reserved_micros',CASE WHEN p.daily_viewer_seconds IS NOT NULL THEN coalesce(d.reserved_micros,0) END,
               'next_day_reserved_micros',CASE WHEN p.daily_viewer_seconds IS NOT NULL THEN coalesce(n.reserved_micros,0) END)
             FROM preview_services p CROSS JOIN today
             LEFT JOIN preview_visit_days d ON d.service_id=p.id AND d.day=utc_day
             LEFT JOIN preview_visit_days n ON n.service_id=p.id AND n.day=utc_day+1
             WHERE p.id=$1",
        ).bind(service).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        super::log(
            &mut tx,
            human.id,
            None,
            "preview.budget_inspected",
            serde_json::json!({"service_id":service}),
        )
        .await?;
        if super::current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(snapshot)
    }
}
