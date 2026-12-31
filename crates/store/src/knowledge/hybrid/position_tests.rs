//! Exercise the store boundary without requiring a remote search cluster.
use super::*;
use crate::{KnowledgeDocument, KnowledgeRecord, KnowledgeUse, NewConnection, RegisterModel};

mod amendments;
mod editions;
mod named;

struct Setup {
    store: Store,
    admin: Human,
    token: String,
    collection: Uuid,
    generation: Uuid,
}

impl Setup {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Indexing", "Owner").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let collection = store
            .create_collection(&admin, Uuid::new_v4(), "Procedures")
            .await
            .unwrap();
        let profile = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: serde_json::from_value(json!({
                        "endpoint":"http://127.0.0.1:1","model":"fixture","label":"Fixture",
                        "data":{"scope":"all_authorized"},"max_call_micros":1
                    }))
                    .unwrap(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let connection = store
            .register_connection(
                &admin,
                NewConnection {
                    provider: "opensearch".into(),
                    label: "Local fixture".into(),
                    team_id: None,
                    endpoint: "http://127.0.0.1:1".into(),
                    credential: None,
                    operations: vec![serde_json::from_value(json!({
                "capability":"knowledge.index.access","method":"get",
                "path":[{"kind":"literal","text":"status"}],"verification":{"kind":"read"}
            })).unwrap()],
                },
                None,
            )
            .await
            .unwrap();
        let generation = store
            .new_search_generation(
                &admin,
                collection,
                Settings {
                    backend: Backend::OpenSearch {
                        connection: connection.id,
                    },
                    dimensions: 2,
                    embedding_profile: profile.id,
                    pgvector_effort: Default::default(),
                    rerank_profile: None,
                    rerank_format: Default::default(),
                    team: None,
                },
            )
            .await
            .unwrap();
        Self {
            store,
            admin,
            token,
            collection,
            generation,
        }
    }

    async fn scope(&self) -> Scope {
        self.store
            .hybrid_scope(&self.admin, self.collection, Some(self.generation), true)
            .await
            .unwrap()
    }

    async fn publish(&self, label: &str, count: usize, id_start: u128) -> Uuid {
        let doc = KnowledgeDocument {
            external_id: label.to_owned(),
            title: label.to_owned(),
            source_revision: "r1".into(),
            authority: KnowledgeUse::Record,
            url: None,
            effective_from: None,
            effective_until: None,
            records: (0..count)
                .map(|i| KnowledgeRecord {
                    locator: format!("row {i}"),
                    text: format!("entry {i}"),
                })
                .collect(),
        };
        let current = self
            .store
            .publish_knowledge(&self.admin, self.collection, 0, doc)
            .await
            .unwrap();
        // Fix UUID order independently of insertion time.
        let ids = (0..count)
            .map(|i| Uuid::from_u128(id_start + i as u128))
            .collect::<Vec<_>>();
        sqlx::query("UPDATE knowledge_passages SET id=($1::uuid[])[ordinal+1] WHERE object_id=$2")
            .bind(ids)
            .bind(current.object_id)
            .execute(self.store.postgres())
            .await
            .unwrap();
        current.object_id
    }

