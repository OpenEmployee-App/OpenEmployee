use super::*;

async fn current(
    tx: &mut Tx<'_>,
    owner: &Human,
    id: Uuid,
) -> Result<(Offer, Proposal, String), Error> {
    authenticated(tx, owner).await?;
    let row: Offer = sqlx::query_as(
        "SELECT * FROM onboarding_handbook_offers WHERE id=$1 AND recipient_id=$2
         AND state='pending' AND expires_at>clock_timestamp()",
    )
    .bind(id)
    .bind(owner.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let sender = row.sender();
    let p = proposal(
        tx,
        &sender,
        row.session_id,
        row.seat_id,
        row.recipient_id,
        row.handbook_revision,
    )
    .await?;
    if p.book.revision != row.revision
        || p.policy != row.policy_revision
        || p.selection != row.selection
    {
        return Err(STALE);
    }
    // proposal() checked the teacher under their original sign-in. Never
    // reuse that reader session to verify the receiving owner's proof.
    authenticated(tx, owner).await?;
    handbook::passages(tx, owner.id(), &p.book.state.sources, false).await?;
    sqlx::query(
        "SELECT 1 FROM onboarding_handbook_offers WHERE id=$1
        AND state='pending' AND expires_at>clock_timestamp() FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(STALE)?;
    let review = sha256(&canonical_json(&json!([
        "onboarding.review.v1",
        row.id,
        owner.session,
        row.expires_at,
        row.selection
    ])));
    Ok((row, p, review))
}

impl Store {
    pub async fn received_teaching(&self, owner: &Human) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        authenticated(&mut tx, owner).await?;
        // The inbox carries no handbook, evidence details, or interview id.
        let items:Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',o.id,'seat_id',o.seat_id,'seat_name',s.name,
                 'sender_name',p.name,'expires_at',o.expires_at)
             FROM onboarding_handbook_offers o JOIN seats s ON s.id=o.seat_id
             JOIN principals p ON p.id=o.sender_id AND p.enabled
             JOIN principals w ON w.id=s.principal_id AND w.enabled
             JOIN memberships m ON m.team_id=s.team_id AND m.principal_id=o.recipient_id AND m.role='owner'
             JOIN onboarding_sessions b ON b.id=o.session_id AND b.revision=o.revision
             JOIN sessions a ON a.session_id=o.sender_session AND a.revoked_at IS NULL
                 AND a.expires_at>clock_timestamp() AND local_session_eligible(a)
             WHERE o.recipient_id=$1 AND o.state='pending' AND o.expires_at>clock_timestamp()
                 AND s.role_digest=o.role_digest AND s.policy_revision=o.policy_revision
                 AND NOT s.release_pending ORDER BY o.expires_at,o.id LIMIT 100"
        ).bind(owner.id()).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(json!({"items":items}))
    }

    pub async fn preview_teaching(&self, owner: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let (row, p, review) = current(&mut tx, owner, id).await?;
        let view = json!({"id":row.id,"seat_id":row.seat_id,"seat_name":p.seat_name,
            "sender_name":p.sender_name,"expires_at":row.expires_at,"role_digest":row.role_digest,
            "handbook_revision":row.handbook_revision,"entries":p.entries,"review":review});
        record(&mut tx, owner, &row, "reviewed").await?;
        p.readers.recheck(&mut tx, &row, Some(owner)).await?;
        tx.commit().await?;
        Ok(view)
    }

    pub async fn accept_teaching(
        &self,
        owner: &Human,
        id: Uuid,
        input: Acceptance,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        let (row, p, review) = current(&mut tx, owner, id).await?;
        if !input.confirm_responsibilities || input.review != review {
            return Err(STALE);
        }
        let revision = Self::update_handbook_in(
            &mut tx,
            owner,
            row.seat_id,
            handbook::Update {
                expected_revision: row.handbook_revision,
                confirm_responsibilities: true,
                change: handbook::Change::Adopt {
                    session: row.session_id,
                    revision: row.revision,
                },
            },
            Some(Shared(p.book)),
        )
        .await?;
        // Complete and consume in one transaction. Lease or source expiry
        // while waiting on a competing update must roll back the edition.
        sqlx::query(
            "UPDATE onboarding_handbook_offers SET state='accepted',ended_at=clock_timestamp()
            WHERE id=$1 AND state='pending' AND expires_at>clock_timestamp() RETURNING id",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(STALE)?;
        record(&mut tx, owner, &row, "accepted").await?;
        p.readers.recheck(&mut tx, &row, Some(owner)).await?;
        tx.commit().await?;
        Ok(revision)
    }

    pub async fn end_teaching_offer(&self, actor: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        authenticated(&mut tx, actor).await?;
        let row: Offer = sqlx::query_as(
            "UPDATE onboarding_handbook_offers SET ended_at=clock_timestamp(),
                state=CASE WHEN sender_id=$2 THEN 'withdrawn' ELSE 'declined' END
             WHERE id=$1 AND (sender_id=$2 OR recipient_id=$2) AND state='pending' RETURNING *",
        )
        .bind(id)
        .bind(actor.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        record(
            &mut tx,
            actor,
            &row,
            if row.sender_id == actor.id() {
                "withdrawn"
            } else {
                "declined"
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
