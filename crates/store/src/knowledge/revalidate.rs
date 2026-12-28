//! A scan proves that an item exists. A read under a viewer's own identity
//! must return the very same fields before an indexed copy can be disclosed.
use super::*;
use openemployee_domain::{canonical_json, sha256};

pub struct ReadCheck {
    object: Uuid,
    nonce: Uuid,
    pub(super) viewer: Uuid,
    pending: Option<PendingRead>,
}

/// A private report can be opened without ever searching the index. Order
/// overlapping personal reads even when no object or cached grant exists.
struct PendingRead {
    scope: String,
    nonce: Uuid,
}

impl PendingRead {
    async fn start(
        tx: &mut Tx<'_>,
        viewer: Uuid,
        identity: Option<Uuid>,
        collection: Uuid,
        item: &str,
    ) -> Result<Option<Self>, Error> {
        let Some(identity) = identity else {
            return Ok(None);
        };
        let scope = sha256(&canonical_json(&json!([
            viewer, identity, collection, item
        ])));
        let nonce = Uuid::new_v4();
        // Reap abandoned requests in small batches. Never wait for another
        // transaction's cleanup or remove the row being renewed here.
        sqlx::query("WITH claimed AS (
            INSERT INTO knowledge_pending_personal_reads(scope_digest,nonce,expires_at)
            VALUES($1,$2,statement_timestamp()+interval '5 minutes')
            ON CONFLICT(scope_digest) DO UPDATE SET nonce=excluded.nonce,expires_at=excluded.expires_at
            RETURNING scope_digest
        ), expired AS (
            SELECT scope_digest FROM knowledge_pending_personal_reads
            WHERE expires_at<=statement_timestamp() AND scope_digest<>(SELECT scope_digest FROM claimed)
            ORDER BY expires_at LIMIT 32 FOR UPDATE SKIP LOCKED
        ) DELETE FROM knowledge_pending_personal_reads p USING expired e
          WHERE p.scope_digest=e.scope_digest")
            .bind(&scope).bind(nonce).execute(&mut **tx).await?;
        Ok(Some(Self { scope, nonce }))
    }

