use super::*;
use openemployee_domain::{canonical_json, sha256};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeUse {
    Reference,
    Procedure,
    Record,
    Communication,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeRecord {
    pub locator: String,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeDocument {
    pub external_id: String,
    pub source_revision: String,
    pub title: String,
    pub url: Option<String>,
    pub authority: KnowledgeUse,
    pub effective_from: Option<DateTime<Utc>>,
    pub effective_until: Option<DateTime<Utc>>,
    pub records: Vec<KnowledgeRecord>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
pub struct Publication {
    pub object_id: Uuid,
    pub revision: i64,
    pub digest: String,
}

#[derive(Serialize)]
pub struct PublisherKey {
    pub id: Uuid,
    pub secret: String,
}

#[derive(FromRow, Serialize)]
pub struct PublisherView {
    pub id: Uuid,
    pub label: String,
    pub expires_at: DateTime<Utc>,
    pub last_used: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl KnowledgeDocument {
    /// A citation is shown to a reader, never used as a network endpoint.
    /// Notion's anchor is the compact form of the indexed block ID.
    pub fn valid_citation_url(url: &str, external_id: &str) -> bool {
        if url.len() > 2048 {
            return false;
        }
        let Some((base, anchor)) = url.split_once('#') else {
            return crate::checked_endpoint(url).is_ok();
        };
        let Ok(id) = Uuid::parse_str(external_id) else {
            return false;
        };
        !id.is_nil()
            && anchor == id.simple().to_string()
            && crate::checked_endpoint(base).is_ok_and(|u| {
                u.scheme() == "https"
                    && u.port().is_none()
                    && matches!(u.host_str(), Some("www.notion.so" | "notion.so"))
            })
    }

    pub(super) fn validate(&self) -> Result<(), Error> {
        if !valid(&self.external_id, 512)
            || !valid(&self.source_revision, 512)
            || !valid(&self.title, 1024)
            || self
                .url
                .as_ref()
                .is_some_and(|url| !Self::valid_citation_url(url, &self.external_id))
            || self
                .effective_from
                .zip(self.effective_until)
                .is_some_and(|(a, b)| a >= b)
            || self.records.is_empty()
            || self.records.len() > 2048
            || self.records.iter().any(|r| {
                !valid(&r.locator, 512) || r.text.trim().is_empty() || r.text.contains('\0')
            })
            || self.records.iter().map(|r| r.text.len()).sum::<usize>() > 1024 * 1024
        {
            return Err(Error::Invalid("knowledge document"));
        }
        Ok(())
    }
}

// Split within a section, never across its locator or access boundary. Bound
// bytes too, so a long unbroken identifier or a CJK paragraph fits a passage.
pub(super) fn passages(record: &KnowledgeRecord) -> Vec<&str> {
    passage_spans(&record.text)
        .into_iter()
        .map(|span| &record.text[span])
        .collect()
}

// Compute positions while splitting. Repeated phrases and overlapping
// windows cannot be located reliably by searching for the excerpt later.
pub(super) fn passage_spans(source: &str) -> Vec<std::ops::Range<usize>> {
    let mut parts = Vec::new();
    let base = source.len() - source.trim_start().len();
    let text = source.trim();
    let mut start = 0;
    while start < text.len() {
        let mut words = 0;
        let mut inside = false;
        let mut offsets = Vec::new();
        let mut end = text.len();
        for (pos, c) in text[start..].char_indices() {
            if pos + c.len_utf8() > 4096 {
                end = start + pos;
                break;
            }
            if c.is_whitespace() {
                inside = false
            } else if !inside {
                if words == 448 {
                    end = start + pos;
                    break;
                }
                offsets.push(start + pos);
                words += 1;
                inside = true;
            }
        }
        let window = &text[start..end];
        let body = window.trim();
        if !body.is_empty() {
            let offset = base + start + (window.len() - window.trim_start().len());
            parts.push(offset..offset + body.len());
        }
        if end == text.len() {
            break;
        }
        start = if words == 448 && end - start < 4096 {
            offsets[400]
        } else {
            end
        };
    }
    parts
}

pub(super) async fn upsert(
    tx: &mut Tx<'_>,
    collection: Uuid,
    expected: Option<i64>,
    doc: &KnowledgeDocument,
) -> Result<Publication, Error> {
    doc.validate()?;
    let digest = sha256(&canonical_json(&serde_json::to_value(doc)?));
    let (object_id, old, removed): (Uuid, i64, bool) = sqlx::query_as(
        "INSERT INTO knowledge_objects(id,collection_id,external_id)
        VALUES($1,$2,$3) ON CONFLICT (collection_id,external_id)
        DO UPDATE SET external_id=excluded.external_id RETURNING id,revision,removed",
    )
    .bind(Uuid::new_v4())
    .bind(collection)
    .bind(&doc.external_id)
    .fetch_one(&mut **tx)
    .await?;
    let prior: Option<(i64, String)> = sqlx::query_as(
        "SELECT revision,digest FROM knowledge_revisions WHERE object_id=$1 AND source_revision=$2",
    )
    .bind(object_id)
    .bind(&doc.source_revision)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((revision, previous)) = prior {
        if (!removed || expected.is_none()) && revision == old && digest == previous {
            if removed {
                // Older installations may still hold proofs from before
                // this item disappeared. Retire pending confirmations too.
                sqlx::query("DELETE FROM knowledge_object_rights WHERE object_id=$1")
                    .bind(object_id)
                    .execute(&mut **tx)
                    .await?;
            }
            return Ok(Publication {
                object_id,
                revision,
                digest,
            });
        }
        return Err(Error::Conflict("source revision already used"));
    }
    if expected.is_some_and(|value| value != old) {
        return Err(Error::Conflict("document revision changed"));
    }
    let revision = old + 1;
    sqlx::query("INSERT INTO knowledge_revisions(object_id,revision,source_revision,digest,title,url,authority,effective_from,effective_until)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)").bind(object_id).bind(revision).bind(&doc.source_revision).bind(&digest)
        .bind(&doc.title).bind(&doc.url).bind(serde_json::to_value(doc.authority)?.as_str())
        .bind(doc.effective_from).bind(doc.effective_until).execute(&mut **tx).await?;
    let mut ids = vec![];
    let mut locators = vec![];
    let mut bodies = vec![];
    for record in &doc.records {
        for part in passages(record) {
            ids.push(Uuid::new_v4());
            locators.push(record.locator.as_str());
            bodies.push(part);
        }
    }
    sqlx::query(concat!(
        "INSERT INTO knowledge_passages(id,object_id,revision,ordinal,locator,content,lexemes)
        SELECT id,$1,$2,n-1,locator,body,",
        include_str!("passage_lexemes.sql"),
        " FROM unnest($3::uuid[],$4::text[],$5::text[]) WITH ORDINALITY u(id,locator,body,n)",
    ))
    .bind(object_id)
    .bind(revision)
    .bind(ids)
    .bind(locators)
    .bind(bodies)
    .bind(&doc.title)
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE knowledge_objects SET revision=$2,removed=false WHERE id=$1")
        .bind(object_id)
        .bind(revision)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM knowledge_object_rights WHERE object_id=$1")
        .bind(object_id)
        .execute(&mut **tx)
        .await?;
    Ok(Publication {
        object_id,
        revision,
        digest,
    })
}

pub(super) async fn editable(
    tx: &mut Tx<'_>,
    collection: Uuid,
    expected: i64,
    doc: &KnowledgeDocument,
) -> Result<Publication, Error> {
    let result = upsert(tx, collection, Some(expected), doc).await?;
    if doc.url.is_none()
        && matches!(
            doc.authority,
            KnowledgeUse::Reference | KnowledgeUse::Procedure
        )
    {
        sqlx::query(
            "INSERT INTO knowledge_editable_text(object_id,revision,document)
            VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
        )
        .bind(result.object_id)
        .bind(result.revision)
        .bind(sqlx::types::Json(doc))
        .execute(&mut **tx)
        .await?;
    }
    Ok(result)
}

pub(super) async fn writer(tx: &mut Tx<'_>, human: &Human, id: Uuid) -> Result<(), Error> {
    current_human(tx, human).await?;
    sqlx::query("SELECT 1 FROM knowledge_collections WHERE id=$1 AND origin='published' AND NOT paused FOR UPDATE")
        .bind(id).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    sqlx::query(
        "SELECT 1 FROM knowledge_members WHERE collection_id=$1 AND principal_id=$2 AND can_publish
        AND (expires_at IS NULL OR expires_at>clock_timestamp())",
    )
    .bind(id)
    .bind(human.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(())
}

impl Store {
    pub async fn publish_knowledge(
        &self,
        human: &Human,
        id: Uuid,
        expected: i64,
        doc: KnowledgeDocument,
    ) -> Result<Publication, Error> {
        let mut tx = self.pool.begin().await?;
        writer(&mut tx, human, id).await?;
        let result = editable(&mut tx, id, expected, &doc).await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.published",
            json!({"collection":id,"object":result.object_id,"revision":result.revision}),
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn remove_knowledge(
        &self,
        human: &Human,
        id: Uuid,
        object: Uuid,
        expected: i64,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        writer(&mut tx, human, id).await?;
        sqlx::query("UPDATE knowledge_objects SET removed=true WHERE id=$1 AND collection_id=$2 AND revision=$3 RETURNING id")
            .bind(object).bind(id).bind(expected).fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("document revision changed"))?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.removed",
            json!({"collection":id,"object":object,"revision":expected}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn create_publisher(
        &self,
        human: &Human,
        collection: Uuid,
        label: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<PublisherKey, Error> {
        if !valid(label, 160) || expires_at <= Utc::now() {
            return Err(Error::Invalid("publisher"));
        }
        let mut tx = self.pool.begin().await?;
        if owned(&mut tx, human, collection).await?.0 != "published" {
            return Err(Error::Denied);
        }
        let id = Uuid::new_v4();
        let secret = format!("oep_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        sqlx::query(
            "INSERT INTO knowledge_publishers(id,collection_id,label,digest,issued_by,expires_at)
            VALUES($1,$2,$3,$4,$5,$6)",
        )
        .bind(id)
        .bind(collection)
        .bind(label)
        .bind(Sha256::digest(secret.as_bytes()).as_slice())
        .bind(human.id)
        .bind(expires_at)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.publisher_created",
            json!({"collection":collection,"publisher":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(PublisherKey { id, secret })
    }

    pub async fn knowledge_publishers(
        &self,
        human: &Human,
        collection: Uuid,
    ) -> Result<Vec<PublisherView>, Error> {
        let mut tx = self.pool.begin().await?;
        owned(&mut tx, human, collection).await?;
        let rows = sqlx::query_as(
            "SELECT id,label,expires_at,last_used,revoked_at FROM knowledge_publishers
            WHERE collection_id=$1 ORDER BY expires_at DESC,id",
        )
        .bind(collection)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn revoke_publisher(
        &self,
        human: &Human,
        collection: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        owned(&mut tx, human, collection).await?;
        sqlx::query(
            "UPDATE knowledge_publishers SET revoked_at=coalesce(revoked_at,clock_timestamp())
            WHERE id=$1 AND collection_id=$2 RETURNING id",
        )
        .bind(id)
        .bind(collection)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.publisher_revoked",
            json!({"collection":collection,"publisher":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn ingest_knowledge(
        &self,
        secret: &str,
        collection: Uuid,
        expected: i64,
        doc: KnowledgeDocument,
    ) -> Result<Publication, Error> {
        if secret.len() != 68 || !secret.starts_with("oep_") {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let digest = Sha256::digest(secret.as_bytes()).to_vec();
        sqlx::query("SELECT 1 FROM knowledge_collections c JOIN knowledge_publishers p ON p.collection_id=c.id
            WHERE c.id=$1 AND p.digest=$2 AND NOT c.paused AND c.origin='published' FOR UPDATE OF c")
            .bind(collection).bind(&digest).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let (id,owner):(Uuid,Uuid)=sqlx::query_as("UPDATE knowledge_publishers k SET last_used=clock_timestamp()
            FROM principals a WHERE a.enabled AND k.issued_by=a.id AND k.collection_id=$1 AND k.digest=$2
            AND k.expires_at>clock_timestamp() AND k.revoked_at IS NULL RETURNING k.id,k.issued_by")
            .bind(collection).bind(&digest).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let result = upsert(&mut tx, collection, Some(expected), &doc).await?;
        log(
            &mut tx,
            owner,
            None,
            "knowledge.ingested",
            json!({"collection":collection,"publisher":id,
            "object":result.object_id,"revision":result.revision}),
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }
}
