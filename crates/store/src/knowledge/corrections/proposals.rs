use super::*;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    pub id: Uuid,
    pub target: Uuid,
    pub handbook_revision: i64,
    pub entry: usize,
    pub evidence: Uuid,
    pub before: String,
    pub after: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub digest: String,
    pub publish: bool,
}

#[derive(FromRow)]
struct Saved {
    id: Uuid,
    handbook_id: Uuid,
    proposed_by: Uuid,
    expires_at: DateTime<Utc>,
    scope: Json<Scope>,
    change: Json<Proposal>,
    digest: String,
    state: String,
    decided_by: Option<Uuid>,
    reviewer_id: Option<Uuid>,
    review_binding: Option<String>,
    author_session: Option<Uuid>,
    publication: Option<Json<Publication>>,
    authority_binding: Option<Value>,
}

// The persisted proposal digest proves the edit, not that this publisher
// reviewed it. Reopening issues a comparison for this session and assignment.
async fn comparison(tx: &mut Tx<'_>, who: &Human, row: &Saved) -> Result<String, Error> {
    let assignment: Option<Uuid> = sqlx::query_scalar(
        "SELECT assignment_id FROM memberships
        WHERE principal_id=$1 AND team_id=$2 AND role='owner' FOR SHARE",
    )
    .bind(who.id())
    .bind(row.scope.team_id)
    .fetch_optional(&mut **tx)
    .await?;
    hash(&(
        "oe:correction-review:v3",
        row.id,
        &row.digest,
        row.proposed_by,
        row.reviewer_id,
        &row.review_binding,
        &row.authority_binding,
        row.expires_at,
        who.id(),
        who.session.ok_or(Error::Denied)?,
        assignment,
    ))
}

impl Saved {
    async fn reviewer(&self, tx: &mut Tx<'_>, who: &Human) -> Result<Value, Error> {
        let Some(reviewer) = self.reviewer_id else {
            return Ok(Value::Null);
        };
        if who.id() != self.proposed_by && who.id() != reviewer {
            return Err(Error::NotFound);
        }
        let author = Human {
            id: self.proposed_by,
            session: self.author_session,
        };
        let (author_name, name) = independent::check(
            tx,
            &self.scope,
            &author,
            reviewer,
            self.review_binding.as_deref().ok_or(Error::Denied)?,
            self.expires_at,
        )
        .await?;
        // Checking the author sets the transaction's reader context. Restore
        // the actual viewer before reading the comparison or its sources.
        crate::peer_delegation::authenticated(tx, who).await?;
        Ok(json!({"name":name,"author":author_name,"assigned_to_me":who.id()==reviewer}))
    }

    fn can_publish(&self, who: &Human, ctx: &Access) -> bool {
        ctx.publish
            && self
                .reviewer_id
                .is_none_or(|reviewer| reviewer == who.id() && reviewer != self.proposed_by)
    }
}

pub(super) struct Review {
    pub digest: String,
    pub handbook_id: Uuid,
    pub preview: Value,
    doc: KnowledgeDocument,
    object: Uuid,
    revision: i64,
}

