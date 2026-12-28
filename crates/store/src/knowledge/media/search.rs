use super::*;
use std::time::Instant;

#[derive(Serialize)]
pub struct Match {
    pub sample_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<Vec<Cue>>,
    pub hit: KnowledgeHit,
    pub similarity: f64,
    pub location: Locator,
    pub source_sha256: String,
    pub projection_sha256: String,
    pub model_revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
}

#[derive(FromRow)]
struct Candidate {
    sample_id: Uuid,
    description: Option<String>,
    transcript: Option<Json<Vec<Cue>>>,
    citation_id: Uuid,
    similarity: f64,
    locator: Json<Locator>,
    source_sha256: String,
    projection_sha256: String,
}

impl Store {
    /// Exact cosine on normalized arrays. Apply the source ACL before
    /// ranking, fuse each channel once, then hydrate fresh source records.
    pub async fn search_media(
        &self,
        who: &Human,
        run: &Run,
        query: Option<&str>,
        embeddings: Vec<Vec<f32>>,
        limit: usize,
        started: Instant,
    ) -> Result<Vec<Match>, Error> {
        if !(1..=20).contains(&embeddings.len())
            || !(1..=24).contains(&limit)
            || (run.scope.kind == InputKind::Text) != query.is_some()
            || query.is_some_and(|s| !super::super::valid(s, 512))
        {
            return Err(Error::Invalid("media query"));
        }
        let query = query.unwrap_or("");
        let vectors = embeddings
            .into_iter()
            .map(|v| normalize(v, run.dimensions))
            .collect::<Result<Vec<_>, _>>()?;
        let mut tx = self.pool.begin().await?;
        run.check(&mut tx, who, false).await?;
        let access = &run.scope.access;
        sqlx::query("SET LOCAL statement_timeout='15s'")
            .execute(&mut *tx)
            .await?;
        let candidates: Vec<Candidate> = sqlx::query_as(include_str!("rank.sql"))
            .bind(access.config_id)
            .bind(who.id())
            .bind(access.collection_id)
            .bind(query)
            .bind(Json(vectors))
            .bind(limit as i64)
            .bind(run.id)
            .fetch_all(&mut *tx)
            .await?;
        let ids = candidates
            .iter()
            .filter(|c| !matches!(c.locator.0, Locator::Image { .. }))
            .map(|c| c.sample_id)
            .collect::<Vec<_>>();
        let mut coverage = coverage::published(&mut tx, who.id(), &ids).await?;
        run.check(&mut tx, who, false).await?;
        let mut hits = vec![];
        for row in candidates {
            let hit = super::super::search::resolve(&mut tx, who.id(), row.citation_id).await?;
            if hit.binding != access.binding
                || hit.generation != access.generation
                || hit.collection_id != access.collection_id
            {
                return Err(Error::Denied);
            }
            hits.push(Match {
                sample_id: row.sample_id,
                description: row.description,
                transcript: row.transcript.map(|c| c.0),
                hit,
                similarity: row.similarity.clamp(-1.0, 1.0),
                location: row.locator.0,
                source_sha256: row.source_sha256,
                projection_sha256: row.projection_sha256,
                model_revision: run.model_revision.clone(),
                coverage: coverage.remove(&row.sample_id),
            });
        }
        let history = hits.iter().map(|row| row.hit.clone()).collect::<Vec<_>>();
        crate::query_history::record(
            &mut tx,
            who.id(),
            Some(access.collection_id),
            None,
            &history,
            started.elapsed().as_millis().min(i64::MAX as u128) as i64,
        )
        .await?;
        tx.commit().await?;
        Ok(hits)
    }

    pub async fn media_provenance(&self, who: &Human, citation: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        drive::sample_target(&mut tx, who, citation).await?;
        let mut coverage = coverage::published(&mut tx, who.id(), &[citation]).await?;
        let mut value: Value=sqlx::query_scalar("SELECT jsonb_build_object(
            'locator',s.locator,'source_sha256',s.source_sha256,'projection_sha256',s.projection_sha256,
            'model_revision',g.model_revision,'source_revision',p.source_revision,'revision',p.revision,
            'citation_id',p.citation_id,'sample_id',s.sample_id,'url',p.url,'description',s.description,
            'current_configuration',g.disabled_at IS NULL,'original_retained',false) ||
            CASE WHEN s.transcript IS NULL THEN '{}'::jsonb ELSE jsonb_build_object('transcript',s.transcript) END
            FROM knowledge_rankable_media s JOIN knowledge_media_config g ON g.id=s.config_id
            JOIN readable_passages p ON p.citation_id=s.citation_id AND p.collection_id=g.collection_id
            WHERE p.principal_id=$1 AND s.sample_id=$2")
            .bind(who.id()).bind(citation).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        if let Some(source) = coverage.remove(&citation) {
            value["coverage"] = json!(source);
        }
        tx.commit().await?;
        Ok(value)
    }
}
