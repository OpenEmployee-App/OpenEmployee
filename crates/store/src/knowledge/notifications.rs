//! Signed hints can invalidate old proofs and schedule a scan. They never
//! contain document data, authorize a reader, or prove that an item is gone.
use super::*;
use crate::Keyring;
use hmac::{Hmac, KeyInit, Mac};
use openemployee_domain::sha256;
use sha2::Sha256;
use zeroize::Zeroizing;

const PURPOSE: &str = "knowledge.notice";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub revision: i64,
    pub source: String,
    pub secret: String,
}

#[derive(Serialize, FromRow)]
pub struct Status {
    pub revision: i64,
    pub subscription: Option<Uuid>,
    pub source: Option<String>,
    pub last_received_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Changed,
    Withdrawn,
    PermissionsChanged,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Notice {
    provider: String,
    source: String,
    collection: String,
    delivery: String,
    kind: Kind,
}

pub struct SignedNotice<'a> {
    pub subscription: Uuid,
    pub timestamp: i64,
    pub signature: &'a [u8],
    pub body: &'a [u8],
}

async fn owner(tx: &mut Tx<'_>, human: &Human, connection: Uuid) -> Result<Status, Error> {
    if current_human(tx, human).await? != "admin" {
        return Err(Error::Denied);
    }
    sqlx::query_as(
        "SELECT s.notice_revision AS revision,s.notice_subscription AS subscription,
        s.notice_source AS source,s.notice_last_at AS last_received_at
        FROM knowledge_sources s JOIN connections k ON k.id=s.connection_id
        WHERE k.id=$1 AND k.enabled AND s.owner_id=$2 AND s.owner_withdrawn_at IS NULL FOR SHARE OF k FOR UPDATE OF s",
    )
    .bind(connection)
    .bind(human.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)
}

impl Store {
    pub async fn source_notifications(
        &self,
        human: &Human,
        connection: Uuid,
    ) -> Result<Status, Error> {
        let mut tx = self.pool.begin().await?;
        let status = owner(&mut tx, human, connection).await?;
        tx.commit().await?;
        Ok(status)
    }

