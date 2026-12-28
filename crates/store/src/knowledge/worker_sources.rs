//! Only the worker's explicitly bound source identity may hydrate an
//! indexed record. A candidate ID is a hint, never proof of readability.
use super::*;
use crate::{Lease, work::assigned_context};

pub enum Refresh<'a> {
    Initial,
    Dependencies,
    Search {
        query: &'a str,
        collection: Option<Uuid>,
    },
}

#[derive(FromRow)]
pub struct SourceCandidate {
    task: Uuid,
    worker: Uuid,
    generation: i64,
    policy_revision: i64,
    collection: Uuid,
    pub item: String,
    pub revision: String,
    pub required: bool,
}

async fn grant(
    tx: &mut Tx<'_>,
    lease: &Lease,
    candidate: &SourceCandidate,
) -> Result<(SourceAccess, i64, i64, i32), Error> {
    let ctx = assigned_context(tx, lease).await?;
    if lease.private_review()
        || ctx.mode == "replay"
        || lease.task_id != candidate.task
        || ctx.agent != candidate.worker
        || lease.generation != candidate.generation
        || ctx.policy_revision != candidate.policy_revision
    {
        return Err(Error::Denied);
    }
    if lease.research_only() {
        brief::followup_guidance(tx, lease.task_id, lease.generation).await?;
    }
    let policy = research::policy(tx, lease.seat_id)
        .await?
        .ok_or(Error::Denied)?;
    let model = crate::live::pin_task_model(tx, lease, ctx.agent).await?;
    if !research::permitted(tx, &policy, ctx.agent, &model)
        .await?
        .contains(&candidate.collection)
    {
        return Err(Error::Denied);
    }
    let source=sqlx::query_as("SELECT k.id AS connection,k.provider,k.endpoint,c.id AS collection,
        c.external_id,c.generation,c.origin,m.binding,i.id AS identity,i.secret
        FROM knowledge_collections c JOIN connections k ON k.id=c.connection_id AND k.enabled
        JOIN knowledge_sources s ON s.connection_id=k.id
        JOIN knowledge_members m ON m.collection_id=c.id AND m.principal_id=$1
        LEFT JOIN knowledge_identities i ON i.connection_id=k.id AND i.principal_id=$1
            AND i.revoked_at IS NULL AND i.expires_at>statement_timestamp()
        WHERE c.id=$2 AND NOT c.paused AND NOT c.refresh_required AND c.origin='synchronized' AND (s.anonymous OR i.id IS NOT NULL)
          AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp()) FOR SHARE OF c,k,m")
        .bind(ctx.agent).bind(candidate.collection).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    Ok((
        source,
        ctx.revision,
        ctx.policy_revision,
        if policy.deep { 384 } else { 96 },
    ))
}

