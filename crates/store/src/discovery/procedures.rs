use super::*;
use openemployee_domain::controls::CompanyControls;

#[derive(FromRow, Serialize)]
pub struct Collection {
    pub id: Uuid,
    pub name: String,
}

fn allowed(controls: &CompanyControls, collection: Uuid) -> bool {
    controls.allows_effect("knowledge.search")
        && controls.allows_source("knowledge.search")
        && controls.allows_source(&format!("knowledge.collection.{collection}"))
}

pub(super) async fn choices(
    tx: &mut Tx<'_>,
    watch: &Watch,
    actor: &Human,
) -> Result<(Vec<Collection>, Option<Uuid>), Error> {
    let controls = crate::live::controls(tx).await?;
    let mut options: Vec<Collection> = sqlx::query_as(
        "SELECT collection_id AS id,name FROM procedure_discovery_choices
         WHERE seat_id=$1 AND editor_id=$2 ORDER BY name,collection_id",
    )
    .bind(watch.id)
    .bind(actor.id())
    .fetch_all(&mut **tx)
    .await?;
    options.retain(|c| allowed(&controls, c.id));
    let bound =
        sqlx::query_scalar("SELECT collection_id FROM active_procedure_discovery WHERE seat_id=$1")
            .bind(watch.id)
            .fetch_optional(&mut **tx)
            .await?;
    let bound = bound.filter(|id| options.iter().any(|c| c.id == *id));
    Ok((options, bound))
}

pub(super) async fn enable(
    tx: &mut Tx<'_>,
    watch: &Watch,
    actor: &Human,
    collection: Uuid,
) -> Result<(), Error> {
    if !allowed(&crate::live::controls(tx).await?, collection) {
        return Err(Error::Denied);
    }
    let binding: (Uuid, Uuid, i64) = sqlx::query_as(
        "SELECT worker_binding,editor_binding,research_revision FROM procedure_discovery_choices
         WHERE seat_id=$1 AND editor_id=$2 AND collection_id=$3 FOR SHARE",
    )
    .bind(watch.id)
    .bind(actor.id())
    .bind(collection)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    sqlx::query(
        "INSERT INTO seat_discovery AS d
            (seat_id,role_digest,enabled_by,collection_id,worker_binding,editor_binding,research_revision)
         VALUES($1,$2,$3,$4,$5,$6,$7)
         ON CONFLICT(seat_id) DO UPDATE SET role_digest=$2,enabled_by=$3,collection_id=$4,
            worker_binding=$5,editor_binding=$6,research_revision=$7,activation=gen_random_uuid()
         WHERE (d.role_digest,d.enabled_by,d.collection_id,d.worker_binding,d.editor_binding,d.research_revision)
           IS DISTINCT FROM ($2,$3,$4,$5,$6,$7)",
    ).bind(watch.id).bind(&watch.role_digest).bind(actor.id()).bind(collection)
        .bind(binding.0).bind(binding.1).bind(binding.2).execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn discover(
    tx: &mut Tx<'_>,
    watch: &Watch,
    rule: &DiscoveryRule,
) -> Result<Option<Uuid>, Error> {
    let scope: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT a.collection_id,a.activation FROM active_procedure_discovery a
         WHERE a.seat_id=$1
         FOR SHARE OF a",
    )
    .bind(watch.id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((collection, activation)) = scope else {
        return Ok(None);
    };
    let controls = crate::live::controls(tx).await?;
    if !controls.allows_effect("knowledge.search")
        || !can_start(
            tx,
            watch,
            &[
                "knowledge.search",
                &format!("knowledge.collection.{collection}"),
            ],
            &controls,
        )
        .await?
    {
        return Ok(None);
    }
    let candidate: Option<(Uuid, i64)> = sqlx::query_as(include_str!("next_procedure.sql"))
        .bind(collection)
        .bind(i32::from(rule.horizon_minutes))
        .bind(watch.id)
        .bind(watch.principal_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some((object, revision)) = candidate else {
        return Ok(None);
    };
    let task = Uuid::new_v4();
    let input = json!({"research_brief":{
        "question":format!("Review this changed procedure for duty {}. Quote the current requirement that supports the duty's evidence criteria. Escalate if the procedure does not establish it.",rule.duty),
        "purpose":{"kind":"draft"}, "fields":["requirement"],
        "field_specs":{"requirement":{"kind":"text","support":"verbatim"}}
    }});
    crate::knowledge::brief::validate(&input)?;
    sqlx::query(
        "INSERT INTO tasks (id,seat_id,requester_id,title,input,state)
        VALUES ($1,$2,$3,'Review a changed procedure',$4,'queued')",
    )
    .bind(task)
    .bind(watch.id)
    .bind(watch.principal_id)
    .bind(input)
    .execute(&mut **tx)
    .await?;
    sqlx::query("INSERT INTO discovered_work(task_id,seat_id,role_digest,procedure_id,procedure_revision,activation)
                 VALUES ($1,$2,$3,$4,$5,$6)")
        .bind(task).bind(watch.id).bind(&watch.role_digest).bind(object).bind(revision).bind(activation)
        .execute(&mut **tx).await?;
    log(tx,watch.principal_id,Some(task),"task.discovered",
        json!({"source":"procedure_changes","duty":rule.duty,"revision":revision,"role_digest":watch.role_digest})).await?;
    Ok(Some(task))
}

pub(crate) async fn review(tx: &mut Tx<'_>, task: Uuid) -> Result<Option<(Uuid, i64)>, Error> {
    Ok(target(tx, task)
        .await?
        .map(|(object, revision, _)| (object, revision)))
}

pub(super) async fn target(
    tx: &mut Tx<'_>,
    task: Uuid,
) -> Result<Option<(Uuid, i64, Uuid)>, Error> {
    let found: Option<(Uuid, i64)> = sqlx::query_as(
        "SELECT procedure_id,procedure_revision FROM discovered_work
         WHERE task_id=$1 AND procedure_id IS NOT NULL",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((object, revision)) = found else {
        return Ok(None);
    };
    let collection: Uuid = sqlx::query_scalar(
        "SELECT a.collection_id FROM discovered_work d
         JOIN active_procedure_discovery a USING(seat_id,activation,role_digest)
         JOIN tasks t ON t.id=d.task_id AND t.seat_id=d.seat_id AND t.requester_id=a.principal_id
         JOIN knowledge_objects o ON o.id=d.procedure_id AND o.collection_id=a.collection_id
             AND o.revision=d.procedure_revision AND NOT o.removed
         WHERE d.task_id=$1 FOR SHARE OF a,o",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if !allowed(&crate::live::controls(tx).await?, collection) {
        return Err(Error::Denied);
    }
    Ok(Some((object, revision, collection)))
}