    pub async fn register_source_notifications(
        &self,
        human: &Human,
        connection: Uuid,
        input: Registration,
        key: &Keyring,
    ) -> Result<Status, Error> {
        let secret = Zeroizing::new(input.secret);
        if !valid(&input.source, 512)
            || !valid(&secret, 512)
            || secret.len() < 32
            || !secret.is_ascii()
        {
            return Err(Error::Invalid("notification registration"));
        }
        let mut tx = self.pool.begin().await?;
        if owner(&mut tx, human, connection).await?.revision != input.revision {
            return Err(Error::Conflict("notification registration changed"));
        }
        let provider: String = sqlx::query_scalar(
            "SELECT k.provider FROM connections k
            JOIN knowledge_collections c ON c.connection_id=k.id
            JOIN knowledge_sync q ON q.collection_id=c.id
            WHERE k.id=$1 AND c.origin='synchronized' LIMIT 1",
        )
        .bind(connection)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Invalid(
            "a synchronized source selection is required",
        ))?;
        if !openemployee_connectors::manifests().iter().any(|m| {
            m.provider == provider
                && m.access == openemployee_connectors::Access::Revalidate
                && m.operations.contains(&"read")
                && m.operations.contains(&"scan")
        }) {
            return Err(Error::Invalid("unsupported synchronization"));
        }
        let subscription = Uuid::new_v4();
        let sealed = key.seal_extension(PURPOSE, subscription, &secret)?;
        sqlx::query("UPDATE knowledge_sources SET notice_revision=notice_revision+1,
            notice_subscription=$2,notice_source=$3,notice_secret=$4,notice_last_at=NULL WHERE connection_id=$1")
            .bind(connection).bind(subscription).bind(input.source).bind(sealed).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.notifications_registered",
            json!({"connection":connection,"subscription":subscription}),
        )
        .await?;
        let status = owner(&mut tx, human, connection).await?;
        tx.commit().await?;
        Ok(status)
    }

    pub async fn disable_source_notifications(
        &self,
        human: &Human,
        connection: Uuid,
        revision: i64,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if owner(&mut tx, human, connection).await?.revision != revision {
            return Err(Error::Conflict("notification registration changed"));
        }
        sqlx::query(
            "UPDATE knowledge_sources SET notice_revision=notice_revision+1,
            notice_subscription=NULL,notice_source=NULL,notice_secret=NULL,notice_last_at=NULL
            WHERE connection_id=$1",
        )
        .bind(connection)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.notifications_disabled",
            json!({"connection":connection}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Verify the exact wire bytes before parsing. Serialize deliveries with
    /// rotation and commit the receipt and refresh request atomically.
    pub async fn notify_source(
        &self,
        connection: Uuid,
        message: SignedNotice<'_>,
        key: &Keyring,
    ) -> Result<(), Error> {
        let SignedNotice {
            subscription,
            timestamp,
            signature,
            body,
        } = message;
        if signature.len() != 32
            || body.len() > 8192
            || timestamp.abs_diff(Utc::now().timestamp()) > 300
        {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let (sealed, provider, source): (Vec<u8>, String, String) = sqlx::query_as(
            "SELECT s.notice_secret,k.provider,s.notice_source FROM knowledge_sources s
             JOIN connections k ON k.id=s.connection_id AND k.enabled
             WHERE s.connection_id=$1 AND s.notice_subscription=$2 FOR SHARE OF k FOR UPDATE OF s",
        )
        .bind(connection)
        .bind(subscription)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let secret = key.open_extension(PURPOSE, subscription, &sealed)?;
        let mut mac =
            Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| Error::Denied)?;
        mac.update(
            format!("oe-knowledge-v1\n{connection}\n{subscription}\n{timestamp}\n").as_bytes(),
        );
        mac.update(body);
        mac.verify_slice(signature).map_err(|_| Error::Denied)?;
        let notice: Notice =
            serde_json::from_slice(body).map_err(|_| Error::Invalid("source notification"))?;
        if notice.provider != provider || notice.source != source {
            return Err(Error::Denied);
        }
        if !valid(&notice.collection, 512) || !valid(&notice.delivery, 256) {
            return Err(Error::Invalid("source notification"));
        }
        // A stable ID survives secret rotation and JSON reformatting. Neither
        // the provider delivery ID nor the request body belongs in the ledger.
        let delivery = sha256(&serde_json::to_vec(&(&source, &notice.delivery))?);
        let payload = sha256(&serde_json::to_vec(&notice)?);
        if let Some(saved) = sqlx::query_scalar::<_, String>(
            "SELECT payload_hash FROM knowledge_notice_receipts
             WHERE connection_id=$1 AND delivery_hash=$2 AND received_at>clock_timestamp()-interval '7 days'")
            .bind(connection).bind(&delivery).fetch_optional(&mut *tx).await?
        {
            if saved != payload {
                return Err(Error::Conflict("notification delivery changed"));
            }
            tx.commit().await?;
            return Ok(());
        }
        let (id, held): (Uuid, bool) = sqlx::query_as(
            "SELECT c.id,c.refresh_required FROM knowledge_collections c JOIN knowledge_sync q ON q.collection_id=c.id
             WHERE c.connection_id=$1 AND c.origin='synchronized' AND c.external_id=$2 FOR UPDATE OF c,q")
            .bind(connection).bind(&notice.collection).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let urgent = notice.kind != Kind::Changed;
        if urgent && !held {
            sqlx::query("UPDATE knowledge_collections SET refresh_required=true,generation=generation+1 WHERE id=$1")
                .bind(id).execute(&mut *tx).await?;
        }
        // Only the first urgent hint interrupts a traversal. Once access is
        // held, a burst during recovery needs at most one further traversal.
        sqlx::query("UPDATE knowledge_sync SET
            refresh_pending=CASE WHEN $2 OR refresh_pending='urgent' THEN 'urgent' ELSE 'ordinary' END,
            lease_id=CASE WHEN $3 THEN NULL ELSE lease_id END,
            lease_until=CASE WHEN $3 THEN NULL ELSE lease_until END,
            failed_at=CASE WHEN $3 THEN NULL ELSE failed_at END,
            failed_object_id=CASE WHEN $3 THEN NULL ELSE failed_object_id END,
            scan_id=CASE WHEN $3 THEN gen_random_uuid() ELSE scan_id END,
            pages=CASE WHEN $3 THEN 0 ELSE pages END,
            cursor_secret=CASE WHEN $3 THEN NULL ELSE cursor_secret END,
            state=CASE WHEN state='current' OR ($3 AND failures=0 AND state<>'restricted') THEN 'pending' ELSE state END,
            due_at=CASE WHEN failures>0 OR state='restricted' THEN due_at
                WHEN $3 THEN greatest(refresh_after,clock_timestamp())
                WHEN pages=0 AND lease_id IS NULL THEN least(due_at,greatest(refresh_after,clock_timestamp()))
                ELSE due_at END
            WHERE collection_id=$1")
            .bind(id).bind(urgent).bind(urgent && !held).execute(&mut *tx).await?;
        let sequence: i64 = sqlx::query_scalar("UPDATE knowledge_sources SET notice_last_at=clock_timestamp(),
            notice_sequence=notice_sequence+1 WHERE connection_id=$1
            AND abs(extract(epoch FROM clock_timestamp())::bigint - $2)<=300 RETURNING notice_sequence")
            .bind(connection).bind(timestamp).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        sqlx::query(
            "DELETE FROM knowledge_notice_receipts WHERE connection_id=$1
            AND (sequence<=$2::bigint-20000 OR received_at<=clock_timestamp()-interval '7 days')",
        )
        .bind(connection)
        .bind(sequence)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO knowledge_notice_receipts(connection_id,delivery_hash,payload_hash,sequence)
            VALUES ($1,$2,$3,$4)").bind(connection).bind(delivery).bind(payload).bind(sequence)
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }
}
