//! A push is an optional hint to open Work Desk. Do not queue task content,
//! bearer credentials, or a replayable approval. A lost reply stays unconfirmed.
use crate::{
    Error, Human, Keyring, Store, decisions,
    work::{can_review, current_human},
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;
use zeroize::Zeroizing;

pub type ManagedAlertCheck =
    fn(Store, Uuid) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send>>;

pub struct OperatorAlert {
    pub id: Uuid,
    pub task: Uuid,
    pub token: Zeroizing<String>,
}

/// A private delivery selection, never a grant or part of the notification.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorAlertTarget {
    pub principal_id: Uuid,
    pub device_id: Uuid,
    pub channel: String,
    pub task_id: Uuid,
    pub kind: decisions::Kind,
    pub revision: i64,
    pub requested_at: DateTime<Utc>,
    pub proposal_id: Option<Uuid>,
    pub digest: Option<String>,
}

impl OperatorAlertTarget {
    pub fn valid_for(&self, channel: &str) -> bool {
        self.channel == channel
            && matches!(channel, "apns" | "apns_sandbox" | "fcm")
            && !self.principal_id.is_nil()
            && !self.device_id.is_nil()
            && !self.task_id.is_nil()
            && self.revision > 0
            && self
                .requested_at
                .timestamp_subsec_nanos()
                .is_multiple_of(1000)
            && match self.kind {
                decisions::Kind::Approve | decisions::Kind::Reconcile => {
                    self.proposal_id.is_some_and(|id| !id.is_nil())
                        && self.digest.as_ref().is_some_and(|s| {
                            s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                }
                decisions::Kind::Computer | decisions::Kind::Verify => {
                    self.proposal_id.is_none() && self.digest.is_none()
                }
            }
    }
}

#[derive(sqlx::FromRow)]
struct Device {
    id: Uuid,
    principal_id: Uuid,
    parent_session: Uuid,
    managed: bool,
}

impl Device {
    async fn allowed(&self, store: &Store, managed_check: Option<ManagedAlertCheck>) -> bool {
        // A delivery worker has no HTTP license middleware.
        match (self.managed, managed_check) {
            (false, _) => true,
            (true, Some(check)) => check(store.clone(), self.id).await,
            (true, None) => false,
        }
    }
}

impl Store {
    pub async fn next_operator_alert(
        &self,
        key: &Keyring,
        channel: &str,
        managed_check: Option<ManagedAlertCheck>,
    ) -> Result<Option<OperatorAlert>, Error> {
        let target: Option<Device> = sqlx::query_as(
            "WITH selected AS (SELECT d.id,s.principal_id,
                coalesce(s.proof_kind IN ('oidc','saml') OR ps.proof_kind IN ('oidc','saml'),false) managed
              FROM operator_devices d
              JOIN sessions s ON s.session_id=d.parent_session
              LEFT JOIN sessions ps ON ps.session_id=s.passkey_parent AND ps.principal_id=s.principal_id
              WHERE d.push_channel=$1 AND d.alert_check_at<=clock_timestamp()
               AND d.revoked_at IS NULL AND d.expires_at>clock_timestamp()
               AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() AND local_session_eligible(s)
              ORDER BY d.alert_check_at,d.id LIMIT 1 FOR UPDATE OF d SKIP LOCKED)
             UPDATE operator_devices d SET alert_check_at=clock_timestamp()+interval '20 seconds'
             FROM selected u WHERE u.id=d.id RETURNING d.id,u.principal_id,d.parent_session,u.managed")
            .bind(channel).fetch_optional(self.postgres()).await?;
        let Some(device) = target else {
            return Ok(None);
        };
        if !device.allowed(self, managed_check).await {
            return Ok(None);
        }
        let human = Human {
            id: device.principal_id,
            session: Some(device.parent_session),
        };
        let page = self
            .decisions(
                &human,
                decisions::Query {
                    limit: Some(50),
                    ..Default::default()
                },
            )
            .await?;
        let mut tx = self.postgres().begin().await?;
        current_human(&mut tx, &human).await?;
        let sealed: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT push_token FROM operator_devices WHERE id=$1 AND parent_session=$2
             AND expires_at>clock_timestamp() AND revoked_at IS NULL AND push_channel=$3 FOR UPDATE")
            .bind(device.id).bind(device.parent_session).bind(channel).fetch_optional(&mut *tx).await?;
        let Some(sealed) = sealed else {
            return Ok(None);
        };
        let token = key.open_extension("operator.push", device.id, &sealed)?;
        for item in page.items {
            let team: Option<Uuid> = sqlx::query_scalar(
                "SELECT s.team_id FROM tasks t JOIN seats s ON t.seat_id=s.id
                 WHERE t.id=$1 AND t.revision=$2 AND t.updated_at=$3 AND task_knowledge_readable(t.id,$4)
                 AND NOT EXISTS (SELECT FROM operator_alerts a WHERE a.task_id=t.id
                    AND a.device_id=$5 AND a.revision=t.revision AND a.requested_at=t.updated_at)")
                .bind(item.task_id).bind(item.revision).bind(item.requested_at)
                .bind(human.id()).bind(device.id).fetch_optional(&mut *tx).await?;
            let Some(team) = team else { continue };
            if !can_review(&mut tx, human.id(), team).await? {
                continue;
            }
            let id: Option<Uuid> = sqlx::query_scalar(
                "INSERT INTO operator_alerts(device_id,task_id,revision,requested_at)
                 SELECT id,$2,$3,$4 FROM operator_devices WHERE id=$1 AND expires_at>clock_timestamp()
                 ON CONFLICT DO NOTHING RETURNING id")
                .bind(device.id).bind(item.task_id).bind(item.revision).bind(item.requested_at)
                .fetch_optional(&mut *tx).await?;
            if let Some(id) = id {
                current_human(&mut tx, &human).await?;
                tx.commit().await?;
                return Ok(Some(OperatorAlert {
                    id,
                    task: item.task_id,
                    token,
                }));
            }
        }
        tx.commit().await?;
        Ok(None)
    }

    /// Claim only this event. Refusals never advance the scheduled device cursor.
    pub async fn claim_operator_alert(
        &self,
        key: &Keyring,
        channel: &str,
        managed_check: Option<ManagedAlertCheck>,
        target: &OperatorAlertTarget,
    ) -> Result<Option<OperatorAlert>, Error> {
        if !target.valid_for(channel) {
            return Ok(None);
        }
        match self.claim_selected(key, managed_check, target).await {
            Err(Error::Denied | Error::MobileSessionEnded | Error::NotFound) => Ok(None),
            // A concurrent claim or revocation can replace the validated snapshot.
            Err(Error::Db(sqlx::Error::Database(e))) if e.code().as_deref() == Some("40001") => {
                Ok(None)
            }
            result => result,
        }
    }

    async fn claim_selected(
        &self,
        key: &Keyring,
        managed_check: Option<ManagedAlertCheck>,
        target: &OperatorAlertTarget,
    ) -> Result<Option<OperatorAlert>, Error> {
        #[derive(sqlx::FromRow)]
        struct Registration {
            #[sqlx(flatten)]
            device: Device,
            push_token: Vec<u8>,
        }
        let registration: Option<Registration> = sqlx::query_as(
            "SELECT d.id,s.principal_id,d.parent_session,d.push_token,
                coalesce(s.proof_kind IN ('oidc','saml') OR ps.proof_kind IN ('oidc','saml'),false) managed
             FROM operator_devices d JOIN sessions s ON s.session_id=d.parent_session
             LEFT JOIN sessions ps ON ps.session_id=s.passkey_parent AND ps.principal_id=s.principal_id
             WHERE d.id=$1 AND s.principal_id=$2 AND d.push_channel=$3
               AND d.public_key IS NOT NULL AND d.push_token IS NOT NULL
               AND d.revoked_at IS NULL AND d.expires_at>clock_timestamp()
               AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() AND local_session_eligible(s)"
        ).bind(target.device_id).bind(target.principal_id).bind(&target.channel)
            .fetch_optional(self.postgres()).await?;
        let Some(Registration { device, push_token }) = registration else {
            return Ok(None);
        };
        if !device.allowed(self, managed_check).await {
            return Ok(None);
        }
        let human = Human {
            id: device.principal_id,
            session: Some(device.parent_session),
        };
        let mut tx = self.postgres().begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;
        current_human(&mut tx, &human).await?;
        // Do not follow a registration or session change across the license check.
        let locked = sqlx::query(
            "SELECT 1 FROM operator_devices d JOIN sessions s ON s.session_id=d.parent_session
             LEFT JOIN sessions ps ON ps.session_id=s.passkey_parent AND ps.principal_id=s.principal_id
             WHERE d.id=$1 AND d.parent_session=$2 AND d.push_channel=$3 AND d.push_token=$4
               AND d.public_key IS NOT NULL AND d.revoked_at IS NULL AND d.expires_at>clock_timestamp()
               AND d.alert_check_at<=clock_timestamp()
               AND coalesce(s.proof_kind IN ('oidc','saml') OR ps.proof_kind IN ('oidc','saml'),false)=$5
             FOR UPDATE OF d SKIP LOCKED"
        ).bind(device.id).bind(device.parent_session).bind(&target.channel)
            .bind(&push_token).bind(device.managed).fetch_optional(&mut *tx).await?;
        if locked.is_none() {
            return Ok(None);
        }
        let seat: Option<Uuid> = sqlx::query_scalar(
            "SELECT t.seat_id FROM tasks t JOIN seats s ON s.id=t.seat_id
             WHERE t.id=$1 AND t.revision=$2 AND t.updated_at=$3 AND task_knowledge_readable(t.id,$4)
             FOR SHARE OF s,t"
        ).bind(target.task_id).bind(target.revision).bind(target.requested_at)
            .bind(human.id()).fetch_optional(&mut *tx).await?;
        let Some(seat) = seat else { return Ok(None) };
        super::current_supervisor(&mut tx, &human, seat).await?;
        if !decisions::matches_alert(&mut tx, &human, target).await? {
            return Ok(None);
        }
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO operator_alerts(device_id,task_id,revision,requested_at)
             VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(device.id)
        .bind(target.task_id)
        .bind(target.revision)
        .bind(target.requested_at)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(id) = id else { return Ok(None) };
        sqlx::query("UPDATE operator_devices SET alert_check_at=clock_timestamp()+interval '20 seconds' WHERE id=$1")
            .bind(device.id).execute(&mut *tx).await?;
        super::current_device(&mut tx, &human, device.id).await?;
        let token = key.open_extension("operator.push", device.id, &push_token)?;
        tx.commit().await?;
        Ok(Some(OperatorAlert {
            id,
            task: target.task_id,
            token,
        }))
    }

    pub async fn finish_operator_alert(&self, id: Uuid, accepted: bool) -> Result<(), Error> {
        sqlx::query("UPDATE operator_alerts SET result=$2 WHERE id=$1 AND result='unconfirmed'")
            .bind(id)
            .bind(if accepted { "accepted" } else { "refused" })
            .execute(self.postgres())
            .await?;
        Ok(())
    }
}
