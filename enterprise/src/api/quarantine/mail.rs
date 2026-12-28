//! One masked inspection. The mail task, original evidence and all other
//! planning, support confirmation and dispatch checks stay in place.
use super::*;

pub(super) fn routes() -> Router<Official> {
    Router::new()
        .route(
            "/api/v1/enterprise/quarantine/mail/{id}/reviewers",
            get(reviewers),
        )
        .route(
            "/api/v1/enterprise/quarantine/mail/{id}/decision",
            post(decide),
        )
        .route(
            "/api/v1/enterprise/quarantine/mail/{id}/withdraw",
            post(withdraw),
        )
        .route("/api/v1/enterprise/quarantine/mail/{id}/read", post(read))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    after: Option<Uuid>,
}

async fn reviewers(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(cursor): Query<Cursor>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let mut rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',x.id,'name',x.name) FROM oe_mail_case_state q
         JOIN oe_mail_review_targets x ON x.team_id=q.team_id
         WHERE q.id=$1 AND q.status='pending' AND ($2::uuid IS NULL OR x.id>$2)
         ORDER BY x.id LIMIT 51",
    )
    .bind(id)
    .bind(cursor.after)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    let after = (rows.len() > 50).then(|| rows[49]["id"].clone());
    rows.truncate(50);
    reports::finish(
        &site,
        tx,
        actor,
        "admin.quarantine_reviewers_inspected",
        json!({}),
    )
    .await?;
    Ok(private_json(json!({"items":rows,"after":after})))
}

#[derive(FromRow)]
struct Message {
    task_id: Uuid,
    task_revision: i64,
    team_id: Uuid,
    seat_id: Uuid,
    source_id: Uuid,
    connection_id: Uuid,
    item_digest: Vec<u8>,
    mask_digest: Option<String>,
    rules: DbJson<Vec<SourceRule>>,
    evidence: Value,
}

impl Message {
    fn mask(&self) -> Result<Value> {
        let tag = format!("connection.{}", self.connection_id.simple());
        let sources = ["human.request", "mail.message", &tag];
        let mut masked = self.evidence.clone();
        if filter_sources(&mut masked, &sources, &self.rules, &mut vec![]) {
            return Err(STALE);
        }
        let mut rules = self.rules.0.clone();
        for rule in &mut rules {
            if rule.mode == DetectionMode::Block {
                rule.mode = DetectionMode::Redact;
            }
        }
        filter_sources(&mut masked, &sources, &rules, &mut vec![]);
        // Never include a sender field, provider identifier or arbitrary fields
        // from the stored envelope in this narrowly scoped read.
        let shown = json!({"subject":masked["subject"],"excerpt":masked["excerpt"]});
        let mut checked = shown.clone();
        if !filter_sources(&mut checked, &sources, &self.rules, &mut vec![])
            || checked != shown
            || !shown["subject"].is_string()
            || shown["excerpt"]
                .as_str()
                .is_none_or(|s| s.replace("[redacted]", "").trim().is_empty())
        {
            return Err(STALE);
        }
        Ok(shown)
    }

    fn digest(&self, reader: Uuid, masked: &Value) -> String {
        sha256(&canonical_json(&json!([
            "mail-inspection.v1",
            self.task_id,
            self.task_revision,
            self.source_id,
            self.connection_id,
            self.item_digest,
            reader,
            masked
        ])))
    }
}

// A task history insert holds the task's ordered event head. Withdrawal is
// a company decision on the offer, so keep its local case link but do not
// wait on the read's task cursor. Failed checks roll back the staged event.
async fn stage(
    tx: &mut Tx<'_>,
    id: Uuid,
    actor: &Operator,
    employee: bool,
    event: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO history(actor_id,task_id,event,detail)
         SELECT $1,CASE WHEN $2::text='quarantine.mail_read_withdrawn' THEN NULL ELSE q.task_id END,
                $2,jsonb_build_object('case',q.id,'task_revision',q.task_revision,
                'policy_revision',q.policy_revision,'rules_revision',q.rules_revision)
         FROM oe_mail_quarantine q WHERE q.id=$3 AND (NOT $4 OR q.reviewer_id=$1)
         RETURNING seq",
    )
    .bind(actor.id)
    .bind(event)
    .bind(id)
    .bind(employee)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(MISSING)?;
    Ok(())
}

