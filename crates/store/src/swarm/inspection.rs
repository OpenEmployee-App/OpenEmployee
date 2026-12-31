use super::*;
use serde_json::json;

impl Store {
    /// A separate view keeps the v1 snapshot wire contract intact. Include
    /// identifiers and verified hashes, never lease secrets or effect bodies.
    pub async fn swarm_control(&self, human: &Human, run: Uuid) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let (Json(plan),owner,usage):(Json<SwarmPlan>,String,Value)=sqlx::query_as(
            "SELECT p.plan,s.name,jsonb_build_object('deadline',r.deadline,'scheduled',r.scheduled,
             'tool_calls',r.used_tool_calls,'messages',r.used_messages,'storage_bytes',r.used_storage_bytes,
             'held_provider_micros',r.reserved_provider_micros+r.model_held_micros,
             'provider_micros',r.spent_micros,'tokens',r.input_tokens+r.output_tokens,
             'held_tool_calls',r.reserved_tool_calls,'held_storage_bytes',r.reserved_storage_bytes,
             'held_messages',r.reserved_messages,'held_tokens',r.reserved_tokens,
             'max_tokens',coalesce((p.plan#>>'{budget,max_tokens}')::bigint,1000000),
             'workspace_seconds',r.workspace_seconds,
             'active_workspaces',(SELECT count(*) FROM swarm_workspaces sw
                 JOIN workspace_leases wl ON wl.id=sw.lease_id
                 WHERE sw.run_id=r.id AND wl.closed_at IS NULL AND wl.expires_at>clock_timestamp()))
             FROM swarm_runs r
             JOIN swarm_plans p ON (p.id,p.revision)=(r.plan_id,r.plan_revision)
             JOIN seats s ON s.id=p.parent_seat WHERE r.id=$1 FOR SHARE OF r")
            .bind(run).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        require_swarm_operator(&mut tx, human, plan.parent_seat).await?;
        require_plan_sources(&mut tx, human, &plan).await?;
        let steps:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('child_id',c.id,'node_id',c.node_id,
            'execution_id',c.execution_id,'seat',s.name,'active',c.retired_at IS NULL,'attempt',c.attempt,
            'state',c.state,'expires_at',c.expires_at,'task_id',c.task_id,'task_state',t.state,
            'evidence',coalesce((SELECT jsonb_agg(e.kind ORDER BY e.kind) FROM swarm_evidence e
              WHERE e.execution_id=c.execution_id AND e.verified),'[]'::jsonb),
            'actions',coalesce((SELECT jsonb_agg(jsonb_build_object('proposal_id',p.id,'state',p.state,
                'attempt_id',a.id,'outcome',a.outcome,'verified',rc.verified,'digest',p.digest,
                'approved',ap.proposal_id IS NOT NULL AND ap.expires_at>clock_timestamp()) ORDER BY p.created_at,p.id)
              FROM swarm_dispatch d JOIN proposals p ON p.id=d.proposal_id
              LEFT JOIN attempts a ON a.proposal_id=p.id LEFT JOIN receipts rc ON rc.attempt_id=a.id
              LEFT JOIN approvals ap ON ap.proposal_id=p.id WHERE d.execution_id=c.execution_id),'[]'::jsonb))
            FROM swarm_children c JOIN seats s ON s.id=c.seat_id LEFT JOIN tasks t ON t.id=c.task_id
            WHERE c.run_id=$1 AND (c.task_id IS NULL OR task_knowledge_readable(t.id,$2)) ORDER BY c.node_id,c.attempt")
            .bind(run).bind(human.id()).fetch_all(&mut *tx).await?;
        let holds: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',id,'estimate',estimate,
            'actual',actual,'created_at',created_at,'settled_at',settled_at)
            FROM swarm_reservations WHERE run_id=$1 ORDER BY created_at,id",
        )
        .bind(run)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(
            json!({"run_id":run,"plan":plan,"owner":owner,"usage":usage,"executions":steps,"reservations":holds}),
        )
    }
}
