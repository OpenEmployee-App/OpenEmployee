//! Cited organizational knowledge. A match is never an access-control decision.
use super::*;
use serde_json::Value;
use sqlx::types::Json;
use std::collections::BTreeSet;

mod review;
pub use review::{RelationDecision, ReviewAction, ReviewPage};

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AliasKind {
    Alternate,
    Historical,
    Translation,
    Abbreviation,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Alias {
    pub name: String,
    pub kind: AliasKind,
    pub language: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Employee,
    Worker,
    Department,
    Customer,
    Vendor,
    Project,
    Application,
    Document,
    Agreement,
    Responsibility,
    Dependency,
    Term,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct EntityInput {
    pub id: Uuid,
    pub expected_revision: i64,
    pub external_key: String,
    pub name: String,
    pub kind: EntityKind,
    #[serde(default)]
    pub aliases: Vec<Alias>,
    pub verified: bool,
    pub citation_id: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityReplacement {
    pub external_key: String,
    pub kind: EntityKind,
    pub citation_id: Uuid,
}

#[derive(Debug, Serialize, FromRow)]
pub struct ReplacementTarget {
    pub id: Uuid,
    pub revision: i64,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RelationInput {
    pub id: Uuid,
    pub expected_revision: i64,
    pub from: Uuid,
    pub from_revision: i64,
    pub to: Uuid,
    pub to_revision: i64,
    pub kind: String,
    pub verified: bool,
    pub citation_id: Uuid,
}

#[derive(Serialize, FromRow, Debug)]
pub struct Entity {
    pub id: Uuid,
    pub revision: i64,
    pub name: String,
    pub kind: String,
    pub aliases: Json<Vec<Alias>>,
    pub verified: bool,
    pub collection_id: Uuid,
    pub external_key: String,
    pub citation_id: Uuid,
    pub updated_at: DateTime<Utc>,
    pub ambiguous: bool,
    #[sqlx(skip)]
    pub matched_by: Option<MatchReason>,
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_before: Option<Uuid>,
}

#[derive(Serialize, Debug)]
#[serde(tag = "field", rename_all = "snake_case")]
pub enum MatchReason {
    Identifier,
    Name,
    Alias { alias: Alias },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolve {
    pub query: String,
    pub collection_id: Option<Uuid>,
    pub kind: Option<EntityKind>,
    pub before: Option<Uuid>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Claim {
    Entity,
    Relation,
}

pub(super) fn fold(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

async fn authorize(
    tx: &mut Tx<'_>,
    human: &Human,
    collection: Uuid,
    citation: Uuid,
    verified: bool,
) -> Result<(), Error> {
    publish::writer(tx, human, collection).await?;
    if verified {
        owned(tx, human, collection).await?;
    }
    let evidence = search::resolve(tx, human.id, citation).await?;
    if evidence.collection_id != collection {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Store {
    /// Let the owner re-attest a hidden record against a newer publication
    /// of the same object. Never restore names, aliases or edges from old text.
    pub async fn entity_replacement(
        &self,
        human: &Human,
        collection: Uuid,
        lookup: EntityReplacement,
    ) -> Result<ReplacementTarget, Error> {
        if !valid(&lookup.external_key, 256) || lookup.citation_id.is_nil() {
            return Err(Error::Invalid("record lookup"));
        }
        let mut tx = self.pool.begin().await?;
        session(&mut tx, human).await?;
        authorize(&mut tx, human, collection, lookup.citation_id, true).await?;
        let kind = serde_json::to_value(lookup.kind)?;
        let target = sqlx::query_as(
            "SELECT e.id,e.revision FROM knowledge_entities e
             JOIN knowledge_passages old ON old.id=e.citation_id
             JOIN readable_passages fresh ON fresh.object_id=old.object_id
               AND fresh.revision>old.revision AND fresh.collection_id=e.collection_id
             WHERE e.collection_id=$1 AND e.kind=$2 AND e.external_key=$3
               AND e.verified AND NOT e.retired AND fresh.principal_id=$4 AND fresh.citation_id=$5",
        )
        .bind(collection)
        .bind(kind.as_str())
        .bind(lookup.external_key)
        .bind(human.id)
        .bind(lookup.citation_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        tx.commit().await?;
        Ok(target)
    }

    pub async fn save_entity(
        &self,
        human: &Human,
        collection: Uuid,
        e: EntityInput,
    ) -> Result<i64, Error> {
        if e.id.is_nil()
            || e.expected_revision < 0
            || !valid(&e.name, 256)
            || !valid(&e.external_key, 256)
            || e.aliases.len() > 64
        {
            return Err(Error::Invalid("entity"));
        }
        let mut terms = BTreeSet::from([fold(&e.name), fold(&e.external_key)]);
        for alias in &e.aliases {
            if !valid(&alias.name, 256)
                || !terms.insert(fold(&alias.name))
                || alias.language.as_ref().is_some_and(|s| {
                    !valid(s, 35) || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
                || (alias.kind == AliasKind::Translation && alias.language.is_none())
            {
                return Err(Error::Invalid("entity alias"));
            }
        }
        let kind = serde_json::to_value(&e.kind)?;
        let mut tx = self.pool.begin().await?;
        authorize(&mut tx, human, collection, e.citation_id, e.verified).await?;
        let next = e
            .expected_revision
            .checked_add(1)
            .ok_or(Error::Invalid("revision"))?;
        let saved=sqlx::query("INSERT INTO knowledge_entities
            (id,collection_id,external_key,kind,name,aliases,lookup_terms,verified,citation_id,revision,editor_id)
            SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11
            WHERE $10::bigint=1 OR EXISTS(SELECT 1 FROM knowledge_entities WHERE id=$1 AND collection_id=$2)
            ON CONFLICT(id) DO UPDATE SET name=$5,aliases=$6,lookup_terms=$7,verified=$8,citation_id=$9,
                revision=$10,editor_id=$11,updated_at=clock_timestamp()
            WHERE knowledge_entities.collection_id=$2 AND knowledge_entities.kind=$4
                AND knowledge_entities.external_key=$3 AND knowledge_entities.revision=$10-1
                AND NOT knowledge_entities.retired AND (NOT knowledge_entities.verified OR
                  EXISTS(SELECT 1 FROM knowledge_collections WHERE id=$2 AND owner_id=$11 AND owner_withdrawn_at IS NULL))
            RETURNING id")
            .bind(e.id).bind(collection).bind(&e.external_key).bind(kind.as_str()).bind(e.name)
            .bind(Json(e.aliases)).bind(terms.into_iter().collect::<Vec<_>>()).bind(e.verified)
            .bind(e.citation_id).bind(next).bind(human.id).fetch_optional(&mut *tx).await;
        match saved {
            Ok(Some(_)) => {}
            Err(sqlx::Error::Database(ref e)) if e.is_unique_violation() => {
                return Err(Error::Conflict("entity key already exists"));
            }
            Err(e) => return Err(e.into()),
            Ok(None) => return Err(Error::Conflict("entity changed or not editable")),
        }
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.entity_saved",
            json!({"entity":e.id,"revision":next,"verified":e.verified}),
        )
        .await?;
        tx.commit().await?;
        Ok(next)
    }

    pub async fn save_relation(
        &self,
        human: &Human,
        collection: Uuid,
        r: RelationInput,
    ) -> Result<i64, Error> {
        if r.id.is_nil()
            || r.from == r.to
            || !valid(&r.kind, 96)
            || r.expected_revision < 0
            || r.from_revision < 1
            || r.to_revision < 1
        {
            return Err(Error::Invalid("relationship"));
        }
        let mut tx = self.pool.begin().await?;
        authorize(&mut tx, human, collection, r.citation_id, r.verified).await?;
        let next = r
            .expected_revision
            .checked_add(1)
            .ok_or(Error::Invalid("revision"))?;
        review::check_endpoints(
            &mut tx,
            human.id,
            (r.from, r.from_revision),
            (r.to, r.to_revision),
            r.verified,
        )
        .await?;
        sqlx::query("INSERT INTO knowledge_relations
            (id,collection_id,from_id,from_revision,to_id,to_revision,kind,verified,citation_id,revision,editor_id)
            SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11
            WHERE $10::bigint=1 OR EXISTS(SELECT 1 FROM knowledge_relations WHERE id=$1 AND collection_id=$2)
            ON CONFLICT(id) DO UPDATE SET from_revision=$4,to_revision=$6,kind=$7,verified=$8,citation_id=$9,
                revision=$10,editor_id=$11,updated_at=clock_timestamp()
            WHERE knowledge_relations.collection_id=$2 AND knowledge_relations.from_id=$3
                AND knowledge_relations.to_id=$5 AND knowledge_relations.revision=$10-1
                AND NOT knowledge_relations.retired AND (NOT knowledge_relations.verified OR
                  EXISTS(SELECT 1 FROM knowledge_collections WHERE id=$2 AND owner_id=$11 AND owner_withdrawn_at IS NULL))
            RETURNING id")
            .bind(r.id).bind(collection).bind(r.from).bind(r.from_revision).bind(r.to).bind(r.to_revision)
            .bind(r.kind).bind(r.verified).bind(r.citation_id).bind(next).bind(human.id)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("relationship changed or not editable"))?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.relation_saved",
            json!({"relation":r.id,"revision":next,"verified":r.verified}),
        )
        .await?;
        review::recheck(
            &mut tx,
            human,
            (collection, r.citation_id, r.verified),
            (r.from, r.from_revision),
            (r.to, r.to_revision),
            r.verified,
        )
        .await?;
        tx.commit().await?;
        Ok(next)
    }

    pub async fn resolve_entities(
        &self,
        human: &Human,
        input: Resolve,
    ) -> Result<Vec<Entity>, Error> {
        let term = fold(&input.query);
        if !valid(&term, 512) {
            return Err(Error::Invalid("entity query"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let kind = serde_json::to_value(input.kind)?;
        // The last page may have only one namesake. Check for a second
        // readable match before the cursor, in the same database snapshot.
        let mut matches = sqlx::query_as::<_, Entity>(
            "WITH matches AS NOT MATERIALIZED (
                SELECT * FROM visible_knowledge_entities WHERE principal_id=$1
                AND lookup_terms @> ARRAY[$2::text] AND ($3::uuid IS NULL OR collection_id=$3)
                AND ($4::text IS NULL OR kind=$4)
             )
             SELECT m.*, EXISTS(SELECT FROM matches OFFSET 1) AS ambiguous FROM matches m
             WHERE ($5::uuid IS NULL OR m.id>$5) ORDER BY m.id LIMIT 51",
        )
        .bind(human.id)
        .bind(&term)
        .bind(input.collection_id)
        .bind(kind.as_str())
        .bind(input.before)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        if matches.len() > 50 {
            matches.truncate(50);
            let last = &mut matches[49];
            last.next_before = Some(last.id);
        }
        for row in &mut matches {
            // Use the same folding as publication. Keep the source spelling
            // and translation language, rather than echoing the user's query.
            row.matched_by = Some(if fold(&row.external_key) == term {
                MatchReason::Identifier
            } else if fold(&row.name) == term {
                MatchReason::Name
            } else {
                let alias = row
                    .aliases
                    .iter()
                    .find(|a| fold(&a.name) == term)
                    .ok_or(Error::Conflict("entity names changed"))?;
                MatchReason::Alias {
                    alias: alias.clone(),
                }
            });
        }
        Ok(matches)
    }

    pub async fn retire_claim(
        &self,
        human: &Human,
        collection: Uuid,
        kind: Claim,
        id: Uuid,
        revision: i64,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        publish::writer(&mut tx, human, collection).await?;
        // Owners can withdraw obsolete claims even after the source disappears.
        macro_rules! retire {
            ($table:literal) => {
                concat!(
                    "UPDATE ",
                    $table,
                    " SET retired=true,revision=revision+1,
            editor_id=$4,updated_at=clock_timestamp()
            WHERE collection_id=$1 AND id=$2 AND revision=$3 AND NOT retired AND
              ((NOT verified AND editor_id=$4) OR
               EXISTS (SELECT 1 FROM knowledge_collections WHERE id=$1 AND owner_id=$4 AND owner_withdrawn_at IS NULL))
            RETURNING id"
                )
            };
        }
        let (statement, event) = match kind {
            Claim::Entity => (retire!("knowledge_entities"), "knowledge.entity_retired"),
            Claim::Relation => (retire!("knowledge_relations"), "knowledge.relation_retired"),
        };
        sqlx::query(statement)
            .bind(collection)
            .bind(id)
            .bind(revision)
            .bind(human.id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("claim changed or not editable"))?;
        log(
            &mut tx,
            human.id,
            None,
            event,
            json!({"id":id,"revision":revision}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn organization_neighbors(
        &self,
        human: &Human,
        id: Uuid,
        before: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let result=sqlx::query_scalar("SELECT jsonb_build_object('entity',to_jsonb(root)-'lookup_terms'-'principal_id',
            'relations',coalesce((SELECT jsonb_agg(data ORDER BY edge_id) FROM (
                SELECT r.id edge_id,jsonb_build_object('id',r.id,'kind',r.kind,'verified',r.verified,
                'revision',r.revision,'outgoing',r.from_id=$2,'citation_id',r.citation_id,'collection_id',r.collection_id,
                'other',to_jsonb(n)-'lookup_terms'-'principal_id') AS data
                FROM visible_knowledge_relations r JOIN visible_knowledge_entities n ON n.principal_id=r.principal_id
                  AND n.id=CASE WHEN r.from_id=$2 THEN r.to_id ELSE r.from_id END
                WHERE r.principal_id=$1 AND (r.from_id=$2 OR r.to_id=$2) AND ($3::uuid IS NULL OR r.id>$3)
                ORDER BY r.id LIMIT 50) page),'[]'::jsonb))
            FROM visible_knowledge_entities root WHERE root.id=$2 AND root.principal_id=$1")
            .bind(human.id).bind(id).bind(before).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        tx.commit().await?;
        Ok(result)
    }
}