async fn checked(tx: &mut Tx<'_>, id: Uuid, term: &Claims, expected: &str) -> Result<Message> {
    sqlx::query("SELECT id FROM oe_mail_quarantine WHERE id=$1 FOR NO KEY UPDATE")
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
    let row: Message=sqlx::query_as(
        "SELECT q.task_id,q.task_revision,q.team_id,q.seat_id,q.source_id,q.connection_id,
          q.item_digest,q.mask_digest,i.evidence,r.rules
         FROM oe_mail_case_state q
         JOIN tasks t ON t.id=q.task_id JOIN seats s ON s.id=q.seat_id
         JOIN mail_items i ON i.task_id=q.task_id JOIN source_rule_sets r ON r.seat_id=q.seat_id
         JOIN oe_audit_retention a ON a.singleton AND a.stream_epoch=q.stream_epoch AND NOT a.review_required
         WHERE q.id=$1 AND q.status=$2 AND (q.decision IS NULL
           OR (q.license_id=$3 AND q.license_revision=$4 AND q.expires_at>clock_timestamp()
             AND EXISTS(SELECT FROM principals p WHERE p.id=q.decided_by AND p.enabled AND p.kind='admin'
               AND p.identity_revision=q.admin_revision FOR SHARE)))
         FOR SHARE OF t,s,i,r,a"
    ).bind(id).bind(expected).bind(term.license_id).bind(i64::from(term.revision))
     .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(STALE)?;
    if !Store::mail_source_current_in(tx, row.source_id, row.seat_id, row.connection_id)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    {
        return Err(STALE);
    }
    let controls: Option<DbJson<CompanyControls>> = sqlx::query_scalar(
        "SELECT rules FROM company_control_versions ORDER BY revision DESC LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    if controls.is_some_and(|rules| !rules.allows_source("human.request")) {
        return Err(STALE);
    }
    Ok(row)
}

async fn eligible(tx: &mut Tx<'_>, team: Uuid, person: Uuid) -> Result<(Uuid, i64)> {
    sqlx::query_as(
        "SELECT x.identity_revision,x.account_revision FROM oe_mail_review_targets x
         JOIN principals p ON p.id=x.id JOIN local_passkey_accounts k ON k.principal_id=x.id
         JOIN memberships m ON m.team_id=x.team_id AND m.principal_id=x.id
         WHERE x.id=$1 AND x.team_id=$2 FOR SHARE OF p,k,m",
    )
    .bind(person)
    .bind(team)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(STALE)
}

