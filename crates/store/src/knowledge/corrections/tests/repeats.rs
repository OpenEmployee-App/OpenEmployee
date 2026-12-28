use super::*;

struct Refresh {
    f: Fixture,
    rule: TermRule,
}

impl Refresh {
    async fn authorized(pool: sqlx::PgPool, limit: u8) -> Self {
        let f = Fixture::new(pool, Mode::Autonomous).await;
        let evidence = f
            .publish(document("Directory", "Oak Street", KnowledgeUse::Record), 0)
            .await;
        let target = f
            .publish(
                document("Location", "Cedar Street", KnowledgeUse::Reference),
                0,
            )
            .await;
        let rule = TermRule {
            id: Uuid::new_v4(),
            target,
            evidence,
            expires_at: Utc::now() + chrono::Duration::hours(1),
            max_publications: Some(limit),
        };
        let preview = async |rule| {
            f.store
                .preview_term_rule(&f.admin, f.collection, f.seat, rule)
                .await
        };
        for n in [0, 6] {
            assert!(
                preview(TermRule {
                    max_publications: Some(n),
                    ..rule.clone()
                })
                .await
                .is_err()
            );
        }
        let check = preview(rule.clone()).await.unwrap();
        let authorize = async |rule| {
            f.store
                .authorize_term_rule(
                    &f.admin,
                    f.collection,
                    f.seat,
                    Authorize {
                        rule,
                        digest: check["digest"].as_str().unwrap().to_owned(),
                    },
                )
                .await
        };
        assert!(
            authorize(TermRule {
                max_publications: None,
                ..rule.clone()
            })
            .await
            .is_err()
        );
        authorize(rule.clone()).await.unwrap();
        Self { f, rule }
    }

    async fn source(&self, number: i64, value: &str) -> Uuid {
        let mut doc = document("Directory", value, KnowledgeUse::Record);
        doc.source_revision = format!("v{number}");
        self.f.publish(doc, number - 1).await
    }

    async fn status(&self, state: &str, count: i64) {
        let f = &self.f;
        let desk = f
            .store
            .correction_desk(&f.admin, f.collection, f.seat, None, None)
            .await
            .unwrap();
        assert_eq!(desk["term_rule"]["state"], state);
        assert_eq!(
            desk["term_rule"]["max_publications"],
            self.rule.max_publications.unwrap()
        );
        assert_eq!(desk["term_rule"]["published"], count);
    }

    async fn review(&self) -> Result<Value, Error> {
        let f = &self.f;
        f.store
            .review_term_use(&f.admin, f.collection, f.seat, self.rule.id)
            .await
    }
    async fn confirm(&self, view: &Value) -> Result<Value, Error> {
        let f = &self.f;
        f.store
            .approve_term_use(
                &f.admin,
                f.collection,
                f.seat,
                self.rule.id,
                view["digest"].as_str().unwrap(),
            )
            .await
    }
    async fn apply(&self) {
        let view = self.review().await.unwrap();
        self.confirm(&view).await.unwrap();
    }

