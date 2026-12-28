use super::*;
use openemployee_connectors::DriveMedia;

pub enum DriveRequest<'a> {
    Pending,
    Search(Option<&'a str>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveSource {
    pub citation_id: Uuid,
    pub external_id: String,
    pub title: String,
    pub revision: i64,
    pub source_revision: String,
    pub url: String,
    pub version: String,
    pub format: String,
    pub size: u64,
    pub sha256: String,
}

pub(super) async fn attach(
    tx: &mut Tx<'_>,
    who: &Human,
    config: Uuid,
    original: &DriveSource,
    item: &Item,
    vectors: &[Vec<f32>],
) -> Result<Publication, Error> {
    let (object_id, revision, digest): (Uuid, i64, String) = sqlx::query_as(
        "SELECT object_id,revision,digest FROM readable_passages
         WHERE citation_id=$1 AND principal_id=$2 AND NOT EXISTS(
             SELECT FROM knowledge_drive_samples WHERE citation_id=$1 AND config_id=$3)",
    )
    .bind(original.citation_id)
    .bind(who.id())
    .bind(config)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict(
        "Drive revision already indexed or inaccessible",
    ))?;
    for (n, (sample, vector)) in item.segments.iter().zip(vectors).enumerate() {
        sqlx::query(
            "INSERT INTO knowledge_drive_samples(citation_id,config_id,ordinal,description,
            source_sha256,projection_sha256,locator,embedding,source_truncated,transcript)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        )
        .bind(original.citation_id)
        .bind(config)
        .bind(n as i32)
        .bind(&sample.description)
        .bind(&original.sha256)
        .bind(&sample.projection_sha256)
        .bind(Json(&sample.locator))
        .bind(vector)
        .bind(item.truncated)
        .bind(sample.transcript.as_ref().map(Json))
        .execute(&mut **tx)
        .await?;
    }
    Ok(Publication {
        object_id,
        revision,
        digest,
    })
}

pub(super) async fn require_visible(
    tx: &mut Tx<'_>,
    who: &Human,
    access: &Access,
    citation: Uuid,
) -> Result<(), Error> {
    let identity = access.source_identity.ok_or(Error::Denied)?;
    sqlx::query(
        "SELECT 1 FROM readable_passages p JOIN knowledge_object_rights r
            ON r.object_id=p.object_id AND r.principal_id=p.principal_id AND r.revision=p.revision
        JOIN knowledge_identities i ON i.id=r.identity_id AND i.principal_id=p.principal_id
        WHERE p.citation_id=$1 AND p.collection_id=$2 AND p.principal_id=$3 AND i.id=$4
          AND i.revoked_at IS NULL AND i.expires_at>clock_timestamp()
          AND r.confirming IS NULL AND r.expires_at>clock_timestamp()
          AND p.source_revision LIKE 'drive-media:%' AND p.ordinal=0 FOR SHARE OF r,i",
    )
    .bind(citation)
    .bind(access.collection_id)
    .bind(who.id())
    .bind(identity)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(())
}

impl DriveSource {
    pub(super) async fn recheck(
        &self,
        tx: &mut Tx<'_>,
        who: &Human,
        access: &Access,
    ) -> Result<(), Error> {
        require_visible(tx, who, access, self.citation_id).await?;
        if self.source_revision
            != format!(
                "drive-media:{}:{}:{}:{}",
                self.format, self.version, self.sha256, self.size
            )
        {
            return Err(Error::Denied);
        }
        sqlx::query(
            "SELECT 1 FROM readable_passages WHERE citation_id=$1 AND principal_id=$2
            AND collection_id=$3 AND external_id=$4 AND revision=$5 AND source_revision=$6
            AND title=$7 AND url=$8",
        )
        .bind(self.citation_id)
        .bind(who.id())
        .bind(access.collection_id)
        .bind(&self.external_id)
        .bind(self.revision)
        .bind(&self.source_revision)
        .bind(&self.title)
        .bind(&self.url)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        Ok(())
    }
}

impl Store {
    /// Resolve only for server-side revalidation, including an expired
    /// item grant. The caller must confirm the exact revision before serving it.
    pub async fn drive_sample_target(
        &self,
        who: &Human,
        sample: Uuid,
    ) -> Result<Option<(Uuid, String)>, Error> {
        let mut tx = self.pool.begin().await?;
        let target = sample_target(&mut tx, who, sample).await?;
        tx.commit().await?;
        Ok(target)
    }