async fn finish(site: &Official, mut tx: Tx<'_>, actor: &Operator, id: Uuid) -> Result<()> {
    reports::check_session(&mut tx, actor).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    sqlx::query(
        "SELECT 1 FROM oe_mail_quarantine q JOIN oe_mail_review_sources v
           ON v.task_id=q.task_id AND v.task_revision=q.task_revision AND v.item_digest=q.item_digest
             AND v.seat_id=q.seat_id AND v.source_id=q.source_id AND v.connection_id=q.connection_id
             AND v.policy_revision=q.policy_revision AND v.rules_revision=q.rules_revision
         WHERE q.id=$1 AND q.license_id=$2 AND q.license_revision=$3
           AND q.company_revision=coalesce((SELECT max(revision) FROM company_control_versions),0)
           AND NOT EXISTS(SELECT FROM oe_mail_review_ended WHERE case_id=q.id)
           AND (q.expires_at IS NULL OR q.expires_at>clock_timestamp())"
    ).bind(id).bind(term.license_id).bind(i64::from(term.revision))
        .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    tx.commit().await.map_err(db)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Choice {
    KeepBlocked,
    OfferRead { reviewer_id: Uuid, minutes: i32 },
}

async fn decide(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(choice): Json<Choice>,
) -> Result<StatusCode> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let (decision, event) = match choice {
        Choice::KeepBlocked => ("keep_blocked", "quarantine.mail_kept_blocked"),
        Choice::OfferRead {
            minutes,
            reviewer_id,
        } if (1..=30).contains(&minutes) && reviewer_id != actor.id => {
            ("offer_read", "quarantine.mail_read_offered")
        }
        _ => return Err(INVALID),
    };
    stage(&mut tx, id, &actor, false, event).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let message = checked(&mut tx, id, &term, "pending").await?;
    let (reader, revision, account, minutes, digest) = match choice {
        Choice::KeepBlocked => (None, None, None, None, None),
        Choice::OfferRead {
            reviewer_id,
            minutes,
        } => {
            let (identity, account) = eligible(&mut tx, message.team_id, reviewer_id).await?;
            let digest = message.digest(reviewer_id, &message.mask()?);
            (
                Some(reviewer_id),
                Some(identity),
                Some(account),
                Some(minutes),
                Some(digest),
            )
        }
    };
    sqlx::query(
        "UPDATE oe_mail_quarantine q SET decision=$2,decided_at=clock_timestamp(),decided_by=p.id,
         admin_revision=p.identity_revision,license_id=$4,license_revision=$5,reviewer_id=$6,
         reviewer_revision=$7,account_revision=$8,
         expires_at=CASE WHEN $9::int IS NOT NULL THEN least($10,clock_timestamp()+make_interval(mins=>$9)) END,
         mask_digest=$11 FROM principals p WHERE q.id=$1 AND p.id=$3 AND p.enabled AND p.kind='admin'
         AND q.decision IS NULL RETURNING q.id"
    ).bind(id).bind(decision).bind(actor.id).bind(term.license_id).bind(i64::from(term.revision))
        .bind(reader).bind(revision).bind(account).bind(minutes).bind(term.valid_until).bind(digest)
        .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    finish(&site, tx, &actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn read(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(_): Json<Empty>,
) -> Result<impl IntoResponse> {
    let (mut tx, actor, _) = independent_employee(&site, &headers).await?;
    stage(&mut tx, id, &actor, true, "quarantine.mail_read").await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let message = checked(&mut tx, id, &term, "offered").await?;
    let (identity, account) = eligible(&mut tx, message.team_id, actor.id).await?;
    let masked = message.mask()?;
    let digest = message.digest(actor.id, &masked);
    if message.mask_digest.as_ref() != Some(&digest) {
        return Err(STALE);
    }
    let expires_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "UPDATE oe_mail_quarantine SET released_at=clock_timestamp()
         WHERE id=$1 AND reviewer_id=$2 AND reviewer_revision=$3 AND account_revision=$4
           AND expires_at>clock_timestamp() AND released_at IS NULL AND withdrawn_at IS NULL
         RETURNING expires_at",
    )
    .bind(id)
    .bind(actor.id)
    .bind(identity)
    .bind(account)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(STALE)?;
    finish(&site, tx, &actor, id).await?;
    Ok(private_json(
        json!({"message":masked,"expires_at":expires_at,"checked_at":chrono::Utc::now()}),
    ))
}

async fn withdraw(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(_): Json<Empty>,
) -> Result<StatusCode> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    stage(&mut tx, id, &actor, false, "quarantine.mail_read_withdrawn").await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    checked(&mut tx, id, &term, "offered").await?;
    sqlx::query("UPDATE oe_mail_quarantine SET withdrawn_at=clock_timestamp() WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    finish(&site, tx, &actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
