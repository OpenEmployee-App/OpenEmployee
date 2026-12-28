//! Private, read-only counts for the employee accountable for a routed seat.
use super::{ChatActor, Error, Store, recipient};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(FromRow, Debug, PartialEq, Eq)]
pub struct RoundCounts {
    pub attention: i64,
    pub open: i64,
    pub overdue: i64,
    pub verified: i64,
    pub late: i64,
}

#[cfg(test)]
#[path = "round_status_tests.rs"]
mod tests;

impl Store {
    /// Only the authenticated transport supplies the actor and conversation.
    /// This is not an employee browser session or a source delegation.
    pub async fn chat_round_counts(
        &self,
        actor: &ChatActor,
        conversation: &str,
    ) -> Result<RoundCounts, Error> {
        if conversation.trim().is_empty()
            || conversation.len() > 512
            || conversation.chars().any(char::is_control)
        {
            return Err(Error::Denied);
        }
        let mut tx = self.postgres().begin().await?;
        let viewer = recipient(
            &mut tx,
            actor.connection,
            &actor.external_actor,
            Some(actor),
        )
        .await?;
        let route = match actor.provider {
            "slack" => {
                "SELECT seat_id FROM slack_intake_routes
                        WHERE connection_id=$1 AND channel=$2 FOR SHARE"
            }
            "teams" => {
                "SELECT seat_id FROM teams_intake_routes
                        WHERE connection_id=$1 AND conversation=$2 FOR SHARE"
            }
            _ => return Err(Error::Denied),
        };
        let manager: Uuid = sqlx::query_scalar(route)
            .bind(actor.connection)
            .bind(conversation)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Denied)?;
        // The directory lookup locks the enabled person and connection.
        // Keep the matching team privilege stable until the count is read.
        let team: Uuid = sqlx::query_scalar(
            "SELECT s.team_id FROM seats s JOIN principals p ON p.id=s.principal_id
             JOIN principals viewer ON viewer.id=$3 AND viewer.enabled
             WHERE s.id=$1 AND p.enabled AND ($2::uuid IS NULL OR s.team_id=$2)
               AND (viewer.kind='admin' OR (viewer.kind='employee' AND EXISTS (
                   SELECT 1 FROM memberships m WHERE m.principal_id=viewer.id
                   AND m.team_id=s.team_id AND m.role IN ('owner','reviewer') FOR SHARE OF m)))
             FOR SHARE OF s,p",
        )
        .bind(manager)
        .bind(viewer.team_id)
        .bind(viewer.employee_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        sqlx::query("SELECT set_config('openemployee.reader_session','',true)")
            .execute(&mut *tx)
            .await?;
        let counts = sqlx::query_as(concat!(
            include_str!("../rounds/readable.sql"),
            include_str!("round_counts.sql")
        ))
        .bind(viewer.employee_id)
        .bind(team)
        .bind(manager)
        .bind(actor.connection)
        .bind(actor.provider)
        .bind(conversation)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(counts)
    }
}
