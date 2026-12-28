//! All routes share one opening time; only their named reviewers can decide.
use super::*;
use std::collections::BTreeSet;

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Route {
    group_id: Uuid,
    group_revision: i64,
    seat_id: Uuid,
    seat_revision: i64,
    roster: String,
    reviewer_id: Uuid,
    review_minutes: i32,
    remind_minutes: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Batch {
    grants: Vec<Route>,
    purpose: String,
    reference: String,
    start_minutes: i32,
    repeat: Option<cycles::Repeat>,
}

impl From<Request> for Batch {
    fn from(value: Request) -> Self {
        Self {
            grants: vec![Route {
                group_id: value.group_id,
                group_revision: value.group_revision,
                seat_id: value.seat_id,
                seat_revision: value.seat_revision,
                roster: value.roster,
                reviewer_id: value.reviewer_id,
                review_minutes: value.review_minutes,
                remind_minutes: None,
            }],
            purpose: value.purpose,
            reference: value.reference,
            start_minutes: 0,
            repeat: None,
        }
    }
}

pub(crate) async fn open(
    State(site): State<Official>,
    headers: HeaderMap,
    Json(input): Json<Batch>,
) -> Result<impl IntoResponse> {
    start(site, headers, input, Some(Uuid::new_v4())).await
}

pub(super) async fn start(
    site: Official,
    headers: HeaderMap,
    input: Batch,
    campaign: Option<Uuid>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    reference(&input.reference)?;
    if (campaign.is_some() && !(2..=25).contains(&input.grants.len()))
        || !(0..=10080).contains(&input.start_minutes)
        || input.purpose.trim().is_empty()
        || input.purpose.len() > 240
        || input.purpose.chars().any(char::is_control)
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mut routes = BTreeSet::new();
    let (mut groups, mut seats, mut reviewers) = (vec![], vec![], vec![]);
    for grant in &input.grants {
        if !routes.insert((grant.group_id, grant.seat_id))
            || grant.group_revision < 1
            || grant.seat_revision < 1
            || !(1..=10080).contains(&grant.review_minutes)
            || grant
                .remind_minutes
                .is_some_and(|m| !(1..=grant.review_minutes).contains(&m))
            || grant.roster.len() != 64
            || !grant.roster.bytes().all(|b| b.is_ascii_hexdigit())
            || grant.reviewer_id == actor.id
        {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        groups.push(grant.group_id);
        seats.push(grant.seat_id);
        reviewers.push(grant.reviewer_id);
    }
    if let Some(plan) = &input.repeat {
        let longest = input
            .grants
            .iter()
            .map(|r| r.review_minutes)
            .max()
            .ok_or(STALE)?;
        plan.validate(input.start_minutes, longest)?;
    }
    guard(&mut tx, &groups, &seats, actor.id, &reviewers).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let mut staged = tx.begin().await.map_err(db)?;
    let rows: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(include_str!("open.sql"))
        .bind(json!(input.grants))
        .bind(input.start_minutes)
        .bind(term.valid_until)
        .bind(actor.id)
        .bind(term.license_id)
        .bind(i64::from(term.revision))
        .bind(input.purpose.trim())
        .bind(input.reference)
        .bind(campaign)
        .fetch_all(&mut *staged)
        .await
        .map_err(db)?;
    let complete = match (&input.repeat, campaign) {
        _ if rows.len() != routes.len() => false,
        (Some(plan), Some(id)) => repeats::record(&mut staged, id, plan, term.valid_until).await?,
        _ => true,
    };
    if !complete {
        staged.rollback().await.map_err(db)?;
        let denial = if campaign.is_some() {
            "access_review.group_campaign_open_denied"
        } else {
            "access_review.group_open_denied"
        };
        return refuse(&site, tx, &actor, &term, denial).await;
    }
    let (event, details) = if let Some(id) = campaign {
        let items: Vec<_> = rows
            .iter()
            .map(|(item, group, seat)| json!({"id":item,"group_id":group,"seat_id":seat}))
            .collect();
        (
            "access_review.group_campaign_opened",
            json!({"id":id,"items":items}),
        )
    } else {
        ("access_review.group_opened", json!({"id":rows[0].0}))
    };
    staged.commit().await.map_err(db)?;
    record_decision(&site, &mut tx, &actor, &term, event, details.clone()).await?;
    tx.commit().await.map_err(db)?;
    Ok((StatusCode::CREATED, private_json(details)))
}

pub(crate) async fn withdraw(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Evidence>,
) -> Result<StatusCode> {
    let (mut tx, actor) = begin(&site, &headers).await?;
    reference(&input.reference)?;
    let routes: Vec<(Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT group_id,seat_id,reviewer_id FROM oe_group_request_reviews
          WHERE campaign_id=$1 AND owner_id=$2 AND outcome IS NULL",
    )
    .bind(id)
    .bind(actor.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    let mut groups = vec![];
    let mut seats = vec![];
    let mut reviewers = vec![];
    for (group, seat, reviewer) in routes {
        groups.push(group);
        seats.push(seat);
        reviewers.push(reviewer);
    }
    guard(&mut tx, &groups, &seats, actor.id, &reviewers).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let mut staged = tx.begin().await.map_err(db)?;
    let items: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE oe_group_request_reviews a
         SET outcome='withdrawn',decided_by=$1,decided_at=clock_timestamp(),evidence=$2
         FROM oe_group_review_state v WHERE v.id=a.id AND a.campaign_id=$3 AND a.owner_id=$1
           AND a.outcome IS NULL AND v.status IN ('scheduled','pending')
           AND a.license_id=$4 AND a.license_revision=$5 AND a.deadline>clock_timestamp()
         RETURNING a.id",
    )
    .bind(actor.id)
    .bind(input.reference)
    .bind(id)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .fetch_all(&mut *staged)
    .await
    .map_err(db)?;
    if !items.is_empty() {
        repeats::stop_after(&mut staged, id, items[0]).await?;
        record_decision(
            &site,
            &mut staged,
            &actor,
            &term,
            "access_review.group_campaign_withdrawn",
            json!({"id":id,"items":items}),
        )
        .await?;
        if timely(&mut staged, &items).await? {
            staged.commit().await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            return Ok(StatusCode::NO_CONTENT);
        }
    }
    staged.rollback().await.map_err(db)?;
    refuse(
        &site,
        tx,
        &actor,
        &term,
        "access_review.group_campaign_withdraw_denied",
    )
    .await
}
