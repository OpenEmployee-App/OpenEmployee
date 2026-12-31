use super::*;
use crate::{CollectionGrant, KnowledgeDocument, KnowledgeRecord, KnowledgeUse, RegisterModel};
use openemployee_domain::integrations::{DataRule, ModelProfile};

fn doc(id: &str, text: &str) -> KnowledgeDocument {
    KnowledgeDocument {
        external_id: id.into(),
        source_revision: "v1".into(),
        title: id.into(),
        url: None,
        authority: KnowledgeUse::Procedure,
        effective_from: None,
        effective_until: None,
        records: vec![KnowledgeRecord {
            locator: "page-1".into(),
            text: text.into(),
        }],
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL with pgvector"]
async fn exact_selection_breaks_ties_before_the_cutoff_and_rechecks_access(pool: sqlx::PgPool) {
    let installed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM pg_available_extensions WHERE name='vector')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    if !installed {
        return;
    }
    sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
        .execute(&pool)
        .await
        .unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Dispatch", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let employee = store.add_employee(&admin, "Reader").await.unwrap();
    let reader = store
        .authenticate(&store.employee_session(&admin, employee.id).await.unwrap())
        .await
        .unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Depot")
        .await
        .unwrap();
    let rev = store
        .set_collection_grant(
            &admin,
            collection,
            1,
            employee.id,
            Some(CollectionGrant {
                principal_id: employee.id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let mut source = doc("items", "Stock");
    source.records = (0..67)
        .map(|i| KnowledgeRecord {
            locator: format!("Item {i}"),
            text: format!("Stock notice {i}"),
        })
        .collect();
    store
        .publish_knowledge(&admin, collection, 0, source)
        .await
        .unwrap();
    let model = store
        .register_model(
            &admin,
            RegisterModel {
                profile: serde_json::from_value(json!({"label":"Embedded","model":"fixture",
            "endpoint":"http://127.0.0.1:1","data":{"scope":"all_authorized"},"max_call_micros":0}))
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let config = serde_json::from_value(json!({"backend":{"kind":"pgvector"},
        "dimensions":2,"embedding_profile":model.id,"pgvector_effort":"exact"}))
    .unwrap();
    let id = store
        .new_search_generation(&admin, collection, config)
        .await
        .unwrap();
    let shadow = store
        .hybrid_scope(&admin, collection, Some(id), true)
        .await
        .unwrap();
    let mut expected = vec![];
    loop {
        let mut batch = store.hybrid_index_batch(&shadow).await.unwrap();
        if batch.is_empty() {
            break;
        }
        batch.reverse();
        expected.extend(batch.iter().map(|h| h.citation_id));
        store
            .commit_hybrid_batch(&shadow, &batch, &vec![vec![1., 0.]; batch.len()])
            .await
            .unwrap();
    }
    assert_eq!(expected.len(), 67);
    expected.sort_unstable();
    let query = [1., 0.];
    store
        .activate_search_generation(&admin, collection, id, None)
        .await
        .unwrap();
    let scope = store
        .hybrid_scope(&reader, collection, None, false)
        .await
        .unwrap();
    assert_eq!(
        store.hybrid_dense(&scope, &query).await.unwrap(),
        expected[..50]
    );
    synchronized_ties(&pool, admin.id(), &scope, &expected).await;
    store
        .set_collection_grant(&admin, collection, rev, employee.id, None)
        .await
        .unwrap();
    assert!(store.hybrid_dense(&scope, &query).await.is_err());
    assert!(
        store
            .finish_hybrid(&scope, &expected[..8], 0)
            .await
            .is_err()
    );
}

async fn synchronized_ties(pool: &sqlx::PgPool, admin: Uuid, scope: &Scope, expected: &[Uuid]) {
    // Reuse the same 67 tied passages with upstream rights. A single
    // object proof must cover all of its passages, even at the cutoff.
    let collection = scope.collection_id;
    let query = [1., 0.];
    let mut tx = pool.begin().await.unwrap();
    let connection = Uuid::new_v4();
    sqlx::query("INSERT INTO connections(id,label,provider,endpoint) VALUES ($1,'Warehouse','fixture','https://fixture.invalid')")
        .bind(connection).execute(&mut *tx).await.unwrap();
    sqlx::query(
        "INSERT INTO knowledge_sources(connection_id,owner_id,anonymous) VALUES ($1,$2,true)",
    )
    .bind(connection)
    .bind(admin)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE knowledge_collections SET origin='synchronized', connection_id=$2, external_id='external' WHERE id=$1")
        .bind(collection).bind(connection).execute(&mut *tx).await.unwrap();
    let mut remote = scope.clone();
    remote.origin = "synchronized".into();
    let access = sqlx::query("INSERT INTO knowledge_object_rights (object_id,principal_id,revision,reader_binding,collection_generation,checked_at,expires_at)
        SELECT id,$2,revision,$3,$4,statement_timestamp(),statement_timestamp()+interval '3 minutes'
        FROM knowledge_objects WHERE collection_id=$1")
        .bind(collection).bind(remote.principal).bind(remote.binding).bind(remote.epoch)
        .execute(&mut *tx).await.unwrap();
    assert_eq!(access.rows_affected(), 1);
    assert_eq!(
        vectors::candidates(&mut tx, &remote, &query).await.unwrap(),
        expected[..50]
    );
    sqlx::query("UPDATE knowledge_object_rights SET reader_binding=gen_random_uuid()")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        vectors::candidates(&mut tx, &remote, &query)
            .await
            .unwrap()
            .is_empty()
    );
    sqlx::query(
        "UPDATE knowledge_object_rights SET reader_binding=$1,expires_at=statement_timestamp()",
    )
    .bind(remote.binding)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(
        vectors::candidates(&mut tx, &remote, &query)
            .await
            .unwrap()
            .is_empty()
    );
    // A different reader's proof must not supply the expired one.
    // Both plan choices must keep seeing the same ties for that reader.
    let mut other = remote.clone();
    other.principal = admin;
    other.binding = sqlx::query_scalar(
        "SELECT binding FROM knowledge_members WHERE principal_id=$1 AND collection_id=$2",
    )
    .bind(admin)
    .bind(collection)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO knowledge_object_rights
        (object_id,principal_id,revision,reader_binding,collection_generation,checked_at,expires_at)
        SELECT object_id,$1,revision,$2,collection_generation,statement_timestamp(),statement_timestamp()+interval '3 minutes'
        FROM knowledge_object_rights WHERE principal_id=$3")
        .bind(admin).bind(other.binding).bind(remote.principal).execute(&mut *tx).await.unwrap();
    for additional in [510_i32, 1] {
        sqlx::query("WITH more AS (
            INSERT INTO principals(id,name,kind)
            SELECT gen_random_uuid(),'Another reader','employee' FROM generate_series(1,$1)
            RETURNING id)
            INSERT INTO knowledge_object_rights (object_id,principal_id,revision,checked_at,expires_at)
            SELECT g.object_id,m.id,g.revision,g.checked_at,g.expires_at
            FROM knowledge_object_rights g CROSS JOIN more m WHERE g.principal_id=$2")
            .bind(additional).bind(admin).execute(&mut *tx).await.unwrap();
        assert!(
            vectors::candidates(&mut tx, &remote, &query)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            vectors::candidates(&mut tx, &other, &query).await.unwrap(),
            expected[..50]
        );
    }
    tx.rollback().await.unwrap();
}

async fn pooled_effort(pool: &sqlx::PgPool, scope: &Scope) {
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    sqlx::query("SELECT '[1,1,0]'::vector::text")
        .execute(&one)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid(), set_config('hnsw.ef_search','77',false),
                set_config('hnsw.iterative_scan','relaxed_order',false),
                set_config('hnsw.max_scan_tuples','7000',false)",
    )
    .fetch_one(&one)
    .await
    .unwrap();
    let read = || {
        sqlx::query_as::<_, (i32, i32, String, i32)>(
        "SELECT pg_backend_pid(),current_setting('hnsw.ef_search')::integer,
                current_setting('hnsw.iterative_scan'),current_setting('hnsw.max_scan_tuples')::integer"
    )
    };
    for (effort, commit) in [
        (None, true),
        (Some(128), true),
        (Some(256), false),
        (None, false),
    ] {
        let mut scope = scope.clone();
        scope.configuration.pgvector_effort = effort
            .map(|v: u16| PgvectorEffort::try_from(v).unwrap())
            .unwrap_or_default();
        let mut tx = one.begin().await.unwrap();
        let ids = vectors::candidates(&mut tx, &scope, &[1., 1., 0.])
            .await
            .unwrap();
        assert_eq!(ids.len(), 2);
        if effort.is_some() {
            assert!(ids[0] < ids[1], "equal distances use citation order");
        }
        assert_eq!(
            read().fetch_one(&mut *tx).await.unwrap(),
            (
                pid,
                i32::from(effort.unwrap_or(77)),
                "strict_order".into(),
                7000
            )
        );
        if commit {
            tx.commit().await.unwrap();
        } else {
            tx.rollback().await.unwrap();
        }
        assert_eq!(
            read().fetch_one(&one).await.unwrap(),
            (pid, 77, "relaxed_order".into(), 7000)
        );
    }
    one.close().await;
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL; exercises HNSW when pgvector 0.8+ is available"]
async fn indexes_require_opt_in_and_never_resurrect_withdrawn_or_cross_collection_hits(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Fixture", "Operator").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let user = store.add_employee(&admin, "Reader").await.unwrap();
    let employee = store
        .authenticate(&store.employee_session(&admin, user.id).await.unwrap())
        .await
        .unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Terms")
        .await
        .unwrap();
    let foreign = store
        .create_collection(&admin, Uuid::new_v4(), "Private")
        .await
        .unwrap();
    let first = store
        .publish_knowledge(&admin, collection, 0, doc("INV-101", "Settlement rules"))
        .await
        .unwrap();
    store
        .publish_knowledge(&admin, collection, 0, doc("INV-102", "A late payer"))
        .await
        .unwrap();
    store
        .publish_knowledge(&admin, foreign, 0, doc("INV-103", "Confidential payer"))
        .await
        .unwrap();
    let lexical = |collection| KnowledgeQuery {
        query: "payer".into(),
        collection_id: Some(collection),
        limit: None,
    };
    let secret = store
        .search_knowledge(&admin, lexical(foreign))
        .await
        .unwrap()[0]
        .citation_id;
    let grant = CollectionGrant {
        principal_id: user.id,
        can_publish: false,
        can_delegate: false,
        expires_at: None,
    };
    let epoch = store
        .set_collection_grant(&admin, collection, 1, user.id, Some(grant))
        .await
        .unwrap();
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Embedding".into(),
                    endpoint: "http://127.0.0.1:1".into(),
                    model: "fixture".into(),
                    data: DataRule::AllAuthorized,
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    teams: Default::default(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    store.company_budget(&admin, 0).await.unwrap();
    let settings = |dimensions| Settings {
        backend: Backend::Pgvector,
        dimensions,
        embedding_profile: profile.id,
        pgvector_effort: Default::default(),
        rerank_profile: None,
        rerank_format: Default::default(),
        team: None,
    };
    assert!(
        store
            .new_search_generation(&employee, collection, settings(3))
            .await
            .is_err()
    );
    let available: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_available_extensions WHERE name='vector')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    if !available {
        assert!(
            store
                .new_search_generation(&admin, collection, settings(3))
                .await
                .is_err()
        );
        assert_eq!(
            store
                .search_knowledge(&employee, lexical(collection))
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(
            store
                .search_generations(&admin, collection)
                .await
                .unwrap()
                .is_empty()
        );
        return;
    }
    sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
        .execute(&pool)
        .await
        .unwrap();
    let mut active = None;
    let mut initial = None;
    for dimensions in [3, 4] {
        let mut configuration = settings(dimensions);
        if dimensions == 4 {
            configuration.pgvector_effort = PgvectorEffort::Exact;
        }
        let id = store
            .new_search_generation(&admin, collection, configuration)
            .await
            .unwrap();
        let shadow = store
            .hybrid_scope(&admin, collection, Some(id), true)
            .await
            .unwrap();
        assert!(
            store
                .activate_search_generation(&admin, collection, id, active)
                .await
                .is_err()
        );
        assert!(
            store
                .hybrid_scope(&employee, collection, Some(id), false)
                .await
                .is_err()
        );
        let mut batch = store.hybrid_index_batch(&shadow).await.unwrap();
        assert_eq!(batch.len(), 2);
        // Receipt insertion orders keys for concurrency. A vector must stay
        // paired with the input citation, even in reverse order.
        batch.reverse();
        let embeddings = batch
            .iter()
            .map(|h| {
                let mut vector = vec![0.; dimensions];
                vector[usize::from(h.external_id == "INV-102")] = 1.;
                vector
            })
            .collect::<Vec<_>>();
        if dimensions == 3 {
            let mut swapped = batch.clone();
            swapped[0].digest.clone_from(&batch[1].digest);
            swapped[1].digest.clone_from(&batch[0].digest);
            assert!(matches!(
                store
                    .commit_hybrid_batch(&shadow, &swapped, &embeddings)
                    .await,
                Err(Error::Conflict(_))
            ));
            assert_eq!(store.hybrid_index_batch(&shadow).await.unwrap().len(), 2);
        }
        store
            .commit_hybrid_batch(&shadow, &batch, &embeddings)
            .await
            .unwrap();
        assert!(store.hybrid_index_batch(&shadow).await.unwrap().is_empty());
        store
            .activate_search_generation(&admin, collection, id, active)
            .await
            .unwrap();
        let indexed: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("oe_dense_{}_hnsw", id.simple()))
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(indexed, dimensions == 3);
        if dimensions == 4 {
            let scope = store
                .hybrid_scope(&employee, collection, None, false)
                .await
                .unwrap();
            assert_eq!(scope.configuration.pgvector_effort, PgvectorEffort::Exact);
            let ordered = store.hybrid_dense(&scope, &[1., 1., 0., 0.]).await.unwrap();
            assert_eq!(ordered.len(), 2);
            assert!(ordered[0] < ordered[1]);
            assert!(!ordered.contains(&secret));
        }
        active = Some(id);
        initial.get_or_insert(id);
    }
    let initial = initial.unwrap();
    store
        .activate_search_generation(&admin, collection, initial, active)
        .await
        .unwrap();
    let context = store
        .hybrid_scope(&employee, collection, None, false)
        .await
        .unwrap();
    let ids = store.hybrid_dense(&context, &[0., 1., 0.]).await.unwrap();
    pooled_effort(&pool, &context).await;
    let options = store.hybrid_options(&employee, collection).await.unwrap();
    assert_eq!(options["reservation"], json!({"calls":1,"max_micros":0}));
    assert_eq!(ids.len(), 2);
    // A count after rollback would miss a speculative history write.
    // Block inserts during ranking and permit one at final hydration.
    sqlx::query("ALTER TABLE knowledge_queries ADD CONSTRAINT no_intermediate_query CHECK (false) NOT VALID")
        .execute(&pool)
        .await
        .unwrap();
    // Simulate an approximate nearest-neighbor miss: lexical and dense
    // disagree at rank one. The other record happens to be newer.
    let tied = store
        .fuse_hybrid(&context, "settlement", &[vec![ids[0]]])
        .await
        .unwrap();
    assert_eq!(tied[0].external_id, "INV-101");
    let stronger = store
        .fuse_hybrid(&context, "settlement", &[vec![ids[0]], vec![ids[0]]])
        .await
        .unwrap();
    assert_eq!(stronger[0].external_id, "INV-102");
    let exact = store
        .fuse_hybrid(
            &context,
            "INV-101",
            &[ids.clone(), vec![secret, ids[0], ids[0]]],
        )
        .await
        .unwrap();
    assert_eq!(exact[0].external_id, "INV-101");
    assert_eq!(exact.len(), 2);
    let proposed = store
        .fuse_hybrid(&context, "paraphrase", &[ids.clone(), vec![secret]])
        .await
        .unwrap();
    assert_eq!(proposed[0].external_id, "INV-102");
    sqlx::query("ALTER TABLE knowledge_queries DROP CONSTRAINT no_intermediate_query")
        .execute(&pool)
        .await
        .unwrap();
    let (receipt, delivered) = store
        .finish_hybrid_with_receipt(&context, &ids[..1], 2, None)
        .await
        .unwrap();
    assert_eq!(delivered[0].citation_id, ids[0]);
    let history = store.knowledge_history(&employee, None).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!((history[0].id, history[0].hits), (receipt, 1));
    assert!(store.finish_hybrid(&context, &[secret], 0).await.is_err());
    assert_eq!(
        store
            .knowledge_history(&employee, None)
            .await
            .unwrap()
            .len(),
        1
    );
    store
        .remove_knowledge(&admin, collection, first.object_id, 1)
        .await
        .unwrap();
    let filtered = store
        .fuse_hybrid(&context, "paraphrase", &[ids])
        .await
        .unwrap();
    assert_eq!(filtered.len(), 1);
    let permit = store
        .reserve_hybrid(
            &employee,
            &context,
            ProcessingPurpose::Embedding,
            Uuid::new_v4(),
            &[],
        )
        .await
        .unwrap();
    store
        .set_collection_grant(&admin, collection, epoch, user.id, None)
        .await
        .unwrap();
    assert!(matches!(
        store.hybrid_options(&employee, collection).await,
        Err(Error::NotFound)
    ));
    assert!(
        store
            .start_model_call(profile.id, permit.origin)
            .await
            .is_err()
    );
    assert!(
        store
            .finish_hybrid(&context, &[filtered[0].citation_id], 0)
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}
