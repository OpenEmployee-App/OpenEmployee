use super::*;

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn upgrade_164_retires_an_existing_term_grant_before_another_approval(pool: sqlx::PgPool) {
    use sqlx::migrate::Migrator;
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version <= 164)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let f = Fixture::seed(Store { pool: pool.clone() }, Mode::Autonomous).await;
    let source = f
        .publish(document("Directory", "Oak Street", KnowledgeUse::Record), 0)
        .await;
    let target = f
        .publish(
            document("Reference", "Cedar Street", KnowledgeUse::Reference),
            0,
        )
        .await;
    let id = Uuid::new_v4();
    let expiry = Utc::now() + chrono::Duration::hours(1);
    let mut tx = pool.begin().await.unwrap();
    let scope = access(&mut tx, &f.admin, f.collection, f.seat)
        .await
        .unwrap()
        .scope;
    let snapshot = json!({
        "rule": {"id": id, "target": target, "evidence":source, "expires_at":expiry},
        "seat":scope,"term":"Dispatch desk","before":"Cedar Street","after":"Oak Street",
        "target_digest":readable(&mut tx, &f.admin, &scope,target).await.unwrap().digest,
        "evidence_digest":readable(&mut tx, &f.admin, &scope,source).await.unwrap().digest,
    });
    let digest = hash(&("oe:term-refresh:v1", f.admin.id(), &snapshot)).unwrap();
    sqlx::query("INSERT INTO knowledge_term_rules(id,seat_id,collection_id,authorized_by,scope,digest,expires_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7)")
        .bind(id).bind(f.seat).bind(f.collection).bind(f.admin.id()).bind(snapshot)
        .bind(digest).bind(expiry).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    crate::MIGRATOR.run(&pool).await.unwrap();
    f.handbook(source, "Oak Street", 0).await;
    let state = f
        .store
        .correction_desk(&f.admin, f.collection, f.seat, None, None)
        .await
        .unwrap();
    assert_eq!(state["term_rule"]["state"], "revoked");
    assert_eq!(state["items"], json!([]));
    assert_eq!(
        f.store
            .resolve_knowledge_hit(&f.admin, target)
            .await
            .unwrap()
            .excerpt,
        "Cedar Street"
    );
}

// Exercise the actual pre-147 row shape, not a fresh database with null fields.
#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn old_suggestions_need_fresh_sponsors_without_losing_the_original_edit(pool: sqlx::PgPool) {
    use sqlx::migrate::Migrator;
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 147)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let f = Fixture::seed(Store { pool: pool.clone() }, Mode::Supervised).await;
    let store = &f.store;
    let c = f.collection;
    let evidence = f
        .publish(document("Address", "Oak Street", KnowledgeUse::Record), 0)
        .await;
    let target = f
        .publish(
            document(
                "Instructions",
                "Call Cedar Street first.",
                KnowledgeUse::Procedure,
            ),
            0,
        )
        .await;
    f.handbook(evidence, "Oak Street", 0).await;
    let id = Uuid::new_v4();
    let proposal = Proposal {
        id,
        target,
        evidence,
        handbook_revision: 1,
        entry: 0,
        before: "Cedar Street".into(),
        after: "Oak Street".into(),
    };
    let mut tx = pool.begin().await.unwrap();
    let scope = access(&mut tx, &f.admin, c, f.seat).await.unwrap().scope;
    let old = proposals::validate(&mut tx, &f.admin, &scope, &proposal)
        .await
        .unwrap();
    proposals::save(&mut tx, f.admin.id(), &scope, &proposal, &old, None)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    crate::MIGRATOR.run(&pool).await.unwrap();
    assert!(
        store
            .review_correction(&f.admin, c, f.seat, id)
            .await
            .is_err()
    );
    let queue = store
        .correction_desk(&f.admin, c, f.seat, None, None)
        .await
        .unwrap();
    assert_eq!(queue["items"][0]["state"], "resubmit");
    assert_eq!(queue["items"][0]["target"], json!(target));
    let original: Value =
        sqlx::query_scalar("SELECT change FROM knowledge_corrections WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(original, json!(proposal));
    let id = Uuid::new_v4();
    store
        .propose_correction(&f.admin, c, f.seat, Proposal { id, ..proposal })
        .await
        .unwrap();
    let publish = |digest| {
        store.decide_correction(
            &f.admin,
            c,
            f.seat,
            id,
            Decision {
                digest,
                publish: true,
            },
        )
    };
    assert!(matches!(publish(old.digest).await, Err(Error::Conflict(_))));
    let open = || store.review_correction(&f.admin, c, f.seat, id);
    let first = open().await.unwrap();
    assert!(first["can_publish"].as_bool().unwrap());
    assert_eq!(first["review"], old.preview);
    let observer = store
        .review_correction(&f.operator, c, f.seat, id)
        .await
        .unwrap();
    assert_ne!(observer["digest"], first["digest"]);
    assert!(
        publish(observer["digest"].as_str().unwrap().to_owned())
            .await
            .is_err()
    );

    // A still-future but changed deadline invalidates the displayed review.
    sqlx::query(
        "UPDATE knowledge_corrections SET expires_at=expires_at-interval '1 hour' WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        publish(first["digest"].as_str().unwrap().to_owned())
            .await
            .is_err()
    );
    let fresh = open().await.unwrap();
    let receipt = publish(fresh["digest"].as_str().unwrap().to_owned())
        .await
        .unwrap();
    assert_eq!(receipt["publication"]["revision"], 2);
    assert!(store.resolve_knowledge_hit(&f.admin, target).await.is_err());
}
