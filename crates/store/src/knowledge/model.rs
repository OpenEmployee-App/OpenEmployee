//! Journal knowledge calls against their complete, independently readable inputs.
use super::*;
use crate::{CallOrigin, ProcessingPermit, ProcessingPurpose, ProcessingRequest};
use openemployee_domain::{canonical_json, sha256};
use std::collections::BTreeSet;

#[derive(FromRow, Serialize)]
struct Input {
    manifest: Uuid,
    position: i16,
    citation_id: Uuid,
    collection_id: Uuid,
    generation: i64,
    binding: Uuid,
    revision: i64,
    digest: String,
    precedence_id: Option<Uuid>,
}

async fn scope(
    tx: &mut Tx<'_>,
    human: &Human,
    profile: Uuid,
    ids: &[Uuid],
) -> Result<(Vec<String>, String), Error> {
    session(tx, human).await?;
    if !(1..=3).contains(&ids.len()) || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(Error::Invalid("knowledge manifests"));
    }
    let inputs: Vec<Input> = sqlx::query_as(
        "WITH allowed AS (
        SELECT e.id AS manifest, e.count AS expected, k.position,k.precedence_id,
            p.citation_id,p.collection_id,p.generation,p.binding,p.revision,p.digest
        FROM knowledge_evidence e JOIN knowledge_dependencies k ON k.evidence_id=e.id
        JOIN readable_passages p ON p.citation_id=k.citation_id AND p.principal_id=e.principal_id
            AND p.binding=k.binding AND p.generation=k.generation AND p.digest=k.digest
            AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM k.precedence_id
        WHERE e.id=ANY($1) AND e.principal_id=$2 AND e.profile_id=$3
    ), complete AS (
        SELECT manifest FROM allowed GROUP BY manifest,expected HAVING count(*)=expected
    ) SELECT * FROM allowed WHERE (SELECT count(*) FROM complete)=cardinality($1::uuid[])
      ORDER BY array_position($1,manifest),position",
    )
    .bind(ids)
    .bind(human.id)
    .bind(profile)
    .fetch_all(&mut **tx)
    .await?;
    if inputs.is_empty() {
        return Err(Error::NotFound);
    }
    let mut tags = inputs
        .iter()
        .map(|i| format!("knowledge.collection.{}", i.collection_id))
        .collect::<BTreeSet<_>>();
    tags.insert("knowledge.search".to_string());
    let digest = sha256(&canonical_json(&serde_json::to_value(&inputs)?));
    Ok((tags.into_iter().collect(), digest))
}

impl Store {
    /// Fail before drafting if the requested reviewer cannot process the
    /// evidence. A preview neither reserves spend nor authorizes dispatch.
    pub async fn check_knowledge_reviewer(
        &self,
        human: &Human,
        draft_profile: Uuid,
        manifest: Uuid,
        reviewer: Uuid,
        team: Option<Uuid>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (sources, _) = scope(&mut tx, human, draft_profile, &[manifest]).await?;
        crate::processing::check_profile(
            &mut tx,
            human.id,
            ProcessingRequest {
                purpose: ProcessingPurpose::Knowledge,
                profile: reviewer,
                team,
                request_id: Uuid::new_v4(),
                sources,
            },
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn reserve_knowledge(
        &self,
        human: &Human,
        profile: Uuid,
        team: Option<Uuid>,
        request_id: Uuid,
        manifests: &[Uuid],
    ) -> Result<ProcessingPermit, Error> {
        let mut tx = self.begin_reservation().await?;
        let (sources, digest) = scope(&mut tx, human, profile, manifests).await?;
        let permit = Self::reserve_processing_in(
            &mut tx,
            human,
            ProcessingRequest {
                purpose: ProcessingPurpose::Knowledge,
                profile,
                team,
                request_id,
                sources,
            },
        )
        .await?;
        let CallOrigin::Processing(id) = permit.origin else {
            return Err(Error::Denied);
        };
        sqlx::query("INSERT INTO knowledge_model_evidence(reservation_id,reader_session,manifests,scope_digest)
            VALUES($1,$2,$3,$4)").bind(id).bind(human.session).bind(manifests).bind(digest).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(permit)
    }
}

pub(crate) async fn check(
    tx: &mut Tx<'_>,
    reservation: Uuid,
    operator: Uuid,
    profile: Uuid,
    sources: &[String],
    caller: Option<&Human>,
) -> Result<(), Error> {
    let (reader_session, ids, pin): (Uuid, Vec<Uuid>, String) = sqlx::query_as(
        "SELECT reader_session,manifests,scope_digest FROM knowledge_model_evidence
         WHERE reservation_id=$1 FOR SHARE",
    )
    .bind(reservation)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if caller.is_some_and(|human| human.id != operator || human.session != Some(reader_session)) {
        return Err(Error::Denied);
    }
    let human = Human {
        id: operator,
        session: Some(reader_session),
    };
    let (current, digest) = scope(tx, &human, profile, &ids).await?;
    if current != sources || digest != pin {
        return Err(Error::Denied);
    }
    Ok(())
}
