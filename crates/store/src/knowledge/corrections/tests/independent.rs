use super::*;

struct Edit {
    f: Fixture,
    target: Uuid,
    evidence: Uuid,
    other: Human,
    temporary: Human,
}

impl Edit {
    async fn new(pool: sqlx::PgPool) -> Self {
        let f = Fixture::new(pool.clone(), Mode::Supervised).await;
        let s = &f.store;
        let id = s.add_employee(&f.admin, "Supervisor").await.unwrap().id;
        s.add_membership(&f.admin, id, f.team, "owner")
            .await
            .unwrap();
        let session = async |id| {
            s.authenticate(&s.employee_session(&f.admin, id).await.unwrap())
                .await
                .unwrap()
        };
        let other = session(id).await;
        sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id IN ($1,$2)")
            .bind(id)
            .bind(f.operator.id())
            .execute(&pool)
            .await
            .unwrap();
        let temporary = session(f.operator.id()).await;
        for (i, id) in [f.operator.id(), id].into_iter().enumerate() {
            s.set_collection_grant(
                &f.admin,
                f.collection,
                3 + i as i64,
                id,
                Some(CollectionGrant {
                    can_publish: true,
                    ..read(id)
                }),
            )
            .await
            .unwrap();
        }
        let target = f
            .publish(
                document(
                    "Guide",
                    "At 9:00, call Cedar Street first.",
                    KnowledgeUse::Procedure,
                ),
                0,
            )
            .await;
        let evidence = f
            .publish(document("Directory", "Oak Street", KnowledgeUse::Record), 0)
            .await;
        f.handbook(evidence, "Contact Oak Street.", 0).await;
        Self {
            f,
            target,
            evidence,
            other,
            temporary,
        }
    }

    async fn request(&self) -> Independent {
        let f = &self.f;
        let list = f
            .store
            .correction_reviewers(&f.admin, f.collection, f.seat, "super")
            .await
            .unwrap();
        let options = list["items"].as_array().unwrap();
        assert_eq!(options.len(), 2);
        let item = options
            .iter()
            .find(|item| item["id"] == json!(f.operator.id()))
            .unwrap();
        Independent {
            proposal: Proposal {
                id: Uuid::new_v4(),
                target: self.target,
                evidence: self.evidence,
                handbook_revision: 1,
                entry: 0,
                before: "Cedar Street".into(),
                after: "Oak Street".into(),
            },
            reviewer: f.operator.id(),
            selection: item["selection"].as_str().unwrap().to_owned(),
            expires_at: Utc::now() + chrono::Duration::minutes(15),
        }
    }
}

