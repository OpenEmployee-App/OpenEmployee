use super::*;
use openemployee_connectors::{Client, Error as Upstream, LocatedDocument, NotionSkipReason, Page};
use sha2::{Digest, Sha256};
use sqlx::types::Json;

// Never block indexing for an unbounded diagnostics ledger. Once this scan
// exceeds the cap its report is unknown, not a misleading partial count.
const MAX_SKIPS: u32 = 65_536;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkipCounts {
    pub batches: i32,
    pub archived: u32,
    pub separate_scope: u32,
    pub media: u32,
    pub empty_text: u32,
    pub unsupported: u32,
}

impl SkipCounts {
    fn total(&self) -> u32 {
        self.archived + self.separate_scope + self.media + self.empty_text + self.unsupported
    }

    pub(super) fn measured(&self) -> bool {
        self.total() <= MAX_SKIPS
    }
}

impl KnowledgeScan {
    pub async fn notion_page(
        &mut self,
        client: &Client,
        cursor: Option<&str>,
    ) -> Result<Page<LocatedDocument>, Upstream> {
        if self.provider != "notion" {
            return Err(Upstream::Unsupported);
        }
        self.skips = None;
        let (page, skips) = client
            .scan_notion_with_skips(&self.external_id, cursor)
            .await?;
        self.skips = Some(skips);
        Ok(page)
    }

    fn fingerprint(&self, id: &str) -> Vec<u8> {
        Sha256::new()
            .chain_update(self.scan_id.as_bytes())
            .chain_update(id.as_bytes())
            .finalize()
            .to_vec()
    }

    pub(super) async fn skip_counts(
        &self,
        tx: &mut Tx<'_>,
        documents: &[KnowledgeDocument],
        complete: bool,
    ) -> Result<Option<Json<SkipCounts>>, Error> {
        let Some(skipped) = &self.skips else {
            return Ok(None);
        };
        if skipped.len() + documents.len() > 50 {
            return Err(Error::Invalid("Notion scan page"));
        }
        let ids = skipped
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>();
        // Published IDs remain authoritative even at an old checkpoint
        // that has no exclusion receipts.
        if !ids.is_empty() && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM knowledge_objects WHERE collection_id=$1 AND last_scan=$2 AND external_id=ANY($3))"
        ).bind(self.collection_id).bind(self.scan_id).bind(&ids).fetch_one(&mut **tx).await? {
            return Err(Error::Invalid(DUPLICATE_OBJECT));
        }
        let mut report = match (self.pages, &self.skip_progress) {
            (0, _) => SkipCounts::default(),
            (n, Some(counts)) if counts.batches == n => counts.0.clone(),
            _ => return Ok(None),
        };
        let previous = report.total();
        if previous > 0 && !(documents.is_empty() && ids.is_empty()) {
            let keys = documents
                .iter()
                .map(|d| self.fingerprint(&d.external_id))
                .chain(skipped.iter().map(|s| self.fingerprint(&s.id)))
                .collect::<Vec<_>>();
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM knowledge_skip_receipts WHERE collection_id=$1 AND fingerprint=ANY($2))"
            ).bind(self.collection_id).bind(keys).fetch_one(&mut **tx).await? {
                return Err(Error::Invalid(DUPLICATE_OBJECT));
            }
        }
        // Keep the bounded prefix until rotation. Returning NULL mid-scan
        // purges all prior receipts, including those from before overflow.
        let remaining = MAX_SKIPS.saturating_sub(previous) as usize;
        if !complete && !ids.is_empty() && remaining > 0 {
            let keys = ids
                .into_iter()
                .take(remaining)
                .map(|id| self.fingerprint(id))
                .collect::<Vec<_>>();
            sqlx::query(
                "INSERT INTO knowledge_skip_receipts (collection_id,fingerprint)
                 SELECT $1,unnest($2::bytea[])",
            )
            .bind(self.collection_id)
            .bind(keys)
            .execute(&mut **tx)
            .await?;
        }
        report.batches += 1;
        for item in skipped {
            match item.reason {
                NotionSkipReason::Archived => report.archived += 1,
                NotionSkipReason::SeparateScope => report.separate_scope += 1,
                NotionSkipReason::Media => report.media += 1,
                NotionSkipReason::EmptyText => report.empty_text += 1,
                NotionSkipReason::Unsupported => report.unsupported += 1,
            }
        }
        Ok((!complete || report.measured()).then_some(Json(report)))
    }
}
