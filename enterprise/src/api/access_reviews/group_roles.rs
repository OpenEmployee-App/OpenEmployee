//! A decision applies to a single local role/group pair, never its members.
use super::*;
use crate::entitlement::Claims;

// These small interactive queries expand several permission views. JIT
// compilation dominated the actual decision on an empty or small roster.
pub(super) async fn prepare(tx: &mut Tx<'_>) -> Result<()> {
    sqlx::query("SET LOCAL jit=off")
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    role_id: Uuid,
    role_revision: i64,
    group_id: Uuid,
    group_revision: i64,
    audience: String,
    reviewer_id: Uuid,
    purpose: String,
    reference: String,
    review_minutes: i32,
}

pub(super) async fn inventory(
    tx: &mut Tx<'_>,
    page: &Page,
    owner: Uuid,
    listed: &mut Value,
) -> Result<()> {
    if page.after_group_role.is_some() != page.after_role_group.is_some() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut rows: Vec<Value> = sqlx::query_scalar(
        "SELECT (to_jsonb(g)-'members'-'audience') || jsonb_build_object(
           'audience',encode(g.audience,'hex'),'excluded_reviewers',ARRAY(
             SELECT p.id FROM principals p JOIN local_passkey_accounts k ON k.principal_id=p.id
             WHERE p.enabled AND p.kind='employee' AND NOT k.suspended
               AND EXISTS(SELECT FROM local_passkeys WHERE principal_id=p.id)
               AND EXISTS(SELECT FROM oe_review_accounts(p.id) linked WHERE linked.id=ANY(g.members) OR linked.id=$3)
             ORDER BY p.id))
         FROM oe_group_role_grants g
         WHERE ($1::uuid IS NULL OR (g.role_id,g.group_id)>($1,$2::uuid))
           AND NOT EXISTS(SELECT FROM oe_review_accounts($3) linked WHERE linked.id=ANY(g.members))
         ORDER BY g.role_id,g.group_id LIMIT 51")
       .bind(page.after_group_role).bind(page.after_role_group).bind(owner)
       .fetch_all(&mut **tx).await.map_err(db)?;
    if rows.len() > 50 {
        listed["next_group_role"] =
            json!({"role_id":rows[49]["role_id"],"group_id":rows[49]["group_id"]});
        rows.truncate(50);
    }
    listed["group_roles"] = json!(rows);
    Ok(())
}

pub(super) async fn items(
    tx: &mut Tx<'_>,
    viewer: Option<Uuid>,
    term: &Claims,
    before: Option<i64>,
) -> Result<Vec<(i64, Value)>> {
    sqlx::query_as(
        "SELECT seq,jsonb_build_object('kind','group_role','id',id,
            'group_id',group_id,'group_label',group_label,'group_revision',group_revision,
            'role_id',role_id,'role_label',role_label,'role_revision',role_revision,
            'permissions',permissions,'prior_expiry',prior_expiry,
            'member_count',member_count,'retained_count',retained_count,
            'owner_id',owner_id,'owner',owner,'reviewer_id',reviewer_id,'reviewer',reviewer,
            'purpose',purpose,'reference',reference,'opened_at',opened_at,'deadline',deadline,
            'decided_at',decided_at,'decided_by',decided_by,'evidence',evidence,
            'status',CASE WHEN status='pending' AND (license_id<>$2 OR license_revision<>$3)
                          THEN 'stale' ELSE status END)
         FROM oe_group_role_review_state
         WHERE ($1::uuid IS NULL OR (reviewer_id=$1 AND status='pending'
            AND license_id=$2 AND license_revision=$3))
            AND ($4::bigint IS NULL OR seq<$4)
         ORDER BY seq DESC LIMIT 51",
    )
    .bind(viewer)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .bind(before)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)
}

