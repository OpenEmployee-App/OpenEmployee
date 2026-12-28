use super::*;
use crate::{KnowledgeDocument, KnowledgeRecord, KnowledgeUse};
use chrono::{DateTime, Utc};
use openemployee_domain::{canonical_json, sha256};

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub external_id: String,
    pub title: String,
    pub expected_revision: i64,
    pub sha256: String,
}
fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
impl Source {
    pub(super) fn validate(&self, kind: InputKind) -> Result<(), Error> {
        if !super::super::valid(&self.external_id, 512)
            || !super::super::valid(&self.title, 512)
            || self.expected_revision < 0
            || !digest(&self.sha256)
            || kind == InputKind::Text
        {
            return Err(Error::Invalid("media source"));
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Segment {
    pub locator: Locator,
    pub projection_sha256: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<Vec<Cue>>,
}

#[derive(Serialize, Deserialize)]
pub struct Item {
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive: Option<DriveSource>,
    pub segments: Vec<Segment>,
    pub truncated: bool,
}

#[derive(Serialize, FromRow)]
pub struct Review {
    pub id: Uuid,
    pub digest: String,
    pub payload: Option<Json<Item>>,
    pub publication: Option<Json<Publication>>,
    pub expires_at: DateTime<Utc>,
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<Coverage>,
}

fn matches(kind: InputKind, loc: &Locator) -> bool {
    matches!(
        (kind, loc),
        (InputKind::Image, Locator::Image { page: None, .. })
            | (InputKind::Pdf, Locator::Image { page: Some(_), .. })
            | (InputKind::Audio, Locator::Audio { .. })
            | (InputKind::Video, Locator::Video { .. })
    )
}

async fn load(tx: &mut Tx<'_>, id: Uuid) -> Result<Review, Error> {
    let mut review: Review = sqlx::query_as("SELECT * FROM knowledge_media_reviews WHERE id=$1 AND expires_at>clock_timestamp() FOR UPDATE")
        .bind(id).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)?;
    review.coverage = review
        .payload
        .as_ref()
        .and_then(|item| Coverage::from_segments(&item.segments, item.truncated));
    Ok(review)
}

fn fingerprint(id: Uuid, payload: &Item, embeddings: &[Vec<f32>]) -> Result<String, Error> {
    Ok(sha256(&canonical_json(&serde_json::to_value((
        id, payload, embeddings,
    ))?)))
}

impl Store {
    pub async fn stage_media(
        &self,
        who: &Human,
        run: &Run,
        segments: Vec<Segment>,
        embeddings: Vec<Vec<f32>>,
        truncated: bool,
    ) -> Result<Review, Error> {
        if !(1..=20).contains(&segments.len())
            || segments.len() != embeddings.len()
            || segments.iter().any(|s| {
                !s.locator.valid()
                    || !matches(run.scope.kind, &s.locator)
                    || !s.valid_transcript(run.transcribe())
                    || !digest(&s.projection_sha256)
                    || !super::super::valid(&s.description, 512)
                    || s.description.split_whitespace().count() > 192
            })
        {
            return Err(Error::Invalid("media representations"));
        }
        let payload = Item {
            source: run.scope.source.clone().ok_or(Error::Denied)?,
            drive: run.scope.drive.clone(),
            segments,
            truncated,
        };
        let vectors: Vec<Vec<f32>> = embeddings
            .into_iter()
            .map(|v| normalize(v, run.dimensions))
            .collect::<Result<_, _>>()?;
        let digest = fingerprint(run.id, &payload, &vectors)?;
        let mut tx = self.pool.begin().await?;
        run.check(&mut tx, who, true).await?;
        let saved=sqlx::query("INSERT INTO knowledge_media_reviews(id,digest,payload,embeddings) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(run.id).bind(digest).bind(Json(&payload)).bind(Json(&vectors)).execute(&mut *tx).await?;
        if saved.rows_affected() != 1 {
            return Err(Error::Conflict("media review already exists"));
        }
        let review = load(&mut tx, run.id).await?;
        tx.commit().await?;
        Ok(review)
    }

    pub async fn pending_media(&self, who: &Human, collection: Uuid) -> Result<Vec<Review>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        sources::verified(&mut tx, who).await?;
        sqlx::query("DELETE FROM knowledge_media_reviews WHERE id IN (SELECT id FROM knowledge_media_reviews
            WHERE expires_at<=clock_timestamp() ORDER BY expires_at FOR UPDATE SKIP LOCKED LIMIT 64)")
            .execute(&mut *tx).await?;
        let ids:Vec<Uuid>=sqlx::query_scalar("SELECT v.id FROM knowledge_media_reviews v JOIN knowledge_media_calls a ON a.reservation_id=v.id
            JOIN knowledge_media_config g ON g.id=a.config_id JOIN processing_reservations r ON r.id=v.id
            WHERE g.collection_id=$1 AND r.operator_id=$2 AND g.disabled_at IS NULL AND v.publication IS NULL AND v.expires_at>clock_timestamp()
            ORDER BY v.expires_at DESC,v.id LIMIT 20")
            .bind(collection).bind(who.id()).fetch_all(&mut *tx).await?;
        let mut rows = vec![];
        for id in ids {
            let access = recorded(&mut tx, id, who.id()).await?;
            match access.recheck(&mut tx, who, true).await {
                Ok(()) => rows.push(load(&mut tx, id).await?),
                Err(Error::Denied | Error::Conflict(_) | Error::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn discard_media(&self, who: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        sources::verified(&mut tx, who).await?;
        sqlx::query(
            "DELETE FROM knowledge_media_reviews v USING processing_reservations r
            WHERE v.id=$1 AND v.id=r.id AND r.operator_id=$2 AND v.publication IS NULL",
        )
        .bind(id)
        .bind(who.id())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn publish_media(
        &self,
        who: &Human,
        id: Uuid,
        digest: &str,
        accept_partial: bool,
    ) -> Result<Publication, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        sources::verified(&mut tx, who).await?;
        let record = recorded(&mut tx, id, who.id()).await?;
        let linked = drive::writer(&mut tx, who, record.collection_id).await?;
        if linked != record.source_citation.is_some() {
            return Err(Error::Denied);
        }
        let review = load(&mut tx, id).await?;
        if review.digest != digest {
            return Err(Error::Conflict("media review changed"));
        }
        if let Some(Json(receipt)) = review.publication {
            if linked {
                record.recheck(&mut tx, who, true).await?;
            }
            let kind = serde_json::from_value(json!(record.media_type))?;
            let acl = approve(
                &mut tx,
                who,
                record.collection_id,
                record.config_id,
                kind,
                true,
                record.transcribe,
            )
            .await?;
            if acl.binding != record.binding || acl.generation != record.generation {
                return Err(Error::Denied);
            }
            tx.commit().await?;
            return Ok(receipt);
        }
        record.recheck(&mut tx, who, true).await?;
        let Json(item) = review.payload.ok_or(Error::Denied)?;
        let Json(vectors): Json<Vec<Vec<f32>>> =
            sqlx::query_scalar("SELECT embeddings FROM knowledge_media_reviews WHERE id=$1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await?;
        if item.truncated && !accept_partial {
            return Err(Error::Conflict("confirm partial media coverage"));
        }
        if vectors.len() != item.segments.len()
            || fingerprint(id, &item, &vectors)? != digest
            || item
                .segments
                .iter()
                .any(|s| !s.valid_transcript(record.transcribe))
        {
            return Err(Error::Conflict("media review integrity check failed"));
        }
        let receipt = if let Some(original) = &item.drive {
            if record.source_citation != Some(original.citation_id) {
                return Err(Error::Denied);
            }
            let scope = approve(
                &mut tx,
                who,
                record.collection_id,
                record.config_id,
                InputKind::from_format(&original.format)?,
                true,
                record.transcribe,
            )
            .await?;
            original.recheck(&mut tx, who, &scope).await?;
            drive::attach(&mut tx, who, record.config_id, original, &item, &vectors).await?
        } else {
            if linked {
                return Err(Error::Denied);
            }
            let doc = KnowledgeDocument {
                external_id: item.source.external_id,
                title: item.source.title,
                source_revision: format!("media:{}:{}", item.source.sha256, record.config_id),
                authority: KnowledgeUse::Reference,
                url: None,
                effective_from: None,
                effective_until: None,
                records: item
                    .segments
                    .iter()
                    .map(|s| KnowledgeRecord {
                        locator: s.locator.label(),
                        text: format!("Reviewed media description: {}", s.description),
                    })
                    .collect(),
            };
            let receipt = publish::upsert(
                &mut tx,
                record.collection_id,
                Some(item.source.expected_revision),
                &doc,
            )
            .await?;
            let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM knowledge_passages WHERE object_id=$1 AND revision=$2 ORDER BY ordinal",
        )
        .bind(receipt.object_id)
        .bind(receipt.revision)
        .fetch_all(&mut *tx)
        .await?;
            if ids.len() != vectors.len() {
                return Err(Error::Conflict("media segment count changed"));
            }
            for ((id, segment), vector) in ids.into_iter().zip(item.segments).zip(vectors) {
                sqlx::query("INSERT INTO knowledge_media_segments(citation_id,config_id,source_sha256,projection_sha256,locator,embedding,source_truncated,transcript)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
                .bind(id).bind(record.config_id).bind(&item.source.sha256).bind(segment.projection_sha256)
                .bind(Json(segment.locator)).bind(vector).bind(item.truncated).bind(segment.transcript.map(Json)).execute(&mut *tx).await?;
            }
            receipt
        };
        sqlx::query("UPDATE knowledge_media_reviews SET publication=$2,payload=NULL,embeddings=NULL WHERE id=$1")
            .bind(id).bind(Json(&receipt)).execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id(),
            None,
            "knowledge.media_published",
            json!({"collection":record.collection_id,
            "object":receipt.object_id,"revision":receipt.revision,"configuration":record.config_id,
            "partial":item.truncated}),
        )
        .await?;
        tx.commit().await?;
        Ok(receipt)
    }
}
