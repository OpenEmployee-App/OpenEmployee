use super::*;
use openemployee_connectors::{Client, Error as Upstream, LocatedDocument, Page};

const LIMIT: i64 = 8;
pub(super) const VERIFY: &str = "testrail:verify-departures:v1";

impl KnowledgeScan {
    pub fn checks_departures(&self) -> bool {
        self.checks_container_moves() || matches!(self.provider.as_str(), "testrail" | "notion")
    }

    fn departure_limit(&self) -> i64 {
        // Two Notion paths cost at most 22 requests: the selected page,
        // a block, eight ancestors and a final block check per path.
        // Two Teams checks need up to ten requests including current
        // team and channel membership around each metadata read.
        match self.provider.as_str() {
            "notion" | "teams" => 2,
            // Two listing and two membership checks, then up to six
            // message lookups bracketed by fresh membership checks.
            "discord" | "zulip" => 6,
            // Bracket the case listing and each retirement with suite
            // checks: three reads plus six triples fit a 21-request poll.
            "testrail" => 6,
            // Three requests per omitted page: the scope, item or
            // inventory, then a second scope check.
            "document360" => 4,
            "gitbook" => 5,
            // These providers cannot confirm a departure by absence.
            "slab" | "airtable" | "braintrust" | "loopio" | "fireflies" | "gong" | "smb" => 1,
            // Seven IMAP commands for four bodies. Three additional
            // sessions need at most four commands each to check flags.
            "imap" => 3,
            // Two list pages, the recording owner and four transfers
            // bracketed by metadata leave seven checks in a 22-call poll.
            "zoom" => 7,
            // Each Highspot item can need two five-page membership walks and metadata.
            "highspot" => 2,
            // Path-based selections need two folder reads per file check.
            "dropbox" | "egnyte" => 3,
            _ => LIMIT,
        }
    }

    pub(super) fn checks_container_moves(&self) -> bool {
        matches!(
            self.provider.as_str(),
            "google.drive"
                | "google.gmail"
                | "teams"
                | "linear"
                | "asana"
                | "clickup"
                | "youtrack"
                | "zendesk"
                | "freshdesk"
                | "salesforce"
                | "hubspot"
                | "canvas"
                | "outline"
                | "productboard"
                | "bookstack"
                | "coda"
                | "mediawiki"
                | "wikipedia"
                | "discourse"
                | "xenforo"
                | "discord"
                | "zulip"
                | "axero"
                | "drupal"
                | "guru"
                | "lumapps"
                | "slab"
                | "gitbook"
                | "document360"
                | "airtable"
                | "braintrust"
                | "highspot"
                | "loopio"
                | "zoom"
                | "fireflies"
                | "gong"
                | "imap"
                | "smb"
                | "web"
                | "google.sites"
                | "github.issues"
                | "bitbucket"
                | "s3"
                | "r2"
                | "oci.storage"
                | "box"
                | "dropbox"
                | "egnyte"
                | "google.cloud_storage"
                | "azure.datalake"
                | "gitlab"
                | "microsoft.graph"
                | "onedrive"
                | "sharepoint"
                | "confluence"
                | "jira.cloud"
                | "jira.data_center"
        )
    }

    async fn unseen_objects(&self, tx: &mut Tx<'_>, listed: &[&str]) -> Result<Vec<String>, Error> {
        Ok(sqlx::query_scalar(
            "SELECT external_id FROM knowledge_objects
             WHERE collection_id=$1 AND NOT removed AND last_scan IS DISTINCT FROM $2
               AND NOT (external_id=ANY($3))
             ORDER BY external_id LIMIT $4",
        )
        .bind(self.collection_id)
        .bind(self.scan_id)
        .bind(listed)
        .bind(self.departure_limit() + 1)
        .fetch_all(&mut **tx)
        .await?)
    }