    async fn consume(self, tx: &mut Tx<'_>) -> Result<bool, Error> {
        let result = sqlx::query(
            "DELETE FROM knowledge_pending_personal_reads
            WHERE scope_digest=$1 AND nonce=$2 AND expires_at>clock_timestamp()",
        )
        .bind(self.scope)
        .bind(self.nonce)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

pub struct CachedRead {
    pending: Option<PendingRead>,
    indexed: Option<IndexedRead>,
}

#[derive(FromRow)]
struct IndexedRead {
    object: Uuid,
    viewer: Uuid,
    nonce: Uuid,
    previous_expiry: DateTime<Utc>,
}

pub(super) async fn suspend(
    tx: &mut Tx<'_>,
    viewer: Uuid,
    identity: Option<Uuid>,
    collection: Uuid,
    item: &str,
) -> Result<Option<CachedRead>, Error> {
    // Include pending lookups. A late success must not restore evidence
    // after a newer provider denial, even when there was no prior grant.
    let pending = PendingRead::start(tx, viewer, identity, collection, item).await?;
    let indexed = sqlx::query_as(
        "WITH prior AS MATERIALIZED (
        SELECT g.object_id,g.principal_id,g.expires_at
        FROM knowledge_object_rights g JOIN knowledge_objects o ON o.id=g.object_id
        WHERE o.collection_id=$1 AND o.external_id=$2 AND g.principal_id=$3
        AND g.identity_id IS NOT DISTINCT FROM $4 FOR UPDATE OF g
    ) UPDATE knowledge_object_rights g SET expires_at=g.checked_at,confirming=$5
        FROM prior p WHERE g.object_id=p.object_id AND g.principal_id=p.principal_id
        RETURNING g.object_id AS object,g.principal_id AS viewer,g.confirming AS nonce,
          p.expires_at AS previous_expiry",
    )
    .bind(collection)
    .bind(item)
    .bind(viewer)
    .bind(identity)
    .bind(Uuid::new_v4())
    .fetch_optional(&mut **tx)
    .await?;
    Ok((pending.is_some() || indexed.is_some()).then_some(CachedRead { pending, indexed }))
}

pub(super) async fn begin(
    tx: &mut Tx<'_>,
    viewer: Uuid,
    source: &SourceAccess,
    item: &str,
    revision: &str,
) -> Result<ReadCheck, Error> {
    let nonce = Uuid::new_v4();
    // Invalidate the previous result even if the caller crashes during I/O.
    // A late success cannot overtake a newer denial.
    let object=sqlx::query_scalar("INSERT INTO knowledge_object_rights AS g
        (object_id,principal_id,revision,identity_id,reader_binding,collection_generation,confirming,checked_at,expires_at)
        SELECT o.id,$1,o.revision,$5,$6,$7,$8,statement_timestamp(),statement_timestamp()
        FROM knowledge_objects o JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
        WHERE o.collection_id=$2 AND NOT o.removed AND o.external_id=$3 AND r.source_revision=$4
        ON CONFLICT (object_id,principal_id) DO UPDATE SET revision=EXCLUDED.revision,
          identity_id=$5,reader_binding=$6,collection_generation=$7,confirming=$8,
          checked_at=statement_timestamp(),expires_at=statement_timestamp()
        RETURNING object_id")
        .bind(viewer).bind(source.collection).bind(item).bind(revision).bind(source.identity).bind(source.binding)
        .bind(source.generation).bind(nonce).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    Ok(ReadCheck {
        object,
        nonce,
        viewer,
        pending: None,
    })
}

pub(super) async fn finish(
    tx: &mut Tx<'_>,
    check: ReadCheck,
    source: &SourceAccess,
    document: &KnowledgeDocument,
) -> Result<bool, Error> {
    if let Some(pending) = check.pending
        && !pending.consume(tx).await?
    {
        return Ok(false);
    }
    let digest = sha256(&canonical_json(&serde_json::to_value(document)?));
    let result=sqlx::query("UPDATE knowledge_object_rights g SET confirming=NULL,expires_at=g.checked_at+interval '5 minutes'
        FROM knowledge_objects o JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
        JOIN knowledge_collections c ON c.id=o.collection_id
        JOIN knowledge_members m ON m.collection_id=c.id
        WHERE g.object_id=$1 AND g.principal_id=$2 AND g.confirming=$3
          AND g.identity_id IS NOT DISTINCT FROM $4 AND g.reader_binding=$5 AND g.collection_generation=$6
          AND m.principal_id=g.principal_id AND m.binding=g.reader_binding AND c.generation=g.collection_generation
          AND c.id=$7 AND c.origin='synchronized' AND NOT c.paused AND NOT c.refresh_required AND NOT o.removed
          AND o.id=g.object_id AND o.revision=g.revision AND r.digest=$8
          AND g.checked_at>statement_timestamp()-interval '5 minutes' RETURNING g.object_id")
        .bind(check.object).bind(check.viewer).bind(check.nonce).bind(source.identity).bind(source.binding)
        .bind(source.generation).bind(source.collection).bind(digest).fetch_optional(&mut **tx).await?;
    Ok(result.is_some())
}

async fn same_reader(tx: &mut Tx<'_>, human: &Human, prior: &SourceAccess) -> Result<(), Error> {
    let current = sources::access(tx, human, prior.connection, prior.collection).await?;
    if &current != prior || current.origin.as_deref() != Some("synchronized") {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Store {
    /// Resolve the exact still-readable binding before asking the mail server.
    /// A citation ID supplied by a caller is not authority to fetch a message.
    pub async fn citation_mailbox(
        &self,
        human: &Human,
        hit: &KnowledgeHit,
    ) -> Result<Option<SourceAccess>, Error> {
        if hit.origin != "synchronized" {
            return Ok(None);
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let (connection, provider): (Uuid, String) = sqlx::query_as(
            "SELECT k.id,k.provider FROM readable_passages p
             JOIN connections k ON k.id=p.connection_id
             WHERE p.principal_id=$1 AND p.citation_id=$2 AND p.collection_id=$3
               AND p.generation=$4 AND p.binding=$5 AND p.digest=$6 AND p.external_id=$7",
        )
        .bind(human.id)
        .bind(hit.citation_id)
        .bind(hit.collection_id)
        .bind(hit.generation)
        .bind(hit.binding)
        .bind(&hit.digest)
        .bind(&hit.external_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let mailbox = if provider == "imap" {
            Some(sources::access(&mut tx, human, connection, Some(hit.collection_id)).await?)
        } else {
            None
        };
        tx.commit().await?;
        Ok(mailbox)
    }

    /// A source search may see an update before the next full scan. It
    /// cannot establish reader proof or imply absence from omitted hits.
    pub async fn observe_source_hits(
        &self,
        human: &Human,
        prior: &SourceAccess,
        hits: &[KnowledgeDocument],
    ) -> Result<(), Error> {
        let mut items = Vec::with_capacity(hits.len());
        let mut digests = Vec::with_capacity(hits.len());
        for hit in hits {
            items.push(hit.external_id.as_str());
            digests.push(sha256(&canonical_json(&serde_json::to_value(hit)?)));
        }
        let mut tx = self.pool.begin().await?;
        same_reader(&mut tx, human, prior).await?;
        sqlx::query(
            "DELETE FROM knowledge_object_rights g USING knowledge_objects o
             JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
             JOIN unnest($1::text[], $2::text[]) seen(item,digest) ON seen.item=o.external_id
             WHERE o.collection_id=$3 AND NOT o.removed AND g.object_id=o.id
             AND g.principal_id=$4 AND g.identity_id IS NOT DISTINCT FROM $5
             AND g.reader_binding=$6 AND g.collection_generation=$7 AND r.digest<>seen.digest",
        )
        .bind(items)
        .bind(digests)
        .bind(prior.collection)
        .bind(human.id)
        .bind(prior.identity)
        .bind(prior.binding)
        .bind(prior.generation)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Earlier items can be withdrawn while the provider reads the rest of
    /// the batch. Resolve their exact revisions again at the disclosure edge.
    pub async fn readable_source_items(
        &self,
        human: &Human,
        prior: &SourceAccess,
        items: &[&str],
    ) -> Result<Vec<(String, String)>, Error> {
        let mut tx = self.pool.begin().await?;
        same_reader(&mut tx, human, prior).await?;
        let current = sqlx::query_as(
            "SELECT DISTINCT external_id,source_revision FROM readable_passages
             WHERE principal_id=$1 AND collection_id=$2 AND external_id=ANY($3)",
        )
        .bind(human.id)
        .bind(prior.collection)
        .bind(items)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(current)
    }

    pub async fn suspend_source_proof(
        &self,
        human: &Human,
        prior: &SourceAccess,
        item: &str,
    ) -> Result<Option<CachedRead>, Error> {
        if prior.identity.is_none() && prior.origin.as_deref() != Some("synchronized") {
            return Ok(None);
        }
        let mut tx = self.pool.begin().await?;
        let current = sources::access(&mut tx, human, prior.connection, prior.collection).await?;
        if &current != prior {
            return Err(Error::Denied);
        }
        let proof = suspend(
            &mut tx,
            human.id,
            prior.identity,
            prior.collection.ok_or(Error::Denied)?,
            item,
        )
        .await?;
        tx.commit().await?;
        Ok(proof)
    }

    /// Keep a matching earlier proof only if no newer read intervened.
    /// A different live revision is still a valid direct response; it
    /// does not authorize the contents of the stale synchronized copy.
    pub async fn resume_source_proof(
        &self,
        proof: CachedRead,
        normalize: impl FnOnce() -> Result<KnowledgeDocument, Error>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if let Some(pending) = proof.pending
            && !pending.consume(&mut tx).await?
        {
            return Err(Error::Denied);
        }
        let Some(proof) = proof.indexed else {
            tx.commit().await?;
            return Ok(());
        };
        let digest = sha256(&canonical_json(&serde_json::to_value(normalize()?)?));
        sqlx::query(
            "UPDATE knowledge_object_rights g SET confirming=NULL,
              expires_at=CASE WHEN r.digest=$4 THEN $5 ELSE g.checked_at END
            FROM knowledge_objects o JOIN knowledge_revisions r
              ON r.object_id=o.id AND r.revision=o.revision
            WHERE g.object_id=$1 AND g.principal_id=$2 AND g.confirming=$3
              AND o.id=g.object_id AND o.revision=g.revision AND NOT o.removed
            RETURNING g.object_id",
        )
        .bind(proof.object)
        .bind(proof.viewer)
        .bind(proof.nonce)
        .bind(digest)
        .bind(proof.previous_expiry)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn begin_source_read(
        &self,
        human: &Human,
        prior: &SourceAccess,
        item: &str,
        revision: &str,
    ) -> Result<ReadCheck, Error> {
        let mut tx = self.pool.begin().await?;
        same_reader(&mut tx, human, prior).await?;
        let pending = PendingRead::start(
            &mut tx,
            human.id,
            prior.identity,
            prior.collection.ok_or(Error::Denied)?,
            item,
        )
        .await?;
        let mut check = begin(&mut tx, human.id, prior, item, revision).await?;
        check.pending = pending;
        tx.commit().await?;
        Ok(check)
    }

    pub async fn confirm_source_read(
        &self,
        human: &Human,
        prior: &SourceAccess,
        check: ReadCheck,
        document: &KnowledgeDocument,
    ) -> Result<bool, Error> {
        if human.id != check.viewer {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        same_reader(&mut tx, human, prior).await?;
        let valid = finish(&mut tx, check, prior, document).await?;
        tx.commit().await?;
        Ok(valid)
    }
}
