//! A group review can remove only the selected local requester route.
use super::*;
use crate::entitlement::Claims;
pub(super) mod campaigns;
pub(super) mod repeats;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    group_id: Uuid,
    group_revision: i64,
    seat_id: Uuid,
    seat_revision: i64,
    roster: String,
    reviewer_id: Uuid,
    purpose: String,
    reference: String,
    review_minutes: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Vote {
    decision: Choice,
    reference: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Choice {
    Keep,
    Remove,
}

pub(super) async fn inventory(tx: &mut Tx<'_>, page: &Page, listed: &mut Value) -> Result<()> {
    if page.after_group.is_some() != page.after_seat.is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut rows: Vec<Value> = sqlx::query_scalar(
        "SELECT (to_jsonb(g)-'members'-'roster') || jsonb_build_object(
          'roster',encode(g.roster,'hex'),'excluded_reviewers', ARRAY(
            SELECT p.id FROM principals p JOIN local_passkey_accounts k ON k.principal_id=p.id
            WHERE p.enabled AND p.kind='employee' AND NOT k.suspended
             AND EXISTS(SELECT FROM local_passkeys WHERE principal_id=p.id)
             AND EXISTS(SELECT FROM oe_review_accounts(p.id) linked WHERE linked.id=ANY(g.members))
            ORDER BY p.id))
         FROM oe_group_review_grants g
         WHERE $1::uuid IS NULL OR (g.group_id,g.seat_id)>($1,$2::uuid)
         ORDER BY g.group_id,g.seat_id LIMIT 51",
    )
    .bind(page.after_group)
    .bind(page.after_seat)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    if rows.len() > 50 {
        listed["next_group_grant"] =
            json!({"group_id":rows[49]["group_id"],"seat_id":rows[49]["seat_id"]});
        rows.truncate(50);
    }
    listed["group_grants"] = json!(rows);
    Ok(())
}

pub(super) async fn items(
    tx: &mut Tx<'_>,
    viewer: Option<Uuid>,
    term: &Claims,
    page: &Page,
) -> Result<Vec<(i64, Value)>> {
    sqlx::query_as(
        "SELECT seq,jsonb_build_object('kind','group_request','id',id,
            'group_id',group_id,'group_label',group_label,'group_revision',group_revision,
            'route_revision',route_revision,'campaign_id',campaign_id,'starts_at',starts_at,
            'remind_at',CASE WHEN active THEN remind_at END,
            'reminder_due',active AND coalesce(remind_at<=clock_timestamp(),false),
            'seat_id',seat_id,'seat_label',seat_label,'seat_revision',seat_revision,'member_count',member_count,
            'owner_id',owner_id,'owner',owner,'reviewer_id',reviewer_id,'reviewer',reviewer,
            'purpose',purpose,'reference',reference,'opened_at',opened_at,'deadline',deadline,
            'decided_at',decided_at,'decided_by',decided_by,'evidence',evidence,
            'status',CASE WHEN status IN ('scheduled','pending') AND (license_id<>$2 OR license_revision<>$3)
                          THEN 'stale' ELSE status END)
         FROM oe_group_review_state
         CROSS JOIN LATERAL (SELECT status='pending' AND license_id=$2 AND license_revision=$3 AS active) eligibility
         WHERE ($1::uuid IS NULL OR (reviewer_id=$1 AND active))
            AND ($4::bigint IS NULL OR seq<$4)
            AND ($5::uuid IS NULL OR campaign_id=$5)
            AND (NOT $6 OR (active AND remind_at<=clock_timestamp()))
         ORDER BY seq DESC LIMIT 51"
    ).bind(viewer).bind(term.license_id).bind(i64::from(term.revision)).bind(page.before)
     .bind(page.campaign_id).bind(page.due_only)
     .fetch_all(&mut **tx).await.map_err(db)
}

async fn guard(
    tx: &mut Tx<'_>,
    groups: &[Uuid],
    seats: &[Uuid],
    owner: Uuid,
    reviewers: &[Uuid],
) -> Result<()> {
    let workers: Vec<Uuid> =
        sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=ANY($1) ORDER BY id FOR SHARE")
            .bind(seats)
            .fetch_all(&mut **tx)
            .await
            .map_err(db)?;
    let mut people: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT principal_id FROM local_group_members WHERE group_id=ANY($1)",
    )
    .bind(groups)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    people.extend(workers);
    people.push(owner);
    people.extend_from_slice(reviewers);
    lock(tx, &people).await?;
    guard_bindings(tx).await?;
    sqlx::query("SELECT principal_id FROM local_passkey_accounts WHERE principal_id=ANY($1) ORDER BY principal_id FOR SHARE")
        .bind(reviewers)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

pub(super) async fn open(
    State(site): State<Official>,
    headers: HeaderMap,
    Json(input): Json<Request>,
) -> Result<impl IntoResponse> {
    campaigns::start(site, headers, input.into(), None).await
}

