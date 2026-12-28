//! A changed endpoint hides the old edge from discovery. Only the owner of
//! the evidence can compare the current records and make it visible again.
use super::*;

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAction {
    Verify,
    Retire,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct RelationDecision {
    pub action: ReviewAction,
    pub expected_revision: i64,
    pub from_revision: i64,
    pub to_revision: i64,
}

#[derive(Serialize, Debug, FromRow)]
pub struct ReviewItem {
    pub id: Uuid,
    pub revision: i64,
    pub kind: String,
    pub collection_id: Uuid,
    pub citation_id: Uuid,
    pub from: Value,
    pub to: Value,
}

#[derive(Serialize, Debug)]
pub struct ReviewPage {
    pub items: Vec<ReviewItem>,
    pub next_before: Option<Uuid>,
}

pub(super) async fn check_endpoints(
    tx: &mut Tx<'_>,
    viewer: Uuid,
    from: (Uuid, i64),
    to: (Uuid, i64),
    verified: bool,
) -> Result<(), Error> {
    let endpoints = sqlx::query(
        "SELECT e.id FROM knowledge_entities e JOIN visible_knowledge_entities v
            ON v.id=e.id AND v.revision=e.revision
        WHERE v.principal_id=$1 AND ((e.id=$2 AND e.revision=$3) OR (e.id=$4 AND e.revision=$5))
          AND (e.verified OR NOT $6) AND NOT e.retired ORDER BY e.id FOR SHARE OF e",
    )
    .bind(viewer)
    .bind(from.0)
    .bind(from.1)
    .bind(to.0)
    .bind(to.1)
    .bind(verified)
    .fetch_all(&mut **tx)
    .await?;
    if endpoints.len() != 2 {
        return Err(Error::Denied);
    }
    Ok(())
}

// The journal can wait on another writer. The source collections can be
// independently withdrawn while the relationship and entity rows are locked.
pub(super) async fn recheck(
    tx: &mut Tx<'_>,
    human: &Human,
    evidence: (Uuid, Uuid, bool),
    from: (Uuid, i64),
    to: (Uuid, i64),
    verified: bool,
) -> Result<(), Error> {
    authorize(tx, human, evidence.0, evidence.1, evidence.2).await?;
    check_endpoints(tx, human.id, from, to, verified).await?;
    session(tx, human).await
}

impl Store {
    pub async fn relation_reviews(
        &self,
        human: &Human,
        collection: Option<Uuid>,
        before: Option<Uuid>,
    ) -> Result<ReviewPage, Error> {
        let mut tx = self.pool.begin().await?;
        session(&mut tx, human).await?;
        // Never read an old alias or earlier publication to explain a change.
        // Apply all three source checks before the page boundary.
        let mut items: Vec<ReviewItem> = sqlx::query_as(
            "SELECT r.id, r.revision, r.kind, r.collection_id, r.citation_id,
                jsonb_build_object('id',a.id,'revision',a.revision,'name',a.name,'kind',a.kind,
                    'external_key',a.external_key,'verified',a.verified,'collection_id',a.collection_id,
                    'citation_id',a.citation_id,'changed',a.revision<>r.from_revision) AS \"from\",
                jsonb_build_object('id',b.id,'revision',b.revision,'name',b.name,'kind',b.kind,
                    'external_key',b.external_key,'verified',b.verified,'collection_id',b.collection_id,
                    'citation_id',b.citation_id,'changed',b.revision<>r.to_revision) AS \"to\"
             FROM knowledge_relations r
             JOIN knowledge_collections c ON c.id=r.collection_id AND c.owner_id=$1
                AND c.owner_withdrawn_at IS NULL AND c.origin='published' AND NOT c.paused
             JOIN readable_passages p ON p.principal_id=$1 AND p.collection_id=c.id
                AND p.citation_id=r.citation_id
             JOIN visible_knowledge_entities a ON a.id=r.from_id AND a.principal_id=$1
             JOIN visible_knowledge_entities b ON b.id=r.to_id AND b.principal_id=$1
             WHERE NOT r.retired AND ($2::uuid IS NULL OR c.id=$2)
                AND ($3::uuid IS NULL OR r.id>$3)
                AND (NOT r.verified OR a.revision<>r.from_revision OR b.revision<>r.to_revision)
             ORDER BY r.id LIMIT 26",
        )
        .bind(human.id)
        .bind(collection)
        .bind(before)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let next_before = (items.len() > 25).then(|| items[24].id);
        items.truncate(25);
        Ok(ReviewPage { items, next_before })
    }

    pub async fn review_relation(
        &self,
        human: &Human,
        collection: Uuid,
        id: Uuid,
        decision: RelationDecision,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        session(&mut tx, human).await?;
        publish::writer(&mut tx, human, collection).await?;
        owned(&mut tx, human, collection).await?;
        let (from, to, proof): (Uuid, Uuid, Uuid) = sqlx::query_as(
            "SELECT from_id,to_id,citation_id FROM knowledge_relations
             WHERE id=$1 AND collection_id=$2 AND revision=$3 AND NOT retired
             AND (NOT verified OR from_revision<>$4 OR to_revision<>$5) FOR UPDATE",
        )
        .bind(id)
        .bind(collection)
        .bind(decision.expected_revision)
        .bind(decision.from_revision)
        .bind(decision.to_revision)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("relationship changed; review it again"))?;
        let verify = matches!(decision.action, ReviewAction::Verify);
        check_endpoints(
            &mut tx,
            human.id,
            (from, decision.from_revision),
            (to, decision.to_revision),
            verify,
        )
        .await?;
        if search::resolve(&mut tx, human.id, proof)
            .await?
            .collection_id
            != collection
        {
            return Err(Error::Denied);
        }
        let revision = sqlx::query_scalar(
            "UPDATE knowledge_relations SET revision=revision+1,editor_id=$2,updated_at=clock_timestamp(),
                retired=NOT $3,verified=verified OR $3,
                from_revision=CASE WHEN $3 THEN $4 ELSE from_revision END,
                to_revision=CASE WHEN $3 THEN $5 ELSE to_revision END
             WHERE id=$1 RETURNING revision",
        )
        .bind(id)
        .bind(human.id)
        .bind(verify)
        .bind(decision.from_revision)
        .bind(decision.to_revision)
        .fetch_one(&mut *tx)
        .await?;
        log(
            &mut tx, human.id, None,
            if verify { "knowledge.relation_verified" } else { "knowledge.relation_retired" },
            json!({"id":id,"revision":revision,"from_revision":decision.from_revision,"to_revision":decision.to_revision}),
        )
        .await?;
        recheck(
            &mut tx,
            human,
            (collection, proof, true),
            (from, decision.from_revision),
            (to, decision.to_revision),
            verify,
        )
        .await?;
        tx.commit().await?;
        Ok(revision)
    }
}
