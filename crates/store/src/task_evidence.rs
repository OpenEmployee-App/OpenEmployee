//! Every source that informed work remains a dependency, even when a
//! generated summary did not explicitly cite it.
use crate::{
    Error, KnowledgeHit, Lease, Store,
    work::{Tx, assigned_context},
};
use openemployee_domain::integrations::ModelProfile;
use sqlx::types::Json;
use uuid::Uuid;

/// Leave pre-knowledge proposals byte-compatible. For researched work the
/// approved action also commits to every version and source authorization.
pub(crate) async fn effect_digest(
    tx: &mut Tx<'_>,
    task: Uuid,
    effect: &openemployee_domain::Effect,
    base: String,
) -> Result<String, Error> {
    Ok(effect_binding(tx, task, Some(effect), base).await?.digest)
}

pub(crate) async fn effect_binding(
    tx: &mut Tx<'_>,
    task: Uuid,
    effect: Option<&openemployee_domain::Effect>,
    base: String,
) -> Result<crate::action_sources::Lineage, Error> {
    let evidence: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT jsonb_agg(jsonb_build_array(
        citation_id,principal_id,collection_id,revision,digest,binding,generation)
        ORDER BY citation_id,principal_id) FROM task_knowledge_dependencies WHERE task_id=$1",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?;
    let base =
        match evidence {
            None => base,
            Some(entries) => openemployee_domain::sha256(&openemployee_domain::canonical_json(
                &serde_json::json!(["knowledge.v1", base, entries]),
            )),
        };
    // Empty sets preserve the existing approval digest byte for byte.
    let required: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT jsonb_agg(jsonb_build_array(id,revision,seat_id,policy_revision,company_revision,
            role_digest,name,sha256,reviewed_by,assignment_id) ORDER BY name)
         FROM task_transform_requirements WHERE task_id=$1 AND superseded_at IS NULL",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?;
    let base =
        match required {
            None => base,
            Some(entries) => openemployee_domain::sha256(&openemployee_domain::canonical_json(
                &serde_json::json!(["required_transforms.v1", base, entries]),
            )),
        };
    crate::action_sources::bind(tx, task, effect, base).await
}

pub(crate) async fn pin(
    tx: &mut Tx<'_>,
    task: Uuid,
    principal: Uuid,
    hits: &[KnowledgeHit],
) -> Result<(), Error> {
    if hits.len() > 128 {
        return Err(Error::Invalid("too many knowledge dependencies"));
    }
    if !hits.is_empty() {
        let references: Vec<_> = hits
            .iter()
            .map(crate::onboarding::StudySource::from)
            .collect();
        // Match every field against the authoritative view, including the
        // worker's binding rather than the human editor's or requester's.
        let matched:i64=sqlx::query_scalar("WITH supplied AS (
            SELECT * FROM jsonb_to_recordset($3::jsonb) AS e(citation_id uuid, collection_id uuid,
                 revision bigint, digest text, binding uuid, generation bigint, precedence_id uuid)
          ), allowed AS (
            SELECT p.*,supplied.precedence_id FROM readable_passages p JOIN supplied
                USING(citation_id,collection_id,revision,digest,binding,generation)
            JOIN tasks t ON t.id=$1 JOIN seats s ON s.id=t.seat_id AND s.principal_id=p.principal_id
            WHERE p.principal_id=$2
              AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM supplied.precedence_id
          ), recorded AS (
            INSERT INTO task_knowledge_dependencies(task_id,citation_id,principal_id,collection_id,
                revision,digest,binding,generation,precedence_id)
            SELECT DISTINCT $1,citation_id,principal_id,collection_id,revision,digest,binding,generation,precedence_id FROM allowed
            ON CONFLICT DO NOTHING
          ) SELECT count(*) FROM allowed")
            .bind(task).bind(principal).bind(Json(references)).fetch_one(&mut **tx).await?;
        if matched != hits.len() as i64 {
            return Err(Error::Denied);
        }
    }
    validate(tx, task).await
}

pub(crate) async fn readable(tx: &mut Tx<'_>, task: Uuid, viewer: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar("SELECT task_knowledge_readable($1,$2)")
        .bind(task)
        .bind(viewer)
        .fetch_one(&mut **tx)
        .await?)
}