    pub async fn drive_review_target(
        &self,
        who: &Human,
        review: Uuid,
    ) -> Result<Option<(Uuid, String)>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        sources::verified(&mut tx, who).await?;
        let row=sqlx::query_as(
            "SELECT g.collection_id,c.external_id FROM knowledge_media_calls c
             JOIN knowledge_media_config g ON g.id=c.config_id AND g.disabled_at IS NULL
             JOIN processing_reservations r ON r.id=c.reservation_id
             JOIN knowledge_media_reviews v ON v.id=c.reservation_id AND v.expires_at>clock_timestamp()
             WHERE c.reservation_id=$1 AND r.operator_id=$2 AND c.source_citation IS NOT NULL")
            .bind(review).bind(who.id()).fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        Ok(row)
    }

    /// Only server-side revalidation candidates; never send this inventory to a reader.
    pub async fn drive_media_targets(
        &self,
        who: &Human,
        collection: Uuid,
        request: DriveRequest<'_>,
    ) -> Result<Option<(crate::SourceAccess, Vec<(String, String)>)>, Error> {
        let mut tx = self.pool.begin().await?;
        let connection:Option<Uuid>=sqlx::query_scalar(
            "SELECT c.connection_id FROM knowledge_collections c JOIN connections k ON k.id=c.connection_id
             WHERE c.id=$1 AND c.origin='synchronized' AND k.provider='google.drive'")
            .bind(collection).fetch_optional(&mut *tx).await?;
        let Some(connection) = connection else {
            return Ok(None);
        };
        let access = sources::access(&mut tx, who, connection, Some(collection)).await?;
        let items = match request {
            DriveRequest::Pending => sqlx::query_as(
                "SELECT o.external_id,r.source_revision FROM knowledge_media_reviews v
                 JOIN knowledge_media_calls a ON a.reservation_id=v.id
                 JOIN processing_reservations pr ON pr.id=v.id
                 JOIN knowledge_media_config g ON g.id=a.config_id AND g.disabled_at IS NULL
                 JOIN knowledge_passages p ON p.id=a.source_citation
                 JOIN knowledge_objects o ON o.id=p.object_id AND o.revision=p.revision AND NOT o.removed
                 JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
                 WHERE g.collection_id=$1 AND o.collection_id=$1 AND pr.operator_id=$2
                   AND v.publication IS NULL AND v.expires_at>clock_timestamp() AND a.source_identity=$3
                 ORDER BY v.expires_at DESC,v.id LIMIT 20")
                .bind(collection).bind(who.id()).bind(access.identity).fetch_all(&mut *tx).await?,
            DriveRequest::Search(phrase) => sqlx::query_as(
            "SELECT o.external_id,r.source_revision FROM knowledge_objects o
             JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
             JOIN knowledge_passages p ON p.object_id=o.id AND p.revision=o.revision AND p.ordinal=0
             WHERE o.collection_id=$1 AND NOT o.removed AND EXISTS(
               SELECT FROM knowledge_drive_samples d JOIN knowledge_media_config g
                  ON g.id=d.config_id AND g.disabled_at IS NULL WHERE d.citation_id=p.id)
             ORDER BY (lower($2) IN (lower(o.external_id),lower(r.title))) DESC,r.observed_at DESC,o.id LIMIT 8",
        )
        .bind(collection)
        .bind(phrase.unwrap_or(""))
        .fetch_all(&mut *tx)
        .await?,
        };
        tx.commit().await?;
        Ok(Some((access, items)))
    }

    pub async fn drive_media_source(
        &self,
        who: &Human,
        collection: Uuid,
        config: Uuid,
        file: &DriveMedia,
    ) -> Result<DriveSource, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = InputKind::from_format(file.format)?;
        let access = approve(&mut tx, who, collection, config, kind, true, false).await?;
        let (citation_id,revision):(Uuid,i64)=sqlx::query_as(
            "SELECT citation_id,revision FROM readable_passages WHERE principal_id=$1 AND collection_id=$2
              AND external_id=$3 AND source_revision=$4 AND ordinal=0")
            .bind(who.id()).bind(collection).bind(&file.document.id).bind(&file.document.revision)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let source = DriveSource {
            citation_id,
            external_id: file.document.id.clone(),
            title: file.document.title.trim().to_owned(),
            revision,
            source_revision: file.document.revision.clone(),
            url: file.document.url.clone().ok_or(Error::Denied)?,
            version: file.version.clone(),
            format: file.format.to_owned(),
            size: file.size,
            sha256: file.sha256.clone(),
        };
        source.recheck(&mut tx, who, &access).await?;
        tx.commit().await?;
        Ok(source)
    }

    pub async fn drive_media_scope(
        &self,
        who: &Human,
        collection: Uuid,
        consent: Consent,
        selected: DriveSource,
    ) -> Result<Scope, Error> {
        if !(1..=4 * 1024 * 1024).contains(&selected.size) {
            return Err(Error::Invalid("Drive media size"));
        }
        let kind = InputKind::from_format(&selected.format)?;
        let source = Source {
            external_id: selected.external_id.clone(),
            title: selected.title.clone(),
            expected_revision: selected.revision,
            sha256: selected.sha256.clone(),
        };
        self.scope_for_media(who, collection, consent, kind, Some(source), Some(selected))
            .await
    }
}

pub(super) async fn sample_target(
    tx: &mut Tx<'_>,
    who: &Human,
    sample: Uuid,
) -> Result<Option<(Uuid, String)>, Error> {
    let row: Option<(Uuid, Uuid, String)> = sqlx::query_as(
        "SELECT c.connection_id,c.id,o.external_id
         FROM knowledge_drive_samples d JOIN knowledge_passages p ON p.id=d.citation_id
         JOIN knowledge_objects o ON o.id=p.object_id AND o.revision=p.revision AND NOT o.removed
         JOIN knowledge_collections c ON c.id=o.collection_id AND c.origin='synchronized'
         JOIN knowledge_media_config g ON g.collection_id=c.id AND g.id=d.config_id
         WHERE d.sample_id=$1 AND g.disabled_at IS NULL",
    )
    .bind(sample)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((connection, collection, item)) = row else {
        return Ok(None);
    };
    sources::access(tx, who, connection, Some(collection)).await?;
    Ok(Some((collection, item)))
}

pub(super) async fn writer(tx: &mut Tx<'_>, who: &Human, collection: Uuid) -> Result<bool, Error> {
    let kind = current_human(tx, who).await?;
    let source:Option<Uuid>=sqlx::query_scalar(
        "SELECT c.connection_id FROM knowledge_collections c JOIN connections k ON k.id=c.connection_id
         JOIN knowledge_members m ON m.collection_id=c.id AND m.principal_id=c.owner_id
         WHERE c.id=$1 AND c.owner_id=$2 AND c.owner_withdrawn_at IS NULL
           AND c.origin='synchronized' AND k.provider='google.drive' AND k.enabled
           AND NOT c.paused AND NOT c.refresh_required
           AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()) FOR UPDATE OF c")
        .bind(collection).bind(who.id()).fetch_optional(&mut **tx).await?;
    if let Some(id) = source {
        if kind != "admin" {
            return Err(Error::Denied);
        }
        sources::check_policy(tx, id, Some(collection)).await?;
        Ok(true)
    } else {
        publish::writer(tx, who, collection).await?;
        Ok(false)
    }
}

pub(super) async fn reset_scan(
    tx: &mut Tx<'_>,
    collection: Uuid,
    enabled: bool,
) -> Result<(), Error> {
    // A different file filter must never reuse a provider continuation.
    sqlx::query("UPDATE knowledge_sync SET lease_id=NULL,lease_until=NULL,scan_id=gen_random_uuid(),
        pages=0,cursor_secret=NULL,skip_progress=NULL,failed_at=NULL,failed_object_id=NULL,
        due_at=CASE WHEN state='throttled' AND due_at>clock_timestamp() THEN due_at ELSE clock_timestamp() END,
        state=CASE WHEN state='throttled' AND due_at>clock_timestamp() THEN state ELSE 'pending' END
        WHERE collection_id=$1").bind(collection).execute(&mut **tx).await?;
    if !enabled {
        sqlx::query("WITH retired AS (UPDATE knowledge_objects o SET removed=true
            FROM knowledge_revisions r WHERE o.collection_id=$1 AND NOT o.removed
            AND o.id=r.object_id AND o.revision=r.revision AND r.source_revision LIKE 'drive-media:%'
            RETURNING o.id) DELETE FROM knowledge_object_rights g USING retired WHERE g.object_id=retired.id")
            .bind(collection).execute(&mut **tx).await?;
    }
    Ok(())
}
