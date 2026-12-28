//! An owner may resolve a single conflict, never confer authority through text.
use super::*;
use std::collections::BTreeSet;

mod fields;
pub use fields::{ChangedField, changed_field};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Governing,
    Superseded,
}

/// A known owner decision and an unresolved dispute have different next steps.
#[derive(Debug, Clone, Copy)]
pub enum AnswerHold {
    MissingCurrent(Uuid),
    Conflict([Uuid; 2]),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Marker {
    pub decision_id: Uuid,
    pub status: Status,
    pub peer: Uuid,
    pub confirmed_at: DateTime<Utc>,
    pub valid_until: Option<DateTime<Utc>>,
}

/// Only use after checking citation membership and reauthorizing the manifest.
/// A current source can stand alone. Historical comparisons need both sides
/// of the owner's exact pair, even when another decision governs similar text.
pub fn missing_governing(
    inputs: &[KnowledgeHit],
    citations: impl IntoIterator<Item = Uuid>,
) -> Option<Uuid> {
    let cited: BTreeSet<_> = citations.into_iter().collect();
    inputs.iter().find_map(|hit| {
        let marker = hit.precedence.as_ref()?;
        (marker.status == Status::Superseded
            && cited.contains(&hit.citation_id)
            && !cited.contains(&marker.peer))
        .then_some(marker.peer)
    })
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Passage {
    pub citation_id: Uuid,
    pub revision: i64,
    pub digest: String,
}

impl From<&KnowledgeHit> for Passage {
    fn from(hit: &KnowledgeHit) -> Self {
        Self {
            citation_id: hit.citation_id,
            revision: hit.revision,
            digest: hit.digest.clone(),
        }
    }
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Attestation {
    pub id: Uuid,
    pub generation: i64,
    pub governing: Passage,
    pub alternative: Passage,
}

#[derive(Serialize, FromRow, Debug)]
pub struct Decision {
    pub id: Uuid,
    pub governing: Uuid,
    pub alternative: Uuid,
    pub confirmed_at: DateTime<Utc>,
    pub valid_until: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub end_reason: Option<String>,
}

async fn owner(tx: &mut Tx<'_>, human: &Human, collection: Uuid) -> Result<i64, Error> {
    publish::writer(tx, human, collection).await?;
    session(tx, human).await?;
    Ok(owned(tx, human, collection).await?.1)
}

async fn current(
    tx: &mut Tx<'_>,
    principal: Uuid,
    collection: Uuid,
    pin: &Passage,
) -> Result<KnowledgeHit, Error> {
    let hit = search::resolve(tx, principal, pin.citation_id).await?;
    if hit.collection_id != collection || hit.origin != "published" {
        return Err(Error::Denied);
    }
    if hit.revision != pin.revision || hit.digest != pin.digest {
        return Err(Error::Conflict("the selected passage changed"));
    }
    Ok(hit)
}

async fn advance(tx: &mut Tx<'_>, collection: Uuid) -> Result<i64, Error> {
    Ok(sqlx::query_scalar(
        "UPDATE knowledge_collections SET generation=generation+1 WHERE id=$1 RETURNING generation",
    )
    .bind(collection)
    .fetch_one(&mut **tx)
    .await?)
}

impl Store {
    /// Expand explicit employee selections as well as ranked results.
    /// A previous answer has already pinned its decision and source epoch.
    pub async fn governing_context(
        &self,
        human: &Human,
        inputs: Vec<KnowledgeHit>,
    ) -> Result<Vec<KnowledgeHit>, Error> {
        if inputs.len() > 24 {
            return Err(Error::Conflict("start a new question with fewer sources"));
        }
        if inputs.is_empty() {
            return Ok(inputs);
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        // An unresolved selection may have acquired a decision or lost one
        // of its sources in the interval since search. Check the full set
        // before pairing can collapse two selections into one decision.
        crate::query_history::require_current(&mut tx, human.id, &inputs).await?;
        let rows = order(&mut tx, human.id, inputs, None, 48).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn attest_precedence(
        &self,
        human: &Human,
        collection: Uuid,
        request: Attestation,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        let generation = owner(&mut tx, human, collection).await?;
        if request.id.is_nil() || request.governing.citation_id == request.alternative.citation_id {
            return Err(Error::Invalid("choose two different passages"));
        }
        let a = current(&mut tx, human.id, collection, &request.governing).await?;
        let b = current(&mut tx, human.id, collection, &request.alternative).await?;
        if let Some(existing) = &a.precedence
            && existing.decision_id == request.id
            && existing.status == Status::Governing
            && existing.peer == b.citation_id
        {
            return Ok(generation);
        }
        if generation != request.generation {
            return Err(Error::Conflict(
                "collection changed; review both passages again",
            ));
        }
        // All writers lock the collection. Enforce a disjoint pair, even
        // if a competing decision tried to invert or extend the first one.
        if a.precedence.is_some() || b.precedence.is_some() {
            return Err(Error::Conflict(
                "withdraw the existing decision before replacing it",
            ));
        }
        sqlx::query(
            "UPDATE knowledge_precedence SET ended_at=valid_until,end_reason='expired'
            WHERE collection_id=$1 AND ended_at IS NULL AND valid_until<=clock_timestamp()",
        )
        .bind(collection)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO knowledge_precedence(id,collection_id,owner_id,governing,alternative,valid_until)
            SELECT $1,$2,$3,$4,$5,least($6::timestamptz,$7::timestamptz)
            WHERE ($6 IS NULL OR $6>clock_timestamp()) AND ($7 IS NULL OR $7>clock_timestamp())
              AND NOT EXISTS(SELECT 1 FROM knowledge_precedence
                  WHERE collection_id=$2 AND ended_at IS NULL
                  AND (governing IN ($4,$5) OR alternative IN ($4,$5)))
            ON CONFLICT DO NOTHING RETURNING id")
            .bind(request.id).bind(collection).bind(human.id).bind(a.citation_id).bind(b.citation_id)
            .bind(a.effective_until).bind(b.effective_until).fetch_optional(&mut *tx).await?
            .ok_or(Error::Conflict("decision expired or already used"))?;
        let revision = advance(&mut tx, collection).await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.precedence_confirmed",
            json!({"collection":collection,"id":request.id,"generation":revision}),
        )
        .await?;
        tx.commit().await?;
        Ok(revision)
    }

    pub async fn withdraw_precedence(
        &self,
        human: &Human,
        collection: Uuid,
        id: Uuid,
        generation: i64,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        if owner(&mut tx, human, collection).await? != generation {
            return Err(Error::Conflict("collection changed; refresh the decision"));
        }
        sqlx::query("UPDATE knowledge_precedence SET ended_at=clock_timestamp(),end_reason='withdrawn'
            WHERE collection_id=$1 AND id=$2 AND ended_at IS NULL AND (valid_until IS NULL OR valid_until>clock_timestamp())
            RETURNING id").bind(collection).bind(id).fetch_optional(&mut *tx).await?
            .ok_or(Error::Conflict("the decision is no longer active"))?;
        let generation = advance(&mut tx, collection).await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.precedence_withdrawn",
            json!({"collection":collection,"id":id,"generation":generation}),
        )
        .await?;
        tx.commit().await?;
        Ok(generation)
    }

    pub async fn precedence_history(
        &self,
        human: &Human,
        collection: Uuid,
        before: Option<Uuid>,
    ) -> Result<Vec<Decision>, Error> {
        let mut tx = self.pool.begin().await?;
        owner(&mut tx, human, collection).await?;
        // Expiry takes effect without a write. A later source edit or owner
        // departure can stamp an already expired row; keep the first end.
        let decisions = sqlx::query_as(
            "SELECT id,governing,alternative,confirmed_at,valid_until,
                CASE WHEN valid_until<=coalesce(ended_at,statement_timestamp())
                     THEN valid_until ELSE ended_at END AS ended_at,
                CASE WHEN valid_until<=coalesce(ended_at,statement_timestamp())
                     THEN 'expired' ELSE end_reason END AS end_reason
             FROM knowledge_precedence WHERE collection_id=$1 AND ($2::uuid IS NULL OR
                (confirmed_at,id)<(SELECT confirmed_at,id FROM knowledge_precedence
                                    WHERE collection_id=$1 AND id=$2))
             ORDER BY confirmed_at DESC,id DESC LIMIT 25",
        )
        .bind(collection)
        .bind(before)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(decisions)
    }
}

// A ranked window spends one slot per decision before filling unused
// space with its other side. For an evidence manifest (no query), expand
// both sides together so a worker cannot miss the applicable partner.
pub(super) async fn order(
    tx: &mut Tx<'_>,
    principal: Uuid,
    rows: Vec<KnowledgeHit>,
    query: Option<&str>,
    limit: usize,
) -> Result<Vec<KnowledgeHit>, Error> {
    Ok(window(tx, principal, rows, query, limit).await?.hits)
}

pub(super) struct Window {
    pub hits: Vec<KnowledgeHit>,
    pub primary: usize,
}

pub(super) async fn window(
    tx: &mut Tx<'_>,
    principal: Uuid,
    mut rows: Vec<KnowledgeHit>,
    query: Option<&str>,
    limit: usize,
) -> Result<Window, Error> {
    if let Some(query) = query {
        let swaps = editions::swaps(&rows, query);
        let copies = editions::has_copies(&rows);
        let neighbor = if limit > 1 && !copies && swaps.is_empty() {
            editions::disputed_neighbor(&rows, query)
        } else {
            None
        };
        if copies || !swaps.is_empty() || neighbor.is_some() {
            let literal = search::literal_ids(tx, query, rows.iter()).await?;
            for (i, j) in swaps {
                if !literal.contains(&rows[i].external_id) {
                    rows.swap(i, j);
                }
            }
            if copies && literal.is_empty() {
                editions::include_disputes(&mut rows, query);
            }
            if let Some(index) = neighbor
                && literal.is_empty()
            {
                rows[1..=index].rotate_right(1);
            }
        }
    }
    let needed = rows
        .iter()
        .filter_map(|h| h.precedence.as_ref().map(|p| p.peer))
        .collect::<BTreeSet<_>>();
    if needed.is_empty() {
        return Ok(Window {
            primary: rows.len().min(limit),
            hits: rows.into_iter().take(limit).collect(),
        });
    }
    let peers: Vec<KnowledgeHit> = sqlx::query_as(
        "SELECT *,content excerpt FROM readable_passages
        WHERE principal_id=$1 AND citation_id=ANY($2)",
    )
    .bind(principal)
    .bind(needed.into_iter().collect::<Vec<_>>())
    .fetch_all(&mut **tx)
    .await?;
    let matched = if let Some(query) = query {
        search::literal_ids(tx, query, rows.iter().chain(&peers)).await?
    } else {
        BTreeSet::new()
    };
    let exact = |row: &KnowledgeHit| matched.contains(&row.external_id);
    let mut result = vec![];
    let mut partners = vec![];
    let mut seen = BTreeSet::new();
    // Several old documents can resolve to different sections of one
    // current manual. Apply the display limit to the actual source shown.
    // Evidence expansion never uses the display limit.
    let room = |selected: &[KnowledgeHit], item: &KnowledgeHit| {
        query.is_none()
            || selected
                .iter()
                .filter(|h| h.object_id == item.object_id)
                .count()
                < 2
    };
    for hit in rows {
        if result.len() >= limit {
            break;
        }
        if !seen.insert(hit.citation_id) {
            continue;
        }
        if let Some(marker) = &hit.precedence {
            let peer = peers
                .iter()
                .find(|p| {
                    p.citation_id == marker.peer
                        && p.collection_id == hit.collection_id
                        && p.generation == hit.generation
                        && p.binding == hit.binding
                        && p.precedence.as_ref().is_some_and(|other| {
                            other.peer == hit.citation_id && other.decision_id == marker.decision_id
                        })
                })
                .ok_or(Error::Conflict("source precedence changed during search"))?;
            // The named manual's own ranked sections already have slots.
            // An in-place amendment can be outside that window. Keep its
            // marker, but only expand it for evidence or a topical query.
            if exact(&hit) && hit.object_id == peer.object_id {
                if room(&result, &hit) {
                    result.push(hit);
                }
                continue;
            }
            let peer_first = !exact(&hit) && (exact(peer) || marker.status == Status::Superseded);
            seen.insert(peer.citation_id);
            let (first, other) = if peer_first {
                (peer.clone(), hit)
            } else {
                (hit, peer.clone())
            };
            if !room(&result, &first) {
                continue;
            }
            result.push(first);
            if query.is_some() && !exact(&other) {
                partners.push(other);
            } else if room(&result, &other) {
                result.push(other);
            }
        } else if room(&result, &hit) {
            result.push(hit);
        }
    }
    // A historical partner must not become a third ranked passage from
    // one manual. Evidence expansion (no query) still keeps each pair whole.
    let primary = result.len().min(limit);
    for partner in partners {
        if result.len() >= limit {
            break;
        }
        if room(&result, &partner) {
            result.push(partner);
        }
    }
    result.truncate(limit);
    Ok(Window {
        hits: result,
        primary,
    })
}
