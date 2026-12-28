use super::*;
use std::time::Instant;

#[derive(Default)]
pub(in crate::knowledge) struct Initial {
    pub title: String,
    pub question: String,
    pub mentions: Vec<String>,
}

impl Initial {
    pub fn new(title: &str, lease: &Lease, filtered: &Value) -> Self {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut initial = Self {
            title,
            ..Self::default()
        };
        let Some(question) = filtered["research_brief"]["question"].as_str() else {
            return initial;
        };
        if lease.input["research_brief"]["question"] != question {
            // The title can itself be a copy of the private question.
            return Self::default();
        }
        if lease.input.get("reviewed_calculation").is_some() {
            return initial;
        }
        // Exact references are useful even near the end of a long request.
        // Never truncate an identifier to fit the lexical query limit.
        for token in question.split_whitespace() {
            let id = token.trim_matches(|c: char| !c.is_alphanumeric());
            if valid(id, 512) && id.contains(|c: char| c.is_ascii_digit()) {
                let id = id.to_lowercase();
                if !initial.mentions.contains(&id) {
                    initial.mentions.push(id);
                }
                if initial.mentions.len() == 16 {
                    break;
                }
            }
        }
        let query = question.split_whitespace().collect::<Vec<_>>().join(" ");
        if valid(&query, 512) && !query.eq_ignore_ascii_case(&initial.title) {
            initial.question = query;
        }
        initial
    }

    pub async fn visible(
        &self,
        tx: &mut Tx<'_>,
        agent: Uuid,
        scopes: &BTreeSet<Uuid>,
    ) -> Result<Vec<KnowledgeHit>, Error> {
        if scopes.is_empty() || self.title.is_empty() {
            return Ok(vec![]);
        }
        if self.mentions.is_empty() && self.question.is_empty() {
            return candidates(tx, agent, scopes, &self.title).await;
        }
        let start = Instant::now();
        let collections = scopes.iter().copied().collect::<Vec<_>>();
        let mut hits: Vec<KnowledgeHit> = if self.mentions.is_empty() {
            vec![]
        } else {
            sqlx::query_as(
                "SELECT *,content excerpt FROM readable_passages
                 WHERE principal_id=$1 AND collection_id=ANY($2) AND lower(external_id)=ANY($3)
                 ORDER BY ordinal,array_position($3,lower(external_id)),object_id LIMIT 8",
            )
            .bind(agent)
            .bind(&collections)
            .bind(&self.mentions)
            .fetch_all(&mut **tx)
            .await?
        };
        // Merge both rankings into one bounded search and one history receipt.
        let mut lexical = Vec::new();
        for query in [&self.question, &self.title] {
            if query.is_empty() || hits.len() == 8 {
                continue;
            }
            let input = KnowledgeQuery {
                query: query.clone(),
                collection_id: None,
                limit: Some(8),
            };
            lexical.extend(
                search::ranked(tx, agent, &input, Some(collections.clone()))
                    .await?
                    .into_iter()
                    .enumerate(),
            );
        }
        lexical.sort_by_key(|(rank, _)| *rank);
        let mut seen: BTreeSet<_> = hits.iter().map(|hit| hit.citation_id).collect();
        hits.extend(
            lexical
                .into_iter()
                .map(|(_, hit)| hit)
                .filter(|hit| seen.insert(hit.citation_id))
                .take(8 - hits.len()),
        );
        crate::query_history::record(
            tx,
            agent,
            None,
            None,
            &hits,
            start.elapsed().as_millis() as i64,
        )
        .await?;
        Ok(hits)
    }
}