fn approval(row: &Value) -> Decision {
    Decision {
        digest: row["digest"].as_str().unwrap().into(),
        publish: true,
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn only_the_named_publisher_may_confirm_the_exact_compared_text(pool: sqlx::PgPool) {
    let edit = Edit::new(pool.clone()).await;
    let f = &edit.f;
    let s = &f.store;
    let c = f.collection;
    let submit = |request| s.propose_independent_correction(&f.admin, c, f.seat, request);
    let mut bad = edit.request().await;
    bad.reviewer = f.admin.id();
    assert!(submit(bad).await.is_err());
    let mut bad = edit.request().await;
    bad.reviewer = edit.other.id();
    assert!(submit(bad).await.is_err());
    let mut bad = edit.request().await;
    bad.expires_at = Utc::now() - chrono::Duration::minutes(1);
    assert!(submit(bad).await.is_err());
    let mut bad = edit.request().await;
    bad.expires_at = Utc::now() + chrono::Duration::days(8);
    assert!(submit(bad).await.is_err());
    let request = edit.request().await;
    let id = request.proposal.id;
    let expires = request.expires_at;
    let result = submit(request).await.unwrap();
    let mut repeat = edit.request().await;
    repeat.proposal.id = id;
    repeat.expires_at = expires;
    assert_eq!(submit(repeat).await.unwrap(), result);
    let mut changed = edit.request().await;
    changed.proposal.id = id;
    changed.expires_at = expires + chrono::Duration::seconds(1);
    assert!(submit(changed).await.is_err());
    let mut downgrade = edit.request().await.proposal;
    downgrade.id = id;
    assert!(
        s.propose_correction(&f.admin, c, f.seat, downgrade)
            .await
            .is_err()
    );
    let open = async |who: &Human| s.review_correction(who, c, f.seat, id).await;
    let publish = async |who: &Human, review: &Value| {
        s.decide_correction(who, c, f.seat, id, approval(review))
            .await
    };
    let sender = open(&f.admin).await.unwrap();
    assert_eq!(sender["can_publish"], false);
    assert_eq!(sender["can_dismiss"], true);
    assert!(publish(&f.admin, &sender).await.is_err());
    for outsider in [&edit.other, &edit.temporary] {
        assert!(open(outsider).await.is_err());
        assert!(publish(outsider, &sender).await.is_err());
    }
    let queue = s
        .correction_desk(&edit.other, c, f.seat, None, None)
        .await
        .unwrap();
    assert_eq!(queue["items"], json!([]));
    let view = open(&f.operator).await.unwrap();
    assert_eq!(view["can_publish"], true);
    assert_eq!(view["independent"]["assigned_to_me"], true);
    assert_eq!(
        view["review"]["change"],
        json!({"start":14,"before":"Cedar Street","after":"Oak Street"})
    );
    assert!(publish(&f.operator, &sender).await.is_err());
    let (a, b) = tokio::join!(publish(&f.operator, &view), publish(&f.operator, &view));
    let receipt = a.unwrap();
    assert_eq!(b.unwrap(), receipt);
    assert_eq!(receipt["publication"]["revision"], 2);
    let receipt: (Uuid, Uuid, Uuid) = sqlx::query_as(
        "SELECT proposed_by,decided_by,reviewer_id FROM knowledge_corrections WHERE id=$1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(receipt, (f.admin.id(), f.operator.id(), f.operator.id()));
    assert!(
        s.resolve_knowledge_hit(&f.operator, edit.target)
            .await
            .is_err()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn reappointments_and_revocations_do_not_revive_independent_reviews(pool: sqlx::PgPool) {
    let edit = Edit::new(pool.clone()).await;
    let f = &edit.f;
    let s = &f.store;
    let c = f.collection;
    let prepare = async || {
        let req = edit.request().await;
        let id = req.proposal.id;
        s.propose_independent_correction(&f.admin, c, f.seat, req)
            .await
            .unwrap();
        let row = s
            .review_correction(&f.operator, c, f.seat, id)
            .await
            .unwrap();
        (id, approval(&row))
    };
    let refuse = async |id, decision| {
        assert!(
            s.decide_correction(&f.operator, c, f.seat, id, decision)
                .await
                .is_err()
        );
        assert!(
            s.review_correction(&f.operator, c, f.seat, id)
                .await
                .is_err()
        );
    };
    let (id, decision) = prepare().await;
    s.add_membership(&f.admin, f.operator.id(), f.team, "member")
        .await
        .unwrap();
    s.add_membership(&f.admin, f.operator.id(), f.team, "owner")
        .await
        .unwrap();
    refuse(id, decision).await;
    let (id, decision) = prepare().await;
    sqlx::query("UPDATE knowledge_corrections SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(id).execute(&pool).await.unwrap();
    refuse(id, decision).await;
    let (id, decision) = prepare().await;
    sqlx::query(
        "INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,'{}',$1)",
    )
    .bind(f.admin.id())
    .execute(&pool)
    .await
    .unwrap();
    refuse(id, decision).await;
    let (id, decision) = prepare().await;
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(f.admin.session)
        .execute(&pool)
        .await
        .unwrap();
    refuse(id, decision).await;
    assert!(
        s.resolve_knowledge_hit(&f.operator, edit.target)
            .await
            .is_ok()
    );
}
