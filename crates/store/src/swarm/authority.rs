use super::*;
use openemployee_domain::{
    EffectKind,
    swarm::{SwarmNodeKind, SwarmRisk},
};
use sqlx::FromRow;

#[derive(FromRow)]
pub(super) struct Bound {
    pub run_id: Uuid,
    pub id: Uuid,
    pub execution_id: Uuid,
    pub grant_digest: String,
    pub node_id: String,
    pub plan: Json<SwarmPlan>,
    pub parent_policy: i64,
    pub parent_mode: String,
    pub current: bool,
}

// Always find a child from its authoritative task link. Filtering invalid
// leases in the WHERE clause would make a fenced child look like ordinary work.
pub(super) async fn bound(tx: &mut Tx<'_>, task: Uuid) -> Result<Option<Bound>, Error> {
    let bound:Option<Bound>=sqlx::query_as(
        "SELECT c.id,c.run_id,c.execution_id,c.grant_digest,c.node_id,p.plan,
            owner.policy_revision AS parent_policy,owner.mode AS parent_mode,
            coalesce(r.status='running' AND r.deadline>clock_timestamp()
            AND c.state='running' AND c.expires_at>clock_timestamp()
            AND c.seat_id=t.seat_id AND c.task_revision=t.revision
            AND c.seat_policy=s.policy_revision AND r.parent_policy=owner.policy_revision
            AND NOT owner.paused AND NOT owner.release_pending AND op.enabled
            AND NOT s.paused AND NOT s.release_pending AND sp.enabled
            AND (s.mode='replay')=(owner.mode='replay')
            AND (p.task_id IS NULL OR EXISTS (SELECT FROM tasks root
              WHERE root.id=p.task_id AND root.seat_id=p.parent_seat AND root.revision=r.parent_revision
              AND root.state NOT IN ('done','closed','canceled','needs_reconciliation')
              AND task_knowledge_current(root.id) AND task_knowledge_readable(root.id,sp.id)))
            AND (p.commitment_id IS NULL OR EXISTS(SELECT FROM commitments k
              WHERE k.id=p.commitment_id AND k.seat_id=p.parent_seat AND k.state IN ('planned','communicated'))),false) AS current
         FROM swarm_children c JOIN swarm_runs r ON r.id=c.run_id
         JOIN swarm_plans p ON (p.id,p.revision)=(r.plan_id,r.plan_revision)
         JOIN seats owner ON owner.id=p.parent_seat JOIN principals op ON op.id=owner.principal_id
         JOIN tasks t ON t.id=c.task_id JOIN seats s ON s.id=t.seat_id JOIN principals sp ON sp.id=s.principal_id
         WHERE c.task_id=$1 FOR UPDATE OF r FOR SHARE OF c,owner,op,sp")
        .bind(task).fetch_optional(&mut **tx).await?;
    if bound.as_ref().is_some_and(|b| !b.current) {
        return Err(Error::Conflict("swarm authorization expired or changed"));
    }
    Ok(bound)
}

pub(crate) async fn check_action(
    tx: &mut Tx<'_>,
    lease: &crate::Lease,
    effect: &Effect,
    proposal: Option<Uuid>,
) -> Result<bool, Error> {
    let Some(b) = bound(tx, lease.task_id).await? else {
        return Ok(false);
    };
    let plan = &b.plan.0;
    let node = plan
        .nodes
        .iter()
        .find(|n| n.id == b.node_id)
        .ok_or(Error::Denied)?;
    if !matches!(node.kind, SwarmNodeKind::Worker | SwarmNodeKind::Specialist)
        || !node.capabilities.contains(&effect.capability)
        || (!node.targets.is_empty() && !node.targets.contains(&effect.target))
    {
        return Err(Error::Denied);
    }
    let replay = b.parent_mode == "replay";
    let (provider, kind) = if replay {
        ("fixture".to_owned(), EffectKind::Write)
    } else {
        let access = crate::live::operation(tx, effect).await?;
        (access.provider, access.operation.effect_kind())
    };
    let mut review = plan
        .check_node_action(&node.id, &effect.capability, &provider)
        .map_err(|_| Error::Denied)?;
    if kind == EffectKind::Write {
        if node.risk < SwarmRisk::Write
            || !plan.policy.allow_external_writes
            || b.parent_mode == "shadow"
        {
            return Err(Error::Denied);
        }
        review |= b.parent_mode == "supervised";
    }
    let mut seats = vec![plan.parent_seat];
    if lease.seat_id != plan.parent_seat {
        seats.push(lease.seat_id);
    }
    for seat in seats {
        let grants =
            if replay {
                sqlx::query_scalar::<_,Json<openemployee_domain::Grant>>(
                "SELECT grant_spec FROM grants WHERE seat_id=$1 AND revoked_at IS NULL FOR SHARE")
                .bind(seat).fetch_all(&mut **tx).await?.into_iter().map(|g|g.0).collect()
            } else {
                crate::live::grants_for(tx, seat).await?
            };
        let now = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **tx)
            .await?;
        let mut matching = grants.iter().filter(|g| g.matches(effect, now)).peekable();
        if matching.peek().is_none() {
            return Err(Error::Denied);
        }
        review |= matching.any(|g| g.require_review);
    }
    if let Some(id) = proposal {
        sqlx::query(
            "SELECT 1 FROM swarm_dispatch WHERE proposal_id=$1 AND execution_id=$2
            AND grant_digest=$3 AND plan_digest=$4 AND parent_policy=$5",
        )
        .bind(id)
        .bind(b.execution_id)
        .bind(&b.grant_digest)
        .bind(plan.digest())
        .bind(b.parent_policy)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    }
    Ok(review)
}