impl Store {
    pub async fn worker_candidates(
        &self,
        lease: &Lease,
        refresh: Refresh<'_>,
    ) -> Result<Vec<SourceCandidate>, Error> {
        if lease.private_review() {
            return Ok(vec![]);
        }
        let mut tx = self.pool.begin().await?;
        let Some(policy) = research::policy(&mut tx, lease.seat_id).await? else {
            return Ok(vec![]);
        };
        let configured:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM knowledge_collections WHERE id=ANY($1) AND origin='synchronized')")
            .bind(policy.collections.iter().copied().collect::<Vec<_>>()).fetch_one(&mut *tx).await?;
        if !configured {
            return Ok(vec![]);
        }
        // A procedure watch is local even when the wider research policy
        // also allows live sources. Never refresh title matches for it.
        if lease.research_only()
            && crate::discovery::procedures::review(&mut tx, lease.task_id)
                .await?
                .is_some()
        {
            return Ok(vec![]);
        }
        let ctx = assigned_context(&mut tx, lease).await?;
        if ctx.mode == "replay" {
            return Err(Error::Denied);
        }
        let model = crate::live::pin_task_model(&mut tx, lease, ctx.agent).await?;
        let permitted = research::permitted(&mut tx, &policy, ctx.agent, &model).await?;
        let work = research::state(&mut tx, lease, &ctx).await?;
        let mut chosen = work.chosen;
        chosen.extend(work.kept);
        let (query, selected, include_required) = match refresh {
            Refresh::Initial => {
                chosen
                    .extend(crate::handbook::upstream_dependencies(&mut tx, lease, &model).await?);
                let title: String = sqlx::query_scalar("SELECT title FROM tasks WHERE id=$1")
                    .bind(lease.task_id)
                    .fetch_one(&mut *tx)
                    .await?;
                let query = if lease.research_only() {
                    let controls = crate::live::controls(&mut tx).await?;
                    let rules = crate::content::current(&mut tx, lease.seat_id).await?;
                    let filtered = crate::live::request_input(
                        &mut tx,
                        lease,
                        &model,
                        &controls,
                        &rules,
                        &mut Vec::new(),
                    )
                    .await?;
                    filtered
                        .as_ref()
                        .map(|input| research::Initial::new(&title, lease, input))
                        .unwrap_or_default()
                } else {
                    research::Initial {
                        title,
                        ..Default::default()
                    }
                };
                (query, None, true)
            }
            Refresh::Dependencies => (research::Initial::default(), None, true),
            Refresh::Search { query, collection } => {
                if !valid(query, 512)
                    || work.searches >= policy.search_limit()
                    || collection.is_some_and(|c| !permitted.contains(&c))
                {
                    return Err(Error::Denied);
                }
                (
                    research::Initial {
                        title: query.into(),
                        ..Default::default()
                    },
                    collection,
                    false,
                )
            }
        };
        if let Some(proof) = calculation::handoff::for_lease(&mut tx, lease).await? {
            chosen.extend(proof.citations);
        }
        if let Some(value) = lease.input.get("knowledge_citations") {
            let ids: Vec<Uuid> = serde_json::from_value(value.clone())
                .map_err(|_| Error::Invalid("assigned citations"))?;
            if ids.len() > 6 {
                return Err(Error::Invalid("assigned citations"));
            }
            chosen.extend(ids);
        }
        // Queries stay local. Only exact IDs of indexed items cross the
        // connection. Never ask the indexer to re-read one on our behalf.
        let texts = [query.title, query.question];
        let named = texts
            .each_ref()
            .map(|q| references::reference(q).unwrap_or_default());
        let rows:Vec<SourceCandidate>=sqlx::query_as(concat!("WITH authorized AS (
            SELECT c.id,k.provider=ANY($12) AS tracker FROM knowledge_collections c
            JOIN connections k ON k.id=c.connection_id
            WHERE c.origin='synchronized' AND NOT c.refresh_required AND c.id=ANY($4)
        ), required AS (
            SELECT DISTINCT p.object_id FROM knowledge_passages p
            WHERE $6 AND (p.id=ANY($5) OR p.id IN
                (SELECT citation_id FROM task_knowledge_dependencies WHERE task_id=$1))
        ), queries AS (
            SELECT q,lower(target) AS named,plainto_tsquery('simple',q) AS terms
            FROM unnest($7::text[],$11::text[]) AS input(q,target) WHERE q<>''
        ), requested AS (
            SELECT id,tsvector_to_array(to_tsvector('simple',q)) AS words FROM authorized CROSS JOIN queries
            WHERE ($8::uuid IS NULL OR id=$8)
        ), ", include_str!("sources/located_objects.sql"), ", matches AS (
            SELECT o.id FROM knowledge_objects o JOIN authorized c ON c.id=o.collection_id
            JOIN knowledge_passages p ON p.object_id=o.id AND p.revision=o.revision
            CROSS JOIN queries
            WHERE NOT o.removed AND ($8::uuid IS NULL OR c.id=$8)
              AND (lower(o.external_id)=ANY($9) OR lower(o.external_id) IN (lower(q),named)
                   OR (c.tracker AND lower(p.locator)=named)
                   OR p.lexemes @@ terms OR o.id IN (SELECT id FROM located_objects))
            GROUP BY o.id ORDER BY array_position($9,lower(o.external_id)) NULLS LAST,
                bool_or(lower(o.external_id)=lower(q)) DESC,bool_or(lower(o.external_id)=named) DESC,
                bool_or(c.tracker AND lower(p.locator)=named) DESC,
                max(ts_rank_cd(p.lexemes,terms)) DESC,o.id LIMIT 8
        )
        SELECT $1::uuid task,$2::uuid worker,$3::bigint generation,$10::bigint policy_revision,c.id collection,
            o.external_id item,r.source_revision revision,req.object_id IS NOT NULL AS required
        FROM knowledge_objects o JOIN authorized c ON c.id=o.collection_id
        JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
        LEFT JOIN required req ON req.object_id=o.id
        WHERE NOT o.removed AND (req.object_id IS NOT NULL OR o.id IN (SELECT id FROM matches))
        ORDER BY required DESC,o.id LIMIT 33"))
        .bind(lease.task_id).bind(ctx.agent).bind(lease.generation)
        .bind(permitted.into_iter().collect::<Vec<_>>()).bind(chosen).bind(include_required)
        .bind(texts.as_slice()).bind(selected).bind(query.mentions)
        .bind(ctx.policy_revision).bind(named.as_slice()).bind(references::TRACKERS)
        .fetch_all(&mut *tx).await?;
        if rows.len() > 32 {
            return Err(Error::Conflict("too many upstream dependencies"));
        }
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn begin_worker_read(
        &self,
        lease: &Lease,
        candidate: &SourceCandidate,
    ) -> Result<(SourceAccess, ReadCheck), Error> {
        let mut tx = self.pool.begin().await?;
        let (source, version, policy, limit) = grant(&mut tx, lease, candidate).await?;
        sqlx::query("INSERT INTO task_research(task_id,seat_id,task_revision,policy_revision,upstream_reads)
            VALUES($1,$2,$3,$4,1) ON CONFLICT(task_id,seat_id,task_revision,policy_revision)
            DO UPDATE SET upstream_reads=task_research.upstream_reads+1 WHERE task_research.upstream_reads<$5
            RETURNING task_id")
            .bind(lease.task_id).bind(lease.seat_id).bind(version).bind(policy).bind(limit)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("source read allowance exhausted"))?;
        let check = revalidate::begin(
            &mut tx,
            candidate.worker,
            &source,
            &candidate.item,
            &candidate.revision,
        )
        .await?;
        tx.commit().await?;
        Ok((source, check))
    }

    pub async fn confirm_worker_read(
        &self,
        lease: &Lease,
        candidate: &SourceCandidate,
        prior: &SourceAccess,
        check: ReadCheck,
        document: &KnowledgeDocument,
    ) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        let (source, _, _, _) = grant(&mut tx, lease, candidate).await?;
        if &source != prior
            || check.viewer != candidate.worker
            || candidate.item != document.external_id
            || candidate.revision != document.source_revision
        {
            return Err(Error::Denied);
        }
        let visible = revalidate::finish(&mut tx, check, &source, document).await?;
        tx.commit().await?;
        Ok(visible)
    }
}
