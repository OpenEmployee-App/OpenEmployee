//! A handbook is evidence for a suggestion, never a publication grant.
//! No worker, provider, or personal credential authenticates these operations.
use super::*;
use crate::{
    handbook::{self, Edition, Section},
    releases::at_checkpoint,
};
use openemployee_domain::{canonical_json, sha256};
use serde_json::Value;
use sqlx::types::Json;

mod independent;
mod proposals;
mod routine;
pub use independent::Independent;
pub use proposals::{Decision, Proposal};
pub(crate) use routine::after_approval;
pub use routine::{Authorize, TermRule};
#[cfg(test)]
mod tests;

const ACTION: &str = "knowledge.revise";

fn current_support(hit: &KnowledgeHit) -> Result<(), Error> {
    if hit
        .precedence
        .as_ref()
        .is_some_and(|m| m.status == precedence::Status::Superseded)
    {
        return Err(Error::Conflict(
            "use the governing source for this correction",
        ));
    }
    Ok(())
}

#[derive(FromRow, Serialize, Deserialize, PartialEq, Clone)]
struct Scope {
    seat_id: Uuid,
    team_id: Uuid,
    principal_id: Uuid,
    role_digest: String,
    policy_revision: i64,
    mode: String,
    collection_id: Uuid,
    generation: i64,
    binding: Uuid,
}

struct Access {
    scope: Scope,
    publish: bool,
    owner: bool,
    collection_owner: bool,
}

async fn manager(tx: &mut Tx<'_>, actor: Uuid, team: Uuid) -> Result<bool, Error> {
    let kind:String=sqlx::query_scalar(
        "SELECT kind FROM principals WHERE id=$1 AND enabled AND kind IN ('admin','employee') FOR SHARE")
        .bind(actor).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    if kind == "admin" {
        return Ok(true);
    }
    sqlx::query(
        "SELECT 1 FROM memberships WHERE principal_id=$1 AND team_id=$2 AND role='owner' FOR SHARE",
    )
    .bind(actor)
    .bind(team)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(false)
}

async fn access(
    tx: &mut Tx<'_>,
    who: &Human,
    collection: Uuid,
    seat: Uuid,
) -> Result<Access, Error> {
    current_human(tx, who).await?;
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    let admin = manager(tx, who.id(), team).await?;
    let scope:Scope=sqlx::query_as("SELECT s.id AS seat_id,s.team_id,s.principal_id,s.role_digest,
        s.policy_revision,s.mode,c.id AS collection_id,c.generation,m.binding
        FROM seats s JOIN principals p ON p.id=s.principal_id AND p.enabled
        JOIN knowledge_members m ON m.principal_id=s.principal_id
        JOIN knowledge_collections c ON c.id=m.collection_id
        WHERE s.id=$1 AND s.mode IN ('supervised','autonomous') AND NOT s.paused AND NOT s.release_pending
        AND c.id=$2 AND c.origin='published' AND NOT c.paused
        AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()) FOR UPDATE OF c FOR SHARE OF p,m")
        .bind(seat).bind(collection).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let (publish, owner): (bool, bool) = sqlx::query_as(
        "SELECT m.can_publish,c.owner_id=$1 AND c.owner_withdrawn_at IS NULL FROM knowledge_members m
        JOIN knowledge_collections c ON m.collection_id=c.id WHERE m.principal_id=$1 AND c.id=$2
        AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()) FOR SHARE OF m",
    )
    .bind(who.id())
    .bind(collection)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if !crate::live::controls(tx).await?.allows_effect(ACTION) {
        return Err(Error::Denied);
    }
    Ok(Access {
        scope,
        publish,
        owner: admin && owner,
        collection_owner: owner,
    })
}

struct Book {
    edition: Edition,
    evidence: Vec<KnowledgeHit>,
}

fn eligible(section: Section) -> bool {
    matches!(
        section,
        Section::Procedure
            | Section::Term
            | Section::Contact
            | Section::System
            | Section::Exception
            | Section::Method
    )
}

async fn book(tx: &mut Tx<'_>, who: &Human, scope: &Scope) -> Result<Book, Error> {
    let edition: Edition = sqlx::query_as(
        "SELECT * FROM seat_handbook_versions WHERE seat_id=$1 ORDER BY revision DESC LIMIT 1",
    )
    .bind(scope.seat_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Conflict("approve a cited handbook first"))?;
    if edition.role_digest != scope.role_digest
        || edition.sources.is_empty()
        || edition
            .sources
            .iter()
            .any(|s| s.collection_id != scope.collection_id)
    {
        return Err(Error::Conflict(
            "use a current handbook supported by this collection alone",
        ));
    }
    manager(tx, edition.approved_by, scope.team_id).await?;
    let evidence = handbook::passages(tx, scope.principal_id, &edition.sources, true).await?;
    handbook::passages(tx, who.id(), &edition.sources, false).await?;
    if edition.approved_by != who.id() {
        handbook::passages(tx, edition.approved_by, &edition.sources, false).await?;
    }
    Ok(Book { edition, evidence })
}

