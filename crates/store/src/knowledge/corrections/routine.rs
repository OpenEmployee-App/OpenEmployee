//! One preapproved reference refresh by default. A separate bounded grant can
//! switch between the same two values on fresh, human-approved record revisions.
use super::*;
use sqlx::Acquire;
mod repeat;

#[derive(Serialize, Deserialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub struct TermRule {
    pub id: Uuid,
    pub target: Uuid,
    pub evidence: Uuid,
    pub expires_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_publications: Option<u8>,
}

impl TermRule {
    fn limit(&self) -> u8 {
        self.max_publications.unwrap_or(1)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authorize {
    pub rule: TermRule,
    pub digest: String,
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
struct Snapshot {
    rule: TermRule,
    seat: Scope,
    term: String,
    before: String,
    after: String,
    target_digest: String,
    evidence_digest: String,
    target_object: Uuid,
    target_revision: i64,
    source_object: Uuid,
    source_revision: i64,
    sponsor: Sponsor,
}

#[derive(Serialize, Deserialize, PartialEq, Clone, FromRow)]
struct Sponsor {
    session_id: Uuid,
    identity_revision: Uuid,
    binding: Uuid,
    company_revision: Option<i64>,
}

#[derive(FromRow)]
struct Rule {
    id: Uuid,
    collection_id: Uuid,
    authorized_by: Uuid,
    scope: Json<Snapshot>,
    digest: String,
    expires_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
}

fn short(value: &str) -> bool {
    valid(value, 128)
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || " -._".contains(c))
}

async fn snapshot(
    tx: &mut Tx<'_>,
    who: &Human,
    ctx: Access,
    rule: TermRule,
) -> Result<Snapshot, Error> {
    let now = Utc::now();
    if rule.id.is_nil()
        || !(1..=5).contains(&rule.limit())
        || rule.expires_at <= now
        || rule.expires_at > now + chrono::Duration::days(7)
    {
        return Err(Error::Invalid(
            "authorize one to five term refreshes for up to seven days",
        ));
    }
    let controls = crate::live::controls(tx).await?;
    if !ctx.owner
        || !ctx.publish
        || ctx.scope.mode != "autonomous"
        || controls.require_review.contains(ACTION)
        || !controls.allows_effect(ACTION)
        || !at_checkpoint(tx, ctx.scope.seat_id).await?
    {
        return Err(Error::Denied);
    }
    let target = Target::load(tx, who, &ctx.scope, rule.target).await?;
    let evidence = readable(tx, who, &ctx.scope, rule.evidence).await?;
    current_support(&evidence)?;
    // Publishing either side of an active pair retires the owner's decision.
    if target.hit.precedence.is_some() {
        return Err(Error::Conflict("review the paired reference manually"));
    }
    if target.doc.authority != KnowledgeUse::Reference
        || target.doc.records.len() != 1
        || target.record().text != target.hit.excerpt
        || target.hit.object_id == evidence.object_id
        || evidence.authority != "record"
        || evidence.url.is_some()
        || target.hit.locator != evidence.locator
        || !short(&evidence.excerpt)
        || !short(&target.hit.excerpt)
        || !short(&target.hit.locator)
        || target.hit.excerpt == evidence.excerpt
    {
        return Err(Error::Invalid(
            "use one short reference value and an independent record with the same field name",
        ));
    }
    let single: bool = sqlx::query_scalar(
        "SELECT count(*)=1 FROM knowledge_passages WHERE object_id=$1 AND revision=$2",
    )
    .bind(evidence.object_id)
    .bind(evidence.revision)
    .fetch_one(&mut **tx)
    .await?;
    if !single {
        return Err(Error::Invalid("use a single-value source record"));
    }
    let sponsor = sqlx::query_as(
        "SELECT s.session_id,p.identity_revision,g.binding,
        (SELECT max(revision) FROM company_control_versions) AS company_revision
        FROM sessions s JOIN principals p ON p.id=s.principal_id
        JOIN knowledge_members g ON g.principal_id=p.id
        WHERE p.id=$1 AND s.session_id=$2 AND g.collection_id=$3 AND g.can_publish
          AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() FOR SHARE OF s,p,g",
    )
    .bind(who.id())
    .bind(who.session)
    .bind(ctx.scope.collection_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(Snapshot {
        rule,
        seat: ctx.scope,
        term: target.hit.locator,
        before: target.hit.excerpt,
        after: evidence.excerpt,
        target_digest: target.hit.digest,
        evidence_digest: evidence.digest,
        target_object: target.hit.object_id,
        target_revision: target.hit.revision,
        source_object: evidence.object_id,
        source_revision: evidence.revision,
        sponsor,
    })
}

fn fingerprint(who: Uuid, input: &Snapshot) -> Result<String, Error> {
    hash(&("oe:term-refresh:v2", who, input))
}

impl Store {
    pub async fn preview_term_rule(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        rule: TermRule,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = access(&mut tx, who, collection, seat).await?;
        let plan = snapshot(&mut tx, who, ctx, rule).await?;
        repeat::check_start(&mut tx, &plan).await?;
        let digest = fingerprint(who.id(), &plan)?;
        log(
            &mut tx,
            who.id(),
            None,
            "knowledge.term_previewed",
            json!({"seat":seat,"collection":collection}),
        )
        .await?;
        tx.commit().await?;
        Ok(
            json!({"term":plan.term,"before":plan.before,"after":plan.after,"digest":digest,"rule":plan.rule,
                "max_publications":plan.rule.limit(),"sponsored_by":who.id(),
                "target_revision":plan.target_revision,"source_revision":plan.source_revision}),
        )
    }

    pub async fn authorize_term_rule(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        input: Authorize,
    ) -> Result<Uuid, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = access(&mut tx, who, collection, seat).await?;
        let plan = snapshot(&mut tx, who, ctx, input.rule).await?;
        repeat::check_start(&mut tx, &plan).await?;
        let id = plan.rule.id;
        if fingerprint(who.id(), &plan)? != input.digest {
            return Err(Error::Conflict("refresh the term preview"));
        }
        sqlx::query(
            "UPDATE knowledge_term_rules SET ended_at=clock_timestamp(),outcome='skipped'
            WHERE seat_id=$1 AND ended_at IS NULL AND expires_at<=clock_timestamp()",
        )
        .bind(seat)
        .execute(&mut *tx)
        .await?;
        let inserted=sqlx::query("INSERT INTO knowledge_term_rules(id,seat_id,collection_id,authorized_by,scope,digest,expires_at)
            VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING").bind(id).bind(seat).bind(collection)
            .bind(who.id()).bind(Json(&plan)).bind(&input.digest).bind(plan.rule.expires_at)
            .execute(&mut *tx).await?;
        if inserted.rows_affected() == 0 {
            sqlx::query("SELECT 1 FROM knowledge_term_rules WHERE id=$1 AND authorized_by=$2 AND digest=$3 AND ended_at IS NULL")
                .bind(id).bind(who.id()).bind(&input.digest).fetch_optional(&mut *tx).await?
                .ok_or(Error::Conflict("revoke the existing term refresh or choose a new ID"))?;
        } else {
            log(
                &mut tx,
                who.id(),
                None,
                "knowledge.term_authorized",
                json!({"seat":seat,"collection":collection,"rule":id,"digest":input.digest}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(id)
    }

    pub async fn revoke_term_rule(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        // A pause, disabled worker, or new no-write rule must not prevent revocation.
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        sqlx::query(
            "UPDATE knowledge_term_rules SET ended_at=clock_timestamp(),outcome='revoked'
            WHERE id=$1 AND seat_id=$2 AND collection_id=$3 AND ended_at IS NULL RETURNING id",
        )
        .bind(id)
        .bind(seat)
        .bind(collection)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        log(
            &mut tx,
            who.id(),
            None,
            "knowledge.term_revoked",
            json!({"seat":seat,"collection":collection,"rule":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

// The original authorization never changes. Each later step must start at
// our own last receipt and consume the very next revision of the same source.
async fn next_step(
    tx: &mut Tx<'_>,
    row: &Rule,
    evidence: &KnowledgeHit,
) -> Result<(Snapshot, bool), Error> {
    let mut expected = row.scope.0.clone();
    let last: Option<(i64, Json<Publication>)> = sqlx::query_as(
        "SELECT count(*) OVER (), publication FROM knowledge_corrections
         WHERE routine_id=$1 AND state='published'
         ORDER BY (publication->>'revision')::bigint DESC LIMIT 1",
    )
    .bind(row.id)
    .fetch_optional(&mut **tx)
    .await?;
    let used = last.as_ref().map_or(0, |(n, _)| *n);
    let limit = i64::from(expected.rule.limit());
    if used >= limit {
        return Err(Error::Denied);
    }
    if let Some((_, Json(receipt))) = last {
        if receipt.object_id != expected.target_object
            || receipt.revision != expected.target_revision + used
            || evidence.object_id != expected.source_object
            || evidence.revision != expected.source_revision + used
        {
            return Err(Error::Denied);
        }
        expected.rule.target = sqlx::query_scalar(
            "SELECT id FROM knowledge_passages WHERE object_id=$1 AND revision=$2 AND ordinal=0",
        )
        .bind(receipt.object_id)
        .bind(receipt.revision)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        expected.target_digest = receipt.digest;
        expected.target_revision = receipt.revision;
        expected.rule.evidence = evidence.citation_id;
        expected.evidence_digest = evidence.digest.clone();
        expected.source_revision = evidence.revision;
        if used % 2 == 1 {
            std::mem::swap(&mut expected.before, &mut expected.after);
        }
    }
    // Only the handbook approvals in this chain may have moved seat policy.
    expected.seat.policy_revision += used + 1;
    Ok((expected, used + 1 < limit))
}

async fn try_refresh(
    tx: &mut Tx<'_>,
    row: &Rule,
    editor: &Human,
    seat: Uuid,
    revision: i64,
) -> Result<bool, Error> {
    if row.expires_at <= Utc::now()
        || row.ended_at.is_some()
        || row.scope.rule.id != row.id
        || row.expires_at.timestamp_micros() != row.scope.rule.expires_at.timestamp_micros()
        || fingerprint(row.authorized_by, &row.scope)? != row.digest
    {
        return Err(Error::Denied);
    }
    let sponsor = Human {
        id: row.authorized_by,
        session: Some(row.scope.sponsor.session_id),
    };
    if row.scope.rule.limit() > 1
        && (editor.id() != sponsor.id() || editor.session != sponsor.session)
    {
        return Err(Error::Denied);
    }
    let ctx = access(tx, &sponsor, row.collection_id, seat).await?;
    let current = ctx.scope.clone();
    let approved = book(tx, editor, &current).await?;
    let [evidence] = approved.evidence.as_slice() else {
        return Err(Error::Denied);
    };
    let (expected, more) = next_step(tx, row, evidence).await?;
    let plan = snapshot(tx, &sponsor, ctx, expected.rule.clone()).await?;
    if plan != expected {
        return Err(Error::Denied);
    }
    let entry = approved
        .edition
        .entries
        .iter()
        .position(|e| {
            e.title == plan.term && e.section == Section::Term && e.guidance == plan.after
        })
        .ok_or(Error::Denied)?;
    let matches = approved
        .edition
        .entries
        .iter()
        .filter(|e| e.section == Section::Term && e.title == plan.term)
        .count();
    if approved.edition.revision != revision
        || approved.edition.approved_by != editor.id()
        || matches != 1
        || evidence.citation_id != plan.rule.evidence
    {
        return Err(Error::Denied);
    }
    let unchanged: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM seat_handbook_versions WHERE seat_id=$1 AND revision=$2
        AND entries @> $3::jsonb)",
    )
    .bind(seat)
    .bind(revision - 1)
    .bind(json!([approved.edition.entries[entry]]))
    .fetch_one(&mut **tx)
    .await?;
    if unchanged {
        return Err(Error::Denied);
    }
    let proposal = Proposal {
        id: Uuid::new_v4(),
        target: plan.rule.target,
        evidence: plan.rule.evidence,
        handbook_revision: revision,
        entry,
        before: plan.before,
        after: plan.after,
    };
    let review = proposals::validate(tx, &sponsor, &current, &proposal).await?;
    publish::writer(tx, &sponsor, row.collection_id).await?;
    proposals::save(tx, editor.id(), &current, &proposal, &review, Some(row.id)).await?;
    proposals::apply(tx, sponsor.id(), &current, proposal.id, review).await?;
    finish(tx, editor, seat, row.id, true, more).await?;
    current_human(tx, editor).await?;
    proposals::check_receipt(tx, &sponsor, &current, proposal.id).await?;
    Ok(more)
}

pub(crate) async fn after_approval(
    tx: &mut Tx<'_>,
    editor: &Human,
    seat: Uuid,
    revision: i64,
    eligible: bool,
) -> Result<(), Error> {
    let rule: Option<Rule> = sqlx::query_as(
        "SELECT * FROM knowledge_term_rules WHERE seat_id=$1 AND ended_at IS NULL FOR UPDATE",
    )
    .bind(seat)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = rule else {
        return Ok(());
    };
    if eligible && row.scope.rule.limit() == 1 {
        // A stale rule is consumed without blocking the operator's local edit.
        // Roll back even partially staged writes on a verification conflict.
        let mut sub = tx.begin().await?;
        match try_refresh(&mut sub, &row, editor, seat, revision).await {
            Ok(_) => {
                sub.commit().await?;
                return Ok(());
            }
            Err(Error::Denied | Error::NotFound | Error::Conflict(_) | Error::Invalid(_)) => {
                sub.rollback().await?
            }
            Err(e) => return Err(e),
        }
    }
    finish(tx, editor, seat, row.id, false, false).await
}

async fn finish(
    tx: &mut Tx<'_>,
    editor: &Human,
    seat: Uuid,
    rule: Uuid,
    applied: bool,
    continuing: bool,
) -> Result<(), Error> {
    let outcome = if applied { "applied" } else { "skipped" };
    if !continuing {
        sqlx::query(
            "UPDATE knowledge_term_rules SET ended_at=clock_timestamp(),outcome=$2 WHERE id=$1",
        )
        .bind(rule)
        .bind(outcome)
        .execute(&mut **tx)
        .await?;
    }
    log(
        tx,
        editor.id(),
        None,
        "knowledge.term_checked",
        json!({"seat":seat,"rule":rule,"outcome":outcome,"continuing":continuing}),
    )
    .await
}