    async fn suspend_unseen(&self, tx: &mut Tx<'_>, listed: &[&str]) -> Result<(), Error> {
        sqlx::query(
            "DELETE FROM knowledge_object_rights g USING knowledge_objects o
            WHERE g.object_id=o.id AND o.collection_id=$1 AND NOT o.removed
            AND o.last_scan IS DISTINCT FROM $2 AND NOT (o.external_id=ANY($3))",
        )
        .bind(self.collection_id)
        .bind(self.scan_id)
        .bind(listed)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// A terminal list can omit a previously indexed item even if its
    /// page boundaries match. Confirm only a bounded set per leased poll.
    pub async fn checked_departure_page(
        &mut self,
        store: &Store,
        key: &Keyring,
    ) -> Result<Page<LocatedDocument>, Upstream> {
        let container = self.checks_container_moves();
        if !self.checks_departures() {
            return Err(Upstream::Unsupported);
        }
        self.departures.clear();
        self.checking_item = None;
        let credential = self.credential(key).map_err(|_| Upstream::Denied)?;
        let cursor = self.cursor(key).map_err(|_| Upstream::InvalidInput)?;
        let cursor = cursor.as_deref().map(String::as_str);
        let client = Client::new(&self.provider, &self.endpoint, &credential)?;
        store.check_scan(self).await.map_err(|_| Upstream::Denied)?;
        // A provider token could equal any text sentinel. Once
        // the listing ends, a positive page count with no cursor denotes
        // local verification. Starting a new scan atomically resets both.
        let notion = self.provider == "notion";
        if matches!(self.provider.as_str(), "web" | "google.sites") && self.pages != 0 {
            return Err(Upstream::CursorExpired);
        }
        let verifying = if container || notion {
            self.pages > 0 && cursor.is_none()
        } else {
            cursor == Some(VERIFY)
        };
        if notion && !verifying {
            return self.notion_page(&client, cursor).await;
        }
        let page = if verifying {
            if notion {
                self.skips = Some(vec![]);
            }
            Page {
                items: vec![],
                next: None,
            }
        } else if self.drive_media {
            client
                .scan_drive_with_media(&self.external_id, cursor)
                .await?
        } else {
            client.scan_located(&self.external_id, cursor).await?
        };
        if self.provider == "highspot" && !verifying {
            return Ok(page);
        }
        if page.next.is_none() {
            let listed = page
                .items
                .iter()
                .map(|d| d.document.id.as_str())
                .collect::<Vec<_>>();
            let mut tx = store
                .pool
                .begin()
                .await
                .map_err(|_| Upstream::Unavailable)?;
            self.fence(&mut tx).await.map_err(|_| Upstream::Denied)?;
            sources::check_policy(&mut tx, self.connection_id, Some(self.collection_id))
                .await
                .map_err(|_| Upstream::Denied)?;
            if container
                && !listed.is_empty()
                && sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM knowledge_objects
                 WHERE collection_id=$1 AND last_scan=$2 AND external_id=ANY($3))",
                )
                .bind(self.collection_id)
                .bind(self.scan_id)
                .bind(&listed)
                .fetch_one(&mut *tx)
                .await
                .map_err(|_| Upstream::Unavailable)?
            {
                return Err(Upstream::CursorExpired);
            }
            let mut pending = self
                .unseen_objects(&mut tx, &listed)
                .await
                .map_err(|_| Upstream::Unavailable)?;
            if container && !verifying && !pending.is_empty() {
                // Suspend both cached and in-flight proofs before any checks,
                // even for items that will need a later verification batch.
                self.suspend_unseen(&mut tx, &listed)
                    .await
                    .map_err(|_| Upstream::Unavailable)?;
            }
            tx.commit().await.map_err(|_| Upstream::Unavailable)?;
            pending.truncate(self.departure_limit() as usize);
            for item in &pending {
                store.check_scan(self).await.map_err(|_| Upstream::Denied)?;
                self.checking_item = Some(item.clone());
                if container || notion {
                    match self.provider.as_str() {
                        "imap" | "smb" => {
                            client
                                .verify_native_departure(&self.external_id, item)
                                .await?
                        }
                        // A successful single-page scan always returns its
                        // one fixed object. No other ID can be reconciled.
                        "web" | "google.sites" => return Err(Upstream::Malformed),
                        "asana" | "clickup" | "youtrack" | "zendesk" | "freshdesk"
                        | "salesforce" | "hubspot" | "canvas" | "outline" | "productboard"
                        | "bookstack" | "coda" | "mediawiki" | "wikipedia" | "discourse"
                        | "xenforo" | "discord" | "zulip" | "axero" | "drupal" | "guru"
                        | "lumapps" | "slab" | "gitbook" | "document360" | "airtable"
                        | "braintrust" | "highspot" | "loopio" | "zoom" | "fireflies" | "gong" => {
                            client
                                .verify_record_departure(&self.external_id, item)
                                .await?
                        }
                        "box"
                        | "dropbox"
                        | "egnyte"
                        | "google.cloud_storage"
                        | "azure.datalake" => {
                            client
                                .verify_shared_file_departure(&self.external_id, item)
                                .await?
                        }
                        "s3" | "r2" | "oci.storage" => {
                            client
                                .verify_bucket_departure(&self.external_id, item)
                                .await?
                        }
                        "gitlab" => {
                            // An IID is project-local. Compare a move to
                            // the global identity of the indexed revision.
                            let revision: String = sqlx::query_scalar(
                                "SELECT r.source_revision FROM knowledge_objects o
                                JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
                                WHERE o.collection_id=$1 AND o.external_id=$2 AND NOT o.removed
                                AND o.last_scan IS DISTINCT FROM $3",
                            )
                            .bind(self.collection_id)
                            .bind(item)
                            .bind(self.scan_id)
                            .fetch_one(&store.pool)
                            .await
                            .map_err(|_| Upstream::Unavailable)?;
                            client
                                .verify_gitlab_departure(&self.external_id, item, &revision)
                                .await?
                        }
                        "github.issues" | "bitbucket" => {
                            client
                                .verify_repository_departure(&self.external_id, item)
                                .await?
                        }
                        "linear" => {
                            client
                                .verify_linear_departure(&self.external_id, item)
                                .await?
                        }
                        "teams" => {
                            client
                                .verify_teams_departure(&self.external_id, item)
                                .await?
                        }
                        "google.gmail" => {
                            client
                                .verify_gmail_departure(&self.external_id, item)
                                .await?
                        }
                        "jira.cloud" | "jira.data_center" => {
                            client
                                .verify_jira_departure(&self.external_id, item)
                                .await?
                        }
                        "confluence" => {
                            client
                                .verify_confluence_departure(&self.external_id, item)
                                .await?
                        }
                        "notion" => {
                            client
                                .verify_notion_departure(&self.external_id, item)
                                .await?
                        }
                        "microsoft.graph" => {
                            client
                                .verify_outlook_departure(&self.external_id, item)
                                .await?
                        }
                        "google.drive" => {
                            client
                                .verify_drive_departure(&self.external_id, item)
                                .await?
                        }
                        "onedrive" | "sharepoint" => {
                            client
                                .verify_graph_file_departure(&self.external_id, item)
                                .await?;
                        }
                        _ => return Err(Upstream::Unsupported),
                    }
                } else {
                    client
                        .verify_testrail_departure(&self.external_id, item)
                        .await?;
                }
                self.checking_item = None;
            }
            self.departures = pending;
        }
        Ok(page)
    }

    /// Re-read the candidate set after publishing the final page under
    /// the original lease. Only the exact checked IDs may lose access.
    pub(super) async fn reconcile_departures(&self, tx: &mut Tx<'_>) -> Result<bool, Error> {
        let mut pending = self.unseen_objects(tx, &[]).await?;
        // Notion and Highspot list steps may consume the full request budget.
        // Commit its rows and withhold old proofs before the first direct
        // check. An empty cursor with saved progress resumes verification.
        if matches!(self.provider.as_str(), "notion" | "highspot")
            && (self.pages == 0 || self.cursor_secret.is_some())
        {
            if !pending.is_empty() {
                self.suspend_unseen(tx, &[]).await?;
                return Ok(true);
            }
            return Ok(false);
        }
        let limit = self.departure_limit() as usize;
        let more = pending.len() > limit;
        pending.truncate(limit);
        if self.departures != pending {
            return Err(Error::Conflict("unverified source departures"));
        }
        sqlx::query(
            "WITH gone AS (
                UPDATE knowledge_objects SET removed=true WHERE collection_id=$1 AND NOT removed
                AND last_scan IS DISTINCT FROM $2 AND external_id=ANY($3) RETURNING id
             ) DELETE FROM knowledge_object_rights g USING gone WHERE g.object_id=gone.id",
        )
        .bind(self.collection_id)
        .bind(self.scan_id)
        .bind(&self.departures)
        .execute(&mut **tx)
        .await?;
        Ok(more)
    }
}
