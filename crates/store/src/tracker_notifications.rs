use crate::{
    Error, Human, Keyring, Store,
    work::{current_human, log},
};
use openemployee_domain::{valid_id, valid_resource_part};
use serde::Deserialize;
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationConfig {
    pub source_id: String,
    pub signing_secret: String,
}

#[derive(FromRow)]
pub struct NotificationAccess {
    pub provider: String,
    pub source_id: String,
    connection_id: Uuid,
    revision: Uuid,
    signing_secret: Vec<u8>,
}

impl NotificationAccess {
    pub fn secret(&self, key: &Keyring) -> Result<Zeroizing<String>, Error> {
        key.open_extension(
            "tracker.notification",
            self.connection_id,
            &self.signing_secret,
        )
    }
}

impl Store {
    pub async fn configure_tracker_notifications(
        &self,
        human: &Human,
        connection: Uuid,
        config: Option<(NotificationConfig, &Keyring)>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let enabled = config.is_some();
        if let Some((config, key)) = config {
            let secret = Zeroizing::new(config.signing_secret);
            if secret.len() < 16 || !valid_id(&config.source_id) {
                return Err(Error::Invalid("notification configuration"));
            }
            let encrypted = key.seal_extension("tracker.notification", connection, &secret)?;
            let result=sqlx::query("INSERT INTO tracker_notifications(connection_id,revision,source_id,signing_secret)
                SELECT id,$2,$3,$4 FROM connections WHERE id=$1 AND enabled AND provider IN ('linear','jira.cloud','github.issues')
                ON CONFLICT(connection_id) DO UPDATE SET revision=excluded.revision,signing_secret=excluded.signing_secret
                WHERE tracker_notifications.source_id=excluded.source_id")
                .bind(connection).bind(Uuid::new_v4()).bind(config.source_id).bind(encrypted).execute(&mut *tx).await?;
            if result.rows_affected() != 1 {
                return Err(Error::Conflict(
                    "unavailable tracker or different notification source",
                ));
            }
        } else {
            sqlx::query("DELETE FROM tracker_notifications WHERE connection_id=$1")
                .bind(connection)
                .execute(&mut *tx)
                .await?;
        }
        log(
            &mut tx,
            human.id,
            None,
            "tracker.notifications_configured",
            json!({"connection":connection,"enabled":enabled}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn tracker_notification_access(
        &self,
        connection: Uuid,
    ) -> Result<NotificationAccess, Error> {
        sqlx::query_as("SELECT n.*,c.provider FROM tracker_notifications n JOIN connections c ON c.id=n.connection_id
            WHERE n.connection_id=$1 AND c.enabled").bind(connection).fetch_optional(&self.pool).await?.ok_or(Error::NotFound)
    }

    pub async fn notify_tracker(
        &self,
        access: NotificationAccess,
        delivery: &str,
        digest: &str,
        items: &[String],
    ) -> Result<(), Error> {
        if !valid_resource_part(delivery)
            || !valid_id(digest)
            || items.is_empty()
            || items.len() > 2
            || items.iter().any(|item| !valid_resource_part(item))
        {
            return Err(Error::Invalid("tracker notification"));
        }
        let mut tx = self.pool.begin().await?;
        let connection = access.connection_id;
        sqlx::query("SELECT n.connection_id FROM tracker_notifications n JOIN connections c ON c.id=n.connection_id
            WHERE n.connection_id=$1 AND n.revision=$2 AND c.enabled FOR SHARE OF n,c")
            .bind(connection).bind(access.revision).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let inserted = sqlx::query(
            "INSERT INTO tracker_deliveries(connection_id,delivery_id,body_digest)
            VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
        )
        .bind(connection)
        .bind(delivery)
        .bind(digest)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            let conflict: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM tracker_deliveries
                WHERE connection_id=$1 AND delivery_id=$2 AND body_digest<>$3)",
            )
            .bind(connection)
            .bind(delivery)
            .bind(digest)
            .fetch_one(&mut *tx)
            .await?;
            if conflict {
                return Err(Error::Conflict("inconsistent tracker delivery"));
            }
            return Ok(());
        }
        // Linear and Jira accept the immutable ID as an address. GitHub
        // addresses issues only by number. A global ID can coincide with
        // the number of an entirely unrelated issue in the same repository.
        let (addresses, identity) = match access.provider.as_str() {
            "linear" | "jira.cloud" => (items, items.first()),
            "github.issues" => (&items[..1], items.get(1)),
            _ => return Err(Error::Denied),
        };
        sqlx::query(
            "UPDATE tracker_links l SET revision=l.revision+1,synced_at=NULL,
            next_sync_at=CASE WHEN l.failures=0 THEN clock_timestamp() ELSE l.next_sync_at END
            FROM tasks t WHERE l.task_id=t.id AND l.connection_id=$1
            AND (l.external_item=ANY($2) OR l.upstream_id=$3)
            AND t.state NOT IN ('closed','done','canceled')",
        )
        .bind(connection)
        .bind(addresses)
        .bind(identity)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
