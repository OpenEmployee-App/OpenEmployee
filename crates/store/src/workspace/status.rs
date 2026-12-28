use super::{DateTime, Error, FromRow, Human, Serialize, Store, Utc, Uuid, json, log, manage};
use sqlx::Row;

/// A point-in-time owner view. A controller session is evidence of a
/// connection, not a guest health check or proof of physical isolation.
#[derive(Debug, Serialize, FromRow)]
pub struct WorkspaceStatus {
    pub observed_at: DateTime<Utc>,
    pub provider: Option<String>,
    pub state: Option<String>,
    pub paused: bool,
    pub disabled: bool,
    pub release_pending: bool,
    pub retired_until: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_cleanup: Option<String>,
    pub controller_connected: Option<bool>,
    #[sqlx(skip)]
    pub host_check_required: bool,
    pub waiting_for_capacity: bool,
    pub purposes: Vec<String>,
    pub warm_seconds: Option<i32>,
    pub idle_until: Option<DateTime<Utc>>,
    pub retry_after: Option<DateTime<Utc>>,
}

impl Store {
    /// A live handoff review; no task titles, private files, hosts or viewers.
    pub async fn workspace_handoff(
        &self,
        human: &Human,
        seat: Uuid,
    ) -> Result<serde_json::Value, Error> {
        let mut tx = self.postgres().begin().await?;
        manage(&mut tx, human, seat).await?;
        let summary = sqlx::query_scalar(include_str!("handoff.sql"))
            .bind(seat)
            .fetch_one(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            None,
            "workspace.inspected",
            json!({"seat_id":seat,"view":"handoff"}),
        )
        .await?;
        // The session or team role may have expired during the journal wait.
        manage(&mut tx, human, seat).await?;
        tx.commit().await?;
        Ok(summary)
    }

    pub async fn workspace_status(
        &self,
        human: &Human,
        seat: Uuid,
    ) -> Result<WorkspaceStatus, Error> {
        let mut tx = self.postgres().begin().await?;
        manage(&mut tx, human, seat).await?;
        let row = sqlx::query(include_str!("status.sql"))
            .bind(seat)
            .fetch_one(&mut *tx)
            .await?;
        let mut snapshot = WorkspaceStatus::from_row(&row)?;
        // The controller lock says nothing about eligibility. Use the same
        // gate as a visit without exposing the host or its signed evidence.
        if let Some(host) = row.try_get::<Option<&str>, _>("host")?
            && super::host_proof::blocked(&mut tx, host).await?
        {
            snapshot.host_check_required = true;
            snapshot.waiting_for_capacity = false;
            snapshot.idle_until = None;
            snapshot.purposes.clear();
        }
        log(
            &mut tx,
            human.id,
            None,
            "workspace.inspected",
            json!({"seat_id":seat,"view":"status"}),
        )
        .await?;
        tx.commit().await?;
        Ok(snapshot)
    }
}
