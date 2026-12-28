//! A live, local population count. No entitlement decision uses these numbers.
use super::Error;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

#[derive(Debug, FromRow, Serialize)]
pub struct SeatCoverage {
    pub organization_id: Uuid,
    pub observed_at: DateTime<Utc>,
    pub configured_production: i64,
    pub paused_production: i64,
    pub supervised: i64,
    pub autonomous: i64,
    pub excluded_replay: i64,
    pub excluded_shadow: i64,
    pub excluded_retired: i64,
}

impl SeatCoverage {
    pub(crate) async fn read(db: &mut PgConnection) -> Result<Self, Error> {
        // Only one seat per agent, and one installation per database. Count
        // all teams at one statement snapshot, independent of task activity.
        sqlx::query_as(
            "SELECT c.id AS organization_id, statement_timestamp() AS observed_at, population.*
             FROM company c CROSS JOIN (
               SELECT count(*) FILTER (WHERE enabled AND mode IN ('supervised','autonomous')) AS configured_production,
                      count(*) FILTER (WHERE enabled AND mode IN ('supervised','autonomous') AND paused) AS paused_production,
                      count(*) FILTER (WHERE enabled AND mode='supervised') AS supervised,
                      count(*) FILTER (WHERE enabled AND mode='autonomous') AS autonomous,
                      count(*) FILTER (WHERE enabled AND mode='replay') AS excluded_replay,
                      count(*) FILTER (WHERE enabled AND mode='shadow') AS excluded_shadow,
                      count(*) FILTER (WHERE NOT enabled) AS excluded_retired
               FROM seats s JOIN principals p ON p.id=s.principal_id WHERE p.kind='agent'
             ) population WHERE c.singleton",
        )
        .fetch_optional(db)
        .await?
        .ok_or(Error::NoCompany)
    }
}
