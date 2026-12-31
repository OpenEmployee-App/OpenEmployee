//! A confirmed calculation can inform one named, read-only assignment.
//! References persist; each model request reopens the proof under its owner.
use super::*;
use crate::{Lease, work::Context};
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    id: Uuid,
    seat_id: Uuid,
    digest: String,
}

pub(crate) struct Reviewed {
    pub(crate) citations: Vec<Uuid>,
    proof: Proof,
}

fn reference(value: &Value) -> Result<Reference, Error> {
    serde_json::from_value(value.clone()).map_err(|_| Error::Invalid("reviewed calculation"))
}

async fn reopen(tx: &mut Tx<'_>, human: &Human, reference: &Reference) -> Result<Reviewed, Error> {
    let saved: Saved = sqlx::query_as(
        "SELECT * FROM knowledge_calculations WHERE id=$1 AND principal_id=$2
         AND receipt_digest=$3 AND approved_at IS NOT NULL FOR SHARE",
    )
    .bind(reference.id)
    .bind(human.id)
    .bind(&reference.digest)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let review = resolve(
        tx,
        human,
        reference.id,
        saved.specification.0,
        saved.expires_at,
    )
    .await?;
    review.check_quantities()?;
    let mut citations = review.specification.references()?;
    if !review.specification.manifests.is_empty() {
        // Context shown to the earlier processor still counts, even when
        // the resulting formula uses just one of the proposed passages.
        let context: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT citation_id FROM knowledge_dependencies WHERE evidence_id=ANY($1)",
        )
        .bind(&review.specification.manifests)
        .fetch_all(&mut **tx)
        .await?;
        citations.extend(context);
        citations.sort_unstable();
        citations.dedup();
    }
    if citations.len() > 6 {
        return Err(Error::Invalid(
            "a calculation brief can reference at most six passages",
        ));
    }
    let proof = review.proof(saved.approved_at.ok_or(Error::Denied)?)?;
    if proof.review.digest != saved.proposal_digest || proof.digest != reference.digest {
        return Err(Error::Denied);
    }
    Ok(Reviewed { citations, proof })
}

pub(crate) async fn attach(
    tx: &mut Tx<'_>,
    human: &Human,
    task: Uuid,
    input: &Value,
) -> Result<Vec<Uuid>, Error> {
    session(tx, human).await?;
    let reference = reference(&input["reviewed_calculation"])?;
    let reviewed = reopen(tx, human, &reference).await?;
    if reviewed.percentage_display().is_some() {
        brief::check_percentage_fields(input)?;
    }
    let policy = research::policy(tx, reference.seat_id)
        .await?
        .ok_or(Error::Denied)?;
    sqlx::query(
        "INSERT INTO task_calculations(task_id,requester_id,reader_session,seat_id,calculation_id,receipt_digest,citations)
         SELECT t.id,t.requester_id,$3,s.id,$4,$5,$6 FROM tasks t JOIN seats s ON s.id=t.seat_id
         JOIN principals a ON a.id=s.principal_id AND a.enabled
         WHERE t.id=$1 AND t.requester_id=$2 AND s.id=$7 AND s.mode<>'replay'
           AND (SELECT count(*) FROM readable_passages p JOIN knowledge_members m
              ON m.collection_id=p.collection_id AND m.principal_id=s.principal_id
              WHERE p.principal_id=t.requester_id AND p.citation_id=ANY($6)
                AND p.collection_id=ANY($8) AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp()))
                =cardinality($6::uuid[]) RETURNING task_id",
    )
    .bind(task).bind(human.id).bind(human.session).bind(reference.id).bind(&reference.digest)
    .bind(&reviewed.citations).bind(reference.seat_id)
    .bind(policy.collections.into_iter().collect::<Vec<_>>())
    .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    Ok(reviewed.citations)
}

#[derive(FromRow)]
struct Binding {
    requester_id: Uuid,
    reader_session: Uuid,
    citations: Vec<Uuid>,
}

