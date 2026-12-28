use super::*;
use std::time::Instant;

// A plain ASCII word has one simple lexeme and no CJK pairs. Keep the
// general statement for identifiers, punctuation and all other tokenizers.
fn lexical_statement(query: &str) -> &'static str {
    if !query.is_empty() && query.bytes().all(|b| b.is_ascii_alphabetic()) {
        concat!(
            include_str!("lexical/candidates.sql"),
            include_str!("lexical/word.sql"),
            include_str!("lexical/rank.sql")
        )
    } else {
        concat!(
            include_str!("lexical/candidates.sql"),
            include_str!("lexical/terms.sql"),
            include_str!("lexical/rank.sql")
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchFeedback {
    pub revision: i64,
    pub rating: SearchRating,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum SearchRating {
    Helpful,
    Incomplete,
    Irrelevant,
    Outdated,
    Clear,
}

impl Store {
    pub async fn rate_search(
        &self,
        human: &Human,
        id: Uuid,
        request: SearchFeedback,
    ) -> Result<serde_json::Value, Error> {
        if request.revision < 0 {
            return Err(Error::Invalid("search feedback revision"));
        }
        let mut tx = self.pool.begin().await?;
        session(&mut tx, human).await?;
        let (hits, prior, revision): (i32, Option<String>, i64) = sqlx::query_as(
            "SELECT hits,feedback,feedback_revision FROM knowledge_queries
             WHERE id=$1 AND principal_id=$2 AND (expires_at IS NULL OR expires_at>clock_timestamp())
             FOR UPDATE",
        )
        .bind(id).bind(human.id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        let value = match request.rating {
            SearchRating::Clear => None,
            SearchRating::Incomplete => Some("incomplete"),
            _ if hits == 0 => return Err(Error::Invalid("no passages to rate")),
            SearchRating::Helpful => Some("helpful"),
            SearchRating::Irrelevant => Some("irrelevant"),
            SearchRating::Outdated => Some("outdated"),
        };
        let mut current = revision;
        if request.revision != revision {
            // Accept only a retry of the immediately preceding decision.
            if request.revision.checked_add(1) != Some(revision) || prior.as_deref() != value {
                return Err(Error::Conflict(
                    "Search feedback changed. Reopen search history.",
                ));
            }
        } else if prior.as_deref() != value {
            current = sqlx::query_scalar(
                "UPDATE knowledge_queries SET feedback=$3, feedback_revision=feedback_revision+1
                 WHERE id=$1 AND principal_id=$2 AND (expires_at IS NULL OR expires_at>clock_timestamp())
                 RETURNING feedback_revision",
            ).bind(id).bind(human.id).bind(value).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        }
        tx.commit().await?;
        Ok(json!({"revision":current,"rating":value}))
    }
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeQuery {
    pub query: String,
    pub collection_id: Option<Uuid>,
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, FromRow, Clone, PartialEq, Eq)]
pub struct KnowledgeHit {
    pub citation_id: Uuid,
    pub collection_id: Uuid,
    pub generation: i64,
    pub binding: Uuid,
    pub origin: String,
    pub object_id: Uuid,
    pub external_id: String,
    pub revision: i64,
    pub source_revision: String,
    pub title: String,
    pub excerpt: String,
    pub locator: String,
    pub authority: String,
    pub digest: String,
    pub url: Option<String>,
    pub observed_at: DateTime<Utc>,
    pub effective_from: Option<DateTime<Utc>>,
    pub effective_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[sqlx(default)]
    pub precedence: Option<sqlx::types::Json<precedence::Marker>>,
}

#[derive(Serialize, FromRow)]
pub struct SearchLog {
    pub id: Uuid,
    pub at: DateTime<Utc>,
    pub collection_id: Option<Uuid>,
    pub hits: i32,
    pub elapsed_ms: i64,
    pub feedback_revision: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

pub(crate) async fn search(
    tx: &mut Tx<'_>,
    principal: Uuid,
    input: KnowledgeQuery,
) -> Result<Vec<KnowledgeHit>, Error> {
    scoped(tx, principal, input, None).await
}

// Classify only the already authorized candidates. Use the same database
// lower() and collation as the literal lookup, including non-ASCII IDs.
pub(super) async fn literal_ids<'a>(
    tx: &mut Tx<'_>,
    query: &str,
    rows: impl Iterator<Item = &'a KnowledgeHit>,
) -> Result<std::collections::BTreeSet<String>, Error> {
    let names = rows
        .map(|row| row.external_id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    // Connector IDs are ASCII. Avoid a second database round trip after the
    // authorized candidate read; retain PostgreSQL collation for other IDs.
    if let Some(ids) = ascii_literal_ids(&names, query) {
        return Ok(ids);
    }
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM unnest($1::text[]) AS labels(id) WHERE lower(id)=lower($2)",
    )
    .bind(names.into_iter().collect::<Vec<_>>())
    .bind(query.trim())
    .fetch_all(&mut **tx)
    .await?;
    Ok(ids.into_iter().collect())
}

fn ascii_literal_ids(
    names: &std::collections::BTreeSet<&str>,
    query: &str,
) -> Option<std::collections::BTreeSet<String>> {
    if !query.is_ascii() || !names.iter().all(|name| name.is_ascii()) {
        return None;
    }
    let folded = query.trim().to_ascii_lowercase();
    Some(
        names
            .iter()
            .filter(|name| name.to_ascii_lowercase() == folded)
            .map(|name| (*name).to_owned())
            .collect(),
    )
}

pub(super) async fn scoped(
    tx: &mut Tx<'_>,
    principal: Uuid,
    input: KnowledgeQuery,
    scopes: Option<Vec<Uuid>>,
) -> Result<Vec<KnowledgeHit>, Error> {
    Ok(run(tx, principal, input, scopes, false).await?.1)
}

/// A lexical channel inside hybrid search is not an independent query.
/// Its caller records the final, reauthorized hits after reranking.
pub(super) async fn ranked(
    tx: &mut Tx<'_>,
    principal: Uuid,
    input: &KnowledgeQuery,
    scopes: Option<Vec<Uuid>>,
) -> Result<Vec<KnowledgeHit>, Error> {
    Ok(channel(tx, principal, input, scopes).await?.0)
}

pub(super) async fn channel(
    tx: &mut Tx<'_>,
    principal: Uuid,
    input: &KnowledgeQuery,
    scopes: Option<Vec<Uuid>>,
) -> Result<(Vec<KnowledgeHit>, Option<Uuid>), Error> {
    let _stage = crate::search_timing::Stage::Lexical.enter();
    let q = input.query.trim();
    let limit = input.limit.unwrap_or(8);
    if !valid(q, 512) || !(1..=50).contains(&limit) {
        return Err(Error::Invalid("knowledge query"));
    }
    // The full fallback branch can push a generic plan over the JIT cost
    // threshold even for a tiny ID lookup. Keep both settings local to this
    // ranker and respect an operator's explicit choice of plan.
    let changed = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT set_config('plan_cache_mode','force_generic_plan',true),
                CASE WHEN current_setting('jit')='on' THEN set_config('jit','off',true) END
         WHERE current_setting('plan_cache_mode')='auto'",
    )
    .fetch_optional(&mut **tx)
    .await?;
    let named =
        references::section(tx, principal, q, input.collection_id, scopes.as_deref()).await?;
    let folded = graph::fold(q);
    let fetch = |count: u32| {
        sqlx::query_as::<_, KnowledgeHit>(lexical_statement(q))
            .bind(principal)
            .bind(q)
            .bind(input.collection_id)
            .bind(i64::from(count))
            .bind(&scopes)
            .bind(&folded)
    };
    // Multiple decisions can point into a single new manual. Search past
    // those collisions before spending spare slots on earlier versions.
    // Keep the previous maximum candidate count and ordinary one-read path.
    let mut count = limit;
    let hits = loop {
        let mut rows = fetch(count).fetch_all(&mut **tx).await?;
        let exhausted = rows.len() < count as usize;
        if let Some(hit) = &named {
            references::include(&mut rows, hit);
        }
        // A different instruction may be just past a draft or repeated
        // copy. Look ahead by at most one candidate batch for either.
        if !exhausted
            && count == limit
            && (rows.iter().any(editions::needs_neighbor) || editions::has_copies(&rows))
        {
            count += hybrid::BATCH as u32;
            continue;
        }
        let window = precedence::window(tx, principal, rows, Some(q), limit as usize).await?;
        if exhausted || window.primary >= limit as usize || count == 100 {
            break window.hits;
        }
        count = (2 * count).min(100);
    };
    if let Some((_, jit)) = changed {
        sqlx::query(
            "SELECT set_config('plan_cache_mode','auto',true),
            CASE WHEN $1 THEN set_config('jit','on',true) END",
        )
        .bind(jit.is_some())
        .execute(&mut **tx)
        .await?;
    }
    Ok((hits, named.as_ref().map(references::governing)))
}

async fn run(
    tx: &mut Tx<'_>,
    principal: Uuid,
    input: KnowledgeQuery,
    scopes: Option<Vec<Uuid>>,
    save_query: bool,
) -> Result<(Uuid, Vec<KnowledgeHit>), Error> {
    let start = Instant::now();
    let rows = ranked(tx, principal, &input, scopes).await?;
    // A filtered search for a missing collection and one for an inaccessible
    // collection must have identical results, including in the history.
    let search_id = crate::query_history::record(
        tx,
        principal,
        input.collection_id,
        save_query.then_some(input.query.trim()),
        &rows,
        start.elapsed().as_millis() as i64,
    )
    .await?;
    Ok((search_id, rows))
}

pub(super) async fn resolve(
    tx: &mut Tx<'_>,
    principal: Uuid,
    id: Uuid,
) -> Result<KnowledgeHit, Error> {
    sqlx::query_as(
        "SELECT *,content excerpt FROM readable_passages WHERE principal_id=$1 AND citation_id=$2",
    )
    .bind(principal)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)
}

impl Store {
    pub async fn search_and_save(
        &self,
        human: &Human,
        input: KnowledgeQuery,
    ) -> Result<Vec<KnowledgeHit>, Error> {
        Ok(self.search_with_receipt(human, input, true).await?.1)
    }

    pub async fn search_with_receipt(
        &self,
        human: &Human,
        input: KnowledgeQuery,
        save: bool,
    ) -> Result<(Uuid, Vec<KnowledgeHit>), Error> {
        self.local_search(human, input, save, None).await
    }

    /// Authenticate and run a local search without a second trip through
    /// the pool. None means authentication failed; an authorized empty
    /// result still has a receipt. No remote calls may use this path.
    pub async fn search_for_session(
        &self,
        token: &str,
        input: KnowledgeQuery,
        save: bool,
    ) -> Result<Option<(Uuid, Vec<KnowledgeHit>)>, Error> {
        let (human, connection) = {
            let _stage = crate::search_timing::Stage::Authentication.enter();
            match self.authenticate_with_connection(token).await {
                Err(Error::Denied) => return Ok(None),
                result => result?,
            }
        };
        self.local_search(&human, input, save, Some(connection))
            .await
            .map(Some)
    }

    async fn local_search(
        &self,
        human: &Human,
        input: KnowledgeQuery,
        save: bool,
        mut authenticated: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
    ) -> Result<(Uuid, Vec<KnowledgeHit>), Error> {
        // A local, read-only lookup can rank again once with current
        // permissions. Do not replay a processor call or a worker action.
        let mut retry = true;
        loop {
            let _stage = crate::search_timing::Stage::CandidateAccess.enter();
            // Authentication (including any last-use update) is outside
            // this transaction. Every attempt still locks and rechecks the
            // principal and session and installs its own reader context.
            let mut tx = match authenticated.take() {
                Some(connection) => sqlx::Transaction::begin(connection, None).await?,
                None => crate::search_timing::begin(&self.pool, None).await?,
            };
            current_human(&mut tx, human).await?;
            match run(&mut tx, human.id(), input.clone(), None, save).await {
                Err(Error::Conflict(crate::query_history::RESULTS_CHANGED)) if retry => {
                    tx.rollback().await?;
                    retry = false;
                }
                result => {
                    let rows = result?;
                    let _stage = crate::search_timing::Stage::ReceiptCommit.enter();
                    tx.commit().await?;
                    return Ok(rows);
                }
            }
        }
    }

    pub async fn search_knowledge(
        &self,
        human: &Human,
        input: KnowledgeQuery,
    ) -> Result<Vec<KnowledgeHit>, Error> {
        Ok(self.search_with_receipt(human, input, false).await?.1)
    }

    pub async fn resolve_knowledge_hit(
        &self,
        human: &Human,
        citation_id: Uuid,
    ) -> Result<KnowledgeHit, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let hit = resolve(&mut tx, human.id, citation_id).await?;
        tx.commit().await?;
        Ok(hit)
    }

    pub async fn knowledge_history(
        &self,
        human: &Human,
        before: Option<Uuid>,
    ) -> Result<Vec<SearchLog>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let rows=sqlx::query_as("SELECT id,at,collection_id,hits,elapsed_ms,feedback_revision,feedback,visible_search_text(id,$1) AS query FROM knowledge_queries
            WHERE principal_id=$1 AND (expires_at IS NULL OR expires_at>statement_timestamp())
              AND ($2::uuid IS NULL OR (at,id)<(SELECT at,id FROM knowledge_queries
              WHERE id=$2 AND principal_id=$1 AND (expires_at IS NULL OR expires_at>statement_timestamp()))) ORDER BY at DESC,id DESC LIMIT 50")
            .bind(human.id).bind(before).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(rows)
    }
}

impl Store {
    /// Pin all passages that will be sent to a processor. Reload them together
    /// before use so a stale grant cannot be replaced by a fresh one silently.
    pub async fn record_evidence(
        &self,
        human: &Human,
        profile: Uuid,
        inputs: &[KnowledgeHit],
    ) -> Result<Uuid, Error> {
        if !(1..=24).contains(&inputs.len()) {
            return Err(Error::Invalid("evidence count"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO knowledge_evidence(id,principal_id,profile_id,count) VALUES($1,$2,$3,$4)",
        )
        .bind(id)
        .bind(human.id)
        .bind(profile)
        .bind(inputs.len() as i16)
        .execute(&mut *tx)
        .await?;
        for (pos, hit) in inputs.iter().enumerate() {
            sqlx::query("INSERT INTO knowledge_dependencies(evidence_id,position,citation_id,binding,generation,digest,precedence_id)
                SELECT $1,$2,citation_id,binding,generation,digest,$8 FROM readable_passages
                WHERE citation_id=$3 AND principal_id=$4 AND binding=$5 AND generation=$6 AND digest=$7
                  AND (precedence->>'decision_id')::uuid IS NOT DISTINCT FROM $8
                ON CONFLICT DO NOTHING RETURNING position")
                .bind(id).bind(pos as i16).bind(hit.citation_id).bind(human.id).bind(hit.binding)
                .bind(hit.generation).bind(&hit.digest).bind(hit.precedence.as_ref().map(|p|p.decision_id))
                .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        }
        tx.commit().await?;
        Ok(id)
    }

    pub async fn knowledge_evidence(
        &self,
        human: &Human,
        id: Uuid,
    ) -> Result<Vec<KnowledgeHit>, Error> {
        Ok(self.check_knowledge_answer(human, id, &[]).await?.0)
    }

    /// Reopen the complete manifest before crediting a quotation, including
    /// procedures the model read but left out of the proposed answer.
    pub async fn check_knowledge_answer(
        &self,
        human: &Human,
        id: Uuid,
        quotes: &[(Uuid, &str)],
    ) -> Result<(Vec<KnowledgeHit>, Option<precedence::AnswerHold>), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let hits:Vec<KnowledgeHit>=sqlx::query_as("WITH current_inputs AS (
            SELECT p.*,p.content excerpt,k.position,e.count expected FROM knowledge_evidence e
            JOIN knowledge_dependencies k ON e.id=k.evidence_id
            JOIN readable_passages p ON p.citation_id=k.citation_id AND p.principal_id=e.principal_id
                AND p.binding=k.binding AND p.generation=k.generation AND p.digest=k.digest
                AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM k.precedence_id
            WHERE e.id=$1 AND e.principal_id=$2
        ) SELECT * FROM current_inputs WHERE expected=(SELECT count(*) FROM current_inputs) ORDER BY position")
            .bind(id).bind(human.id).fetch_all(&mut *tx).await?;
        if hits.is_empty() {
            return Err(Error::NotFound);
        }
        let conflict = brief::comparisons::one_sided(&mut tx, human, &hits, quotes).await?;
        tx.commit().await?;
        Ok((hits, conflict))
    }
}

#[cfg(test)]
mod tests {
    use super::ascii_literal_ids;
    use std::collections::BTreeSet;

    #[test]
    fn ascii_literal_classification_matches_postgres_lower_contract() {
        let labels = BTreeSet::from(["OPS-7", "ops-08"]);
        assert_eq!(
            ascii_literal_ids(&labels, "ops-7"),
            Some(BTreeSet::from(["OPS-7".to_owned()]))
        );
        assert_eq!(
            ascii_literal_ids(&labels, "OPS-08"),
            Some(BTreeSet::from(["ops-08".to_owned()]))
        );
        let unicode = BTreeSet::from(["é-9"]);
        assert_eq!(ascii_literal_ids(&unicode, "é-9"), None);
    }
}
