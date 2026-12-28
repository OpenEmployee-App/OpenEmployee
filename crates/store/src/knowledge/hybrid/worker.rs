use super::*;
use crate::{
    Lease, ModelAccess,
    knowledge::research,
    work::{context, release, set_state},
};
use openemployee_domain::content::filter_sources;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, FromRow)]
pub(super) struct Fence {
    task: Uuid,
    seat: Uuid,
    team: Uuid,
    generation: i64,
    revision: i64,
    policy_revision: i64,
    number: i32,
}

pub(super) async fn current(tx: &mut Tx<'_>, scope: &Scope, f: &Fence) -> Result<(), Error> {
    let active:Option<(Uuid,Option<Value>)>=sqlx::query_as("SELECT s.id,t.input->'reviewed_calculation' FROM seats s JOIN tasks t ON t.seat_id=s.id
        JOIN leases l ON l.seat_id=s.id AND l.task_id=t.id
        JOIN task_research r ON r.task_id=t.id AND r.seat_id=s.id AND r.task_revision=t.revision AND r.policy_revision=s.policy_revision
        WHERE s.id=$1 AND t.id=$2 AND s.team_id=$3 AND s.principal_id=$4 AND l.generation=$5 AND s.generation=$5
          AND t.revision=$6 AND s.policy_revision=$7 AND r.searches=$8 AND l.expires_at>clock_timestamp()
          AND NOT s.paused AND s.mode<>'replay' AND t.state='running' AND NOT (t.input ? 'personal_research')
          AND NOT EXISTS(SELECT 1 FROM tracker_links k WHERE k.task_id=t.id AND
            (k.suspended OR k.synced_at IS NULL OR k.synced_at<=clock_timestamp()-interval '90 seconds'))
        FOR SHARE OF s,t,l,r")
        .bind(f.seat).bind(f.task).bind(f.team).bind(scope.principal).bind(f.generation)
        .bind(f.revision).bind(f.policy_revision).bind(f.number).fetch_optional(&mut **tx).await?;
    let (_, calculation) = active.ok_or(Error::Denied)?;
    if scope.state != "active" {
        return Err(Error::Denied);
    }
    if let Some(reference) = calculation {
        crate::knowledge::calculation::handoff::check_derived_query(tx, f.task, &reference).await?;
    }
    crate::task_evidence::validate(tx, f.task).await?;
    crate::knowledge::brief::followup_guidance(tx, f.task, f.generation).await?;
    let pinned: Uuid = sqlx::query_scalar("SELECT pinned_model FROM tasks WHERE id=$1")
        .bind(f.task)
        .fetch_one(&mut **tx)
        .await?;
    let model = crate::live::profile(tx, pinned)
        .await?
        .ok_or(Error::Denied)?;
    let policy = research::policy(tx, f.seat).await?.ok_or(Error::Denied)?;
    if !research::permitted(tx, &policy, scope.principal, &model)
        .await?
        .contains(&scope.collection_id)
    {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) async fn profile(
    tx: &mut Tx<'_>,
    scope: &Scope,
    f: &Fence,
    stage: ProcessingPurpose,
) -> Result<ModelAccess, Error> {
    let request = scope.request(stage, Uuid::nil())?;
    let model = crate::live::profile(tx, request.profile)
        .await?
        .ok_or(Error::Denied)?;
    let controls = crate::live::controls(tx).await?;
    let effect = match stage {
        ProcessingPurpose::Embedding => "model.embedding",
        ProcessingPurpose::Rerank => "model.rerank",
        _ => return Err(Error::Denied),
    };
    let mut sources = request.sources;
    sources.push("human.request".into());
    // A deliberate query can be derived from earlier observations. Require the
    // processor's data rule to cover all contributing knowledge and tools.
    let derived:Vec<String>=sqlx::query_scalar("SELECT DISTINCT 'knowledge.collection.'||collection_id::text
        FROM task_knowledge_dependencies WHERE task_id=$1
        UNION SELECT 'human.feedback' FROM research_call_evidence e JOIN tasks t
            ON t.id=e.task_id AND t.revision=e.revision WHERE t.id=$1 AND e.feedback_sha256 IS NOT NULL
        UNION SELECT 'connection.'||replace(a.connection::text,'-','') FROM attempts a JOIN proposals p
           ON a.proposal_id=p.id WHERE p.task_id=$1
        UNION SELECT 'connection.'||replace(connection_id::text,'-','') FROM task_reply_routes WHERE task_id=$1
        UNION SELECT 'workspace.code' FROM workspace_code_jobs WHERE task_id=$1
        UNION SELECT 'workspace.develop' FROM workspace_code_jobs WHERE task_id=$1 AND project_id IS NOT NULL")
        .bind(f.task).fetch_all(&mut **tx).await?;
    sources.extend(derived);
    sources.extend(crate::knowledge::connection_tags(tx, &sources).await?);
    if !model.profile.available_to(f.team, f.seat)
        || request.team.is_some_and(|t| t != f.team)
        || model.profile.max_call_micros.is_none()
        || !controls.allows_effect(effect)
        || controls.require_review.contains(effect)
        || sources
            .iter()
            .any(|s| !controls.allows_source(s) || !model.profile.data.permits(s))
    {
        return Err(Error::Denied);
    }
    Ok(model)
}

async fn filtered(tx: &mut Tx<'_>, scope: &Scope, value: Value) -> Result<(), Error> {
    let f = scope.worker.as_ref().ok_or(Error::Denied)?;
    let rules = crate::content::current(tx, f.seat).await?;
    let tag = format!("knowledge.collection.{}", scope.collection_id);
    let mut checked = value.clone();
    let mut found = vec![];
    if !filter_sources(
        &mut checked,
        &["knowledge.search", &tag, "egress.knowledge"],
        &rules.rules,
        &mut found,
    ) || checked != value
    {
        return Err(Error::Denied);
    }
    crate::content::log_detections(tx, scope.principal, f.task, &found).await?;
    Ok(())
}

#[derive(FromRow)]
struct Saved {
    purpose: String,
    index_id: Uuid,
    principal_id: Uuid,
    binding: Uuid,
    collection_generation: i64,
    citations: Vec<Uuid>,
    #[sqlx(flatten)]
    fence: Fence,
}

pub(crate) async fn worker_dispatch(
    tx: &mut Tx<'_>,
    reservation: Uuid,
    profile_id: Uuid,
) -> Result<&'static str, Error> {
    let row = sqlx::query_as::<_, Saved>(
        "SELECT w.*,r.task_id AS task,r.seat_id AS seat,s.team_id AS team,
        w.lease_generation AS generation,w.task_revision AS revision,w.search_number AS number
        FROM knowledge_worker_processors w JOIN model_reservations r ON r.id=w.reservation_id
        JOIN seats s ON s.id=r.seat_id WHERE r.id=$1",
    )
    .bind(reservation)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(saved) = row else {
        crate::knowledge::calculation::handoff::dispatch(tx, reservation, profile_id).await?;
        crate::knowledge::brief::check_guidance(tx, reservation, profile_id).await?;
        let dependent:Option<Uuid>=sqlx::query_scalar("SELECT r.task_id FROM model_reservations r
            WHERE r.id=$1 AND EXISTS(SELECT 1 FROM task_knowledge_dependencies WHERE task_id=r.task_id)")
            .bind(reservation).fetch_optional(&mut **tx).await?;
        if let Some(task) = dependent {
            crate::task_evidence::validate(tx, task).await?;
        }
        return Ok("task");
    };
    let mut scope = load(tx, saved.principal_id, saved.index_id).await?;
    let (purpose, model) = if saved.purpose == "worker_embedding" {
        ("worker_embedding", scope.configuration.embedding_profile)
    } else {
        (
            "worker_rerank",
            scope.configuration.rerank_profile.ok_or(Error::Denied)?,
        )
    };
    if scope.binding != saved.binding
        || scope.epoch != saved.collection_generation
        || model != profile_id
    {
        return Err(Error::Denied);
    }
    scope.worker = Some(saved.fence);
    verify(tx, &scope, &saved.citations, false).await?;
    Ok(purpose)
}

impl Store {
    /// Only a deliberate, single-collection search can opt into remote processing.
    /// The task's search allowance is spent even if a provider later times out.
    pub async fn begin_worker_search(
        &self,
        lease: &Lease,
        collection: Option<Uuid>,
        query: &str,
    ) -> Result<Option<Scope>, Error> {
        if lease.private_review() {
            return Err(Error::Denied);
        }
        let mut tx = self.postgres().begin().await?;
        let ctx = context(&mut tx, lease).await?;
        if lease.research_only()
            && crate::discovery::procedures::review(&mut tx, lease.task_id)
                .await?
                .is_some()
        {
            return Err(Error::Denied);
        }
        if ctx.mode == "replay"
            || query.trim().is_empty()
            || query.len() > 512
            || query.chars().any(char::is_control)
        {
            return Err(Error::Invalid("worker search"));
        }
        let model = crate::live::pin_task_model(&mut tx, lease, ctx.agent).await?;
        let policy = research::policy(&mut tx, lease.seat_id)
            .await?
            .ok_or(Error::Denied)?;
        let allowed = research::permitted(&mut tx, &policy, ctx.agent, &model).await?;
        let id = match collection {
            Some(c) if allowed.contains(&c) => c,
            Some(_) => return Err(Error::Denied),
            None if allowed.len() == 1 => *allowed.first().ok_or(Error::Denied)?,
            None => return Ok(None),
        };
        let Some(generation) = sqlx::query_scalar(
            "SELECT id FROM knowledge_hybrid_indexes WHERE collection_id=$1 AND state='active'",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(None);
        };
        let state = research::state(&mut tx, lease, &ctx).await?;
        let limit = policy.search_limit();
        if state.searches >= limit {
            return Err(Error::Conflict("research search allowance exhausted"));
        }
        let mut scope = load(&mut tx, ctx.agent, generation).await?;
        let number = state.searches + 1;
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(lease.seat_id)
            .fetch_one(&mut *tx)
            .await?;
        scope.worker = Some(Fence {
            task: lease.task_id,
            seat: lease.seat_id,
            team,
            generation: lease.generation,
            revision: ctx.revision,
            policy_revision: ctx.policy_revision,
            number,
        });
        sqlx::query(
            "INSERT INTO task_research(task_id,seat_id,task_revision,policy_revision,searches)
            VALUES($1,$2,$3,$4,$5) ON CONFLICT(task_id,seat_id,task_revision,policy_revision)
            DO UPDATE SET searches=excluded.searches",
        )
        .bind(lease.task_id)
        .bind(lease.seat_id)
        .bind(ctx.revision)
        .bind(ctx.policy_revision)
        .bind(number)
        .execute(&mut *tx)
        .await?;
        verify(&mut tx, &scope, &[], false).await?;
        filtered(&mut tx, &scope, json!(query)).await?;
        tx.commit().await?;
        Ok(Some(scope))
    }

    pub async fn reserve_worker_search(
        &self,
        scope: &Scope,
        lease: &Lease,
        purpose: ProcessingPurpose,
        ids: &[Uuid],
    ) -> Result<ProcessingPermit, Error> {
        let f = scope.worker.as_ref().ok_or(Error::Denied)?;
        if f.task != lease.task_id || f.generation != lease.generation || ids.len() > BATCH {
            return Err(Error::Denied);
        }
        let kind = match purpose {
            ProcessingPurpose::Embedding if ids.is_empty() => "worker_embedding",
            ProcessingPurpose::Rerank if !ids.is_empty() => "worker_rerank",
            _ => return Err(Error::Denied),
        };
        let mut tx = self.begin_reservation().await?;
        let ctx = context(&mut tx, lease).await?;
        verify(&mut tx, scope, ids, false).await?;
        let model = profile(&mut tx, scope, f, purpose).await?;
        if !ids.is_empty() {
            let material: Vec<KnowledgeHit> = sqlx::query_as(
                "SELECT *,content excerpt FROM readable_passages
                WHERE principal_id=$1 AND collection_id=$2 AND citation_id=ANY($3)",
            )
            .bind(ctx.agent)
            .bind(scope.collection_id)
            .bind(ids)
            .fetch_all(&mut *tx)
            .await?;
            if material.len() != ids.len() {
                return Err(Error::Denied);
            }
            let payload = material
                .iter()
                .map(|h| json!([h.title, h.locator, h.excerpt]))
                .collect::<Vec<_>>();
            filtered(&mut tx, scope, json!(payload)).await?;
            crate::task_evidence::pin(&mut tx, f.task, ctx.agent, &material).await?;
        }
        let reservation = crate::spend::reserve(&mut tx, lease, &model, ctx.now).await?;
        sqlx::query("INSERT INTO knowledge_worker_processors(reservation_id,index_id,principal_id,binding,collection_generation,
            lease_generation,task_revision,policy_revision,search_number,purpose,citations)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)")
            .bind(reservation).bind(scope.id).bind(ctx.agent).bind(scope.binding).bind(scope.epoch).bind(f.generation)
            .bind(f.revision).bind(f.policy_revision).bind(f.number).bind(kind).bind(ids).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(ProcessingPermit {
            model,
            origin: CallOrigin::Task(reservation),
        })
    }

    pub async fn finish_worker_search(
        &self,
        lease: &Lease,
        scope: &Scope,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        self.finish_worker_search_with_selection(lease, scope, ids, &[])
            .await
    }

    pub async fn finish_worker_search_with_selection(
        &self,
        lease: &Lease,
        scope: &Scope,
        ids: &[Uuid],
        kept: &[Uuid],
    ) -> Result<(), Error> {
        let f = scope.worker.as_ref().ok_or(Error::Denied)?;
        if f.task != lease.task_id || f.generation != lease.generation || ids.len() > 8 {
            return Err(Error::Denied);
        }
        let mut tx = self.postgres().begin().await?;
        let ctx = context(&mut tx, lease).await?;
        verify(&mut tx, scope, ids, false).await?;
        let kept = research::search_selection(&mut tx, lease, &ctx, ids, kept).await?;
        let hits = sqlx::query_as::<_, KnowledgeHit>(
            "SELECT *,content excerpt FROM readable_passages
            WHERE principal_id=$1 AND collection_id=$2 AND citation_id=ANY($3)",
        )
        .bind(ctx.agent)
        .bind(scope.collection_id)
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
        if hits.len() != ids.len() {
            return Err(Error::Denied);
        }
        crate::task_evidence::pin(&mut tx, f.task, ctx.agent, &hits).await?;
        sqlx::query(
            "UPDATE task_research SET chosen=$5,last_count=$6,kept=$7
            WHERE task_id=$1 AND seat_id=$2 AND task_revision=$3 AND policy_revision=$4",
        )
        .bind(f.task)
        .bind(f.seat)
        .bind(f.revision)
        .bind(f.policy_revision)
        .bind(ids)
        .bind(ids.len() as i32)
        .bind(kept)
        .execute(&mut *tx)
        .await?;
        set_state(&mut tx, f.task, "queued").await?;
        release(&mut tx, lease).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(f.task),
            "knowledge.investigated",
            json!({"generation":scope.id,"searches":f.number,"count":ids.len()}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
