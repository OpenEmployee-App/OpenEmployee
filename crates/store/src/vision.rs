use crate::{
    DocumentAccess, Error, Human, Lease, ModelAccess, Store,
    live::{controls, pin_task_model, profile},
    work::{Tx, can_review, context, current_human, log},
};
use openemployee_domain::content::{DetectionMode, filter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisionBinding {
    pub profile_id: Uuid,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct VisionChoice {
    pub id: Uuid,
    pub label: String,
}

#[derive(Serialize)]
pub struct VisionOptions {
    pub manage: bool,
    pub selected: Option<Uuid>,
    pub choices: Vec<VisionChoice>,
}

async fn eligible(tx: &mut Tx<'_>, seat: Uuid, id: Uuid) -> Result<ModelAccess, Error> {
    let rules = controls(tx).await?;
    let model = profile(tx, id).await?.ok_or(Error::Denied)?;
    let team:Uuid=sqlx::query_scalar("SELECT s.team_id FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
        WHERE s.id=$1 AND s.mode<>'replay' AND r.pack->'capabilities' ?& ARRAY['document.read','document.image']
        AND s.primary_model<>$2 AND s.fallback_model IS DISTINCT FROM $2
        AND (SELECT results->>'image_input'='verified' AND results->>'json_object'='verified'
            AND completed_at>clock_timestamp()-interval '30 days'
            FROM model_probes WHERE profile_id=$2 ORDER BY started_at DESC LIMIT 1)")
        .bind(seat).bind(id).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    if !model.profile.available_to(team, seat)
        || !["artifact.image", "human.request"]
            .iter()
            .all(|s| model.profile.data.permits(s) && rules.allows_source(s))
        || !rules.allows_effect("document.read")
        || !rules.allows_effect("document.image")
    {
        return Err(Error::Denied);
    }
    // A literal detector cannot establish that pixels are safe to share.
    if crate::content::current(tx, seat)
        .await?
        .rules
        .iter()
        .any(|r| {
            r.source == "artifact.image"
                && matches!(r.mode, DetectionMode::Redact | DetectionMode::Block)
        })
    {
        return Err(Error::Conflict(
            "image source policy requires a supported image detector",
        ));
    }
    Ok(model)
}

pub(crate) async fn configured(
    tx: &mut Tx<'_>,
    seat: Uuid,
    id: Uuid,
) -> Result<ModelAccess, Error> {
    sqlx::query("SELECT v.model_id FROM vision_specialists v JOIN seats s ON s.id=v.seat_id JOIN principals p ON p.id=v.assigned_by
        WHERE s.id=$1 AND v.model_id=$2 AND p.enabled AND (p.kind='admin' OR EXISTS(
            SELECT 1 FROM memberships m WHERE m.principal_id=p.id AND m.team_id=s.team_id AND m.role='owner')) FOR SHARE OF v,p")
        .bind(seat).bind(id).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    eligible(tx, seat, id).await
}

pub(crate) async fn authorized(
    tx: &mut Tx<'_>,
    lease: &Lease,
    access: &DocumentAccess,
    id: Uuid,
) -> Result<(ModelAccess, String), Error> {
    context(tx, lease).await?;
    let question = sqlx::query_scalar(
        "SELECT v.question FROM current_document_reviews v JOIN document_reviews d ON d.id=v.id
        WHERE v.id=$1 AND v.task_id=$2 AND v.sha256=$3 AND d.specialist_id=$4 AND v.report IS NULL",
    )
    .bind(access.id)
    .bind(lease.task_id)
    .bind(&access.sha256)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok((configured(tx, lease.seat_id, id).await?, question))
}

/// A seat's specialist binding does not grant access to a particular image.
/// A task revision has at most one review, even when a late call is retried.
pub(crate) async fn check_dispatch(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    specialist: Uuid,
) -> Result<(), Error> {
    configured(tx, seat, specialist).await?;
    sqlx::query(
        "SELECT v.id FROM current_document_reviews v JOIN document_reviews d ON d.id=v.id
         WHERE v.task_id=$1 AND v.seat_id=$2 AND d.specialist_id=$3 AND v.report IS NULL FOR SHARE OF d",
    )
    .bind(task)
    .bind(seat)
    .bind(specialist)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(())
}

impl Store {
    pub async fn vision_options(&self, human: &Human, seat: Uuid) -> Result<VisionOptions, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let (team, selected, enabled): (Uuid, Option<Uuid>, bool) = sqlx::query_as(
            "SELECT s.team_id,v.model_id,
            s.mode<>'replay' AND r.pack->'capabilities' ?& ARRAY['document.read','document.image']
            FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            LEFT JOIN vision_specialists v ON v.seat_id=s.id WHERE s.id=$1",
        )
        .bind(seat)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if !can_review(&mut tx, human.id, team).await? {
            return Err(Error::NotFound);
        }
        let owner:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner')")
            .bind(team).bind(human.id).fetch_one(&mut *tx).await?;
        let manage = kind == "admin" || owner;
        let mut choices = Vec::new();
        if enabled {
            let candidates: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM model_profiles m
                WHERE enabled AND ($1 OR id=$2) AND EXISTS(SELECT 1 FROM model_probes p
                WHERE p.profile_id=m.id AND p.completed_at>clock_timestamp()-interval '30 days'
                AND p.results->>'image_input'='verified') ORDER BY created_at DESC LIMIT 128",
            )
            .bind(manage)
            .bind(selected)
            .fetch_all(&mut *tx)
            .await?;
            for id in candidates {
                let candidate = if selected == Some(id) {
                    configured(&mut tx, seat, id).await
                } else {
                    eligible(&mut tx, seat, id).await
                };
                match candidate {
                    Ok(model) => choices.push(VisionChoice {
                        id,
                        label: model.profile.label.clone(),
                    }),
                    Err(Error::Denied | Error::Conflict(_)) => continue,
                    Err(error) => return Err(error),
                }
            }
        }
        if kind == "admin" && (enabled || selected.is_some()) {
            log(
                &mut tx,
                human.id,
                None,
                "admin.vision_inspected",
                json!({"seat":seat}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(VisionOptions {
            manage: manage && (enabled || selected.is_some()),
            selected,
            choices,
        })
    }

    pub async fn set_vision(
        &self,
        human: &Human,
        seat: Uuid,
        binding: Option<VisionBinding>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1 FOR UPDATE")
            .bind(seat)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let owner:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner')")
            .bind(team).bind(human.id).fetch_one(&mut *tx).await?;
        if kind != "admin" && !owner {
            return Err(Error::NotFound);
        }
        let model = binding.map(|b| b.profile_id);
        if let Some(id) = model {
            eligible(&mut tx, seat, id).await?;
            sqlx::query("INSERT INTO vision_specialists(seat_id,model_id,assigned_by) VALUES($1,$2,$3)
                ON CONFLICT(seat_id) DO UPDATE SET model_id=$2,assigned_by=$3,configured_at=clock_timestamp()")
                .bind(seat).bind(id).bind(human.id).execute(&mut *tx).await?;
        } else {
            sqlx::query("DELETE FROM vision_specialists WHERE seat_id=$1")
                .bind(seat)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            human.id,
            None,
            "vision.configured",
            json!({"seat":seat,"profile":model}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn vision_binding(
        &self,
        human: &Human,
        seat: Uuid,
    ) -> Result<Option<VisionBinding>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        if !can_review(&mut tx, human.id, team).await? {
            return Err(Error::NotFound);
        }
        let profile_id =
            sqlx::query_scalar("SELECT model_id FROM vision_specialists WHERE seat_id=$1")
                .bind(seat)
                .fetch_optional(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(profile_id.map(|profile_id| VisionBinding { profile_id }))
    }

    pub async fn prepare_vision(
        &self,
        lease: &Lease,
        access: &DocumentAccess,
    ) -> Result<(ModelAccess, Value, Uuid), Error> {
        let id = access.specialist_id.ok_or(Error::Denied)?;
        let mut tx = self.begin_reservation().await?;
        let (model, question) = authorized(&mut tx, lease, access, id).await?;
        let ctx = context(&mut tx, lease).await?;
        let primary = pin_task_model(&mut tx, lease, ctx.agent).await?;
        if primary.id == model.id {
            return Err(Error::Denied);
        }
        let mut input = json!(question);
        let rules = crate::content::current(&mut tx, lease.seat_id).await?;
        let mut hits = Vec::new();
        let valid = filter(&mut input, "human.request", &rules.rules, &mut hits);
        crate::content::log_detections(&mut tx, ctx.agent, lease.task_id, &hits).await?;
        if !valid {
            tx.commit().await?;
            return Err(Error::Denied);
        }
        let reservation = crate::spend::reserve(&mut tx, lease, &model, ctx.now).await?;
        log(
            &mut tx,
            ctx.agent,
            Some(lease.task_id),
            "vision.review_reserved",
            json!({"review":access.id,"specialist":model.id,"reservation":reservation}),
        )
        .await?;
        tx.commit().await?;
        Ok((model, input, reservation))
    }
}
