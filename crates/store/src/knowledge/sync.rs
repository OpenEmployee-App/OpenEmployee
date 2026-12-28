use super::*;
use crate::Keyring;
use sqlx::types::Json;
use zeroize::Zeroizing;
mod departures;
mod skips;

const DUPLICATE_OBJECT: &str = "duplicate scan object";

#[derive(FromRow)]
pub struct KnowledgeScan {
    pub collection_id: Uuid,
    pub connection_id: Uuid,
    pub provider: String,
    pub endpoint: String,
    pub external_id: String,
    lease_id: Uuid,
    scan_id: Uuid,
    generation: i64,
    pages: i32,
    cursor_secret: Option<Vec<u8>>,
    index_secret: Option<Vec<u8>>,
    drive_media: bool,
    skip_progress: Option<Json<skips::SkipCounts>>,
    #[sqlx(skip)]
    skips: Option<Vec<openemployee_connectors::NotionSkip>>,
    #[sqlx(skip)]
    departures: Vec<String>,
    #[sqlx(skip)]
    checking_item: Option<String>,
}

#[derive(Serialize, FromRow)]
pub struct SyncStatus {
    pub collection_id: Uuid,
    pub paused: bool,
    pub refresh_required: bool,
    pub refresh_pending: String,
    pub generation: i64,
    pub state: String,
    pub pages: i32,
    pub failures: i32,
    pub failed_at: Option<DateTime<Utc>>,
    pub failed_object_id: Option<Uuid>,
    pub completed_at: Option<DateTime<Utc>>,
    pub due_at: DateTime<Utc>,
    pub indexed: i64,
    pub removed: i64,
    pub pending_recheck: Option<i64>,
    pub skip_progress: Option<Json<skips::SkipCounts>>,
    pub skip_completed: Option<Json<skips::SkipCounts>>,
    pub active: bool,
}

impl KnowledgeScan {
    /// Restart an inconsistent folder traversal instead of replaying the
    /// same rejected continuation forever.
    pub fn page_failure(&self, error: &Error) -> &'static str {
        match error {
            Error::Denied => "restricted",
            Error::Invalid(DUPLICATE_OBJECT) if self.checks_container_moves() && self.pages > 0 => {
                "cursor_expired"
            }
            _ => "invalid_page",
        }
    }

    pub fn credential(&self, key: &Keyring) -> Result<Zeroizing<String>, Error> {
        match &self.index_secret {
            None if sources::anonymous(&self.provider) => Ok(Zeroizing::new(String::new())),
            Some(data) if !sources::anonymous(&self.provider) => {
                key.open_extension("knowledge.index", self.connection_id, data)
            }
            _ => Err(Error::Denied),
        }
    }

    pub fn cursor(&self, key: &Keyring) -> Result<Option<Zeroizing<String>>, Error> {
        self.cursor_secret
            .as_deref()
            .map(|v| key.open_extension("knowledge.scan", self.scan_id, v))
            .transpose()
    }

    async fn fence(&self, tx: &mut Tx<'_>) -> Result<(), Error> {
        // A credential can change without changing the connection or collection ID.
        sqlx::query(
            "SELECT 1 FROM knowledge_sync q JOIN knowledge_collections c ON c.id=q.collection_id
            JOIN connections k ON k.id=c.connection_id
            JOIN knowledge_sources s ON s.connection_id=k.id
            WHERE q.collection_id=$1 AND q.lease_id=$2 AND q.scan_id=$3 AND c.generation=$4
              AND q.lease_until>clock_timestamp() AND NOT c.paused AND k.enabled
              AND k.id=$5 AND c.external_id=$6 AND q.pages=$7
              AND k.endpoint=$8 AND k.provider=$9
              AND s.index_secret IS NOT DISTINCT FROM $10 AND s.anonymous=$11
              FOR SHARE OF k,s FOR UPDATE OF c,q",
        )
        .bind(self.collection_id)
        .bind(self.lease_id)
        .bind(self.scan_id)
        .bind(self.generation)
        .bind(self.connection_id)
        .bind(&self.external_id)
        .bind(self.pages)
        .bind(&self.endpoint)
        .bind(&self.provider)
        .bind(self.index_secret.as_deref())
        .bind(sources::anonymous(&self.provider))
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Conflict("knowledge scan lease changed"))?;
        Ok(())
    }
}

