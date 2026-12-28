use super::*;

pub(super) fn state(r: &Rule) -> &'static str {
    if r.verified_at.is_some() {
        "reviewed"
    } else if r.revoked_at.is_some() {
        "revoked"
    } else if r.expires_at <= Utc::now() {
        "expired"
    } else if r.child_id.is_some() {
        "assigned"
    } else if r.acceptance.is_some() {
        "accepted"
    } else {
        "offered"
    }
}

fn view(r: &Rule, source: bool, recipient: bool) -> Value {
    let mut summary = json!({
        "id":r.id,"digest":r.digest,"status":state(r),"source_seat":r.source_seat,
        "destination":r.destination,"title":r.offer.title,"instruction":r.offer.instruction,
        "capability":r.offer.capability,"recipient_duty":r.offer.recipient_duty,
        "expires_at":r.expires_at,"verified_at":r.verified_at,
    });
    if source {
        summary["task_id"] = json!(r.task_id);
        summary["commitment_id"] = json!(r.offer.commitment_id);
    }
    if recipient {
        summary["acceptance"] = json!(r.acceptance);
        summary["child_id"] = json!(r.child_id);
    }
    summary
}

impl Store {
    pub async fn peer_delegations(
        &self,
        who: &Human,
        before: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        authenticated(&mut tx, who).await?;
        #[derive(FromRow)]
        struct Entry {
            #[sqlx(flatten)]
            rule: Rule,
            sending: bool,
            receiving: bool,
        }
        let mut rows: Vec<Entry> = sqlx::query_as(
            "WITH ownership AS (
                SELECT d.*,(p.kind='admin' OR sm.role IS NOT DISTINCT FROM 'owner')
                    AND task_knowledge_readable(d.task_id,p.id) AS sending,
                    p.kind='admin' OR dm.role IS NOT DISTINCT FROM 'owner' AS receiving
                FROM peer_delegations d JOIN principals p ON p.id=$1
                JOIN seats source ON source.id=d.source_seat
                JOIN seats destination ON destination.id=d.destination
                LEFT JOIN memberships sm ON sm.team_id=source.team_id AND sm.principal_id=p.id
                LEFT JOIN memberships dm ON dm.team_id=destination.team_id AND dm.principal_id=p.id
                WHERE ($2::uuid IS NULL OR d.id<$2)
             ) SELECT * FROM ownership WHERE sending OR receiving ORDER BY id DESC LIMIT 26",
        )
        .bind(who.id)
        .bind(before)
        .fetch_all(&mut *tx)
        .await?;
        let next = (rows.len() > 25).then(|| rows[24].rule.id);
        rows.truncate(25);
        let items: Vec<_> = rows
            .iter()
            .map(|entry| view(&entry.rule, entry.sending, entry.receiving))
            .collect();
        if !items.is_empty() {
            log(
                &mut tx,
                who.id,
                None,
                "peer.list_inspected",
                json!({"ids":rows.iter().map(|row|row.rule.id).collect::<Vec<_>>()}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(json!({"items":items,"next":next}))
    }

    pub async fn offer_delegation(
        &self,
        who: &Human,
        task: Uuid,
        input: Offer,
    ) -> Result<Value, Error> {
        if input.id.is_nil()
            || !plain(&input.title, 160)
            || !plain(&input.instruction, 512)
            || !valid_id(&input.source_duty)
            || !valid_id(&input.recipient_duty)
            || !matches!(
                input.capability.as_str(),
                "tracker.issue.read" | "tracker.issue.rename"
            )
        {
            return Err(Error::Invalid("delegation terms"));
        }
        let mut tx = self.postgres().begin().await?;
        authenticated(&mut tx, who).await?;
        let parent = lock_task(&mut tx, task).await?;
        if !owner(&mut tx, who.id, parent.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, who.id).await?
            || !crate::live::reply_access(&mut tx, task, parent.seat_id, true).await?
        {
            return Err(Error::Denied);
        }
        if let Some(previous) =
            sqlx::query_as::<_, Rule>("SELECT * FROM peer_delegations WHERE id=$1 FOR UPDATE")
                .bind(input.id)
                .fetch_optional(&mut *tx)
                .await?
        {
            if previous.source_owner != who.id
                || previous.task_id != task
                || previous.offer.0 != input
            {
                return Err(Error::Conflict("this delegation ID has different terms"));
            }
            return Ok(view(&previous, true, false));
        }
        if parent.seat_id == input.destination
            || parent.revision != input.revision
            || !matches!(parent.state.as_str(), "queued" | "running" | "waiting")
            || input.expires_at <= Utc::now()
            || input.expires_at > Utc::now() + chrono::Duration::hours(24)
            || crate::collaboration::unresolved_family(&mut tx, task).await?
        {
            return Err(Error::Conflict(
                "the task, capacity window or delegation revision changed",
            ));
        }
        let source = seat(&mut tx, parent.seat_id).await?;
        let target = seat(&mut tx, input.destination).await?;
        if !desk::visible(&mut tx, who.id, input.destination).await? {
            return Err(Error::Denied);
        }
        // Serialize the new offer with edits that expire earlier agreements.
        // A foreign key's key-share lock alone permits a concurrent due-date edit.
        sqlx::query(
            "SELECT c.id FROM commitments c JOIN commitment_tasks ct ON ct.commitment_id=c.id
             WHERE c.id=$1 AND c.seat_id=$2 AND ct.task_id=$3
               AND c.state IN ('planned','communicated') AND c.due_at>=$4
             FOR SHARE OF c SKIP LOCKED",
        )
        .bind(input.commitment_id)
        .bind(parent.seat_id)
        .bind(task)
        .bind(input.expires_at)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict(
            "the handoff needs a current open commitment",
        ))?;
        let digest = sha256(&canonical_json(&json!([
            "peer.v1",
            who.id,
            task,
            &input,
            source.principal_id,
            source.role_digest,
            source.policy_revision,
            target.principal_id,
            target.role_digest,
            target.policy_revision
        ])));
        let record:Rule=sqlx::query_as(
            "INSERT INTO peer_delegations(id,task_id,task_revision,commitment_id,
             source_seat,source_principal,source_owner,source_role,source_policy,
             destination,recipient_principal,recipient_role,recipient_policy,offer,digest,expires_at)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
             ON CONFLICT DO NOTHING RETURNING *"
        ).bind(input.id).bind(task).bind(input.revision).bind(input.commitment_id).bind(parent.seat_id)
            .bind(source.principal_id).bind(who.id).bind(source.role_digest).bind(source.policy_revision)
            .bind(input.destination).bind(target.principal_id).bind(target.role_digest).bind(target.policy_revision)
            .bind(Json(&input)).bind(digest).bind(input.expires_at)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("this task already has an offer at this revision"))?;
        validate(&mut tx, &record).await?;
        log(
            &mut tx,
            who.id,
            Some(task),
            "peer.offered",
            json!({"id":record.id}),
        )
        .await?;
        tx.commit().await?;
        Ok(view(&record, true, false))
    }

    pub async fn delegation(&self, who: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        authenticated(&mut tx, who).await?;
        let record = rule(&mut tx, id).await?;
        let (source, recipient) = parties(&mut tx, &record, who.id).await?;
        // The raw sender view carries private task and commitment identifiers.
        // Losing a source does not remove an independent receiving role.
        let source =
            source && crate::task_evidence::readable(&mut tx, record.task_id, who.id).await?;
        if !source && !recipient {
            return Err(Error::NotFound);
        }
        log(&mut tx, who.id, None, "peer.inspected", json!({"id":id})).await?;
        tx.commit().await?;
        Ok(view(&record, source, recipient))
    }

    pub async fn accept_delegation(
        &self,
        who: &Human,
        id: Uuid,
        input: Acceptance,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        authenticated(&mut tx, who).await?;
        let r = rule(&mut tx, id).await?;
        if r.source_owner == who.id || !parties(&mut tx, &r, who.id).await?.1 {
            return Err(Error::Denied);
        }
        if let Some(previous) = &r.acceptance {
            if previous.0 != input || r.recipient_owner != Some(who.id) {
                return Err(Error::Conflict("the approved operation is immutable"));
            }
            return Ok(view(&r, false, true));
        }
        let grant = authorized_grant(&mut tx, &r, &input).await?;
        authenticated(&mut tx, who).await?;
        let accepted: Rule = sqlx::query_as(
            "UPDATE peer_delegations SET recipient_owner=$2,grant_id=$3,
            acceptance=$4,accepted_at=clock_timestamp() WHERE id=$1 RETURNING *",
        )
        .bind(id)
        .bind(who.id)
        .bind(grant)
        .bind(Json(input))
        .fetch_one(&mut *tx)
        .await?;
        log(&mut tx, who.id, None, "peer.accepted", json!({"id":id})).await?;
        tx.commit().await?;
        Ok(view(&accepted, false, true))
    }

    pub async fn revoke_peer_delegation(&self, who: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        authenticated(&mut tx, who).await?;
        let r = rule(&mut tx, id).await?;
        if !matches!(parties(&mut tx, &r, who.id).await?, (true, _) | (_, true)) {
            return Err(Error::NotFound);
        }
        if r.verified_at.is_some() {
            return Err(Error::Conflict("the delegated work was already reviewed"));
        }
        if r.revoked_at.is_none() {
            sqlx::query("UPDATE peer_delegations SET revoked_by=$2,revoked_at=clock_timestamp() WHERE id=$1")
                .bind(id).bind(who.id).execute(&mut *tx).await?;
            log(&mut tx, who.id, None, "peer.revoked", json!({"id":id})).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}
