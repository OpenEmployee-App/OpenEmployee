//! A masked human inspection never resumes a document job or publishes a file.
use super::mail::Choice;
use super::*;
use axum::Extension;
use openemployee::DocumentReader;

pub(super) fn routes() -> Router<Official> {
    Router::new()
        .route(
            "/api/v1/enterprise/quarantine/file/{id}/reviewers",
            get(reviewers),
        )
        .route(
            "/api/v1/enterprise/quarantine/file/{id}/decision",
            post(decide),
        )
        .route(
            "/api/v1/enterprise/quarantine/file/{id}/withdraw",
            post(withdraw),
        )
        .route("/api/v1/enterprise/quarantine/file/{id}/read", post(read))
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
        "SELECT jsonb_build_object('id',x.id,'name',x.name) FROM oe_file_case_state q
         JOIN oe_file_review_targets x ON x.team_id=q.team_id
         WHERE q.id=$1 AND q.status='pending' AND ($2::uuid IS NULL OR x.id>$2)
           AND task_knowledge_readable(q.task_id,x.id) ORDER BY x.id LIMIT 51",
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
struct Scope {
    revision_id: Uuid,
    valid_until: chrono::DateTime<chrono::Utc>,
    rules: DbJson<Vec<SourceRule>>,
}

fn masked(excerpt: String, rules: &[SourceRule]) -> Result<String> {
    let mut data = json!(excerpt);
    if filter_sources(&mut data, &["artifact.document"], rules, &mut vec![]) {
        return Err(STALE);
    }
    let mut projected = rules.to_vec();
    for rule in &mut projected {
        if rule.mode == DetectionMode::Block {
            rule.mode = DetectionMode::Redact;
        }
    }
    filter_sources(&mut data, &["artifact.document"], &projected, &mut vec![]);
    let mut checked = data.clone();
    if !filter_sources(&mut checked, &["artifact.document"], rules, &mut vec![]) || data != checked
    {
        return Err(STALE);
    }
    let text = data.as_str().ok_or(STALE)?;
    if text
        .replace("[redacted]", "")
        .replace("[Preview truncated]", "")
        .trim()
        .is_empty()
    {
        return Err(STALE);
    }
    Ok(text.to_owned())
}

async fn stage(tx: &mut Tx<'_>, id: Uuid, actor: &Operator, event: &str) -> Result<()> {
    // Withdrawal must not wait on the read's task event cursor.
    sqlx::query(
        "INSERT INTO history(actor_id,task_id,event,detail)
         SELECT $1,CASE WHEN $2::text='quarantine.file_read_withdrawn' THEN NULL ELSE task_id END,
                 $2,jsonb_build_object('case',id,'task_revision',task_revision,
                    'policy_revision',policy_revision,'rules_revision',rules_revision)
         FROM oe_blocked_documents WHERE id=$3 AND ($2<>'quarantine.file_read' OR reviewer_id=$1) RETURNING seq"
    ).bind(actor.id).bind(event).bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(MISSING)?;
    Ok(())
}

async fn checked(tx: &mut Tx<'_>, id: Uuid, term: &Claims, status: &str) -> Result<Scope> {
    // A pending read does not hold the offer or source over projection or
    // audit I/O. Lock and re-evaluate after any competing change.
    sqlx::query("SELECT id FROM oe_blocked_documents WHERE id=$1 FOR NO KEY UPDATE")
        .bind(id)
        .fetch_one(&mut **tx)
        .await
        .map_err(db)?;
    let scope:Scope=sqlx::query_as(
        "SELECT q.revision_id,q.valid_until,r.rules FROM oe_file_case_state q
         JOIN tasks t ON t.id=q.task_id JOIN seats s ON s.id=q.seat_id
         JOIN source_rule_sets r ON r.seat_id=s.id
         JOIN document_reviews d ON d.id=q.review_id JOIN artifact_revisions f ON f.id=q.revision_id
         JOIN artifacts a ON a.id=f.artifact_id JOIN principals issuer ON issuer.id=d.issued_by
         JOIN oe_audit_retention e ON e.singleton AND NOT e.review_required AND e.stream_epoch=q.stream_epoch
         WHERE q.id=$1 AND q.status=$2 AND q.valid_until>clock_timestamp()
           AND (q.decision IS NULL OR (q.license_id=$3 AND q.license_revision=$4
              AND q.expires_at>clock_timestamp()
              AND EXISTS(SELECT FROM principals p WHERE p.id=q.decided_by AND p.enabled
                AND p.kind='admin' AND p.identity_revision=q.admin_revision FOR SHARE)))
         FOR SHARE OF t,s,r,d,f,a,issuer,e"
    ).bind(id).bind(status).bind(term.license_id).bind(i64::from(term.revision))
        .fetch_optional(&mut **tx).await.map_err(db)?.ok_or(STALE)?;
    let controls: Option<DbJson<CompanyControls>> = sqlx::query_scalar(
        "SELECT rules FROM company_control_versions ORDER BY revision DESC LIMIT 1",
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    if controls.is_some_and(|rules| {
        !rules.allows_source("artifact.document")
            || !rules.allows_effect("document.read")
            || !rules.allows_source("human.request")
    }) {
        return Err(STALE);
    }
    Ok(scope)
}

async fn finish(site: &Official, mut tx: Tx<'_>, actor: &Operator, id: Uuid) -> Result<()> {
    reports::check_session(&mut tx, actor).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    sqlx::query(
        "SELECT 1 FROM oe_blocked_documents q JOIN oe_document_review_sources d
         ON d.review_id=q.review_id AND d.revision_id=q.revision_id AND d.scope_digest=q.scope_digest
         WHERE q.id=$1 AND q.license_id=$2 AND q.license_revision=$3
           AND q.company_revision=coalesce((SELECT max(revision) FROM company_control_versions),0)
           AND (q.expires_at IS NULL OR q.expires_at>clock_timestamp())
           AND d.valid_until>clock_timestamp()
           AND (q.reviewer_id IS NULL OR EXISTS(SELECT FROM oe_file_review_targets x
                WHERE x.id=q.reviewer_id AND x.team_id=q.team_id AND x.assignment_id=q.assignment_id
                  AND x.identity_revision=q.reviewer_revision AND x.account_revision=q.account_revision
                  AND task_knowledge_readable(q.task_id,x.id)))"
    ).bind(id).bind(term.license_id).bind(i64::from(term.revision))
        .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    tx.commit().await.map_err(db)
}

async fn withdraw(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(_): Json<Empty>,
) -> Result<StatusCode> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    stage(&mut tx, id, &actor, "quarantine.file_read_withdrawn").await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    checked(&mut tx, id, &term, "offered").await?;
    sqlx::query("UPDATE oe_blocked_documents SET withdrawn_at=clock_timestamp() WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    finish(&site, tx, &actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn decide(
    State(site): State<Official>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(choice): Json<Choice>,
) -> Result<StatusCode> {
    let (mut tx, actor) = reports::begin(&site, &headers).await?;
    let (decision, event, reader, minutes) = match choice {
        Choice::KeepBlocked => ("keep_blocked", "quarantine.file_kept_blocked", None, None),
        Choice::OfferRead {
            minutes,
            reviewer_id,
        } if (1..=30).contains(&minutes) && reviewer_id != actor.id => (
            "offer_read",
            "quarantine.file_read_offered",
            Some(reviewer_id),
            Some(minutes),
        ),
        _ => return Err(INVALID),
    };
    stage(&mut tx, id, &actor, event).await?;
    let term = decision_term(&site.licenses, &mut tx).await?;
    let scope = checked(&mut tx, id, &term, "pending").await?;
    sqlx::query(
        "UPDATE oe_blocked_documents q SET decision=$2,decided_at=clock_timestamp(),decided_by=p.id,
          admin_revision=p.identity_revision,license_id=$4,license_revision=$5,reviewer_id=x.id,
          reviewer_revision=x.identity_revision,account_revision=x.account_revision,assignment_id=x.assignment_id,
          expires_at=CASE WHEN $7::int IS NOT NULL THEN least($8,clock_timestamp()+make_interval(mins=>$7)) END
         FROM principals p LEFT JOIN oe_file_review_targets x ON x.id=$6
         WHERE q.id=$1 AND p.id=$3 AND p.enabled AND p.kind='admin' AND q.decision IS NULL
           AND ($6::uuid IS NULL OR (x.team_id=q.team_id AND task_knowledge_readable(q.task_id,x.id)))
         RETURNING q.id"
    ).bind(id).bind(decision).bind(actor.id).bind(term.license_id).bind(i64::from(term.revision))
     .bind(reader).bind(minutes).bind(scope.valid_until.min(term.valid_until))
     .fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    finish(&site, tx, &actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn read(
    State(site): State<Official>,
    files: Option<Extension<DocumentReader>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(_): Json<Empty>,
) -> Result<impl IntoResponse> {
    let (mut preflight, who, human) = independent_employee(&site, &headers).await?;
    let term = decision_term(&site.licenses, &mut preflight).await?;
    let revision: Uuid = sqlx::query_scalar(
        "SELECT revision_id FROM oe_file_case_state WHERE id=$1 AND reviewer_id=$2
         AND status='offered' AND license_id=$3 AND license_revision=$4",
    )
    .bind(id)
    .bind(who.id)
    .bind(term.license_id)
    .bind(i64::from(term.revision))
    .fetch_optional(&mut *preflight)
    .await
    .map_err(db)?
    .ok_or(MISSING)?;
    preflight.commit().await.map_err(db)?;
    let files = files.ok_or(StatusCode::SERVICE_UNAVAILABLE)?.0;
    let access = site
        .core
        .begin_artifact_download(human, revision)
        .await
        .map_err(|_| STALE)?;
    let text = files.text(&site.core, &access).await.map_err(|_| STALE)?;
    let (mut tx, actor, _) = independent_employee(&site, &headers).await?;
    stage(&mut tx, id, &actor, "quarantine.file_read").await?;
    let current = decision_term(&site.licenses, &mut tx).await?;
    let scope = checked(&mut tx, id, &current, "offered").await?;
    if scope.revision_id != revision {
        return Err(STALE);
    }
    let excerpt = masked(text, &scope.rules)?;
    let deadline:chrono::DateTime<chrono::Utc>=sqlx::query_scalar(
        "UPDATE oe_blocked_documents q SET released_at=clock_timestamp()
         WHERE q.id=$1 AND q.reviewer_id=$2 AND q.released_at IS NULL AND q.withdrawn_at IS NULL
           AND q.expires_at>clock_timestamp() AND EXISTS(SELECT FROM memberships m WHERE m.team_id=q.team_id
             AND m.principal_id=$2 AND m.assignment_id=q.assignment_id AND m.role IN ('owner','reviewer') FOR SHARE)
         RETURNING expires_at"
    ).bind(id).bind(actor.id).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
    // The projection preceded the audit and appointment locks. Recheck the
    // object before committing the one read, without parsing the file again.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        files.verify_contents(&access),
    )
    .await
    .map_err(|_| STALE)?
    .map_err(|_| STALE)?;
    finish(&site, tx, &actor, id).await?;
    Ok(private_json(
        json!({"excerpt":excerpt,"expires_at":deadline,"checked_at":chrono::Utc::now()}),
    ))
}