async fn readable(
    tx: &mut Tx<'_>,
    who: &Human,
    scope: &Scope,
    citation: Uuid,
) -> Result<KnowledgeHit, Error> {
    sqlx::query_as("SELECT p.*,p.content AS excerpt FROM readable_passages p JOIN readable_passages h
        USING (citation_id,collection_id,digest,revision) WHERE p.principal_id=$1 AND h.principal_id=$2
        AND p.collection_id=$3 AND p.citation_id=$4 AND p.binding=$5 AND p.generation=$6")
        .bind(scope.principal_id).bind(who.id()).bind(scope.collection_id).bind(citation).bind(scope.binding)
        .bind(scope.generation).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)
}

struct Target {
    hit: KnowledgeHit,
    doc: KnowledgeDocument,
    index: usize,
}

fn hash(value: &impl Serialize) -> Result<String, Error> {
    Ok(sha256(&canonical_json(&serde_json::to_value(value)?)))
}

impl Target {
    fn record(&self) -> &KnowledgeRecord {
        &self.doc.records[self.index]
    }

    // Older installations retained passages rather than editable records.
    // Only try the lossless case: one whole passage per original record,
    // proven by the complete pre-existing document hash in load().
    async fn legacy(tx: &mut Tx<'_>, hit: &KnowledgeHit) -> Result<KnowledgeDocument, Error> {
        let local: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM history
            WHERE event='knowledge.published' AND detail @> $1::jsonb)",
        )
        .bind(
            json!({"object":hit.object_id,"collection":hit.collection_id,"revision":hit.revision}),
        )
        .fetch_one(&mut **tx)
        .await?;
        if !local
            || hit.url.is_some()
            || !matches!(hit.authority.as_str(), "procedure" | "reference")
        {
            return Err(Error::Conflict(
                "select a locally authored procedure or reference",
            ));
        }
        let parts: Vec<(String, String)> = sqlx::query_as(
            "SELECT locator,content FROM knowledge_passages
            WHERE object_id=$1 AND revision=$2 ORDER BY ordinal LIMIT 2049",
        )
        .bind(hit.object_id)
        .bind(hit.revision)
        .fetch_all(&mut **tx)
        .await?;
        let doc = KnowledgeDocument {
            external_id: hit.external_id.clone(),
            source_revision: hit.source_revision.clone(),
            title: hit.title.clone(),
            authority: serde_json::from_value(json!(hit.authority))?,
            effective_from: hit.effective_from,
            effective_until: hit.effective_until,
            url: None,
            records: parts
                .into_iter()
                .map(|(locator, text)| KnowledgeRecord { locator, text })
                .collect(),
        };
        doc.validate()?;
        Ok(doc)
    }

    async fn load(
        tx: &mut Tx<'_>,
        who: &Human,
        scope: &Scope,
        citation: Uuid,
    ) -> Result<Self, Error> {
        let hit = readable(tx, who, scope, citation).await?;
        let (editable, ordinal): (Option<Json<KnowledgeDocument>>, i32) = sqlx::query_as(
            "SELECT e.document,p.ordinal FROM knowledge_passages p LEFT JOIN knowledge_editable_text e
            USING(object_id,revision) WHERE p.id=$1",
        )
        .bind(citation)
        .fetch_one(&mut **tx)
        .await?;
        let doc = match editable {
            Some(Json(doc)) => doc,
            None => Self::legacy(tx, &hit).await?,
        };
        if hash(&doc)? != hit.digest
            || doc.url.is_some()
            || !matches!(
                doc.authority,
                KnowledgeUse::Reference | KnowledgeUse::Procedure
            )
        {
            return Err(Error::Conflict(
                "source text could not be verified; republish the original record before editing",
            ));
        }
        // Re-run the original splitter to map an ordinal to the exact record.
        // Locator names may repeat and adjacent passages may overlap.
        let (index, part) = doc
            .records
            .iter()
            .enumerate()
            .flat_map(|(i, r)| publish::passages(r).into_iter().map(move |part| (i, part)))
            .nth(ordinal as usize)
            .ok_or(Error::Conflict("passage no longer matches"))?;
        if part != hit.excerpt
            || doc.records[index].locator != hit.locator
            || doc.records[index].text.len() > 32 * 1024
        {
            return Err(Error::Conflict("use a verified record up to 32 KiB"));
        }
        Ok(Self { hit, doc, index })
    }
}

impl Store {
    pub async fn correction_seats(&self, who: &Human, collection: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, who).await? == "admin";
        let items:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('id',s.id,'name',s.name,'mode',s.mode,
            'can_publish',h.can_publish,'can_authorize',c.owner_id=$1 AND c.owner_withdrawn_at IS NULL AND $3 AND s.mode='autonomous')
            FROM seats s JOIN principals p ON p.id=s.principal_id AND p.enabled
            JOIN knowledge_collections c ON c.id=$2 AND c.origin='published' AND NOT c.paused
            JOIN knowledge_members w ON w.collection_id=c.id AND w.principal_id=p.id
            JOIN knowledge_members h ON h.collection_id=c.id AND h.principal_id=$1
            WHERE s.mode IN ('supervised','autonomous') AND NOT s.paused AND NOT s.release_pending
            AND (w.expires_at IS NULL OR w.expires_at>clock_timestamp())
            AND (h.expires_at IS NULL OR h.expires_at>clock_timestamp())
            AND ($3 OR EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.role='owner' AND m.principal_id=$1))
            ORDER BY s.name,s.id")
            .bind(who.id()).bind(collection).bind(admin).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(json!({"items":items}))
    }
}
