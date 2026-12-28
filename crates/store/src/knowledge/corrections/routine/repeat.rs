use super::*;

pub(super) async fn check_start(tx: &mut Tx<'_>, plan: &Snapshot) -> Result<(), Error> {
    if plan.rule.limit() > 1
        && sqlx::query_scalar::<_, bool>(
            "SELECT entries<>'[]'::jsonb OR sources<>'[]'::jsonb FROM seat_handbook_versions
            WHERE seat_id=$1 ORDER BY revision DESC LIMIT 1",
        )
        .bind(plan.seat.seat_id)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or(false)
    {
        return Err(Error::Conflict(
            "use a one-time refresh for a worker with an existing handbook",
        ));
    }
    Ok(())
}

struct Next {
    rule: Rule,
    plan: Snapshot,
    revision: i64,
    source_title: String,
    target_title: String,
    digest: String,
}

async fn next(
    tx: &mut Tx<'_>,
    who: &Human,
    collection: Uuid,
    seat: Uuid,
    id: Uuid,
) -> Result<Next, Error> {
    let ctx = access(tx, who, collection, seat).await?;
    let rule:Rule=sqlx::query_as("SELECT * FROM knowledge_term_rules WHERE id=$1 AND collection_id=$2
        AND seat_id=$3 AND authorized_by=$4 AND ended_at IS NULL AND expires_at>clock_timestamp() FOR UPDATE")
        .bind(id).bind(collection).bind(seat).bind(who.id()).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    if rule.scope.rule.limit() <= 1
        || who.session != Some(rule.scope.sponsor.session_id)
        || fingerprint(who.id(), &rule.scope)? != rule.digest
    {
        return Err(Error::Denied);
    }
    let source: Uuid = sqlx::query_scalar(
        "SELECT citation_id FROM readable_passages
        WHERE principal_id=$1 AND object_id=$2 AND collection_id=$3 AND ordinal=0",
    )
    .bind(who.id())
    .bind(rule.scope.source_object)
    .bind(collection)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let evidence = readable(tx, who, &ctx.scope, source).await?;
    let (mut expected, _) = next_step(tx, &rule, &evidence).await?;
    // The approval, if confirmed, advances the seat policy exactly once.
    expected.seat.policy_revision -= 1;
    let target = readable(tx, who, &ctx.scope, expected.rule.target).await?;
    let plan = snapshot(tx, who, ctx, expected.rule.clone()).await?;
    if plan != expected {
        return Err(Error::Conflict(
            "check the current reference and supporting record",
        ));
    }
    let revision = book_revision(tx, seat, &rule, &plan).await?;
    let digest = hash(&("oe:term-use:v1", &rule.digest, &plan, revision))?;
    Ok(Next {
        rule,
        plan,
        revision,
        digest,
        source_title: evidence.title,
        target_title: target.title,
    })
}

async fn book_revision(
    tx: &mut Tx<'_>,
    seat: Uuid,
    rule: &Rule,
    plan: &Snapshot,
) -> Result<i64, Error> {
    let edition: Option<Edition> = sqlx::query_as(
        "SELECT * FROM seat_handbook_versions WHERE seat_id=$1
        ORDER BY revision DESC LIMIT 1",
    )
    .bind(seat)
    .fetch_optional(&mut **tx)
    .await?;
    let first = plan.target_revision == rule.scope.target_revision;
    if first
        && edition
            .as_ref()
            .is_none_or(|e| e.entries.is_empty() && e.sources.is_empty())
    {
        return Ok(edition.map_or(0, |e| e.revision));
    }
    let Some(old) = edition else {
        return Err(Error::Denied);
    };
    if first
        || old.approved_by != rule.authorized_by
        || old.role_digest != plan.seat.role_digest
        || !matches!(old.entries.as_slice(),[e] if e.title==plan.term && e.guidance==plan.before && e.section==Section::Term)
        || old.sources.len() != 1
        || old.interview_id.is_some()
        || old.from_study
    {
        return Err(Error::Conflict(
            "recurring refreshes need a dedicated handbook term",
        ));
    }
    sqlx::query(
        "SELECT 1 FROM knowledge_corrections WHERE routine_id=$1 AND handbook_id=$2
        AND state='published' AND (publication->>'revision')::bigint=$3",
    )
    .bind(rule.id)
    .bind(old.id)
    .bind(plan.target_revision)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(old.revision)
}

impl Store {
    pub async fn review_term_use(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        id: Uuid,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let view = next(&mut tx, who, collection, seat, id).await?;
        log(
            &mut tx,
            who.id(),
            None,
            "knowledge.term_use_reviewed",
            json!({"rule":id,"seat":seat}),
        )
        .await?;
        tx.commit().await?;
        Ok(
            json!({"digest":view.digest,"term":view.plan.term,"previous":view.plan.before,"next":view.plan.after,
            "target":view.target_title,"source":view.source_title,"evidence":view.plan.rule.evidence,
            "source_revision":view.plan.source_revision,"target_revision":view.plan.target_revision,
            "handbook_revision":view.revision}),
        )
    }

    pub async fn approve_term_use(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        id: Uuid,
        digest: &str,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let view = next(&mut tx, who, collection, seat, id).await?;
        if digest != view.digest {
            return Err(Error::Conflict("review this term again"));
        }
        let entry = handbook::Entry {
            section: Section::Term,
            title: view.plan.term,
            guidance: view.plan.after,
        };
        let revision = handbook::replace_reference_term(
            &mut tx,
            who,
            seat,
            view.revision,
            entry,
            view.plan.rule.evidence,
        )
        .await?;
        let more = try_refresh(&mut tx, &view.rule, who, seat, revision).await?;
        tx.commit().await?;
        Ok(
            json!({"handbook_revision":revision,"target_revision":view.plan.target_revision+1,"continuing":more}),
        )
    }
}