/// Record only bindings the new owner already holds on the exact originals.
/// The task change and fence roll back together if even one source is missing.
pub(crate) async fn rebind_owner(tx: &mut Tx<'_>, task: Uuid) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO task_knowledge_dependencies
            (task_id,citation_id,principal_id,collection_id,revision,digest,binding,generation,precedence_id)
         SELECT DISTINCT d.task_id,d.citation_id,p.principal_id,d.collection_id,d.revision,
            d.digest,p.binding,p.generation,d.precedence_id
         FROM task_knowledge_dependencies d JOIN tasks t ON t.id=d.task_id
         JOIN seats s ON s.id=t.seat_id
         JOIN readable_passages p ON p.principal_id=s.principal_id
             AND p.citation_id=d.citation_id AND p.collection_id=d.collection_id
             AND p.revision=d.revision AND p.digest=d.digest
             AND d.precedence_id IS NOT DISTINCT FROM (p.precedence->>'decision_id')::uuid
         WHERE d.task_id=$1 ON CONFLICT DO NOTHING",
    ).bind(task).execute(&mut **tx).await?;
    validate(tx, task).await
}

pub(crate) async fn review_readable(
    tx: &mut Tx<'_>,
    task: Uuid,
    viewer: Uuid,
    proposal: Uuid,
) -> Result<bool, Error> {
    sqlx::query("SELECT set_config('openemployee.reader_session',coalesce(a.reviewer_session::text,''),true)
        FROM approvals a JOIN proposals p ON p.id=a.proposal_id
        WHERE a.proposal_id=$1 AND a.actor_id=$2 AND p.task_id=$3 FOR SHARE OF a")
        .bind(proposal).bind(viewer).bind(task).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    readable(tx, task, viewer).await
}

pub(crate) async fn validate(tx: &mut Tx<'_>, task: Uuid) -> Result<(), Error> {
    crate::modules::requirements::validate(tx, task).await?;
    validate_for_model(tx, task, None).await
}

/// Check an alternative against the pinned originals without changing the task.
pub(crate) async fn validate_for_model(
    tx: &mut Tx<'_>,
    task: Uuid,
    candidate: Option<Uuid>,
) -> Result<(), Error> {
    let (current, collections): (bool, Vec<Uuid>) = sqlx::query_as(
        "SELECT task_knowledge_current($1),
        ARRAY(SELECT DISTINCT collection_id FROM task_knowledge_dependencies WHERE task_id=$1)",
    )
    .bind(task)
    .fetch_one(&mut **tx)
    .await?;
    if !current {
        return Err(Error::Conflict(
            "worker knowledge access or source revision has changed",
        ));
    }
    if !collections.is_empty() {
        let profile: Json<ModelProfile> = sqlx::query_scalar(
            "SELECT m.profile FROM tasks t
            JOIN model_profiles m ON m.id=coalesce($2::uuid,t.pinned_model) AND m.enabled
            WHERE t.id=$1 FOR SHARE OF m",
        )
        .bind(task)
        .bind(candidate)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        let controls = crate::live::controls(tx).await?;
        let mut tags: Vec<_> = collections
            .into_iter()
            .map(|id| format!("knowledge.collection.{id}"))
            .collect();
        tags.extend(crate::knowledge::connection_tags(tx, &tags).await?);
        if std::iter::once("knowledge.search".to_owned())
            .chain(tags)
            .any(|source| !controls.allows_source(&source) || !profile.data.permits(&source))
        {
            return Err(Error::Denied);
        }
    }
    Ok(())
}

impl Store {
    /// Trusted worker-side integration; never accept evidence lists from a
    /// model or an unauthenticated client. Pin before sending model context.
    pub async fn pin_task_knowledge(
        &self,
        lease: &Lease,
        hits: &[KnowledgeHit],
    ) -> Result<(), Error> {
        if lease.private_review() {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let worker = assigned_context(&mut tx, lease).await?.agent;
        pin(&mut tx, lease.task_id, worker, hits).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CollectionGrant, Human, KnowledgeDocument, KnowledgeQuery, KnowledgeRecord, KnowledgeUse,
        RegisterModel,
    };
    use openemployee_domain::{Effect, Target, integrations::DataRule};
    use serde_json::json;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn pinned_knowledge_requires_an_independent_reviewer_and_current_worker_binding(
        pool: sqlx::PgPool,
    ) {
        let store = Store::from_pool(pool).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let (worker, team): (Uuid, Uuid) =
            sqlx::query_as("SELECT principal_id,team_id FROM seats WHERE id=$1")
                .bind(seat)
                .fetch_one(store.postgres())
                .await
                .unwrap();
        let owner = Human::internal(store.add_employee(&admin, "Source owner").await.unwrap().id);
        store
            .add_membership(&admin, owner.id(), team, "reviewer")
            .await
            .unwrap();
        let collection = store
            .create_collection(&owner, Uuid::new_v4(), "Private rules")
            .await
            .unwrap();
        let grant = || {
            Some(CollectionGrant {
                principal_id: worker,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            })
        };
        let generation = store
            .set_collection_grant(&owner, collection, 1, worker, grant())
            .await
            .unwrap();
        store
            .publish_knowledge(
                &owner,
                collection,
                0,
                KnowledgeDocument {
                    external_id: "FIN-2".into(),
                    source_revision: "rev1".into(),
                    title: "Reconciliation".into(),
                    url: None,
                    authority: KnowledgeUse::Procedure,
                    effective_from: None,
                    effective_until: None,
                    records: vec![KnowledgeRecord {
                        locator: "Section 1".into(),
                        text: "Only clear matched records.".into(),
                    }],
                },
            )
            .await
            .unwrap();
        let profile = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: "Fixture".into(),
                        endpoint: "http://127.0.0.1:4179".into(),
                        model: "model".into(),
                        quote_review_tokens: Default::default(),
                        direct_task_replies: false,
                        omit_knowledge_answer_response_format: false,
                        omit_worker_response_format: false,
                        max_call_micros: Some(0),
                        data: DataRule::AllAuthorized,
                        teams: [team].into(),
                        seats: Default::default(),
                    },
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let task = store
            .submit(&admin, seat, "Reconcile", json!({}), "pin")
            .await
            .unwrap()
            .id;
        let file = store
            .save_artifact(
                &owner,
                crate::Draft {
                    task,
                    label: "Draft report".into(),
                    prior: None,
                    days: 7,
                },
                &"1".repeat(64),
                12,
            )
            .await
            .unwrap();
        store
            .publish_artifact(&owner, file.id, crate::PublishAudience::Team)
            .await
            .unwrap();
        store
            .configure_external_delivery(
                &admin,
                crate::ConfigureDelivery {
                    endpoint: "http://127.0.0.1:4711/".into(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let link = || crate::CreateLink {
            recipient: "reviewer@example.test".into(),
            days: 1,
        };
        let route = store.external_link(&owner, file.id, link()).await.unwrap();
        let token = route.path.strip_prefix("/shared/").unwrap();
        let mail = store.verification_mail(token).await.unwrap();
        let in_flight = store.external_link(&owner, file.id, link()).await.unwrap();
        let download_token = in_flight.path.strip_prefix("/shared/").unwrap();
        let code = store.verification_mail(download_token).await.unwrap().code;
        let external = store
            .begin_external_download(download_token, &code)
            .await
            .unwrap();
        let local = store
            .begin_artifact_download(admin.clone(), file.id)
            .await
            .unwrap();
        assert!(store.recheck_artifact_delivery(&external).await.is_ok());
        assert!(store.recheck_artifact_delivery(&local).await.is_ok());
        sqlx::query("UPDATE tasks SET pinned_model=$2 WHERE id=$1")
            .bind(task)
            .bind(profile)
            .execute(store.postgres())
            .await
            .unwrap();
        let lease = store.claim().await.unwrap().unwrap();
        let owner_hits = store
            .search_knowledge(
                &owner,
                KnowledgeQuery {
                    query: "FIN-2".into(),
                    collection_id: Some(collection),
                    limit: None,
                },
            )
            .await
            .unwrap();
        assert!(matches!(
            store.pin_task_knowledge(&lease, &owner_hits).await,
            Err(Error::Denied)
        ));
        let agent_hits: Vec<KnowledgeHit> = sqlx::query_as(
            "SELECT *,content AS excerpt FROM readable_passages WHERE principal_id=$1",
        )
        .bind(worker)
        .fetch_all(store.postgres())
        .await
        .unwrap();
        assert_eq!(agent_hits.len(), 1);
        store.pin_task_knowledge(&lease, &agent_hits).await.unwrap();
        store.pin_task_knowledge(&lease, &agent_hits).await.unwrap();
        let help = || crate::Handoff {
            revision: 1,
            destination: fixture.seats[2],
            title: "Check the exception".into(),
            shared_context: json!({"request": "Confirm the owner"}),
            commitment_id: None,
        };
        assert!(matches!(
            store.handoff(&admin, task, help(), "cannot-read").await,
            Err(Error::Denied)
        ));
        assert!(store.artifact_for_download(&owner, file.id).await.is_ok());
        assert!(store.artifact_for_download(&admin, file.id).await.is_err());
        assert!(store.recheck_artifact_delivery(&local).await.is_err());
        assert!(store.recheck_artifact_delivery(&external).await.is_err());
        assert!(store.external_link(&owner, file.id, link()).await.is_err());
        assert!(
            store
                .verify_external_download(token, &mail.code)
                .await
                .is_err()
        );
        let proposal = store
            .propose(
                &lease,
                Effect {
                    capability: "fixture.record.put".into(),
                    target: Target {
                        connection: Uuid::from_u128(0xf102),
                        resource: "demo/billing/pin".into(),
                    },
                    arguments: [
                        ("field".into(), json!("status")),
                        ("value".into(), json!("matched")),
                        ("expected_revision".into(), json!(0)),
                    ]
                    .into(),
                },
            )
            .await
            .unwrap();
        assert!(
            store
                .prepare_fixture(&lease, proposal)
                .await
                .unwrap()
                .is_none()
        );
        let review = store.detail(&owner, task).await.unwrap().review.unwrap();
        assert!(store.detail(&admin, task).await.unwrap().review.is_none());
        assert!(
            store
                .decisions(&admin, Default::default())
                .await
                .unwrap()
                .items
                .is_empty()
        );
        let visible = store.decisions(&owner, Default::default()).await.unwrap();
        assert_eq!(visible.items.len(), 1);
        assert_eq!(visible.items[0].task_id, task);
        assert!(matches!(
            store.approve(&admin, proposal, &review.digest).await,
            Err(Error::Denied)
        ));
        store
            .approve(&owner, proposal, &review.digest)
            .await
            .unwrap();
        let next = store.claim().await.unwrap().unwrap();
        let generation = store
            .set_collection_grant(&owner, collection, generation, worker, None)
            .await
            .unwrap();
        let generation = store
            .set_collection_grant(&owner, collection, generation, worker, grant())
            .await
            .unwrap();
        store
            .set_requester(&admin, fixture.seats[2], owner.id(), true)
            .await
            .unwrap();
        assert!(matches!(
            store.handoff(&owner, task, help(), "changed-binding").await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            store.prepare_fixture(&next, proposal).await,
            Err(Error::Conflict(_))
        ));
        store.hold(&next, "stale_knowledge").await.unwrap();
        let attempts: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts")
            .fetch_one(store.postgres())
            .await
            .unwrap();
        assert_eq!(attempts, 0);

        let standby = store.fixture_standby(&admin, seat).await.unwrap();
        let replacement: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(standby)
            .fetch_one(store.postgres())
            .await
            .unwrap();
        let held = store.detail(&owner, task).await.unwrap().task;
        assert!(
            store
                .transfer(&owner, task, standby, held.revision)
                .await
                .is_err()
        );
        assert_eq!(store.detail(&owner, task).await.unwrap().task, held);
        let generation = store
            .set_collection_grant(
                &owner,
                collection,
                generation,
                replacement,
                Some(CollectionGrant {
                    principal_id: replacement,
                    can_publish: false,
                    can_delegate: false,
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
        // Administrative visibility does not confer the source rights needed
        // to approve who may work on the private matter.
        assert!(matches!(
            store.transfer(&admin, task, standby, held.revision).await,
            Err(Error::Denied)
        ));
        store
            .transfer(&owner, task, standby, held.revision)
            .await
            .unwrap();
        let (bindings, current): (i64, bool) = sqlx::query_as(
            "SELECT count(DISTINCT principal_id),task_knowledge_current($1)
             FROM task_knowledge_dependencies WHERE task_id=$1",
        )
        .bind(task)
        .fetch_one(store.postgres())
        .await
        .unwrap();
        assert_eq!(bindings, 2);
        assert!(current);
        let replacement_lease = store.claim().await.unwrap().unwrap();
        assert_eq!(replacement_lease.seat_id, standby);
        store
            .set_collection_grant(&owner, collection, generation, replacement, None)
            .await
            .unwrap();
        assert!(matches!(
            store.pin_task_knowledge(&replacement_lease, &[]).await,
            Err(Error::Conflict(_))
        ));
    }
}
