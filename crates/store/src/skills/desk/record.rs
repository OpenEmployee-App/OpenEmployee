use super::*;

#[derive(FromRow)]
struct Attempt {
    id: Uuid,
    started_at: DateTime<Utc>,
    skill_versions: Vec<Uuid>,
    status: String,
    reviewed_evidence: bool,
}

impl Store {
    pub async fn task_method_record(&self, human: &Human, task: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let desk = Desk::lock(&mut tx, human, task).await?;
        let seat = desk.task.seat_id;
        log(
            &mut tx,
            human.id,
            Some(task),
            "skill.history_inspected",
            json!({"seat":seat,"scope":"task_attempts"}),
        )
        .await?;
        let planned: Vec<Uuid> = sqlx::query_scalar("SELECT plan_skills FROM tasks WHERE id=$1")
            .bind(task)
            .fetch_one(&mut *tx)
            .await?;
        // The plan can change. Only an attempt's own snapshot can link a
        // version to an action, and only a reviewed outcome can cite its receipt.
        let attempts: Vec<Attempt> = sqlx::query_as(
            "SELECT a.id,a.started_at,a.skill_versions,
               CASE WHEN a.outcome='verified' AND p.state='verified' AND r.verified THEN 'verified'
                    WHEN a.outcome='rejected' THEN 'rejected'
                    WHEN a.outcome='uncertain' THEN 'uncertain'
                    ELSE 'recorded' END AS status,
               (a.outcome='verified' AND p.state='verified' AND r.verified AND t.state='done'
                AND o.reviewed_by IS NOT NULL AND o.proposed_by=s.principal_id
                AND a.id=ANY(o.evidence)) IS TRUE AS reviewed_evidence
             FROM attempts a JOIN proposals p ON p.id=a.proposal_id
             JOIN tasks t ON t.id=p.task_id AND t.seat_id=a.seat_id
             JOIN seats s ON s.id=t.seat_id
             LEFT JOIN receipts r ON r.attempt_id=a.id
             LEFT JOIN task_outcomes o ON o.task_id=t.id AND o.revision=t.revision
             WHERE t.id=$1 AND a.seat_id=$2 AND cardinality(a.skill_versions)>0
             ORDER BY a.started_at DESC,a.id DESC LIMIT $3",
        )
        .bind(task)
        .bind(seat)
        .bind(crate::live::MAX_TOOL_STEPS + 1)
        .fetch_all(&mut *tx)
        .await?;
        if attempts.len() > crate::live::MAX_TOOL_STEPS as usize
            || planned.len() > MAX_ACTIVE as usize
            || attempts
                .iter()
                .any(|a| a.skill_versions.len() > MAX_ACTIVE as usize)
        {
            return Err(Error::Conflict(
                "The method record exceeds the action budget.",
            ));
        }
        let ids: Vec<Uuid> = attempts
            .iter()
            .flat_map(|a| a.skill_versions.iter())
            .chain(planned.iter())
            .copied()
            .collect();
        let candidates: Vec<SkillVersion> = sqlx::query_as(versions!(
            " WHERE v.seat_id=$1 AND v.id=ANY($2) ORDER BY array_position($2,v.id)"
        ))
        .bind(seat)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
        let mut methods = Vec::new();
        for (id, mut method) in desk
            .describe_methods(&mut tx, human, candidates, ids.len())
            .await?
        {
            method["planned"] = json!(planned.contains(&id));
            method["attempts"] = Value::Array(
                attempts
                    .iter()
                    .filter(|a| a.skill_versions.contains(&id))
                    .map(|a| {
                        json!({
                            "id":a.id,"started_at":a.started_at,"status":a.status,
                            "reviewed_evidence":a.reviewed_evidence
                        })
                    })
                    .collect(),
            );
            methods.push(method);
        }
        if !crate::work::recovery_sources_readable(&mut tx, task, seat, human.id).await? {
            return Err(Error::NotFound);
        }
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(json!({"task_id":task,"seat_id":seat,"revision":desk.task.revision,"methods":methods}))
    }
}