// Serialize against Core's group/role replacement and linked-account
// changes. Lock principals before local-access, just as departure does.
async fn guard(tx: &mut Tx<'_>, role: Uuid, owner: Uuid, reviewer: Uuid) -> Result<()> {
    prepare(tx).await?;
    let mut holders:Vec<Uuid> = sqlx::query_scalar(
        "SELECT principal_id FROM local_role_people WHERE role_id=$1
         UNION SELECT m.principal_id FROM local_role_groups a JOIN local_group_members m USING(group_id)
             WHERE a.role_id=$1"
    ).bind(role).fetch_all(&mut **tx).await.map_err(db)?;
    holders.extend([owner, reviewer]);
    lock(tx, &holders).await?;
    guard_bindings(tx).await?;
    sqlx::query("SELECT principal_id FROM local_passkey_accounts WHERE principal_id=$1 FOR SHARE")
        .bind(reviewer)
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
    let (mut tx, actor) = begin(&site, &headers).await?;
    reference(&input.reference)?;
    if input.role_revision < 1
        || input.group_revision < 1
        || input.audience.len() != 64
        || !input.audience.bytes().all(|v| v.is_ascii_hexdigit())
        || input.reviewer_id == actor.id
        || !(1..=10080).contains(&input.review_minutes)
        || input.purpose.trim().is_empty()
        || input.purpose.len() > 240
        || input.purpose.chars().any(char::is_control)
    {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    guard(&mut tx, input.role_id, actor.id, input.reviewer_id).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let mut staged = tx.begin().await.map_err(db)?;
    let created:Option<Uuid>=sqlx::query_scalar(
        "WITH stamp AS (SELECT clock_timestamp() AS at)
         INSERT INTO oe_group_role_reviews(
            group_id,group_revision,group_label,role_id,role_revision,role_label,permissions,prior_expiry,
            audience,member_count,retained_count,owner_id,owner_revision,reviewer_id,reviewer_revision,
            account_revision,license_id,license_revision,stream_epoch,purpose,reference,opened_at,deadline)
         SELECT g.group_id,g.group_revision,g.group_label,g.role_id,g.role_revision,g.role_label,
            g.permissions,g.prior_expiry,g.audience,g.member_count,g.retained_count,
            o.id,o.identity_revision,r.id,r.identity_revision,k.revision,$8,$9,t.stream_epoch,$10,$11,
            s.at,least(s.at+make_interval(mins=>$12),$13,g.prior_expiry)
         FROM oe_group_role_grants g CROSS JOIN stamp s
         JOIN principals o ON o.id=$6 AND o.kind='admin' AND o.enabled
         JOIN principals r ON r.id=$7 AND r.kind='employee' AND r.enabled
         JOIN local_passkey_accounts k ON k.principal_id=r.id AND NOT k.suspended
         JOIN oe_audit_retention t ON t.singleton AND NOT t.review_required
         WHERE g.role_id=$1 AND g.role_revision=$2 AND g.group_id=$3 AND g.group_revision=$4
            AND encode(g.audience,'hex')=$5 AND s.at<least($13,g.prior_expiry)
            AND EXISTS(SELECT FROM local_passkeys WHERE principal_id=r.id)
            AND NOT EXISTS(SELECT FROM oe_review_accounts(r.id) linked WHERE linked.id=ANY(g.members) OR linked.id=o.id)
            AND NOT EXISTS(SELECT FROM oe_review_accounts(o.id) linked WHERE linked.id=ANY(g.members))
            AND NOT EXISTS(SELECT FROM oe_group_role_review_state prior
                WHERE prior.role_id=g.role_id AND prior.group_id=g.group_id AND prior.status='pending'
                    AND prior.license_id=$8 AND prior.license_revision=$9)
         RETURNING id"
    ).bind(input.role_id).bind(input.role_revision).bind(input.group_id).bind(input.group_revision)
        .bind(input.audience).bind(actor.id).bind(input.reviewer_id).bind(term.license_id)
        .bind(i64::from(term.revision)).bind(input.purpose.trim()).bind(input.reference)
        .bind(input.review_minutes).bind(term.valid_until)
        .fetch_optional(&mut *staged).await.map_err(db)?;
    if let Some(id) = created {
        let result = json!({"id":id});
        record_decision(
            &site,
            &mut staged,
            &actor,
            &term,
            "access_review.group_role_opened",
            result.clone(),
        )
        .await?;
        if sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM oe_group_role_review_state WHERE id=$1 AND status='pending')")
            .bind(id).fetch_one(&mut *staged).await.map_err(db)? {
            staged.commit().await.map_err(db)?;
            tx.commit().await.map_err(db)?;
            return Ok((StatusCode::CREATED,private_json(result)));
        }
    }
    staged.rollback().await.map_err(db)?;
    refuse(
        &site,
        tx,
        &actor,
        &term,
        "access_review.group_role_open_denied",
    )
    .await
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
    evidence: String,
) -> Result<StatusCode> {
    let withdrawal = outcome == "withdrawn";
    let target: Option<(Uuid, Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT role_id,group_id,owner_id,reviewer_id FROM oe_group_role_reviews
         WHERE id=$1 AND CASE WHEN $3 THEN owner_id=$2 ELSE reviewer_id=$2 END",
    )
    .bind(id)
    .bind(actor.id)
    .bind(withdrawal)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let Some((role, group, owner, reviewer)) = target else {
        if !withdrawal {
            return Err(MISSING);
        }
        let term = decision_term(&site.licenses, &mut tx).await?;
        return refuse(
            site,
            tx,
            &actor,
            &term,
            "access_review.group_role_withdraw_denied",
        )
        .await;
    };
    guard(&mut tx, role, owner, reviewer).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let mut staged = tx.begin().await.map_err(db)?;
    let revisions:Option<(i64,i64)>=sqlx::query_as(
        "UPDATE oe_group_role_reviews a SET outcome=$1,decided_by=$2,decided_at=clock_timestamp(),evidence=$3
         FROM oe_group_role_review_state v WHERE a.id=$4 AND v.id=a.id AND a.outcome IS NULL
           AND v.status='pending' AND a.license_id=$5 AND a.license_revision=$6 AND a.deadline>clock_timestamp()
           AND CASE WHEN $1='withdrawn' THEN a.owner_id=$2 ELSE a.reviewer_id=$2 END
         RETURNING a.role_revision,a.group_revision"
    ).bind(outcome).bind(actor.id).bind(evidence).bind(id).bind(term.license_id)
        .bind(i64::from(term.revision)).fetch_optional(&mut *staged).await.map_err(db)?;
    if let Some((role_revision, group_revision)) = revisions {
        // This is a change to the role's recipients, not to the group's
        // membership or its right to request work. Fence old role edits.
        let applied=outcome!="removed" || sqlx::query(
            "WITH removed AS (DELETE FROM local_role_groups WHERE role_id=$1 AND group_id=$2 RETURNING role_id)
             UPDATE local_roles r SET revision=r.revision+1,updated_by=$3,updated_at=clock_timestamp()
             FROM removed a WHERE r.id=a.role_id AND r.revision=$4 AND r.enabled
                AND (r.expires_at IS NULL OR r.expires_at>clock_timestamp())"
        ).bind(role).bind(group).bind(actor.id).bind(role_revision).execute(&mut *staged).await.map_err(db)?.rows_affected()==1;
        if applied {
            let event = match outcome {
                "removed" => "access_review.group_role_removed",
                "kept" => "access_review.group_role_kept",
                _ => "access_review.group_role_withdrawn",
            };
            record_decision(site,&mut staged,&actor,&term,event,
                json!({"id":id,"group_id":group,"group_revision":group_revision,"role_id":role,"role_revision":role_revision})).await?;
            if sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM oe_group_role_reviews a JOIN oe_audit_retention t
                 ON t.singleton AND NOT t.review_required AND t.stream_epoch=a.stream_epoch
                 WHERE a.id=$1 AND a.deadline>clock_timestamp())",
            )
            .bind(id)
            .fetch_one(&mut *staged)
            .await
            .map_err(db)?
            {
                staged.commit().await.map_err(db)?;
                tx.commit().await.map_err(db)?;
                return Ok(StatusCode::NO_CONTENT);
            }
        }
    }
    staged.rollback().await.map_err(db)?;
    let denied = if withdrawal {
        "access_review.group_role_withdraw_denied"
    } else {
        "access_review.group_role_decision_denied"
    };
    refuse(site, tx, &actor, &term, denied).await
}
