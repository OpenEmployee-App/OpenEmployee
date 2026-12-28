use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reappointing_a_document_reviewer_during_inspection_needs_a_new_offer(pool: PgPool) {
    let doc = Document::new(pool).await;
    doc.offer().await;
    let hold = doc.f.pause_read().await;
    let replace = async {
        doc.f.waiting().await;
        for role in ["member", "reviewer"] {
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                doc.f
                    .core
                    .add_membership(&doc.f.admin, doc.f.employee.id(), doc.team, role),
            )
            .await
            .unwrap()
            .unwrap();
        }
        hold.commit().await.unwrap();
    };
    tokio::join!(doc.read(STALE), replace);
    doc.read(MISSING).await;
    doc.no_read().await;
    assert!(doc.f.core.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn changed_bytes_during_the_audit_wait_cannot_release_a_prepared_excerpt(pool: PgPool) {
    let doc = Document::new(pool.clone()).await;
    doc.offer().await;
    let path = doc.root.0.join(sha256(TEXT.as_bytes()));
    let hold = doc.f.pause_read().await;
    let replace = async {
        doc.f.waiting().await;
        let changed = TEXT.replace("413", "999");
        assert_eq!(changed.len(), TEXT.len());
        std::fs::write(&path, changed).unwrap();
        hold.commit().await.unwrap();
    };
    tokio::join!(doc.read(STALE), replace);
    doc.no_read().await;
    assert!(doc.f.core.claim_live().await.unwrap().is_none());

    // Only the exact, intact original can still consume the unexpired offer.
    std::fs::write(path, TEXT).unwrap();
    let body = doc.read(StatusCode::OK).await;
    assert_eq!(body["excerpt"], "client\ttotal\n[redacted]\t413\n");
    doc.read(MISSING).await;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT t.state='waiting' AND d.report IS NULL AND r.audience='draft'
         FROM tasks t JOIN document_reviews d ON d.task_id=t.id
         JOIN artifact_revisions r ON r.id=d.revision_id WHERE d.id=$1"
        )
        .bind(doc.review)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert!(doc.f.core.claim_live().await.unwrap().is_none());
}