impl Store {
    pub async fn sync_status(&self, human: &Human, id: Uuid) -> Result<SyncStatus, Error> {
        let mut tx = self.pool.begin().await?;
        owned(&mut tx, human, id).await?;
        // Completion rotates the scan ID, so a zero-page scan has no
        // meaningful set of items still waiting to be seen.
        let mut status: SyncStatus=sqlx::query_as("SELECT q.collection_id,c.paused,c.refresh_required,q.refresh_pending,c.generation,q.state,q.pages,q.failures,q.completed_at,q.due_at,
            coalesce(q.lease_until>clock_timestamp(),false) active,
            totals.indexed,totals.removed,CASE WHEN q.pages>0 THEN totals.unseen END pending_recheck,
            q.skip_progress,q.skip_completed,q.failed_at,f.id failed_object_id
            FROM knowledge_sync q JOIN knowledge_collections c ON c.id=q.collection_id
            LEFT JOIN knowledge_objects f ON f.id=q.failed_object_id AND f.collection_id=c.id AND NOT f.removed
            CROSS JOIN LATERAL (
                SELECT count(*) FILTER (WHERE NOT o.removed) indexed,
                       count(*) FILTER (WHERE o.removed) removed,
                       count(*) FILTER (WHERE NOT o.removed AND o.last_scan IS DISTINCT FROM q.scan_id) unseen
                FROM knowledge_objects o WHERE o.collection_id=q.collection_id
            ) totals WHERE c.id=$1")
            .bind(id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        // The internal checkpoint can outlive exact duplicate coverage.
        status.skip_progress = status.skip_progress.filter(|counts| counts.measured());
        status.skip_completed = status.skip_completed.filter(|counts| counts.measured());
        Ok(status)
    }

    pub async fn manage_sync(
        &self,
        human: &Human,
        id: Uuid,
        generation: i64,
        paused: bool,
        restart: bool,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (origin, current) = owned(&mut tx, human, id).await?;
        if current != generation || origin != "synchronized" {
            return Err(Error::Conflict("source selection changed"));
        }
        sqlx::query(
            "UPDATE knowledge_collections SET paused=$2,generation=generation+1 WHERE id=$1",
        )
        .bind(id)
        .bind(paused)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE knowledge_sync SET lease_id=NULL,lease_until=NULL,
            failed_at=CASE WHEN $2 THEN NULL ELSE failed_at END,
            failed_object_id=CASE WHEN $2 THEN NULL ELSE failed_object_id END,
            scan_id=CASE WHEN $2 THEN gen_random_uuid() ELSE scan_id END,
            pages=CASE WHEN $2 THEN 0 ELSE pages END,cursor_secret=CASE WHEN $2 THEN NULL ELSE cursor_secret END,
            due_at=CASE WHEN state='throttled' AND due_at>clock_timestamp() THEN due_at ELSE clock_timestamp() END,
            state=CASE WHEN state='throttled' AND due_at>clock_timestamp() THEN state ELSE 'pending' END WHERE collection_id=$1")
            .bind(id).bind(restart).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.sync_changed",
            json!({"collection":id,"paused":paused,"restart":restart}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn claim_scan(&self) -> Result<Option<KnowledgeScan>, Error> {
        let mut tx = self.pool.begin().await?;
        let scan:Option<KnowledgeScan>=sqlx::query_as("WITH candidate AS (
            SELECT q.collection_id FROM knowledge_sync q JOIN knowledge_collections c ON c.id=q.collection_id
            JOIN connections k ON k.id=c.connection_id JOIN knowledge_sources s ON s.connection_id=k.id
            WHERE NOT c.paused AND k.enabled AND (s.anonymous OR s.index_secret IS NOT NULL)
            AND q.due_at<=clock_timestamp() AND (q.lease_until IS NULL OR q.lease_until<=clock_timestamp())
            ORDER BY q.due_at,q.collection_id LIMIT 1 FOR UPDATE OF q SKIP LOCKED
        ) UPDATE knowledge_sync q SET lease_id=$1,lease_until=clock_timestamp()+interval '10 minutes',
            refresh_pending=CASE WHEN q.pages=0 THEN 'none' ELSE q.refresh_pending END,
            refresh_after=CASE WHEN q.pages=0 THEN clock_timestamp()+interval '30 seconds' ELSE q.refresh_after END
        FROM candidate a JOIN knowledge_collections c ON c.id=a.collection_id JOIN connections k ON k.id=c.connection_id
            JOIN knowledge_sources s ON s.connection_id=k.id WHERE q.collection_id=a.collection_id
        RETURNING q.collection_id,c.connection_id,c.external_id,k.provider,k.endpoint,q.lease_id,q.scan_id,
            q.cursor_secret,s.index_secret,c.generation,q.pages,q.skip_progress,
            (k.provider='google.drive' AND EXISTS(SELECT FROM knowledge_media_config g
                WHERE g.collection_id=c.id AND g.disabled_at IS NULL)) AS drive_media")
            .bind(Uuid::new_v4()).fetch_optional(&mut *tx).await?;
        if let Some(s) = &scan
            && let Err(err) =
                sources::check_policy(&mut tx, s.connection_id, Some(s.collection_id)).await
        {
            if !matches!(err, Error::Denied) {
                return Err(err);
            }
            sqlx::query(
                "UPDATE knowledge_sync SET lease_id=NULL,lease_until=NULL,state='restricted',
                failed_at=clock_timestamp(),failed_object_id=NULL,
                due_at=clock_timestamp()+interval '5 minutes' WHERE collection_id=$1",
            )
            .bind(s.collection_id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            return Ok(None);
        }
        tx.commit().await?;
        Ok(scan)
    }

    pub async fn check_scan(&self, scan: &KnowledgeScan) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        scan.fence(&mut tx).await?;
        sources::check_policy(&mut tx, scan.connection_id, Some(scan.collection_id)).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn fail_scan(
        &self,
        scan: &KnowledgeScan,
        reason: &str,
        retry: Option<u32>,
    ) -> Result<(), Error> {
        let reason = match reason {
            "cursor_expired" | "throttled" | "denied" | "missing" | "unsupported" | "malformed"
            | "oversized" | "unavailable" | "restricted" | "page_limit" => reason,
            _ => "invalid_page",
        };
        let mut tx = self.pool.begin().await?;
        scan.fence(&mut tx).await?;
        if ((scan.checks_container_moves() || scan.checking_item.is_some())
            && matches!(reason, "denied" | "missing"))
            || (scan.checks_container_moves()
                && scan.provider != "google.drive"
                && reason == "cursor_expired")
        {
            // A denial may race a reader's own confirmation. Also clear
            // pending proofs. A listing refusal has no narrower item ID.
            sqlx::query(
                "DELETE FROM knowledge_object_rights g USING knowledge_objects o
                WHERE g.object_id=o.id AND o.collection_id=$1
                AND ($2::text IS NULL OR o.external_id=$2)",
            )
            .bind(scan.collection_id)
            // Some checks include a project, channel, folder or bucket
            // lookup. A refusal can apply to the whole collection.
            .bind(scan.checking_item.as_deref().filter(|_| {
                !matches!(
                    scan.provider.as_str(),
                    "teams"
                        | "s3"
                        | "r2"
                        | "oci.storage"
                        | "dropbox"
                        | "egnyte"
                        | "asana"
                        | "discord"
                        | "zulip"
                        | "guru"
                        | "slab"
                        | "gitbook"
                        | "document360"
                        | "airtable"
                        | "braintrust"
                        | "highspot"
                        | "loopio"
                        | "fireflies"
                        | "imap"
                        | "smb"
                ) || reason != "denied"
            }))
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE knowledge_sync SET state=$2,failures=least(20,failures+1),lease_id=NULL,lease_until=NULL,
            failed_at=clock_timestamp(),
            failed_object_id=(SELECT id FROM knowledge_objects
                WHERE collection_id=$1 AND external_id=$4 AND NOT removed),
            due_at=clock_timestamp()+make_interval(secs=>greatest($3,least(3600,15*(1<<least(8,failures))))),
            pages=CASE WHEN $2='cursor_expired' THEN 0 ELSE pages END,
            scan_id=CASE WHEN $2='cursor_expired' THEN gen_random_uuid() ELSE scan_id END,
            cursor_secret=CASE WHEN $2='cursor_expired' THEN NULL ELSE cursor_secret END WHERE collection_id=$1")
            .bind(scan.collection_id).bind(reason).bind(i64::from(retry.unwrap_or(0)))
            .bind(scan.checking_item.as_deref()).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn finish_scan(
        &self,
        scan: &KnowledgeScan,
        key: &Keyring,
        documents: Vec<KnowledgeDocument>,
        next: Option<&str>,
    ) -> Result<(), Error> {
        // An adapter must specify how it proves a departure before any
        // page can advance the checkpoint, including an empty first page.
        if !scan.checks_departures() {
            return Err(Error::Invalid("unsupported source reconciliation"));
        }
        if matches!(scan.provider.as_str(), "web" | "google.sites")
            && (scan.pages != 0
                || scan.external_id != "page"
                || next.is_some()
                || documents.len() != 1
                || documents[0].external_id != "content")
        {
            return Err(Error::Invalid("single-page source"));
        }
        if scan.pages >= 100_000
            || documents.len() > 512
            || next.is_some_and(|v| !valid(v, 4096))
            || documents
                .iter()
                .flat_map(|d| &d.records)
                .map(|r| r.text.len())
                .sum::<usize>()
                > 16 * 1024 * 1024
        {
            return Err(Error::Invalid("scan page"));
        }
        if let Some(next) = next
            && scan.cursor(key)?.as_deref().map(String::as_str) == Some(next)
        {
            return Err(Error::Invalid("non-advancing cursor"));
        }
        let mut checkpoint = next
            .map(|v| key.seal_extension("knowledge.scan", scan.scan_id, v))
            .transpose()?;
        let mut tx = self.pool.begin().await?;
        scan.fence(&mut tx).await?;
        sources::check_policy(&mut tx, scan.connection_id, Some(scan.collection_id)).await?;
        let mut seen = std::collections::BTreeSet::new();
        for doc in &documents {
            if !seen.insert(&doc.external_id) {
                return Err(Error::Invalid(DUPLICATE_OBJECT));
            }
            let saved = publish::upsert(&mut tx, scan.collection_id, None, doc).await?;
            // Each indexed block, case or direct Drive file has one position.
            // Repeated IDs across pages make absence unreliable. Roll back
            // this batch, including any new revision.
            let marked = sqlx::query(
                "UPDATE knowledge_objects SET last_scan=$2,removed=false WHERE id=$1
                 AND last_scan IS DISTINCT FROM $2",
            )
            .bind(saved.object_id)
            .bind(scan.scan_id)
            .execute(&mut *tx)
            .await?;
            if marked.rows_affected() != 1 {
                return Err(Error::Invalid(DUPLICATE_OBJECT));
            }
        }
        let mut complete = next.is_none();
        if complete && scan.reconcile_departures(&mut tx).await? {
            if scan.provider == "testrail" {
                checkpoint =
                    Some(key.seal_extension("knowledge.scan", scan.scan_id, departures::VERIFY)?);
            }
            complete = false;
        }
        let skip_progress = scan.skip_counts(&mut tx, &documents, complete).await?;
        if complete {
            // A second urgent notice during this traversal still needs a
            // complete scan begun after that notice, even after a restart.
            sqlx::query(
                "UPDATE knowledge_collections c SET refresh_required=false
                FROM knowledge_sync q WHERE c.id=$1 AND q.collection_id=c.id
                  AND c.refresh_required AND q.refresh_pending<>'urgent'",
            )
            .bind(scan.collection_id)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("UPDATE knowledge_sync SET lease_id=NULL,lease_until=NULL,cursor_secret=$2,failures=0,skip_progress=$4,
            failed_at=NULL,failed_object_id=NULL,
            scan_id=CASE WHEN $3 THEN gen_random_uuid() ELSE scan_id END,
            state=CASE WHEN NOT $3 THEN 'scanning' WHEN refresh_pending<>'none' THEN 'pending' ELSE 'current' END,
            completed_at=CASE WHEN $3 THEN clock_timestamp() ELSE completed_at END,
            pages=CASE WHEN $3 THEN 0 ELSE pages+1 END,
            due_at=CASE WHEN NOT $3 THEN clock_timestamp()+interval '1 second'
                WHEN refresh_pending<>'none' THEN greatest(refresh_after,clock_timestamp())
                ELSE clock_timestamp()+interval '15 minutes' END
            WHERE collection_id=$1 AND lease_until>clock_timestamp() RETURNING collection_id")
            .bind(scan.collection_id).bind(checkpoint).bind(complete).bind(skip_progress).fetch_optional(&mut *tx)
            .await?.ok_or(Error::Conflict("knowledge scan expired"))?;
        tx.commit().await?;
        Ok(())
    }
}