async fn bound(tx: &mut Tx<'_>, task: Uuid, reference: &Reference) -> Result<Reviewed, Error> {
    let binding:Binding = sqlx::query_as(
        "SELECT b.requester_id,b.reader_session,b.citations FROM task_calculations b
         JOIN tasks t ON t.id=b.task_id AND t.seat_id=b.seat_id AND t.requester_id=b.requester_id
         JOIN seats s ON s.id=t.seat_id AND s.mode<>'replay'
         WHERE t.id=$1 AND b.seat_id=$2 AND b.calculation_id=$3 AND b.receipt_digest=$4
           AND t.input ? 'research_brief'
           AND t.input->'reviewed_calculation'=jsonb_build_object('id',$3::uuid,'seat_id',$2::uuid,'digest',$4::text)
           AND b.citations=ARRAY(SELECT citation_id FROM task_requested_sources
                WHERE task_id=t.id AND requester_id=b.requester_id ORDER BY citation_id)",
    ).bind(task).bind(reference.seat_id).bind(reference.id).bind(&reference.digest)
        .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let human = Human {
        id: binding.requester_id,
        session: Some(binding.reader_session),
    };
    // Personal reads require the exact verified session. The view enforces
    // expiry and revocation. Restore the caller's context before worker reads.
    let previous: String = sqlx::query_scalar(
        "SELECT coalesce(current_setting('openemployee.reader_session',true),'')",
    )
    .fetch_one(&mut **tx)
    .await?;
    current_human(tx, &human).await?;
    let reviewed = reopen(tx, &human, reference).await;
    sqlx::query("SELECT set_config('openemployee.reader_session',$1,true)")
        .bind(previous)
        .execute(&mut **tx)
        .await?;
    let reviewed = reviewed?;
    if reviewed.citations != binding.citations {
        return Err(Error::Denied);
    }
    Ok(reviewed)
}

pub(crate) async fn for_lease(tx: &mut Tx<'_>, lease: &Lease) -> Result<Option<Reviewed>, Error> {
    let Some(raw) = lease.input.get("reviewed_calculation") else {
        return Ok(None);
    };
    brief::validate(&lease.input)?;
    let reference = reference(raw)?;
    if reference.seat_id != lease.seat_id {
        return Err(Error::Denied);
    }
    let reviewed = bound(tx, lease.task_id, &reference).await?;
    if reviewed.percentage_display().is_some() {
        brief::check_percentage_fields(&lease.input)?;
    }
    Ok(Some(reviewed))
}

pub(crate) async fn for_review(
    tx: &mut Tx<'_>,
    task: Uuid,
    value: &Value,
) -> Result<Reviewed, Error> {
    bound(tx, task, &reference(value)?).await
}

pub(crate) async fn check_derived_query(
    tx: &mut Tx<'_>,
    task: Uuid,
    value: &Value,
) -> Result<(), Error> {
    // A worker's follow-up search can disclose the calculation even when
    // its target is a different collection.
    bound(tx, task, &reference(value)?).await?;
    Ok(())
}

impl Reviewed {
    pub(crate) fn percentage_display(&self) -> Option<String> {
        let spec = &self.proof.review.specification;
        let suffix = match spec.output_unit {
            Some(OutputUnit::Percent) => "%",
            Some(OutputUnit::PercentagePoints) => " pp",
            None if spec.formula.steps.last()?.operator
                == openemployee_domain::calculation::Operator::PercentageChange =>
            {
                "%"
            }
            _ => return None,
        };
        match self.proof.steps.last()? {
            ResultValue::Decimal { display, .. } => Some(format!("{display}{suffix}")),
            ResultValue::Boolean { .. } => None,
        }
    }

    pub(crate) fn matches_result(&self, value: &Value) -> bool {
        if let Some(percentage) = self.percentage_display() {
            return value.as_str() == Some(percentage.as_str());
        }
        match self.proof.steps.last() {
            Some(step @ ResultValue::Decimal { display, .. }) => {
                value.as_str() == Some(display.as_str())
                    || value
                        .as_number()
                        .is_some_and(|claim| step.matches_number(claim))
            }
            Some(ResultValue::Boolean { value: expected }) => value.as_bool() == Some(*expected),
            None => false,
        }
    }