pub(super) async fn decide(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Vote>,
) -> Result<StatusCode> {
    let (tx, actor) = reviewer(&site, &headers).await?;
    reference(&input.reference)?;
    let outcome = match input.decision {
        Choice::Keep => "kept",
        Choice::Remove => "removed",
    };
    finish_group(&site, tx, actor, id, outcome, input.reference).await
}

pub(super) async fn withdraw(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Evidence>,
) -> Result<StatusCode> {
    let (tx, actor) = begin(&site, &headers).await?;
    reference(&input.reference)?;
    finish_group(&site, tx, actor, id, "withdrawn", input.reference).await
}

async fn finish_group(
    site: &Official,
    mut tx: Tx<'_>,
    actor: Operator,
    id: Uuid,
    outcome: &str,
    reference: String,
) -> Result<StatusCode> {
    let withdraw = outcome == "withdrawn";
    let target: Option<(Uuid, Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT group_id,seat_id,owner_id,reviewer_id FROM oe_group_request_reviews
         WHERE id=$1 AND CASE WHEN $3 THEN owner_id=$2 ELSE reviewer_id=$2 END",
    )
    .bind(id)
    .bind(actor.id)
    .bind(withdraw)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let Some((group, seat, owner, reviewer)) = target else {
        if !withdraw {
            return Err(MISSING);
        }
        let term = decision_term(&site.licenses, &mut tx).await?;
        return refuse(
            site,
            tx,
            &actor,
            &term,
            "access_review.group_withdraw_denied",
        )
        .await;
    };
    guard(&mut tx, &[group], &[seat], owner, &[reviewer]).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let mut staged = tx.begin().await.map_err(db)?;
    let revision:Option<(i64,Option<Uuid>)>=sqlx::query_as(
        "UPDATE oe_group_request_reviews a SET outcome=$1,decided_by=$2,decided_at=clock_timestamp(),evidence=$3
         FROM oe_group_review_state v WHERE a.id=$4 AND a.id=v.id AND a.outcome IS NULL
          AND (v.status='pending' OR ($1='withdrawn' AND v.status='scheduled'))
          AND a.license_id=$5 AND a.license_revision=$6 AND a.deadline>clock_timestamp()
          AND CASE WHEN $1='withdrawn' THEN a.owner_id=$2 ELSE a.reviewer_id=$2 END
         RETURNING coalesce(a.route_revision,a.group_revision),a.campaign_id"
    ).bind(outcome).bind(actor.id).bind(reference).bind(id).bind(term.license_id)
        .bind(i64::from(term.revision)).fetch_optional(&mut *staged).await.map_err(db)?;
    if let Some((revision, campaign)) = revision {
        let changed = if outcome == "removed" {
            // Every CTE sees the same pre-removal state. Advance only other
            // live routes in this campaign; never rewrite the original grant.
            sqlx::query_scalar::<_,bool>(
                "WITH removed AS (
                   DELETE FROM local_group_requesters WHERE group_id=$1 AND seat_id=$2 RETURNING group_id
                 ), changed AS (
                   UPDATE local_groups g SET revision=g.revision+1 FROM removed r
                   WHERE g.id=r.group_id AND g.revision=$3 AND g.enabled RETURNING g.revision
                 ), follow AS (
                   UPDATE oe_group_request_reviews a SET route_revision=c.revision
                   FROM oe_group_review_state v CROSS JOIN changed c
                   WHERE v.id=a.id AND a.campaign_id=$4 AND a.group_id=$1
                     AND v.status='pending' AND a.deadline>clock_timestamp()
                 )
                 SELECT EXISTS(SELECT FROM changed)"
            ).bind(group).bind(seat).bind(revision).bind(campaign)
                .fetch_one(&mut *staged).await.map_err(db)?
        } else {
            true
        };
        if changed {
            if outcome != "kept"
                && let Some(campaign) = campaign
            {
                repeats::stop_after(&mut staged, campaign, id).await?;
            }
            let event = match outcome {
                "removed" => "access_review.group_removed",
                "kept" => "access_review.group_kept",
                _ => "access_review.group_withdrawn",
            };
            record_decision(
                site,
                &mut staged,
                &actor,
                &term,
                event,
                json!({"id":id,"group_id":group,"seat_id":seat,"revision":revision}),
            )
            .await?;
            if timely(&mut staged, &[id]).await? {
                staged.commit().await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Ok(StatusCode::NO_CONTENT);
            }
        }
    }
    staged.rollback().await.map_err(db)?;
    let denial = if withdraw {
        "access_review.group_withdraw_denied"
    } else {
        "access_review.group_decision_denied"
    };
    refuse(site, tx, &actor, &term, denial).await
}

async fn timely(tx: &mut Tx<'_>, items: &[Uuid]) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT count(*)=cardinality($1::uuid[]) FROM oe_group_request_reviews a
         JOIN oe_audit_retention t ON t.singleton AND NOT t.review_required AND t.stream_epoch=a.stream_epoch
         WHERE a.id=ANY($1) AND a.deadline>clock_timestamp()"
    ).bind(items).fetch_one(&mut **tx).await.map_err(db)
}