pub(super) async fn validate(
    tx: &mut Tx<'_>,
    who: &Human,
    scope: &Scope,
    input: &Proposal,
) -> Result<Review, Error> {
    if input.id.is_nil()
        || input.before.trim().is_empty()
        || input.after.trim().is_empty()
        || input.before.len() > 4096
        || input.after.len() > 3200
        || input.before == input.after
        || input.before.contains('\0')
        || input.after.contains('\0')
    {
        return Err(Error::Invalid("correction text"));
    }
    let target = Target::load(tx, who, scope, input.target).await?;
    let old = &target.record().text;
    let before = input.before.as_str();
    let Some(start) = old
        .find(before)
        .filter(|&start| target.hit.excerpt.contains(before) && Some(start) == old.rfind(before))
    else {
        return Err(Error::Conflict(
            "select unambiguous text from the current passage",
        ));
    };
    let book = book(tx, who, scope).await?;
    let entry = book
        .edition
        .entries
        .get(input.entry)
        .ok_or(Error::Invalid("handbook entry"))?;
    if input.handbook_revision != book.edition.revision {
        return Err(Error::Conflict("handbook changed"));
    }
    let evidence = book
        .evidence
        .iter()
        .find(|h| h.citation_id == input.evidence)
        .ok_or(Error::Denied)?;
    current_support(evidence)?;
    if !eligible(entry.section)
        || !entry.guidance.contains(&input.after)
        || !evidence.excerpt.contains(&input.after)
        || book
            .evidence
            .iter()
            .any(|h| h.object_id == target.hit.object_id)
    {
        return Err(Error::Conflict(
            "use exact approved wording from independent handbook evidence",
        ));
    }
    let next = old.replacen(before, &input.after, 1);
    let preview = json!({
        "target":input.target,"title":target.hit.title,"locator":target.hit.locator,
        "external_id":target.hit.external_id,"source_revision":target.hit.source_revision,
        "revision":target.hit.revision,"previous":old,"proposed":next,
        "change":{"start":old[..start].chars().count(),"before":input.before,"after":input.after},
        "handbook_revision":book.edition.revision,"entry":entry,"approved_by":book.edition.approved_by,
        "evidence":{"citation_id":evidence.citation_id,"title":evidence.title,
          "locator":evidence.locator,"source_revision":evidence.source_revision,"excerpt":evidence.excerpt}
    });
    let mut doc = target.doc;
    doc.records[target.index].text = next;
    doc.source_revision = format!("oe-correction:{}", input.id);
    doc.validate()?;
    let digest = hash(&(
        "oe:correction:v1",
        scope,
        input,
        book.edition.id,
        &book.edition.sources.0,
        &target.hit.digest,
        &doc,
    ))?;
    Ok(Review {
        digest,
        handbook_id: book.edition.id,
        preview,
        doc,
        object: target.hit.object_id,
        revision: target.hit.revision,
    })
}

pub(super) async fn save(
    tx: &mut Tx<'_>,
    who: Uuid,
    scope: &Scope,
    input: &Proposal,
    review: &Review,
    routine: Option<Uuid>,
) -> Result<(), Error> {
    let inserted=sqlx::query("INSERT INTO knowledge_corrections(id,collection_id,seat_id,handbook_id,proposed_by,scope,change,digest,routine_id)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING")
        .bind(input.id).bind(scope.collection_id).bind(scope.seat_id).bind(review.handbook_id).bind(who)
        .bind(Json(scope)).bind(Json(input)).bind(&review.digest).bind(routine).execute(&mut **tx).await?;
    if inserted.rows_affected() != 1 {
        return Err(Error::Conflict("correction request ID already used"));
    }
    log(
        tx,
        who,
        None,
        "knowledge.correction_proposed",
        json!({"seat":scope.seat_id,"collection":scope.collection_id,
        "correction":input.id,"handbook":review.handbook_id,"digest":review.digest}),
    )
    .await
}