    async fn commit(&self, scope: &Scope, batch: &[KnowledgeHit]) -> Result<(), Error> {
        self.store
            .commit_hybrid_batch(scope, batch, &vec![vec![0., 1.]; batch.len()])
            .await
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn index_position_survives_reopen_and_finds_preceding_arrivals(pool: sqlx::PgPool) {
    let case = Setup::new(pool.clone()).await;
    case.publish("original", BATCH + 1, 100).await;
    let scope = case.scope().await;
    let first = case.store.hybrid_index_batch(&scope).await.unwrap();
    assert_eq!(first.len(), BATCH);
    let mut broken = first.clone();
    broken[BATCH - 1].digest = "a different source revision".into();
    assert!(case.commit(&scope, &broken).await.is_err());
    assert_eq!(case.store.hybrid_index_batch(&scope).await.unwrap(), first);
    case.commit(&scope, &first).await.unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let resumed = store
        .hybrid_scope(&case.admin, case.collection, Some(case.generation), true)
        .await
        .unwrap();
    case.publish("late", 1, 2).await;
    let tombstone = case.publish("removed", 1, 3).await;
    let next = store.hybrid_index_batch(&resumed).await.unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].citation_id, Uuid::from_u128(100 + BATCH as u128));
    case.commit(&resumed, &next).await.unwrap();
    let wrap = store.hybrid_index_batch(&resumed).await.unwrap();
    assert_eq!(wrap.len(), 2);
    store
        .remove_knowledge(&case.admin, case.collection, tombstone, 1)
        .await
        .unwrap();
    assert!(case.commit(&resumed, &wrap).await.is_err());
    let late = store.hybrid_index_batch(&resumed).await.unwrap();
    assert_eq!(late.len(), 1);
    assert_eq!(late[0].external_id, "late");
    sqlx::query("UPDATE knowledge_members SET expires_at=clock_timestamp()-interval '1 second' WHERE collection_id=$1")
        .bind(case.collection).execute(&pool).await.unwrap();
    assert!(store.hybrid_index_batch(&resumed).await.is_err());
    assert!(case.commit(&resumed, &late).await.is_err());
    sqlx::query("UPDATE knowledge_members SET expires_at=NULL WHERE collection_id=$1")
        .bind(case.collection)
        .execute(&pool)
        .await
        .unwrap();
    case.commit(&resumed, &late).await.unwrap();
    assert!(store.hybrid_index_batch(&resumed).await.unwrap().is_empty());
    store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn overlapping_batches_commit_only_one_complete_set_of_receipts(pool: sqlx::PgPool) {
    let case = Setup::new(pool.clone()).await;
    case.publish("shared", 3, 100).await;
    let scope = case.scope().await;
    let rows = case.store.hybrid_index_batch(&scope).await.unwrap();
    let reverse = [rows[2].clone(), rows[1].clone()];
    let (left, right) = tokio::join!(
        case.commit(&scope, &rows[..2]),
        case.commit(&scope, &reverse)
    );
    let expected = match (left, right) {
        (Ok(()), Err(Error::Conflict(_))) => &rows[..2],
        (Err(Error::Conflict(_)), Ok(())) => &rows[1..],
        other => panic!("unexpected batch results: {other:?}"),
    };
    let ids = sqlx::query_scalar::<_, Uuid>("SELECT citation_id FROM knowledge_indexed_passages WHERE generation_id=$1 ORDER BY citation_id")
        .bind(scope.id).fetch_all(&pool).await.unwrap();
    assert_eq!(ids, [expected[0].citation_id, expected[1].citation_id]);
    let mark = sqlx::query_scalar::<_, Uuid>(
        "SELECT last_citation FROM knowledge_index_positions WHERE generation_id=$1",
    )
    .bind(scope.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(mark, ids[1]);
    let next = case
        .store
        .hybrid_index_batch(&case.scope().await)
        .await
        .unwrap();
    assert_eq!(next.len(), 1);
    assert!(!ids.contains(&next[0].citation_id));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn refresh_acknowledgement_cannot_cross_a_batch_or_a_revoked_session(pool: sqlx::PgPool) {
    let case = Setup::new(pool.clone()).await;
    case.publish("rows", BATCH + 1, 101).await;
    let store = &case.store;
    let scope = case.scope().await;
    let first = store.hybrid_index_batch(&scope).await.unwrap();
    store
        .commit_hybrid_batch_with_refresh(&scope, &first, &vec![vec![0., 1.]; BATCH], true)
        .await
        .unwrap();
    let earlier = case.scope().await;
    assert!(earlier.refresh_pending());
    // An older API replica does not know about pending_refresh.
    let old_activation = sqlx::query(
        "UPDATE knowledge_hybrid_indexes SET state='active', activated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(case.generation)
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        old_activation
            .as_database_error()
            .unwrap()
            .code()
            .as_deref(),
        Some("23514")
    );
    let next = store.hybrid_index_batch(&earlier).await.unwrap();
    assert_eq!(next.len(), 1);
    store
        .commit_hybrid_batch_with_refresh(&earlier, &next, &[vec![1., 0.]], true)
        .await
        .unwrap();
    assert!(matches!(
        store
            .confirm_hybrid_refresh(&case.admin, &earlier, (BATCH + 1) as u64)
            .await,
        Err(Error::Conflict(_))
    ));
    let last = case.scope().await;
    assert!(last.refresh_pending());
    assert!(
        store
            .hybrid_scope(&case.admin, case.collection, Some(case.generation), false)
            .await
            .is_err()
    );
    assert!(matches!(
        store
            .activate_search_generation(&case.admin, case.collection, case.generation, None)
            .await,
        Err(Error::Conflict(_))
    ));
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(case.admin.session)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store
            .confirm_hybrid_refresh(&case.admin, &last, (BATCH + 1) as u64)
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .hybrid_cluster(&last, &[next[0].citation_id], true)
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        case.commit(&last, &next).await,
        Err(Error::Denied)
    ));
    let pending: bool = sqlx::query_scalar(
        "SELECT pending_refresh IS NOT NULL FROM knowledge_index_positions WHERE generation_id=$1",
    )
    .bind(case.generation)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(pending);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_failed_search_binding_cannot_leave_a_charge_or_consume_the_request(pool: sqlx::PgPool) {
    let case = Setup::new(pool.clone()).await;
    case.publish("rates", 1, 100).await;
    let store = &case.store;
    let scope = case.scope().await;
    let id = store.hybrid_index_batch(&scope).await.unwrap()[0].citation_id;
    store.company_budget(&case.admin, 1).await.unwrap();
    let request = Uuid::new_v4();
    let reserve = || async {
        store
            .reserve_hybrid(
                &case.admin,
                &scope,
                ProcessingPurpose::Indexing,
                request,
                &[id],
            )
            .await
    };
    sqlx::query("ALTER TABLE knowledge_processor_scopes ADD CONSTRAINT reject_scope CHECK (false)")
        .execute(&pool)
        .await
        .unwrap();
    assert!(reserve().await.is_err());
    let charges: i64 = sqlx::query_scalar("SELECT count(*) FROM processing_reservations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(charges, 0);
    sqlx::query("ALTER TABLE knowledge_processor_scopes DROP CONSTRAINT reject_scope")
        .execute(&pool)
        .await
        .unwrap();
    let permit = reserve().await.unwrap();
    assert!(matches!(reserve().await, Err(Error::Conflict(_))));
    store
        .start_model_call(permit.model.id, permit.origin)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn candidate_locks_end_without_a_commit_and_delivery_rechecks_removal(pool: sqlx::PgPool) {
    let case = Setup::new(pool.clone()).await;
    let object = case.publish("dispatch", 1, 100).await;
    let store = &case.store;
    let index = case.scope().await;
    let rows = store.hybrid_index_batch(&index).await.unwrap();
    case.commit(&index, &rows).await.unwrap();
    store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    verify(&mut tx, &scope, &[], false).await.unwrap();
    // PostgreSQL assigns an XID for the share locks even with no row changes.
    let xid: String = sqlx::query_scalar("SELECT pg_current_xact_id_if_assigned()::text")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let id = rows[0].citation_id;
    let candidates = Store::fuse_checked(tx, &scope, "dispatch", &[vec![id]])
        .await
        .unwrap();
    assert_eq!(candidates[0].citation_id, id);
    let state: String = sqlx::query_scalar("SELECT pg_xact_status($1::text::xid8)")
        .bind(xid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "aborted");

    store
        .remove_knowledge(&case.admin, case.collection, object, 1)
        .await
        .unwrap();
    assert!(store.finish_hybrid(&scope, &[id], 0).await.is_err());
    assert!(
        store
            .knowledge_history(&case.admin, None)
            .await
            .unwrap()
            .is_empty()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn hybrid_login_admits_once_and_releases_the_only_connection(pool: sqlx::PgPool) {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let checkouts = Arc::new(AtomicUsize::new(0));
    let count = checkouts.clone();
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .before_acquire(move |_, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect_lazy_with((*pool.connect_options()).clone());
    let case = Setup::new(single.clone()).await;
    case.publish("terms", 1, 100).await;
    let scope = case.scope().await;
    let hits = case.store.hybrid_index_batch(&scope).await.unwrap();
    case.commit(&scope, &hits).await.unwrap();
    case.store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
    case.store.company_budget(&case.admin, 2).await.unwrap();
    let mut input = QueryInput {
        request_id: Uuid::new_v4(),
        collection_id: case.collection,
        generation: None,
        query: "terms".into(),
        limit: Some(0),
    };
    let begin = async |request: &QueryInput| {
        case.store
            .begin_hybrid_for_session(&case.token, request)
            .await
    };
    assert!(matches!(begin(&input).await, Err(Error::Invalid(_))));
    input.limit = Some(1);
    checkouts.store(0, Ordering::SeqCst);
    let (reader, active, permit) = begin(&input).await.unwrap().unwrap();
    assert_eq!(checkouts.load(Ordering::SeqCst), 1);
    assert_eq!(reader.session, case.admin.session);
    assert_eq!(active.reader_session, reader.session);
    // A processor may take arbitrarily long. Its permit cannot hold a socket.
    let _: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&single)
        .await
        .unwrap();
    assert!(matches!(
        begin(&input).await,
        Err(Error::Conflict(
            "this processing request was already reserved"
        ))
    ));
    case.store.company_budget(&case.admin, 1).await.unwrap();
    input.request_id = Uuid::new_v4();
    assert!(matches!(
        begin(&input).await,
        Err(Error::Conflict(
            "reserved model spend would exceed the company ceiling"
        ))
    ));
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(reader.session)
        .execute(&pool)
        .await
        .unwrap();
    assert!(begin(&input).await.unwrap().is_none());
    assert!(matches!(
        case.store
            .start_model_call(permit.model.id, permit.origin)
            .await,
        Err(Error::Denied)
    ));
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM processing_reservations), (SELECT count(*) FROM model_calls)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (1, 0));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn ending_a_search_session_fences_dispatch_and_result_delivery(pool: sqlx::PgPool) {
    let case = Setup::new(pool.clone()).await;
    case.publish("terms", 1, 100).await;
    let store = &case.store;
    let scope = case.scope().await;
    let hits = store.hybrid_index_batch(&scope).await.unwrap();
    case.commit(&scope, &hits).await.unwrap();
    store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
    store.company_budget(&case.admin, 100).await.unwrap();
    let request = Uuid::new_v4();
    let (search, permit) = store
        .begin_hybrid_query(&case.admin, case.collection, None, request)
        .await
        .unwrap();
    assert!(matches!(
        store
            .begin_hybrid_query(&case.admin, case.collection, None, request)
            .await,
        Err(Error::Conflict(_))
    ));
    let id = hits[0].citation_id;
    assert_eq!(
        store
            .fuse_hybrid(&search, "terms", &[vec![id]])
            .await
            .unwrap()
            .len(),
        1
    );
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(case.admin.session)
        .execute(&pool)
        .await
        .unwrap();
    // Membership and the published record are unchanged. Ending only this
    // session must stop a queued call and an already computed result.
    assert!(matches!(
        store.start_model_call(permit.model.id, permit.origin).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.finish_hybrid(&search, &[id], 0).await,
        Err(Error::Denied)
    ));
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM model_calls),(SELECT count(*) FROM knowledge_queries)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn hybrid_literal_sections_keep_their_identity_after_an_owner_correction(pool: sqlx::PgPool) {
    use crate::precedence::{Attestation, Passage};
    let case = Setup::new(pool).await;
    let store = &case.store;
    let manual = KnowledgeDocument {
        external_id: "FLM-28".into(),
        title: "Film transfer".into(),
        source_revision: "3".into(),
        url: None,
        authority: KnowledgeUse::Procedure,
        effective_from: None,
        effective_until: None,
        records: [
            ("Loans", "Return borrowed reels to the prep room."),
            ("Donations", "Enter donated reels in the archive ledger."),
            (
                "Loan correction",
                "Return borrowed reels directly to the lender.",
            ),
        ]
        .into_iter()
        .map(|(locator, text)| KnowledgeRecord {
            locator: locator.into(),
            text: text.into(),
        })
        .collect(),
    };
    store
        .publish_knowledge(&case.admin, case.collection, 0, manual)
        .await
        .unwrap();
    let index = case.scope().await;
    let batch = store.hybrid_index_batch(&index).await.unwrap();
    let find = |name: &str| batch.iter().find(|h| h.locator == name).unwrap();
    let old = find("Loans");
    let new = find("Loan correction");
    let other = find("Donations");
    case.commit(&index, &batch).await.unwrap();
    store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
    store
        .attest_precedence(
            &case.admin,
            case.collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: old.generation,
                governing: Passage::from(new),
                alternative: Passage::from(old),
            },
        )
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    // The last reranking stage selected the donated-reel clause as well
    // as one loan clause. An exact manual lookup must keep both choices.
    for loan in [old, new] {
        let ranked = [loan.citation_id, other.citation_id];
        assert_eq!(
            store
                .order_hybrid_results(&scope, &ranked, "flm-28", 2)
                .await
                .unwrap(),
            ranked
        );
        assert_eq!(
            store
                .order_hybrid_results(&scope, &ranked, "reels", 2)
                .await
                .unwrap(),
            [new.citation_id, other.citation_id]
        );
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn hybrid_fusion_preserves_a_second_scope_from_an_amended_manual(pool: sqlx::PgPool) {
    use crate::precedence::{Attestation, Passage};
    let case = Setup::new(pool).await;
    let store = &case.store;
    let manual = KnowledgeDocument {
        external_id: "FRE-62".into(),
        title: "Freight authorizations".into(),
        source_revision: "edition-4".into(),
        url: None,
        authority: KnowledgeUse::Procedure,
        effective_from: None,
        effective_until: None,
        records: [
            ("Rail", "Rail freight needs an escort."),
            (
                "Rail correction",
                "Assign a conductor instead of an escort.",
            ),
            ("Canal", "A wharf clerk must sign the barge register."),
        ]
        .into_iter()
        .map(|(locator, text)| KnowledgeRecord {
            locator: locator.into(),
            text: text.into(),
        })
        .collect(),
    };
    store
        .publish_knowledge(&case.admin, case.collection, 0, manual)
        .await
        .unwrap();
    let shadow = case.scope().await;
    let batch = store.hybrid_index_batch(&shadow).await.unwrap();
    let find = |where_: &str| batch.iter().find(|h| h.locator == where_).unwrap();
    let old = find("Rail");
    let new = find("Rail correction");
    let other = find("Canal");
    case.commit(&shadow, &batch).await.unwrap();
    store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
    store
        .attest_precedence(
            &case.admin,
            case.collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: new.generation,
                governing: Passage::from(new),
                alternative: Passage::from(old),
            },
        )
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    // No lexical hits. Give both versions higher channel scores than the
    // unrelated clause and try each order of the two versions.
    let query = "dispatch paperwork";
    for [a, b] in [[old, new], [new, old]] {
        let ranked = store
            .fuse_hybrid(
                &scope,
                query,
                &[vec![a.citation_id, b.citation_id, other.citation_id]],
            )
            .await
            .unwrap();
        let ids = ranked.iter().map(|h| h.citation_id).collect::<Vec<_>>();
        assert_eq!(ids, [a.citation_id, other.citation_id]);
        let ordered = store
            .order_hybrid_results(&scope, &ids, query, 2)
            .await
            .unwrap();
        assert_eq!(ordered, [new.citation_id, other.citation_id]);
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn hybrid_literal_order_uses_the_same_identifier_as_the_database(pool: sqlx::PgPool) {
    use crate::precedence::{Attestation, Passage};
    let case = Setup::new(pool.clone()).await;
    let store = &case.store;
    let key = "M\u{00c1}LAGA-51";
    // Follow the database locale used by the index. Do not strip accents.
    let needle: String = sqlx::query_scalar("SELECT lower($1::text)")
        .bind(key)
        .fetch_one(&pool)
        .await
        .unwrap();
    let code = case.publish(key, 2, 1).await;
    let notice = case.publish("MALAGA-51", 1, 9).await;
    let index = case.scope().await;
    let batch = store.hybrid_index_batch(&index).await.unwrap();
    let manual: Vec<_> = batch.iter().filter(|h| h.object_id == code).collect();
    let previous = manual[0];
    let unrelated = manual[1];
    let correction = batch.iter().find(|h| h.object_id == notice).unwrap();
    case.commit(&index, &batch).await.unwrap();
    store
        .activate_search_generation(&case.admin, case.collection, case.generation, None)
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    let stronger = [
        correction.citation_id,
        previous.citation_id,
        unrelated.citation_id,
    ];
    let fused = store
        .fuse_hybrid(
            &scope,
            &needle,
            &[vec![correction.citation_id], vec![correction.citation_id]],
        )
        .await
        .unwrap();
    assert_eq!(fused[0].object_id, code);
    assert_eq!(
        store
            .order_hybrid_results(&scope, &stronger, &needle, 2)
            .await
            .unwrap(),
        &stronger[1..]
    );
    store
        .attest_precedence(
            &case.admin,
            case.collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: previous.generation,
                governing: Passage::from(correction),
                alternative: Passage::from(previous),
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .order_hybrid_results(&scope, &stronger, &needle, 2)
            .await
            .is_err()
    );
    let scope = store
        .hybrid_scope(&case.admin, case.collection, None, false)
        .await
        .unwrap();
    assert_eq!(
        store
            .order_hybrid_results(&scope, &stronger, &needle, 2)
            .await
            .unwrap(),
        &stronger[1..]
    );
    assert_eq!(
        store
            .order_hybrid_results(&scope, &stronger[1..], "new instructions", 2)
            .await
            .unwrap(),
        [correction.citation_id, unrelated.citation_id]
    );
}

// Reproduce selection cost in isolation, excluding embeddings, network, and
// HNSW construction. The optional fixture seeds only index receipts.
#[sqlx::test(migrations = "./migrations")]
#[ignore = "set OE_TEST_SEEK_VOLUME to 10000 or 100000 on disposable PostgreSQL"]
async fn measure_index_seek(pool: sqlx::PgPool) {
    let Ok(value) = std::env::var("OE_TEST_SEEK_VOLUME") else {
        return;
    };
    let count: i32 = value.parse().unwrap();
    assert!(matches!(count, 10_000 | 100_000));
    let case = Setup::new(pool.clone()).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO knowledge_objects(id,collection_id,external_id,revision)
        SELECT md5('object-' || n)::uuid,$1,'register-' || n,1
        FROM generate_series(0,($2::integer-1)/48) n",
    )
    .bind(case.collection)
    .bind(count)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO knowledge_revisions(object_id,revision,source_revision,digest,title,authority)
        SELECT id,1,'r1',md5(id::text),external_id,'record' FROM knowledge_objects WHERE collection_id=$1")
        .bind(case.collection).execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO knowledge_passages(id,object_id,revision,ordinal,locator,content,lexemes)
        SELECT md5('passage-'||n)::uuid,md5('object-'||(n/48))::uuid,1,n%48,'Section '||n,'Entry '||n,to_tsvector('simple','Entry '||n)
        FROM generate_series(0,$1::integer-1) n")
        .bind(count).execute(&mut *tx).await.unwrap();
    let mark: Uuid = sqlx::query_scalar(
        "WITH seeded AS (
        INSERT INTO knowledge_indexed_passages(generation_id,citation_id,digest)
        SELECT $1,p.id,r.digest FROM knowledge_passages p
        JOIN knowledge_revisions r USING(object_id,revision)
        ORDER BY p.id LIMIT $2 RETURNING citation_id
    ) SELECT citation_id FROM seeded ORDER BY citation_id DESC LIMIT 1",
    )
    .bind(case.generation)
    .bind(count * 9 / 10)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO knowledge_index_positions VALUES($1,$2)")
        .bind(case.generation)
        .bind(mark)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sqlx::query("ANALYZE knowledge_objects, knowledge_passages, knowledge_revisions, knowledge_indexed_passages")
        .execute(&pool)
        .await
        .unwrap();
    let scope = case.scope().await;
    let mut timings = [Vec::new(), Vec::new()];
    let mut expected = None;
    for pass in 0..12 {
        for variant in [pass % 2, 1 - pass % 2] {
            let start = std::time::Instant::now();
            let batch: Vec<KnowledgeHit> = if variant == 1 {
                case.store.hybrid_index_batch(&scope).await.unwrap()
            } else {
                let mut t = pool.begin().await.unwrap();
                verify(&mut t, &scope, &[], true).await.unwrap();
                let rows=sqlx::query_as("SELECT p.*,p.content excerpt FROM readable_passages p
                    WHERE p.collection_id=$1 AND p.principal_id=$2
                      AND NOT EXISTS(SELECT 1 FROM knowledge_indexed_passages a WHERE a.generation_id=$3 AND a.citation_id=p.citation_id)
                    ORDER BY p.citation_id LIMIT $4")
                    .bind(scope.collection_id).bind(scope.principal).bind(scope.id).bind(BATCH as i64)
                    .fetch_all(&mut *t).await.unwrap();
                t.commit().await.unwrap();
                rows
            };
            let elapsed = start.elapsed().as_micros();
            assert_eq!(batch.len(), BATCH);
            assert_eq!(expected.get_or_insert_with(|| batch.clone()), &batch);
            if pass >= 2 {
                timings[variant].push(elapsed)
            }
        }
    }
    eprintln!(
        "seek_measurement {}",
        json!({"passages":count,"prior_us":timings[0],"seek_us":timings[1]})
    );
}