    async fn location(&self) -> (Uuid, i64, String) {
        sqlx::query_as(
            "SELECT p.id,p.revision,p.content FROM knowledge_passages p
            JOIN knowledge_objects o ON o.id=p.object_id AND o.revision=p.revision
            WHERE o.collection_id=$1 AND o.external_id='Location'",
        )
        .bind(self.f.collection)
        .fetch_one(self.f.store.postgres())
        .await
        .unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn lost_worker_access_rolls_back_the_term_and_publication(pool: sqlx::PgPool) {
    let r = Refresh::authorized(pool.clone(), 2).await;
    let view = r.review().await.unwrap();
    expire_worker_during_publication(&pool).await;
    let result = r.confirm(&view).await;
    assert!(
        matches!(result, Err(Error::Denied | Error::Conflict(_))),
        "{result:?}"
    );
    r.status("authorized", 0).await;
    assert_eq!(
        r.location().await,
        (r.rule.target, 1, "Cedar Street".into())
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM seat_handbook_versions WHERE seat_id=$1"
        )
        .bind(r.f.seat)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn repeat_is_bounded_by_receipts_and_every_use_needs_new_evidence(pool: sqlx::PgPool) {
    let r = Refresh::authorized(pool, 3).await;
    let f = &r.f;
    let mut old = r.rule.target;
    r.status("authorized", 0).await;
    for (n, value) in [(1, "Oak Street"), (2, "Cedar Street"), (3, "Oak Street")] {
        let evidence = if n == 1 {
            r.rule.evidence
        } else {
            r.source(n, value).await
        };
        let view = r.review().await.unwrap();
        assert_eq!(view["evidence"], json!(evidence));
        assert_eq!(view["next"], value);
        let receipt = r.confirm(&view).await.unwrap();
        assert_eq!(receipt["handbook_revision"], n);
        assert_eq!(receipt["continuing"], n != 3);
        assert!(r.confirm(&view).await.is_err());
        r.status(if n == 3 { "applied" } else { "authorized" }, n)
            .await;
        let (id, revision, body) = r.location().await;
        assert_ne!(id, old);
        assert_eq!(revision, n + 1);
        assert_eq!(body, value);
        assert!(f.store.resolve_knowledge_hit(&f.admin, old).await.is_err());
        old = id;
    }
    r.source(4, "Cedar Street").await;
    assert!(r.review().await.is_err());
    r.status("applied", 3).await;
    assert_eq!(r.location().await, (old, 4, "Oak Street".into()));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_competing_revision_ends_repeat_even_if_the_text_is_unchanged(pool: sqlx::PgPool) {
    let r = Refresh::authorized(pool, 2).await;
    let f = &r.f;
    r.apply().await;
    r.source(2, "Cedar Street").await;
    let stale = r.review().await.unwrap();
    let mut doc = document("Location", "Oak Street", KnowledgeUse::Reference);
    doc.source_revision = "outside-change".into();
    let replacement = f.publish(doc, 2).await;
    assert!(r.confirm(&stale).await.is_err());
    assert!(r.review().await.is_err());
    r.status("authorized", 1).await;
    assert_eq!(r.location().await, (replacement, 3, "Oak Street".into()));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn another_manager_cannot_use_the_sponsors_repeat_approval(pool: sqlx::PgPool) {
    let r = Refresh::authorized(pool, 2).await;
    let view = r.review().await.unwrap();
    let f = &r.f;
    assert!(
        f.store
            .approve_term_use(
                &f.operator,
                f.collection,
                f.seat,
                r.rule.id,
                view["digest"].as_str().unwrap()
            )
            .await
            .is_err()
    );
    r.f.handbook(r.rule.evidence, "Oak Street", 0).await;
    r.status("skipped", 0).await;
    assert_eq!(
        r.location().await,
        (r.rule.target, 1, "Cedar Street".into())
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn new_wording_cannot_expand_the_two_approved_values(pool: sqlx::PgPool) {
    let r = Refresh::authorized(pool, 2).await;
    r.apply().await;
    r.source(2, "Pine Street").await;
    assert!(r.review().await.is_err());
    r.source(3, "Cedar Street").await;
    assert!(r.review().await.is_err());
    r.status("authorized", 1).await;
    assert_eq!(r.location().await.2, "Oak Street");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn withdrawal_after_first_use_does_not_remove_the_prior_receipt(pool: sqlx::PgPool) {
    let r = Refresh::authorized(pool, 2).await;
    let f = &r.f;
    r.apply().await;
    r.source(2, "Cedar Street").await;
    let stale = r.review().await.unwrap();
    r.status("authorized", 1).await;
    f.store
        .revoke_term_rule(&f.admin, f.collection, f.seat, r.rule.id)
        .await
        .unwrap();
    assert!(r.confirm(&stale).await.is_err());
    r.status("revoked", 1).await;
    assert_eq!(r.location().await.2, "Oak Street");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn expiry_after_first_use_does_not_publish_another_change(pool: sqlx::PgPool) {
    let r = Refresh::authorized(pool.clone(), 2).await;
    r.apply().await;
    r.source(2, "Cedar Street").await;
    let stale = r.review().await.unwrap();
    sqlx::query("UPDATE knowledge_term_rules SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
        .bind(r.rule.id).execute(&pool).await.unwrap();
    r.status("expired", 1).await;
    assert!(r.confirm(&stale).await.is_err());
    r.status("expired", 1).await;
    assert_eq!(r.location().await.2, "Oak Street");
}
