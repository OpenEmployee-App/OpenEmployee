use super::*;

impl Store {
    /// Search beyond the recent drawer without taking a second copy of
    /// corrections, task text or receipt payloads. Search grants no actions.
    pub async fn find_methods(
        &self,
        human: &Human,
        task: Uuid,
        seat: Uuid,
        revision: i64,
        subject: &str,
    ) -> Result<Value, Error> {
        if !text_ok(subject, 240) || subject.chars().any(char::is_control) {
            return Err(Error::Invalid("method subject"));
        }
        let mut tx = self.pool.begin().await?;
        let desk = Desk::lock(&mut tx, human, task).await?;
        if seat != desk.task.seat_id || revision != desk.task.revision {
            return Err(CHANGED);
        }
        // Never put the human's search or a matching method in history.
        log(
            &mut tx,
            human.id,
            Some(task),
            "skill.history_inspected",
            json!({"seat":seat}),
        )
        .await?;
        let matches = desk.matches(&mut tx, human, subject.trim()).await?;
        current_human(&mut tx, human).await?;
        if !crate::task_evidence::readable(&mut tx, task, human.id).await? {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(json!({"task_id":task,"seat_id":seat,"revision":revision,"matches":matches}))
    }
}

impl Desk {
    async fn matches(
        &self,
        tx: &mut Tx<'_>,
        human: &Human,
        subject: &str,
    ) -> Result<Vec<Value>, Error> {
        let seat = self.task.seat_id;
        let normalized = subject.to_lowercase();
        let duties: Vec<_> = self
            .pack
            .duties
            .iter()
            .filter(|d| d.description.to_lowercase().contains(&normalized))
            .map(|d| d.id.clone())
            .collect();
        // Match literal phrases, not a pattern. Filter before taking the
        // candidate window so newer unrelated drafts cannot bury a rare duty.
        let candidates: Vec<SkillVersion> = sqlx::query_as(versions!(
            " WHERE v.seat_id=$1 AND (strpos(lower(v.method),lower($2))>0
              OR strpos(lower(v.name),lower($2))>0 OR strpos(lower(v.duty),lower($2))>0
              OR (v.role_digest=$3 AND v.duty=ANY($4)))
              AND NOT EXISTS(SELECT FROM task_feedback f WHERE f.id=v.feedback_id
                             AND (f.revoked_at IS NOT NULL OR f.scope<>'task'))
              ORDER BY active DESC,v.created_at DESC,v.id DESC LIMIT 80"
        ))
        .bind(seat)
        .bind(subject)
        .bind(&self.config.role_digest)
        .bind(duties)
        .fetch_all(&mut **tx)
        .await?;
        Ok(self
            .describe_methods(tx, human, candidates, 12)
            .await?
            .into_iter()
            .map(|(_, method)| method)
            .collect())
    }

    pub(super) async fn describe_methods(
        &self,
        tx: &mut Tx<'_>,
        human: &Human,
        candidates: Vec<SkillVersion>,
        limit: usize,
    ) -> Result<Vec<(Uuid, Value)>, Error> {
        let seat = self.task.seat_id;
        let grants = grants_for(tx, seat).await?;
        let controls = controls(tx).await?;
        let rules = crate::content::current(tx, seat).await?;
        let (_, base) = self.primary(tx).await?;
        let mut matches = Vec::new();
        for version in candidates {
            let Some(proof) = evidence_sources(tx, &version.source(), &grants, Utc::now()).await?
            else {
                continue;
            };
            let Some(text) = version.method.as_deref() else {
                continue;
            };
            if !readable_method(text, &proof.sources, &controls, &rules)
                || !readable_method(&version.name, &proof.sources, &controls, &rules)
                || !crate::work::recovery_sources_readable(tx, version.task_id, seat, human.id)
                    .await?
            {
                continue;
            }
            let source_at: Option<DateTime<Utc>> = sqlx::query_scalar(
                "SELECT created_at FROM task_feedback WHERE id=$1 AND revoked_at IS NULL AND scope='task'
                 UNION ALL SELECT recorded_at FROM receipts WHERE attempt_id=$2 AND verified"
            ).bind(version.feedback_id).bind(version.attempt_id).fetch_optional(&mut **tx).await?;
            let Some(source_at) = source_at else { continue };
            let eligible_for_primary = match (version.active, &base) {
                (true, Some(b)) => {
                    version_allowed(tx, &self.config, &version, &b.profile.model, &grants)
                        .await?
                        .is_some()
                }
                _ => false,
            };
            let duty =
                self.pack.duties.iter().find(|d| {
                    d.id == version.duty && version.role_digest == self.config.role_digest
                });
            matches.push((version.id, json!({
                "id":version.id,"name":version.name,"method":text,"created_at":version.created_at,
                "duty":version.duty,"responsibility":duty.map(|d| &d.description),
                "pinned":version.active,"eligible_for_primary":eligible_for_primary,"generated":version.generated,
                "basis":if version.attempt_id.is_some() {"receipt"} else {"feedback"},
                "source_task":version.task_id,"source_at":source_at,"capability":proof.capability,
            })));
            if matches.len() == limit {
                break;
            }
        }
        Ok(matches)
    }
}