pub(crate) async fn link(tx: &mut Tx<'_>, task: Uuid, proposal: Uuid) -> Result<(), Error> {
    if let Some(b) = bound(tx, task).await? {
        sqlx::query(
            "INSERT INTO swarm_dispatch(proposal_id,run_id,child_id,execution_id,
            parent_task,parent_policy,plan_digest,grant_digest) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(proposal)
        .bind(b.run_id)
        .bind(b.id)
        .bind(b.execution_id)
        .bind(b.plan.task_id)
        .bind(b.parent_policy)
        .bind(b.plan.digest())
        .bind(b.grant_digest)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Advance only the original execution after a broker-confirmed step. An
/// unrelated task edit, even by the owner, must still invalidate the lease.
pub(crate) async fn advance_receipt(tx: &mut Tx<'_>, attempt: Uuid) -> Result<(), Error> {
    sqlx::query(
        "UPDATE swarm_children c SET task_revision=t.revision
         FROM attempts a JOIN receipts rc ON rc.attempt_id=a.id AND rc.verified
         JOIN proposals p ON p.id=a.proposal_id
         JOIN swarm_dispatch d ON d.proposal_id=p.id JOIN tasks t ON t.id=p.task_id
         WHERE a.id=$1 AND c.id=d.child_id AND c.execution_id=d.execution_id
           AND c.grant_digest=d.grant_digest AND c.run_id=d.run_id AND c.task_id=t.id
           AND c.seat_id=a.seat_id AND c.seat_id=t.seat_id AND c.retired_at IS NULL
           AND c.state IN ('running','paused') AND c.task_revision=p.revision
           AND t.revision=p.revision+1 AND a.outcome='verified' AND p.state='verified'",
    )
    .bind(attempt)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn restrict_context(
    tx: &mut Tx<'_>,
    lease: &crate::Lease,
    ctx: &mut crate::work::Context,
) -> Result<(), Error> {
    let Some(b) = bound(tx, lease.task_id).await? else {
        return Ok(());
    };
    let node = b
        .plan
        .nodes
        .iter()
        .find(|n| n.id == b.node_id)
        .ok_or(Error::Denied)?;
    if !matches!(node.kind, SwarmNodeKind::Worker | SwarmNodeKind::Specialist) {
        return Err(Error::Denied);
    }
    let caps: Vec<String> = sqlx::query_scalar(
        "SELECT jsonb_array_elements_text(v.pack->'capabilities')
        FROM seats s JOIN role_versions v ON (v.role,v.digest)=(s.role,s.role_digest)
        WHERE s.id=$1",
    )
    .bind(b.plan.parent_seat)
    .fetch_all(&mut **tx)
    .await?;
    ctx.role.capabilities.retain(|c| {
        node.capabilities.contains(c) && caps.contains(c) && b.plan.policy.allows_capability(c)
    });
    Ok(())
}

/// Limit what a model can see before assembling tools, observations, facts
/// and skills. The broker still checks the exact arguments at dispatch.
pub(crate) async fn restrict_grants(
    tx: &mut Tx<'_>,
    lease: &crate::Lease,
    grants: &mut Vec<openemployee_domain::Grant>,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<bool, Error> {
    let Some(b) = bound(tx, lease.task_id).await? else {
        return Ok(false);
    };
    let node = b
        .plan
        .nodes
        .iter()
        .find(|n| n.id == b.node_id)
        .ok_or(Error::Denied)?;
    let parent = crate::live::grants_for(tx, b.plan.parent_seat).await?;
    let mut selected = Vec::new();
    for grant in grants.drain(..) {
        if grant.expires_at.is_some_and(|at| at <= now)
            || !node.capabilities.contains(&grant.capability)
            || !b.plan.policy.allows_capability(&grant.capability)
        {
            continue;
        }
        let Some((provider, Json(operation))) = sqlx::query_as::<_,(String,Json<openemployee_domain::integrations::Operation>)>(
            "SELECT c.provider,o.definition FROM connections c JOIN operations o ON c.id=o.connection_id
             WHERE c.enabled AND c.id=$1 AND o.capability=$2")
            .bind(grant.connection).bind(&grant.capability).fetch_optional(&mut **tx).await? else {
            continue;
        };
        if !b.plan.policy.allows_destination(&provider)
            || (operation.effect_kind() == EffectKind::Write
                && (node.risk < SwarmRisk::Write
                    || !b.plan.policy.allow_external_writes
                    || b.parent_mode == "shadow"))
        {
            continue;
        }
        let targets = node
            .targets
            .iter()
            .filter(|t| t.connection == grant.connection)
            .map(|t| t.resource.as_str());
        let implicit = node.targets.is_empty().then_some(grant.resource.as_str());
        for resource in targets.chain(implicit) {
            let covers = |g: &openemployee_domain::Grant| {
                g.resource == resource
                    || (g.include_children
                        && resource
                            .strip_prefix(&g.resource)
                            .is_some_and(|suffix| suffix.starts_with('/')))
            };
            if !covers(&grant) {
                continue;
            }
            for owner in parent.iter().filter(|g| {
                g.connection == grant.connection
                    && g.capability == grant.capability
                    && g.expires_at.is_none_or(|at| at > now)
                    && covers(g)
            }) {
                let mut narrowed = grant.clone();
                narrowed.resource = resource.to_owned();
                narrowed.include_children &= node.targets.is_empty() && owner.include_children;
                narrowed.require_review |=
                    owner.require_review || b.plan.policy.requires_review(node.risk);
                for (key, values) in &owner.arguments {
                    narrowed
                        .arguments
                        .entry(key.clone())
                        .and_modify(|allowed| allowed.retain(|v| values.contains(v)))
                        .or_insert_with(|| values.clone());
                }
                if !narrowed.arguments.values().any(Vec::is_empty) && !selected.contains(&narrowed)
                {
                    selected.push(narrowed);
                }
            }
        }
    }
    *grants = selected;
    Ok(true)
}

pub(crate) async fn review(
    tx: &mut Tx<'_>,
    human: &Human,
    task: Uuid,
    proposal: Uuid,
) -> Result<(), Error> {
    let Some(b) = bound(tx, task).await? else {
        return Ok(());
    };
    require_swarm_operator(tx, human, b.plan.parent_seat).await?;
    sqlx::query("SELECT 1 FROM swarm_dispatch WHERE proposal_id=$1 AND execution_id=$2")
        .bind(proposal)
        .bind(b.execution_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    if let Some(parent) = b.plan.task_id
        && !crate::task_evidence::readable(tx, parent, human.id()).await?
    {
        return Err(Error::Denied);
    }
    Ok(())
}
