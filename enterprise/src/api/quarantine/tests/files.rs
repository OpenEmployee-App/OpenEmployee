use super::*;
use openemployee_store::{DocumentRequest, Draft};
use std::path::PathBuf;

mod late;

struct Private(PathBuf);
impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const TEXT: &str = "client,total\nPRIVATE-NUMBER,413\n";
const SAVED: StatusCode = StatusCode::NO_CONTENT;
struct Document {
    f: Fixture,
    root: Private,
    task: Uuid,
    review: Uuid,
    file: Uuid,
    case: String,
    team: Uuid,
}

impl Document {
    async fn new(pool: PgPool) -> Self {
        Self::with_rules(
            pool,
            vec![SourceRule {
                source: "artifact.document".into(),
                ..rule("PRIVATE-NUMBER")
            }],
        )
        .await
    }
    async fn with_rules(pool: PgPool, rules: Vec<SourceRule>) -> Self {
        let folder = std::env::temp_dir().join(format!("oe-file-read-{}", Uuid::new_v4()));
        let reader = openemployee::DocumentReader::open(&folder).unwrap();
        let root = Private(folder);
        let f = Fixture::configured(pool, &["document.read"], Some(reader)).await;
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(f.seat)
            .fetch_one(&f.pool)
            .await
            .unwrap();
        f.core
            .add_membership(&f.admin, f.employee.id(), team, "reviewer")
            .await
            .unwrap();
        f.core
            .set_source_rules(
                &f.admin,
                f.seat,
                UpdateSources {
                    expected_revision: 1,
                    rules,
                },
            )
            .await
            .unwrap();
        let task = f
            .core
            .submit(
                &f.employee,
                f.seat,
                "PRIVATE-TITLE",
                json!({"request":"Check line items."}),
                "file",
            )
            .await
            .unwrap()
            .id;
        let hash = sha256(TEXT.as_bytes());
        std::fs::write(root.0.join(&hash), TEXT).unwrap();
        let file = f
            .core
            .save_artifact(
                &f.admin,
                Draft {
                    task,
                    label: "PRIVATE-TITLE.csv".into(),
                    prior: None,
                    days: 1,
                },
                &hash,
                TEXT.len() as i64,
            )
            .await
            .unwrap()
            .id;
        let review = f
            .core
            .request_document_review(
                &f.admin,
                task,
                DocumentRequest {
                    revision: 1,
                    revision_id: file,
                    minutes: 5,
                    question: "PRIVATE question".into(),
                    specialist_id: None,
                },
            )
            .await
            .unwrap();
        let job = f.core.claim_live().await.unwrap().unwrap();
        let access = f.core.document_access(&job).await.unwrap().unwrap();
        let plan = f.core.plan_live(&job).await.unwrap();
        assert!(matches!(
            f.core
                .document_prompt(
                    &job,
                    &access,
                    plan.model.id,
                    "client\ttotal\nPRIVATE-NUMBER\t413\n".into()
                )
                .await,
            Err(Error::Denied)
        ));
        f.core.hold(&job, "blocked").await.unwrap();
        let rows = f.call(&f.token, "quarantine", None, StatusCode::OK).await;
        assert_eq!(rows["items"][0]["source"], "file");
        assert!(!rows.to_string().contains("PRIVATE") && !rows.to_string().contains(&hash));
        let case = rows["items"][0]["id"].as_str().unwrap().to_string();
        Self {
            f,
            root,
            task,
            review,
            file,
            case,
            team,
        }
    }
    fn path(&self, action: &str) -> String {
        format!("quarantine/file/{}/{action}", self.case)
    }
    async fn offer(&self) {
        self.f
            .call(
                &self.f.token,
                &self.path("decision"),
                Some(
                    json!({"action":"offer_read","minutes":30,"reviewer_id":self.f.employee.id()}),
                ),
                SAVED,
            )
            .await;
    }
    async fn read(&self, status: StatusCode) -> Value {
        self.f
            .call(&self.f.author, &self.path("read"), Some(json!({})), status)
            .await
    }
    async fn no_read(&self) {
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT NOT EXISTS(SELECT FROM history WHERE event='quarantine.file_read')
             AND NOT EXISTS(SELECT FROM oe_audit_evidence WHERE event='quarantine.file_read')
             AND NOT EXISTS(SELECT FROM oe_blocked_documents WHERE released_at IS NOT NULL)"
            )
            .fetch_one(&self.f.pool)
            .await
            .unwrap()
        );
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn overlapping_document_rules_do_not_expose_part_of_a_blocked_cell(pool: PgPool) {
    let doc = Document::with_rules(
        pool,
        vec![
            redact_part("artifact.document", "NUMBER"),
            SourceRule {
                source: "artifact.document".into(),
                ..rule("PRIVATE-NUMBER")
            },
        ],
    )
    .await;
    doc.offer().await;
    let result = doc.read(StatusCode::OK).await;
    assert_eq!(result["excerpt"], "client\ttotal\n[redacted]\t413\n");
    doc.read(MISSING).await;
    assert!(doc.f.core.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_reviewer_reads_only_the_reserved_masked_revision_once(pool: PgPool) {
    let doc = Document::new(pool.clone()).await;
    let f = &doc.f;
    let candidates = f
        .call(&f.token, &doc.path("reviewers"), None, StatusCode::OK)
        .await;
    assert_eq!(candidates["items"].as_array().unwrap().len(), 1);
    doc.offer().await;
    install(&pool).await.unwrap();
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT q.expires_at=d.expires_at AND q.expires_at<r.expires_at FROM oe_blocked_documents q
         JOIN document_reviews d ON q.review_id=d.id JOIN artifact_revisions r ON r.id=q.revision_id"
    ).fetch_one(&pool).await.unwrap());
    f.call(&f.other, &doc.path("read"), Some(json!({})), MISSING)
        .await;
    f.call(
        &f.token,
        &doc.path("read"),
        Some(json!({})),
        StatusCode::FORBIDDEN,
    )
    .await;
    let later = b"later content";
    let hash = sha256(later);
    std::fs::write(doc.root.0.join(&hash), later).unwrap();
    let replacement = f
        .core
        .save_artifact(
            &f.admin,
            Draft {
                task: doc.task,
                label: "PRIVATE-TITLE.csv".into(),
                prior: Some(doc.file),
                days: 1,
            },
            &hash,
            later.len() as i64,
        )
        .await
        .unwrap();
    assert_ne!(replacement.id, doc.file);
    let body = doc.read(StatusCode::OK).await;
    assert_eq!(body["excerpt"], "client\ttotal\n[redacted]\t413\n");
    assert_eq!(body.as_object().unwrap().len(), 3);
    doc.read(MISSING).await;
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT t.state='waiting' AND t.revision=2 AND d.report IS NULL AND d.revoked_at IS NULL
          AND NOT EXISTS(SELECT FROM proposals WHERE task_id=t.id)
          AND NOT EXISTS(SELECT FROM history WHERE event='document.review_dispatched')
         FROM tasks t JOIN document_reviews d ON d.task_id=t.id WHERE d.id=$1"
    ).bind(doc.review).fetch_one(&pool).await.unwrap());
    assert!(f.core.claim_live().await.unwrap().is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn corrupted_bytes_or_reappointed_team_members_never_open_the_file(pool: PgPool) {
    let doc = Document::new(pool.clone()).await;
    let f = &doc.f;
    doc.offer().await;
    let path = doc.root.0.join(sha256(TEXT.as_bytes()));
    std::fs::write(&path, vec![b'A'; TEXT.len()]).unwrap();
    doc.read(STALE).await;
    doc.no_read().await;
    std::fs::write(&path, TEXT).unwrap();
    for role in ["member", "reviewer"] {
        f.core
            .add_membership(&f.admin, f.employee.id(), doc.team, role)
            .await
            .unwrap();
    }
    doc.read(MISSING).await;
    doc.no_read().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_owner_can_withdraw_while_the_reader_is_waiting_at_the_audit_insert(pool: PgPool) {
    let doc = Document::new(pool.clone()).await;
    let f = &doc.f;
    let before = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    doc.offer().await;
    let hold = f.pause_read().await;
    let cancel = async {
        f.waiting().await;
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            f.call(&f.token, &doc.path("withdraw"), Some(json!({})), SAVED),
        )
        .await
        .unwrap();
        hold.commit().await.unwrap();
    };
    tokio::join!(doc.read(STALE), cancel);
    doc.no_read().await;
    let expected = [
        (f.admin.id(), Some(doc.task), "quarantine.file_read_offered"),
        (f.admin.id(), None, "quarantine.file_read_withdrawn"),
    ];
    crate::delivery::tests::check_posture_receipts(
        &pool,
        before,
        &expected,
        "quarantine.file_read_offered",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn file_retention_is_authoritative_even_if_the_projected_text_is_ready(pool: PgPool) {
    let doc = Document::new(pool.clone()).await;
    doc.offer().await;
    let hold = doc.f.pause_read().await;
    let expire = async {
        doc.f.waiting().await;
        sqlx::query("UPDATE artifact_revisions SET expires_at=clock_timestamp() WHERE id=$1")
            .bind(doc.file)
            .execute(&pool)
            .await
            .unwrap();
        hold.commit().await.unwrap();
    };
    tokio::join!(doc.read(STALE), expire);
    doc.no_read().await;
    doc.read(MISSING).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_revoked_document_review_cannot_authorize_a_masked_copy(pool: PgPool) {
    let doc = Document::new(pool).await;
    doc.offer().await;
    doc.f
        .core
        .revoke_document_review(&doc.f.admin, doc.task, doc.review)
        .await
        .unwrap();
    doc.read(MISSING).await;
    doc.no_read().await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn concurrent_document_reads_release_one_excerpt_and_one_audit_receipt(pool: PgPool) {
    let doc = Document::new(pool.clone()).await;
    let f = &doc.f;
    let before = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    doc.offer().await;
    let open = || {
        f.client
            .post(format!("{}/{}", f.url, doc.path("read")))
            .bearer_auth(&f.author)
            .json(&json!({}))
            .send()
    };
    // The first reader has staged its task event (including a task FK lock).
    // The second must get as far as the same ordered journal without
    // monopolizing the seat while waiting for that task.
    let hold = f.pause_read().await;
    let next_reader = async {
        f.waiting().await;
        let resume = async {
            let at_journal = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                loop {
                    if let Some(journal) = sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS(SELECT FROM pg_locks head WHERE head.pid=b.pid
                             AND head.relation='task_event_heads'::regclass
                             AND head.mode='RowExclusiveLock' AND head.granted)
                         FROM pg_locks gate JOIN pg_stat_activity b
                           ON gate.pid=ANY(pg_blocking_pids(b.pid))
                         WHERE gate.locktype='advisory' AND gate.objid=78542 AND NOT gate.granted
                           AND b.datname=current_database()",
                    )
                    .fetch_optional(&pool)
                    .await
                    .unwrap()
                    {
                        break journal;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            hold.commit().await.unwrap();
            at_journal
        };
        tokio::join!(open(), resume)
    };
    let (first, (next, at_journal)) = tokio::join!(open(), next_reader);
    assert!(
        at_journal,
        "a competing file read waited before reaching the task journal: {:?}, {:?}",
        first.as_ref().unwrap().status(),
        next.as_ref().unwrap().status()
    );
    let mut opened = 0;
    for response in [first.unwrap(), next.unwrap()] {
        if response.status() == StatusCode::OK {
            assert_eq!(response.headers()["cache-control"], "no-store");
            assert_eq!(
                response.json::<Value>().await.unwrap()["excerpt"],
                "client\ttotal\n[redacted]\t413\n"
            );
            opened += 1;
        } else {
            assert!(matches!(response.status(), STALE | MISSING));
            assert!(response.bytes().await.unwrap().is_empty());
        }
    }
    assert_eq!(opened, 1);
    let expected = [
        (f.admin.id(), Some(doc.task), "quarantine.file_read_offered"),
        (f.employee.id(), Some(doc.task), "quarantine.file_read"),
    ];
    crate::delivery::tests::check_posture_receipts(
        &pool,
        before,
        &expected,
        "quarantine.file_read_offered",
    )
    .await;
}