pub(super) async fn apply(
    tx: &mut Tx<'_>,
    publisher: Uuid,
    scope: &Scope,
    id: Uuid,
    review: Review,
) -> Result<Publication, Error> {
    let result = publish::editable(tx, scope.collection_id, review.revision, &review.doc).await?;
    if result.object_id != review.object
        || result.revision != review.revision + 1
        || result.digest != hash(&review.doc)?
    {
        return Err(Error::Conflict("correction publication mismatch"));
    }
    let projected: Vec<(String, String)> = sqlx::query_as(
        "SELECT locator,content FROM knowledge_passages
        WHERE object_id=$1 AND revision=$2 ORDER BY ordinal",
    )
    .bind(result.object_id)
    .bind(result.revision)
    .fetch_all(&mut **tx)
    .await?;
    let expected = review.doc.records.iter().flat_map(|r| {
        publish::passages(r)
            .into_iter()
            .map(move |s| (r.locator.as_str(), s))
    });
    if !expected.eq(projected.iter().map(|(k, s)| (k.as_str(), s.as_str()))) {
        return Err(Error::Conflict("published passage verification failed"));
    }
    sqlx::query("UPDATE knowledge_corrections d SET state='published',decided_by=$2,publication=$3,decided_at=clock_timestamp()
        WHERE id=$1 AND state='pending' AND expires_at>clock_timestamp() AND digest=$4 AND
        CASE WHEN d.routine_id IS NULL THEN d.authority_binding=correction_authority(d.proposed_by,d.handbook_id)
        ELSE EXISTS(SELECT FROM knowledge_term_rules r WHERE r.id=d.routine_id AND r.ended_at IS NULL
          AND r.authorized_by=$2 AND r.expires_at>clock_timestamp()) END RETURNING id")
        .bind(id).bind(publisher).bind(Json(&result)).bind(&review.digest).fetch_optional(&mut **tx).await?
        .ok_or(Error::Conflict("pending correction changed"))?;
    log(tx,publisher,None,"knowledge.correction_published",json!({"seat":scope.seat_id,"collection":scope.collection_id,
        "correction":id,"object":result.object_id,"revision":result.revision,"digest":result.digest})).await?;
    Ok(result)
}

// A locked appointment cannot be replaced, but a grant or deadline can
// expire while the document, its publication receipt or the journal waits.
pub(super) async fn check_receipt(
    tx: &mut Tx<'_>,
    publisher: &Human,
    scope: &Scope,
    id: Uuid,
) -> Result<(), Error> {
    publish::writer(tx, publisher, scope.collection_id).await?;
    let approved = book(tx, publisher, scope).await?;
    sqlx::query(
        "SELECT 1 FROM knowledge_corrections d
         JOIN knowledge_members m ON m.collection_id=d.collection_id AND m.principal_id=d.proposed_by
         WHERE d.id=$1 AND d.state='published' AND d.handbook_id=$2 AND d.decided_by=$3
           AND d.expires_at>clock_timestamp() AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
           AND (d.routine_id IS NULL OR EXISTS (SELECT FROM knowledge_term_rules r
              WHERE r.id=d.routine_id AND r.expires_at>clock_timestamp()))",
    )
    .bind(id)
    .bind(approved.edition.id)
    .bind(publisher.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(())
}

async fn load(tx: &mut Tx<'_>, scope: &Scope, id: Uuid) -> Result<Saved, Error> {
    sqlx::query_as("SELECT * FROM knowledge_corrections WHERE id=$1 AND seat_id=$2 AND collection_id=$3 FOR UPDATE")
        .bind(id).bind(scope.seat_id).bind(scope.collection_id).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)
}

async fn recheck(
    tx: &mut Tx<'_>,
    who: &Human,
    scope: &Scope,
    old: &Saved,
) -> Result<Review, Error> {
    if old.scope.0 != *scope || old.state != "pending" || old.expires_at <= Utc::now() {
        return Err(Error::Conflict("correction is no longer current"));
    }
    manager(tx, old.proposed_by, scope.team_id).await?;
    sqlx::query(
        "SELECT 1 FROM knowledge_members WHERE principal_id=$1 AND collection_id=$2
        AND (expires_at IS NULL OR expires_at>clock_timestamp()) FOR SHARE",
    )
    .bind(old.proposed_by)
    .bind(scope.collection_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let review = validate(tx, who, scope, &old.change).await?;
    // validate() locks the current handbook approver's appointment. The
    // proposal author was locked above. Compare both with the original pair.
    let authority: Option<Value> = sqlx::query_scalar("SELECT correction_authority($1,$2)")
        .bind(old.proposed_by)
        .bind(old.handbook_id)
        .fetch_one(&mut **tx)
        .await?;
    if authority.is_none() || authority != old.authority_binding {
        return Err(Error::Conflict(
            "The original appointments changed. Start a new suggestion.",
        ));
    }
    if review.digest != old.digest || review.handbook_id != old.handbook_id {
        return Err(Error::Conflict("correction changed"));
    }
    Ok(review)
}

impl Store {
    pub async fn correction_desk(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        target: Option<Uuid>,
        before: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let Access {
            scope,
            publish,
            owner,
            collection_owner,
        } = access(&mut tx, who, collection, seat).await?;
        let mut result =
            json!({"can_publish":publish,"can_authorize":owner&&scope.mode=="autonomous"});
        if let Some(citation) = target {
            if collection_owner && publish {
                match crate::peer_delegation::authenticated(&mut tx, who).await {
                    Ok(()) => result["can_assign_reviewer"] = json!(true),
                    Err(Error::Denied) => result["can_assign_reviewer"] = json!(false),
                    Err(e) => return Err(e),
                }
            }
            let target = Target::load(&mut tx, who, &scope, citation).await?;
            result["target"] = json!({"citation_id":citation,"title":target.hit.title,"locator":target.hit.locator,
                "revision":target.hit.revision,"authority":target.hit.authority,"text":target.hit.excerpt});
        }
        match book(&mut tx, who, &scope).await {
            Ok(b) => {
                let entries:Vec<_>=b.edition.entries.iter().enumerate().filter(|(_,e)|eligible(e.section))
                    .map(|(i,e)|json!({"index":i,"title":e.title,"guidance":e.guidance,"section":e.section})).collect();
                let refs:Vec<_>=b.evidence.iter().filter(|h|Some(h.citation_id)!=target)
                    .map(|h|json!({"citation_id":h.citation_id,"title":h.title,"locator":h.locator,"excerpt":h.excerpt,
                        "source_revision":h.source_revision})).collect();
                result["handbook"] =
                    json!({"revision":b.edition.revision,"entries":entries,"evidence":refs});
            }
            Err(Error::Denied | Error::Conflict(_)) => (),
            Err(e) => return Err(e),
        }
        let mut items:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('id',d.id,'state',
            CASE WHEN d.state='pending' AND d.expires_at<=clock_timestamp() THEN 'expired'
                 WHEN d.state='pending' AND p.citation_id IS NULL THEN 'stale'
                 WHEN d.state='pending' AND (d.authority_binding IS NULL OR
                    d.authority_binding IS DISTINCT FROM correction_authority(d.proposed_by,d.handbook_id))
                    THEN 'resubmit' ELSE d.state END,
            'target',p.citation_id,
            'created_at',d.created_at,'expires_at',d.expires_at,'publication',d.publication,
            'routine',d.routine_id IS NOT NULL,'title',p.title,'locator',p.locator,
            'independent', d.reviewer_id IS NOT NULL,'assigned_to_me',d.reviewer_id=$4)
            FROM knowledge_corrections d LEFT JOIN readable_passages p
              ON p.citation_id=(d.change->>'target')::uuid AND p.principal_id=$4 AND p.collection_id=$2
            WHERE d.seat_id=$1 AND d.collection_id=$2 AND d.scope=$3
              AND (d.reviewer_id IS NULL OR $4 IN (d.reviewer_id,d.proposed_by))
              AND ($5::uuid IS NULL OR (d.created_at,d.id)<(SELECT created_at,id FROM knowledge_corrections
                WHERE id=$5 AND seat_id=$1 AND collection_id=$2 AND scope=$3
                AND (reviewer_id IS NULL OR $4 IN (reviewer_id,proposed_by))))
            ORDER BY d.created_at DESC,d.id DESC LIMIT 51")
            .bind(seat).bind(collection).bind(Json(&scope)).bind(who.id()).bind(before).fetch_all(&mut *tx).await?;
        if items.len() > 50 {
            items.truncate(50);
            result["next_before"] = items[49]["id"].clone();
        }
        result["items"] = json!(items);
        let rule: Option<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',id,
            'state',CASE WHEN outcome IS NOT NULL THEN outcome WHEN expires_at<=clock_timestamp()
            THEN 'expired' ELSE 'authorized' END,'expires_at',expires_at,'ended_at',ended_at,
            'max_publications',coalesce((r.scope->'rule'->>'max_publications')::int,1),
            'published',(SELECT count(*) FROM knowledge_corrections d WHERE d.routine_id=r.id AND d.state='published'))
            FROM knowledge_term_rules r WHERE seat_id=$1 AND collection_id=$2
            ORDER BY created_at DESC,id DESC LIMIT 1",
        )
        .bind(seat)
        .bind(collection)
        .fetch_optional(&mut *tx)
        .await?;
        result["term_rule"] = json!(rule);
        log(
            &mut tx,
            who.id(),
            None,
            "knowledge.corrections_inspected",
            json!({"seat":seat,"collection":collection}),
        )
        .await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn propose_correction(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        input: Proposal,
    ) -> Result<Value, Error> {
        self.propose_with_review(who, collection, seat, input, None)
            .await
    }

    pub async fn propose_independent_correction(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        request: Independent,
    ) -> Result<Value, Error> {
        let Independent {
            proposal,
            reviewer,
            selection,
            expires_at,
        } = request;
        self.propose_with_review(
            who,
            collection,
            seat,
            proposal,
            Some((reviewer, selection, expires_at)),
        )
        .await
    }

    async fn propose_with_review(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        input: Proposal,
        assigned: Option<(Uuid, String, DateTime<Utc>)>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = access(&mut tx, who, collection, seat).await?;
        let existing =
            sqlx::query_scalar::<_, Uuid>("SELECT id FROM knowledge_corrections WHERE id=$1")
                .bind(input.id)
                .fetch_optional(&mut *tx)
                .await?;
        if existing.is_some() {
            let old = load(&mut tx, &ctx.scope, input.id).await?;
            let same_rule = match &assigned {
                Some((id, binding, expiry)) => {
                    old.reviewer_id == Some(*id)
                        && old.review_binding.as_ref() == Some(binding)
                        && old.author_session == who.session
                        && old.expires_at.timestamp_micros() == expiry.timestamp_micros()
                }
                None => old.reviewer_id.is_none(),
            };
            if !same_rule
                || old.proposed_by != who.id()
                || old.change.0 != input
                || old.scope.0 != ctx.scope
            {
                return Err(Error::Conflict("correction request ID already used"));
            }
            return Ok(json!({"id":old.id,"state":old.state}));
        }
        let review = validate(&mut tx, who, &ctx.scope, &input).await?;
        save(&mut tx, who.id(), &ctx.scope, &input, &review, None).await?;
        sqlx::query("UPDATE knowledge_corrections SET authority_binding=correction_authority(proposed_by,handbook_id)
                     WHERE id=$1 AND correction_authority(proposed_by,handbook_id) IS NOT NULL RETURNING id")
            .bind(input.id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        if let Some((reviewer, selection, expires)) = assigned {
            independent::check(&mut tx, &ctx.scope, who, reviewer, &selection, expires).await?;
            sqlx::query(
                "UPDATE knowledge_corrections SET reviewer_id=$2,review_binding=$3,author_session=$4,expires_at=$5
                 WHERE id=$1 AND $5>clock_timestamp() AND $5<=expires_at RETURNING id"
            ).bind(input.id).bind(reviewer).bind(&selection).bind(who.session).bind(expires)
             .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("Choose a future deadline within seven days."))?;
            log(
                &mut tx,
                who.id(),
                None,
                "knowledge.correction_assigned",
                json!({"correction":input.id,"reviewer":reviewer,"expires_at":expires}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(json!({"id":input.id,"state":"pending"}))
    }

    pub async fn review_correction(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        id: Uuid,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = access(&mut tx, who, collection, seat).await?;
        let old = load(&mut tx, &ctx.scope, id).await?;
        let reviewer = old.reviewer(&mut tx, who).await?;
        let review = recheck(&mut tx, who, &ctx.scope, &old).await?;
        let digest = comparison(&mut tx, who, &old).await?;
        log(
            &mut tx,
            who.id(),
            None,
            "knowledge.correction_inspected",
            json!({"seat":seat,"collection":collection,"correction":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(
            json!({"id":id,"proposed_by":old.proposed_by,"digest":digest,"expires_at":old.expires_at,
            "review":review.preview,"independent":reviewer,
            "can_publish":old.can_publish(who,&ctx),"can_dismiss":old.can_publish(who,&ctx) || who.id()==old.proposed_by}),
        )
    }

    pub async fn decide_correction(
        &self,
        who: &Human,
        collection: Uuid,
        seat: Uuid,
        id: Uuid,
        input: Decision,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let ctx = access(&mut tx, who, collection, seat).await?;
        let old = load(&mut tx, &ctx.scope, id).await?;
        if !(old.can_publish(who, &ctx) || (!input.publish && old.proposed_by == who.id())) {
            return Err(Error::Denied);
        }
        old.reviewer(&mut tx, who).await?;
        if ctx.scope != old.scope.0
            || input.digest != comparison(&mut tx, who, &old).await?
            || old.decided_by.is_some_and(|actor| actor != who.id())
        {
            return Err(Error::Conflict("review the current correction"));
        }
        if input.publish && old.state == "published" {
            return Ok(json!({"state":"published","publication":old.publication}));
        }
        if !input.publish && old.state == "dismissed" {
            return Ok(json!({"state":"dismissed"}));
        }
        let review = recheck(&mut tx, who, &ctx.scope, &old).await?;
        let result = if input.publish {
            if !at_checkpoint(&mut tx, seat).await? {
                return Err(Error::Conflict("wait for a safe worker checkpoint"));
            }
            publish::writer(&mut tx, who, collection).await?;
            old.reviewer(&mut tx, who).await?;
            let receipt = apply(&mut tx, who.id(), &ctx.scope, id, review).await?;
            old.reviewer(&mut tx, who).await?;
            check_receipt(&mut tx, who, &ctx.scope, id).await?;
            json!({"state":"published","publication":receipt})
        } else {
            sqlx::query("UPDATE knowledge_corrections SET state='dismissed',decided_by=$2,decided_at=clock_timestamp() WHERE id=$1")
                .bind(id).bind(who.id()).execute(&mut *tx).await?;
            log(
                &mut tx,
                who.id(),
                None,
                "knowledge.correction_dismissed",
                json!({"seat":seat,"collection":collection,"correction":id}),
            )
            .await?;
            json!({"state":"dismissed"})
        };
        tx.commit().await?;
        Ok(result)
    }
}
