use super::*;
use chrono::Duration;

fn doc(id: &str, revision: &str, text: &str) -> KnowledgeDocument {
    KnowledgeDocument {
        external_id: id.into(),
        source_revision: revision.into(),
        title: "Renewal terms".into(),
        url: None,
        authority: KnowledgeUse::Procedure,
        effective_from: None,
        effective_until: None,
        records: vec![KnowledgeRecord {
            locator: "Section 4".into(),
            text: text.into(),
        }],
    }
}

fn query(s: &str) -> KnowledgeQuery {
    KnowledgeQuery {
        query: s.into(),
        collection_id: None,
        limit: None,
    }
}

async fn setup(pool: sqlx::PgPool) -> (Store, Human, Human, Uuid) {
    let store = Store { pool };
    let token = store.bootstrap("Example", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let employee = store.add_employee(&admin, "Editor").await.unwrap();
    let token = store.employee_session(&admin, employee.id).await.unwrap();
    let editor = store.authenticate(&token).await.unwrap();
    let id = store
        .create_collection(&editor, Uuid::new_v4(), "Private procedures")
        .await
        .unwrap();
    (store, admin, editor, id)
}

fn read(principal_id: Uuid) -> CollectionGrant {
    CollectionGrant {
        principal_id,
        can_publish: false,
        can_delegate: false,
        expires_at: None,
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawal_before_receipt_discards_stale_results_and_preserves_other_work(
    pool: sqlx::PgPool,
) {
    let (store, admin, owner, private) = setup(pool.clone()).await;
    let person = store.add_employee(&admin, "Reader").await.unwrap().id;
    let token = store.employee_session(&admin, person).await.unwrap();
    let reader = store.authenticate(&token).await.unwrap();
    let shared = store
        .create_collection(&owner, Uuid::new_v4(), "Team guide")
        .await
        .unwrap();
    for (collection, code) in [(private, "PA-1"), (shared, "PA-2")] {
        store
            .publish_knowledge(&owner, collection, 0, doc(code, "v1", "Delivery schedule"))
            .await
            .unwrap();
        store
            .set_collection_grant(&owner, collection, 1, reader.id(), Some(read(reader.id())))
            .await
            .unwrap();
    }
    // Stop the read after ranking, before its receipt. Observe the actual
    // lock waiter so the withdrawal cannot accidentally precede the search.
    let mut gate = pool.begin().await.unwrap();
    let pid: i32 =
        sqlx::query_scalar("SELECT pg_backend_pid() FROM query_history_policy FOR UPDATE")
            .fetch_one(&mut *gate)
            .await
            .unwrap();
    let withdraw = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                   AND $1=ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        store
            .set_collection_grant(&owner, private, 2, reader.id(), None)
            .await
            .unwrap();
        gate.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(
        store.search_for_session(&token, query("Delivery schedule"), true),
        withdraw
    );
    let (receipt, rows) = result.unwrap().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].collection_id, shared);
    let history = store.knowledge_history(&reader, None).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!((history[0].id, history[0].hits), (receipt, 1));
    assert!(history[0].query.is_none());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn feedback_is_private_revisable_and_expires_with_its_search(pool: sqlx::PgPool) {
    use crate::query_history::Window;
    let (store, admin, editor, collection) = setup(pool.clone()).await;
    store
        .publish_knowledge(
            &editor,
            collection,
            0,
            doc("R-01", "v1", "Tuesday collection."),
        )
        .await
        .unwrap();
    let (id, hits) = store
        .search_with_receipt(&editor, query("Tuesday"), false)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    let rate = |revision, rating| SearchFeedback { revision, rating };
    use SearchRating::*;
    assert!(matches!(
        store.rate_search(&admin, id, rate(0, Helpful)).await,
        Err(Error::NotFound)
    ));
    let (a, b) = tokio::join!(
        store.rate_search(&editor, id, rate(0, Outdated)),
        store.rate_search(&editor, id, rate(0, Helpful))
    );
    let chosen = match (a, b) {
        (Ok(_), Err(Error::Conflict(_))) => Outdated,
        (Err(Error::Conflict(_)), Ok(_)) => Helpful,
        _ => panic!("only one tab can replace the initial rating"),
    };
    assert_eq!(
        store
            .rate_search(&editor, id, rate(0, chosen))
            .await
            .unwrap()["revision"],
        1
    );
    let row = store
        .knowledge_history(&editor, None)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(row.feedback_revision, 1);
    assert!(row.query.is_none() && row.feedback.is_some());
    let records = store
        .query_history_report(&admin, Window::default(), false)
        .await
        .unwrap();
    assert!(records["items"][0].get("feedback").is_none());
    assert!(!records.to_string().contains("Tuesday"));
    assert!(
        store
            .query_analytics(&editor, Window::default())
            .await
            .is_err()
    );
    let stats = store
        .query_analytics(&admin, Window::default())
        .await
        .unwrap();
    assert_eq!(
        stats["days"].as_array().unwrap().last().unwrap()["rated"],
        1
    );
    assert_eq!(
        store
            .rate_search(&editor, id, rate(1, Clear))
            .await
            .unwrap()["revision"],
        2
    );
    assert!(matches!(
        store.rate_search(&editor, id, rate(0, chosen)).await,
        Err(Error::Conflict(_))
    ));
    let (empty, rows) = store
        .search_with_receipt(&editor, query("unmatched"), false)
        .await
        .unwrap();
    assert!(rows.is_empty());
    assert!(matches!(
        store.rate_search(&editor, empty, rate(0, Helpful)).await,
        Err(Error::Invalid(_))
    ));
    store
        .rate_search(&editor, empty, rate(0, Incomplete))
        .await
        .unwrap();
    sqlx::query("UPDATE knowledge_queries SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(empty)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.rate_search(&editor, empty, rate(1, Clear)).await,
        Err(Error::NotFound)
    ));
    let stats = store
        .query_analytics(&admin, Window::default())
        .await
        .unwrap();
    assert_eq!(
        stats["days"].as_array().unwrap().last().unwrap()["rated"],
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM saved_searches")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn calculation_requires_current_access_to_every_selected_value(pool: sqlx::PgPool) {
    use calculation::{Selection, Specification};
    use openemployee_domain::calculation::{Formula, Operand, Operator, ResultValue, Step};
    let (store, admin, editor, id) = setup(pool).await;
    let first = doc("AC-52", "r1", "12.25");
    let second = doc("AC-89", "r1", "0.75");
    store
        .publish_knowledge(&editor, id, 0, first)
        .await
        .unwrap();
    store
        .publish_knowledge(&editor, id, 0, second)
        .await
        .unwrap();
    let mut inputs = vec![];
    for key in ["AC-52", "AC-89"] {
        let hit = store
            .search_knowledge(&editor, query(key))
            .await
            .unwrap()
            .remove(0);
        inputs.push(Selection {
            citation_id: hit.citation_id,
            offset: 0,
        });
    }
    let spec = Specification {
        manifests: vec![],
        output_unit: None,
        column_rows: vec![],
        inputs,
        formula: Formula {
            steps: vec![Step {
                operator: Operator::Sum,
                arguments: vec![Operand::Input(0), Operand::Input(1)],
            }],
            places: 2,
        },
    };
    assert!(
        store
            .preview_calculation(&admin, Uuid::new_v4(), spec.clone())
            .await
            .is_err()
    );
    let generation = store
        .set_collection_grant(&editor, id, 1, admin.id, Some(read(admin.id)))
        .await
        .unwrap();
    let request = Uuid::new_v4();
    let review = store
        .preview_calculation(&admin, request, spec.clone())
        .await
        .unwrap();
    let mut revised = spec.clone();
    revised.formula.steps[0].operator = Operator::Maximum;
    assert!(
        store
            .preview_calculation(&admin, request, revised)
            .await
            .is_err()
    );
    assert!(
        store
            .approve_calculation(&editor, request, &review.digest)
            .await
            .is_err()
    );
    assert!(
        store
            .approve_calculation(&admin, request, "another formula")
            .await
            .is_err()
    );
    assert!(store.calculation_proof(&admin, request).await.is_err());
    let approved = store
        .approve_calculation(&admin, request, &review.digest)
        .await
        .unwrap();
    assert!(matches!(&approved.steps[0],ResultValue::Decimal{display,..} if display=="13.00"));
    assert_eq!(
        store
            .approve_calculation(&admin, request, &review.digest)
            .await
            .unwrap()
            .digest,
        approved.digest
    );
    assert_eq!(
        store
            .calculation_proof(&admin, request)
            .await
            .unwrap()
            .digest,
        approved.digest
    );
    assert!(store.calculation_proof(&editor, request).await.is_err());
    let pending = store
        .preview_calculation(&admin, Uuid::new_v4(), spec.clone())
        .await
        .unwrap();
    let generation = store
        .set_collection_grant(&editor, id, generation, admin.id, None)
        .await
        .unwrap();
    assert!(store.calculation_proof(&admin, request).await.is_err());
    assert!(
        store
            .approve_calculation(&admin, pending.id, &pending.digest)
            .await
            .is_err()
    );
    store
        .set_collection_grant(&editor, id, generation, admin.id, Some(read(admin.id)))
        .await
        .unwrap();
    assert!(store.calculation_proof(&admin, request).await.is_err());
    let newer = store
        .preview_calculation(&admin, Uuid::new_v4(), spec.clone())
        .await
        .unwrap();
    store
        .publish_knowledge(&editor, id, 1, doc("AC-89", "r2", "10.75"))
        .await
        .unwrap();
    assert!(
        store
            .approve_calculation(&admin, newer.id, &newer.digest)
            .await
            .is_err()
    );
    assert!(
        store
            .preview_calculation(&admin, Uuid::new_v4(), spec)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_denies_admin_and_rechecks_each_citation(pool: sqlx::PgPool) {
    let (store, admin, editor, id) = setup(pool).await;
    let a = doc("POL-17", "rev1", "Renew in thirty days.");
    let b = doc("other", "rev1", "An informal note about POL-17.");
    store
        .publish_knowledge(&editor, id, 0, a.clone())
        .await
        .unwrap();
    store.publish_knowledge(&editor, id, 0, b).await.unwrap();
    assert!(store.collections(&admin).await.unwrap().is_empty());
    assert!(
        store
            .search_knowledge(&admin, query("POL-17"))
            .await
            .unwrap()
            .is_empty()
    );
    let mut unknown = query("secret terms");
    unknown.collection_id = Some(Uuid::new_v4());
    assert!(
        store
            .search_knowledge(&admin, unknown)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store
            .set_collection_grant(&admin, id, 1, admin.id, Some(read(admin.id)))
            .await,
        Err(Error::Denied)
    ));
    let generation = store
        .set_collection_grant(&editor, id, 1, admin.id, Some(read(admin.id)))
        .await
        .unwrap();
    let hits = store
        .search_knowledge(&admin, query("pol-17"))
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    let hit = &hits[0];
    assert_eq!(hit.external_id, "POL-17");
    assert_eq!(hit.locator, "Section 4");
    assert_eq!(
        store
            .resolve_knowledge_hit(&admin, hit.citation_id)
            .await
            .unwrap(),
        *hit
    );
    assert!(matches!(
        store.publish_knowledge(&admin, id, 0, a).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .set_collection_grant(&editor, id, 1, admin.id, None)
            .await,
        Err(Error::Conflict(_))
    ));
    let current = store
        .set_collection_grant(&editor, id, generation, admin.id, None)
        .await
        .unwrap();
    assert!(matches!(
        store.resolve_knowledge_hit(&admin, hit.citation_id).await,
        Err(Error::NotFound)
    ));
    let history = store.knowledge_history(&admin, None).await.unwrap();
    assert_eq!(history.len(), 3);
    assert!(
        !serde_json::to_string(&history)
            .unwrap()
            .contains("secret terms")
    );
    assert!(
        store
            .knowledge_history(&editor, None)
            .await
            .unwrap()
            .is_empty()
    );
    store
        .set_collection_grant(&editor, id, current, admin.id, Some(read(admin.id)))
        .await
        .unwrap();
    assert_ne!(
        store
            .resolve_knowledge_hit(&admin, hit.citation_id)
            .await
            .unwrap()
            .binding,
        hit.binding
    );
    sqlx::query("UPDATE knowledge_members SET expires_at=now() WHERE principal_id=$1")
        .bind(admin.id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(
        store
            .search_knowledge(&admin, query("terms"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_publication_fences_concurrent_writers_and_old_evidence(pool: sqlx::PgPool) {
    let (store, _, editor, id) = setup(pool).await;
    let a = doc("POL-17", "r1", "Renew in thirty days.");
    let receipt = store
        .publish_knowledge(&editor, id, 0, a.clone())
        .await
        .unwrap();
    assert_eq!(
        store
            .publish_knowledge(&editor, id, 0, a.clone())
            .await
            .unwrap(),
        receipt
    );
    let old = store
        .search_knowledge(&editor, query("thirty"))
        .await
        .unwrap()
        .pop()
        .unwrap();
    let changed = doc("POL-17", "r1", "Different bytes");
    assert!(matches!(
        store.publish_knowledge(&editor, id, 1, changed).await,
        Err(Error::Conflict(_))
    ));
    let (x, y) = tokio::join!(
        store.publish_knowledge(&editor, id, 1, doc("POL-17", "r2", "New terms A")),
        store.publish_knowledge(&editor, id, 1, doc("POL-17", "r3", "New terms B"))
    );
    assert!(matches!(
        (x, y),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
    assert!(matches!(
        store.resolve_knowledge_hit(&editor, old.citation_id).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.publish_knowledge(&editor, id, 0, a).await,
        Err(Error::Conflict(_))
    ));
    let mut pending = doc("next", "r1", "New terms after the rollover");
    pending.effective_from = Some(Utc::now() + Duration::days(1));
    store
        .publish_knowledge(&editor, id, 0, pending)
        .await
        .unwrap();
    assert_eq!(
        store
            .search_knowledge(&editor, query("new terms"))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        store
            .remove_knowledge(&editor, id, receipt.object_id, 1)
            .await
            .is_err()
    );
    store
        .remove_knowledge(&editor, id, receipt.object_id, 2)
        .await
        .unwrap();
    assert!(
        store
            .search_knowledge(&editor, query("terms"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_publisher_can_ingest_only_into_its_bound_collection(pool: sqlx::PgPool) {
    let (store, admin, editor, id) = setup(pool).await;
    let other = store
        .create_collection(&editor, Uuid::new_v4(), "Another")
        .await
        .unwrap();
    let until = Utc::now() + Duration::hours(1);
    assert!(matches!(
        store.create_publisher(&admin, id, "News", until).await,
        Err(Error::Denied)
    ));
    let key = store
        .create_publisher(&editor, id, "News", until)
        .await
        .unwrap();
    assert!(matches!(
        store.authenticate(&key.secret).await,
        Err(Error::Denied)
    ));
    let item = doc("case-1", "a", "First proof");
    assert!(matches!(
        store
            .ingest_knowledge(&key.secret, other, 0, item.clone())
            .await,
        Err(Error::Denied)
    ));
    store
        .ingest_knowledge(&key.secret, id, 0, item.clone())
        .await
        .unwrap();
    let keys = store.knowledge_publishers(&editor, id).await.unwrap();
    assert!(keys[0].last_used.is_some());
    assert!(!serde_json::to_string(&keys).unwrap().contains(&key.secret));
    store.revoke_publisher(&editor, id, key.id).await.unwrap();
    assert!(matches!(
        store.ingest_knowledge(&key.secret, id, 0, item).await,
        Err(Error::Denied)
    ));
}

#[test]
fn knowledge_passages_keep_text_boundaries() {
    let record = KnowledgeRecord {
        locator: "Clause 7".into(),
        text: (0..600)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(" "),
    };
    let parts = super::publish::passages(&record);
    assert_eq!(parts.len(), 2);
    assert!(parts[0].ends_with("447"));
    assert!(parts[1].starts_with("400 "));
    let record = KnowledgeRecord {
        locator: "p2".into(),
        text: "\u{597d}".repeat(5000),
    };
    let parts = super::publish::passages(&record);
    assert_eq!(parts.concat(), record.text);
    assert!(parts.iter().all(|p| p.len() <= 4096));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn employee_proof_cannot_upgrade_the_issuer_or_survive_remapping(pool: sqlx::PgPool) {
    let (store, admin, editor, _) = setup(pool).await;
    let connection = Uuid::new_v4();
    sqlx::query("INSERT INTO connections(id,label,provider,endpoint) VALUES($1,'Internal','slack','https://example.invalid')")
        .bind(connection).execute(store.postgres()).await.unwrap();
    sqlx::query("INSERT INTO slack_ingress(connection_id,workspace,signing_secret) VALUES($1,'team','fixture')")
        .bind(connection).execute(store.postgres()).await.unwrap();
    sqlx::query("INSERT INTO slack_actor_links(connection_id,external_id,employee_id) VALUES($1,'member',$2)")
        .bind(connection).bind(editor.id).execute(store.postgres()).await.unwrap();
    let actor = crate::ChatActor {
        connection,
        provider: "slack",
        realm: "team".into(),
        external_actor: "member".into(),
    };
    assert!(!store.independently_verified(&editor).await.unwrap());
    let code = store.employee_challenge(&actor, "trigger").await.unwrap();
    assert!(store.employee_challenge(&actor, "trigger").await.is_err());
    assert!(matches!(
        store.verify_employee(&admin, &code).await,
        Err(Error::Denied)
    ));
    let (one, two) = tokio::join!(
        store.verify_employee(&editor, &code),
        store.verify_employee(&editor, &code)
    );
    assert_ne!(one.is_ok(), two.is_ok());
    let verified = store.authenticate(&one.or(two).unwrap()).await.unwrap();
    assert!(store.independently_verified(&verified).await.unwrap());
    assert!(!store.independently_verified(&editor).await.unwrap());
    let stale = store.employee_challenge(&actor, "old").await.unwrap();
    sqlx::query("UPDATE knowledge_challenges SET expires_at=now()")
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(store.verify_employee(&editor, &stale).await.is_err());
    sqlx::query("DELETE FROM slack_actor_links WHERE connection_id=$1")
        .bind(connection)
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(!store.independently_verified(&verified).await.unwrap());
}

fn source_keyring() -> crate::Keyring {
    use crate::Keyring;
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    key
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_scans_commit_with_cursors_and_only_reconcile_complete_snapshots(
    pool: sqlx::PgPool,
) {
    let (store, admin, employee, _) = setup(pool).await;
    let key = source_keyring();
    let source = store
        .register_knowledge_source(
            &admin,
            NewSource {
                label: "Issues".into(),
                endpoint: "http://127.0.0.1:1".into(),
                provider: "github.issues".into(),
                index_credential: Some("scan-only".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let id = store
        .select_source(
            &admin,
            source,
            SelectSource {
                external_id: "issues".into(),
                label: "Tracker".into(),
                synchronized: true,
            },
        )
        .await
        .unwrap();
    let a = doc("1", "one", "Private issue");
    let b = doc("2", "first", "Another issue");
    let first = store.claim_scan().await.unwrap().unwrap();
    assert_eq!(first.credential(&key).unwrap().as_str(), "scan-only");
    assert!(store.claim_scan().await.unwrap().is_none());
    store
        .finish_scan(&first, &key, vec![a.clone(), b.clone()], None)
        .await
        .unwrap();
    assert_eq!(store.sync_status(&admin, id).await.unwrap().indexed, 2);
    assert!(
        store
            .search_knowledge(&admin, query("issue"))
            .await
            .unwrap()
            .is_empty()
    );
    store.manage_sync(&admin, id, 1, false, true).await.unwrap();
    let second = store.claim_scan().await.unwrap().unwrap();
    assert!(matches!(
        store
            .finish_scan(
                &second,
                &key,
                vec![a.clone(), doc("3", "two", ""),],
                Some("ignored")
            )
            .await,
        Err(Error::Invalid(_))
    ));
    store
        .finish_scan(&second, &key, vec![a.clone()], Some("next-page"))
        .await
        .unwrap();
    assert!(
        store
            .finish_scan(&second, &key, Vec::new(), None)
            .await
            .is_err()
    );
    assert_eq!(store.sync_status(&admin, id).await.unwrap().indexed, 2);
    let restarted = Store::from_pool(store.pool.clone()).await.unwrap();
    async fn due(store: &Store) {
        sqlx::query("UPDATE knowledge_sync SET due_at=now()")
            .execute(store.postgres())
            .await
            .unwrap();
    }
    due(&restarted).await;
    let lease = restarted.claim_scan().await.unwrap().unwrap();
    assert_eq!(lease.cursor(&key).unwrap().unwrap().as_str(), "next-page");
    restarted
        .fail_scan(&lease, "throttled", Some(90))
        .await
        .unwrap();
    restarted
        .manage_sync(&admin, id, 2, true, false)
        .await
        .unwrap();
    restarted
        .manage_sync(&admin, id, 3, false, false)
        .await
        .unwrap();
    assert!(restarted.claim_scan().await.unwrap().is_none());
    due(&restarted).await;
    let retry = restarted.claim_scan().await.unwrap().unwrap();
    restarted
        .fail_scan(&retry, "cursor_expired", None)
        .await
        .unwrap();
    due(&restarted).await;
    let fresh = restarted.claim_scan().await.unwrap().unwrap();
    assert!(fresh.cursor(&key).unwrap().is_none());
    assert_eq!(restarted.sync_status(&admin, id).await.unwrap().indexed, 2);
    assert!(matches!(
        restarted
            .finish_scan(&fresh, &key, vec![a.clone()], None)
            .await,
        Err(Error::Conflict("unverified source departures"))
    ));
    restarted
        .finish_scan(&fresh, &key, vec![a, b.clone()], None)
        .await
        .unwrap();
    assert_eq!(restarted.sync_status(&admin, id).await.unwrap().indexed, 2);
    // Withdrawing a collection grant fences the in-flight page. The
    // indexer's committed cursor remains independent of the employee.
    let member_generation = restarted
        .set_collection_grant(&admin, id, 4, employee.id, Some(read(employee.id)))
        .await
        .unwrap();
    due(&restarted).await;
    let first = restarted.claim_scan().await.unwrap().unwrap();
    restarted
        .finish_scan(
            &first,
            &key,
            vec![doc("1", "one", "Private issue")],
            Some("checked-page"),
        )
        .await
        .unwrap();
    due(&restarted).await;
    let pending = restarted.claim_scan().await.unwrap().unwrap();
    let revoked_generation = restarted
        .set_collection_grant(&admin, id, member_generation, employee.id, None)
        .await
        .unwrap();
    assert!(
        restarted
            .finish_scan(&pending, &key, vec![doc("2", "second", "Withheld")], None)
            .await
            .is_err()
    );
    assert_eq!(restarted.sync_status(&admin, id).await.unwrap().indexed, 2);
    let resumed = restarted
        .claim_scan()
        .await
        .unwrap()
        .expect("stale index lease should not block the next scan");
    assert_eq!(
        resumed.cursor(&key).unwrap().unwrap().as_str(),
        "checked-page"
    );
    restarted
        .finish_scan(&resumed, &key, vec![b], None)
        .await
        .unwrap();
    assert!(
        restarted
            .source_access(&employee, source, Some(id))
            .await
            .is_err()
    );
    assert_eq!(restarted.sync_status(&admin, id).await.unwrap().indexed, 2);
    due(&restarted).await;
    let stale = restarted.claim_scan().await.unwrap().unwrap();
    restarted
        .manage_sync(&admin, id, revoked_generation, true, false)
        .await
        .unwrap();
    assert!(
        restarted
            .finish_scan(&stale, &key, vec![], None)
            .await
            .is_err()
    );
    assert_eq!(restarted.sync_status(&admin, id).await.unwrap().indexed, 2);
}

mod anonymous;
mod bookstack;
mod departure;
mod governing;
mod imap;
mod model;
mod notifications;
mod organization;
mod ownership;

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn lexical_fallback_finds_the_last_record_across_reader_scope_overflow(pool: sqlx::PgPool) {
    let (store, reader, owner, collection) = setup(pool).await;
    store
        .set_collection_grant(&owner, collection, 1, reader.id, Some(read(reader.id)))
        .await
        .unwrap();
    // A matching ID in another collection cannot suppress the permitted
    // text result. The matching passage moves as the current revision grows.
    let hidden = store
        .create_collection(&owner, Uuid::new_v4(), "Separate handbook")
        .await
        .unwrap();
    store
        .publish_knowledge(&owner, hidden, 0, doc("waybill", "1", "Hidden policy"))
        .await
        .unwrap();
    store
        .publish_knowledge(&owner, collection, 0, doc("desk", "1", "Check the seal."))
        .await
        .unwrap();
    // Include the desk note when counting current passages. Cross both
    // scope probes, then shrink again without removing the old revisions.
    for (revision, count) in [(1, 255), (2, 256), (3, 257), (4, 2047), (5, 2048), (6, 1)] {
        let mut book = doc("routing", &revision.to_string(), "Instructions");
        book.records = (1..=count)
            .map(|i| KnowledgeRecord {
                locator: format!("Row {i}"),
                text: if i == count {
                    "Check the waybill."
                } else {
                    "Check the label."
                }
                .into(),
            })
            .collect();
        store
            .publish_knowledge(&owner, collection, revision - 1, book)
            .await
            .unwrap();
        let hits = store
            .search_knowledge(&reader, query("waybill"))
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].collection_id, collection);
        assert_eq!(hits[0].revision, revision);
        assert_eq!(hits[0].locator, format!("Row {count}"));

        // Every passage matches this broader query. Preserve the strongest
        // match at the very end, plus the independent note and section cap.
        let broad = store
            .search_knowledge(&reader, query("check waybill"))
            .await
            .unwrap();
        assert_eq!(broad[0], hits[0]);
        assert_eq!(broad.len(), if count == 1 { 2 } else { 3 });
        assert!(broad.iter().any(|hit| hit.external_id == "desk"));
        assert!(broad.iter().all(|hit| hit.collection_id == collection));
    }
    store
        .set_collection_grant(&owner, collection, 2, reader.id, None)
        .await
        .unwrap();
    let (receipt, hits) = store
        .search_with_receipt(&reader, query("waybill"), false)
        .await
        .unwrap();
    assert!(hits.is_empty());
    let history = store.knowledge_history(&reader, None).await.unwrap();
    assert_eq!(history.len(), 13);
    assert_eq!((history[0].id, history[0].hits), (receipt, 0));
    assert!(history.iter().all(|row| row.query.is_none()));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn lookup_keeps_complete_authorized_results_across_the_candidate_window(pool: sqlx::PgPool) {
    let (store, admin, reader, public) = setup(pool).await;
    let private = store
        .create_collection(&admin, Uuid::new_v4(), "Private references")
        .await
        .unwrap();
    let key = "filing-29";
    // Only the ID matches the original. The reference also matches by title
    // and content, but must appear exactly once in either path.
    store
        .publish_knowledge(&reader, public, 0, doc(key, "1", "Current handbook"))
        .await
        .unwrap();
    let mut reference = doc("reference", "1", "Read filing-29");
    reference.title = key.to_string();
    store
        .publish_knowledge(&reader, public, 0, reference)
        .await
        .unwrap();
    let expected = store.search_knowledge(&reader, query(key)).await.unwrap();
    assert_eq!(
        expected
            .iter()
            .map(|r| r.external_id.as_str())
            .collect::<Vec<_>>(),
        [key, "reference"]
    );
    // The three raw matches above plus hidden rows: just below, exactly
    // at and above the switch. The last sample fills from text alone.
    for (index, added) in [252, 1, 1, 46].into_iter().enumerate() {
        let mut hidden = doc(&format!("hidden-{index}"), "1", key);
        hidden.records = (0..added)
            .map(|i| KnowledgeRecord {
                locator: format!("note {i}"),
                text: key.into(),
            })
            .collect();
        store
            .publish_knowledge(&admin, private, 0, hidden)
            .await
            .unwrap();
        assert_eq!(
            store.search_knowledge(&reader, query(key)).await.unwrap(),
            expected
        );
    }
    let history = store.knowledge_history(&reader, None).await.unwrap();
    assert_eq!(history.len(), 5);
    assert!(
        history
            .iter()
            .all(|entry| entry.hits == 2 && entry.query.is_none())
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn literal_lookup_keeps_references_and_does_not_signal_a_hidden_identifier(
    pool: sqlx::PgPool,
) {
    let (store, admin, reader, public) = setup(pool).await;
    let private = store
        .create_collection(&admin, Uuid::new_v4(), "Deposits")
        .await
        .unwrap();
    let id = "PARCEL-273-821";
    for (key, text) in [
        ("label", "Ask for parcel tracking."),
        ("agreement", "Valid for PARCEL-273-821 at the main counter."),
        ("note", "A parcel stopped at route 9."),
    ] {
        store
            .publish_knowledge(&reader, public, 0, doc(key, "r1", text))
            .await
            .unwrap();
    }
    let look = || query("parcel-273-821");
    let original = store.search_knowledge(&reader, look()).await.unwrap();
    assert_eq!(original.len(), 3);
    let receipt = store
        .publish_knowledge(
            &admin,
            private,
            0,
            doc(id, "r1", "Signed transport receipt."),
        )
        .await
        .unwrap();
    assert_eq!(
        store.search_knowledge(&reader, look()).await.unwrap(),
        original
    );
    store
        .set_collection_grant(&admin, private, 1, reader.id, Some(read(reader.id)))
        .await
        .unwrap();
    let exact = store.search_knowledge(&reader, look()).await.unwrap();
    assert_eq!(
        exact
            .iter()
            .map(|h| h.external_id.as_str())
            .collect::<Vec<_>>(),
        [id, "agreement"]
    );
    let mut selected = look();
    selected.collection_id = Some(public);
    assert_eq!(
        store.search_knowledge(&reader, selected).await.unwrap(),
        original
    );
    let mut tx = store.postgres().begin().await.unwrap();
    assert_eq!(
        search::scoped(&mut tx, reader.id, look(), Some(vec![public]))
            .await
            .unwrap(),
        original
    );
    tx.commit().await.unwrap();
    store
        .remove_knowledge(&admin, private, receipt.object_id, 1)
        .await
        .unwrap();
    assert_eq!(
        store.search_knowledge(&reader, look()).await.unwrap(),
        original
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn lexical_plan_reuse_preserves_reader_scope_and_operator_settings(pool: sqlx::PgPool) {
    let (store, admin, owner, collection) = setup(pool.clone()).await;
    store
        .publish_knowledge(&owner, collection, 0, doc("JOB-245", "1", "Check dispatch"))
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    for mode in ["auto", "force_custom_plan", "force_generic_plan"] {
        sqlx::query("SELECT set_config('plan_cache_mode',$1,true)")
            .bind(mode)
            .execute(&mut *tx)
            .await
            .unwrap();
        // Same prepared statement and checkout, different reader, words,
        // and collection filter. An administrator has no implicit grant.
        for (reader, words, scopes, count) in [
            (&owner, "JOB-245", None, 1),
            (&admin, "JOB-245", None, 0),
            (&owner, "dispatch", Some(vec![]), 0),
            (&owner, "dispatch", Some(vec![collection]), 1),
        ] {
            let jit = if count == 1 { "on" } else { "off" };
            sqlx::query("SELECT set_config('jit',$1,true)")
                .bind(jit)
                .execute(&mut *tx)
                .await
                .unwrap();
            current_human(&mut tx, reader).await.unwrap();
            let hits = search::ranked(&mut tx, reader.id(), &query(words), scopes)
                .await
                .unwrap();
            assert_eq!(hits.len(), count);
            let after: (String, String) =
                sqlx::query_as("SELECT current_setting('plan_cache_mode'),current_setting('jit')")
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!((after.0.as_str(), after.1.as_str()), (mode, jit));
        }
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn knowledge_ranks_coverage_within_acl_and_finds_unspaced_terms(pool: sqlx::PgPool) {
    let (store, admin, owner, c) = setup(pool).await;
    for (id, body, q) in [
        ("japanese", "本日の受付担当者は小林です。", "受付担当"),
        ("chinese", "仓库盘点时间已确认", "盘点时间"),
        ("korean", "예산안을 검토합니다", "예산"),
    ] {
        store
            .publish_knowledge(&owner, c, 0, doc(id, "1", body))
            .await
            .unwrap();
        let hits = store.search_knowledge(&owner, query(q)).await.unwrap();
        assert_eq!(hits[0].external_id, id);
    }
    let question = "Where can the coordinator obtain replacements?";
    let noisy = "The coordinator must obtain a form. ".repeat(50);
    for i in 0..12 {
        store
            .publish_knowledge(&owner, c, 0, doc(&format!("repeat-{i}"), "1", &noisy))
            .await
            .unwrap();
    }
    store
        .publish_knowledge(
            &owner,
            c,
            0,
            doc("short", "1", "Obtain replacements from the coordinator."),
        )
        .await
        .unwrap();
    let before = store
        .search_knowledge(&owner, query(question))
        .await
        .unwrap();
    assert_eq!(before[0].external_id, "short");
    let hidden = store
        .create_collection(&admin, Uuid::new_v4(), "Confidential")
        .await
        .unwrap();
    for i in 0..15 {
        store
            .publish_knowledge(
                &admin,
                hidden,
                0,
                doc(&format!("secret-{i}"), "1", "Replacements"),
            )
            .await
            .unwrap();
    }
    assert_eq!(
        store
            .search_knowledge(&owner, query(question))
            .await
            .unwrap(),
        before
    );
    store
        .publish_knowledge(&owner, c, 0, doc("COORDINATOR", "1", "Credentials desk"))
        .await
        .unwrap();
    assert_eq!(
        store
            .search_knowledge(&owner, query("coordinator"))
            .await
            .unwrap()[0]
            .external_id,
        "COORDINATOR"
    );
    assert!(
        store
            .search_knowledge(&owner, query("?!"))
            .await
            .unwrap()
            .is_empty()
    );
}