    pub(crate) fn projection(&self, hits: &[KnowledgeHit]) -> Result<Value, Error> {
        // The brief executor replaces UUIDs with P1..Pn in precisely this
        // order. Never forward the owner's proof, identity, bindings or IDs.
        let label = |id| {
            hits.iter()
                .position(|h| h.citation_id == id)
                .map(|i| format!("P{}", i + 1))
                .ok_or(Error::Denied)
        };
        let dependencies = self
            .citations
            .iter()
            .copied()
            .map(label)
            .collect::<Result<Vec<_>, _>>()?;
        let inputs = self.proof.review.evidence.iter().map(|selected| {
            Ok::<_,Error>(json!({"citation":label(selected.passage.citation_id)?,"number":selected.number}))
        }).collect::<Result<Vec<_>,_>>()?;
        let mut projection = json!({"inputs":inputs,"formula":self.proof.review.specification.formula,
                  "steps":self.proof.steps,"dependencies":dependencies});
        if let Some(unit) = self.proof.review.specification.output_unit {
            projection["output_unit"] = json!(unit);
        } else if self
            .proof
            .review
            .specification
            .formula
            .steps
            .last()
            .is_some_and(|s| {
                s.operator == openemployee_domain::calculation::Operator::RelativeChange
            })
        {
            projection["output_unit"] = json!(OutputUnit::Ratio);
        }
        if let Some(display) = self.percentage_display() {
            projection["percentage_display"] = json!(display);
        }
        Ok(projection)
    }
}

pub(crate) async fn fence(
    tx: &mut Tx<'_>,
    lease: &Lease,
    ctx: &Context,
    rules_revision: i64,
    reservation: Uuid,
) -> Result<(), Error> {
    if lease.input.get("reviewed_calculation").is_none() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO calculation_reservations
         SELECT $1,$2,$3,$4,$5,receipt_digest FROM task_calculations WHERE task_id=$6 RETURNING reservation_id",
    ).bind(reservation).bind(ctx.revision).bind(lease.generation).bind(ctx.policy_revision)
        .bind(rules_revision).bind(lease.task_id)
        .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    Ok(())
}

pub(crate) async fn dispatch(
    tx: &mut Tx<'_>,
    reservation: Uuid,
    profile: Uuid,
) -> Result<(), Error> {
    let fenced: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM calculation_reservations WHERE reservation_id=$1)",
    )
    .bind(reservation)
    .fetch_one(&mut **tx)
    .await?;
    if !fenced {
        return Ok(());
    }
    let (task, agent, team, value): (Uuid,Uuid,Uuid,Value) = sqlx::query_as(
        "SELECT t.id,s.principal_id,s.team_id,t.input->'reviewed_calculation'
         FROM calculation_reservations f JOIN model_reservations r ON r.id=f.reservation_id
         JOIN task_calculations b ON b.task_id=r.task_id AND b.receipt_digest=f.receipt_digest
         JOIN tasks t ON t.id=b.task_id AND t.revision=f.task_revision AND t.state='running'
         JOIN seats s ON s.id=t.seat_id AND s.id=r.seat_id AND s.policy_revision=f.policy_revision
         JOIN leases l ON l.task_id=t.id AND l.seat_id=s.id AND l.generation=f.lease_generation
         WHERE f.reservation_id=$1 AND t.pinned_model=$2 AND r.profile_id=$2 AND NOT s.paused
           AND l.generation=s.generation AND l.expires_at>clock_timestamp()
           AND coalesce((SELECT revision FROM source_rule_sets WHERE seat_id=s.id),0)=f.rules_revision
           AND NOT EXISTS(SELECT 1 FROM tracker_links k WHERE k.task_id=t.id AND
               (k.suspended OR k.synced_at IS NULL OR k.synced_at<=clock_timestamp()-interval '90 seconds'))
         FOR SHARE OF s,t,l",
    ).bind(reservation).bind(profile).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let reference = reference(&value)?;
    let reviewed = bound(tx, task, &reference).await?;
    crate::task_evidence::validate(tx, task).await?;
    let model = crate::live::profile(tx, profile)
        .await?
        .ok_or(Error::Denied)?;
    let policy = research::policy(tx, reference.seat_id)
        .await?
        .ok_or(Error::Denied)?;
    let scopes = research::permitted(tx, &policy, agent, &model).await?;
    if !model.profile.available_to(team, reference.seat_id)
        || !model.profile.data.permits("human.request")
        || !crate::live::controls(tx)
            .await?
            .allows_source("human.request")
    {
        return Err(Error::Denied);
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM task_knowledge_dependencies WHERE task_id=$1 AND principal_id=$2
           AND citation_id=ANY($3) AND collection_id=ANY($4)",
    )
    .bind(task)
    .bind(agent)
    .bind(&reviewed.citations)
    .bind(scopes.into_iter().collect::<Vec<_>>())
    .fetch_one(&mut **tx)
    .await?;
    if count != reviewed.citations.len() as i64 {
        return Err(Error::Denied);
    }
    Ok(())
}
