use super::*;
use openemployee_connectors::{Client, Error as ProviderError};
use openemployee_store::{Error, Keyring, Lease, worker_sources::Refresh};

pub(crate) async fn refresh(
    store: &Store,
    lease: &Lease,
    key: Option<&Keyring>,
    stage: Refresh<'_>,
) -> Result<(), Error> {
    for candidate in store.worker_candidates(lease, stage).await? {
        let (permit, check) = store.begin_worker_read(lease, &candidate).await?;
        let secret = permit.credential(key)?;
        let client =
            Client::new(&permit.provider, &permit.endpoint, &secret).map_err(|_| Error::Denied)?;
        let scope = permit.external_id.as_deref().ok_or(Error::Denied)?;
        let read = client.read_located(scope, &candidate.item).await;
        let confirmed = match read {
            Ok(doc)
                if doc.document.id == candidate.item
                    && doc.document.revision == candidate.revision =>
            {
                let document = sync::normalize(doc, scope)?;
                store
                    .confirm_worker_read(lease, &candidate, &permit, check, &document)
                    .await?
            }
            Ok(_) | Err(ProviderError::Denied | ProviderError::Missing) => false,
            Err(ProviderError::LoginRejected) => {
                store.reject_imap_login(&permit).await?;
                return Err(Error::Denied);
            }
            Err(other) => return Err(Error::Conflict(other.class())),
        };
        if candidate.required && !confirmed {
            return Err(Error::Conflict("required source could not be revalidated"));
        }
    }
    Ok(())
}
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests {
    use super::*;
    use crate::execute::Runtime;
    use axum::{
        Json, Router,
        http::{HeaderMap, header},
        routing::{get, post},
    };
    use openemployee_store::{
        BindSource, CollectionGrant, NewSource, ResearchPolicy, ResearchSettings, SelectSource,
        Step,
    };
    use std::{
        io::Write,
        os::unix::fs::OpenOptionsExt,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn synchronized_worker_uses_own_identity_and_refuses_a_changed_dependency(
        pool: sqlx::PgPool,
    ) {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        f.write_all(Keyring::generate().as_ref()).unwrap();
        let key = Keyring::load(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let reads = Arc::new(AtomicUsize::new(0));
        let models = Arc::new(AtomicUsize::new(0));
        let calls = reads.clone();
        let prompts = models.clone();
        let responses = models.clone();
        let initial = json!({"number":27,"state":"open","title":"Inventory","body":"Coordinator is Amara",
            "updated_at":"2026-08-04T12:00:00Z"});
        let snapshot = initial.clone();
        let app = Router::new()
            .route(
                "/repos/firm/lab/issues",
                get(move |headers: HeaderMap| async move {
                    assert_eq!(headers[header::AUTHORIZATION], "Bearer scan-only");
                    Json(vec![crate::knowledge::repository_tests::github_row(
                        &headers, "firm/lab", snapshot,
                    )])
                }),
            )
            .route(
                "/repos/firm/lab/issues/27",
                get(move |headers: HeaderMap| {
                    let mut current = initial.clone();
                    calls.fetch_add(1, Ordering::SeqCst);
                    if responses.load(Ordering::SeqCst) > 1 {
                        current["body"] = json!("Superseded");
                    }
                    async move {
                        assert_eq!(headers[header::AUTHORIZATION], "Bearer worker-only");
                        Json(crate::knowledge::repository_tests::github_row(
                            &headers, "firm/lab", current,
                        ))
                    }
                }),
            )
            .route(
                "/model",
                post(move |Json(req): Json<Value>| {
                    let round = prompts.fetch_add(1, Ordering::SeqCst);
                    async move {
                        let body = req["messages"][1]["content"].as_str().unwrap();
                        assert!(body.contains("Coordinator is Amara"));
                        assert!(!body.contains("worker-only") && !body.contains("scan-only"));
                        let response = if round == 0 {
                            json!({"kind":"research","request":{"action":"search","query":"Amara"}})
                        } else {
                            json!({"kind":"wait","until":"2099-04-01T10:00:00Z"})
                        };
                        Json(json!({"choices":[{"message":{"content":response.to_string()}}]}))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (store, admin, seat) = crate::workspace::tests::workspace_fixture(
            pool.clone(),
            &format!("{root}/model"),
            &["document.read"],
        )
        .await;
        let settings = store.research_settings(&admin, seat).await.unwrap();
        let worker = serde_json::from_value(settings["principal_id"].clone()).unwrap();
        let app = store
            .register_knowledge_source(
                &admin,
                NewSource {
                    label: "Projects".into(),
                    endpoint: format!("{root}/repos/firm/lab"),
                    provider: "github.issues".into(),
                    index_credential: Some("scan-only".into()),
                },
                Some(&key),
            )
            .await
            .unwrap();
        let collection = store
            .select_source(
                &admin,
                app,
                SelectSource {
                    label: "Lab".into(),
                    external_id: "issues".into(),
                    synchronized: true,
                },
            )
            .await
            .unwrap();
        assert!(poll(&store, &key).await.unwrap());
        store
            .set_collection_grant(
                &admin,
                collection,
                1,
                worker,
                Some(CollectionGrant {
                    principal_id: worker,
                    can_publish: false,
                    can_delegate: false,
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
        store
            .configure_research(
                &admin,
                seat,
                ResearchSettings {
                    revision: 0,
                    role_digest: settings["role_digest"].as_str().unwrap().into(),
                    policy: Some(ResearchPolicy {
                        collections: [collection].into(),
                        deep: false,
                        longer_brief_replies: false,
                        brief_reply_tokens: None,
                        direct_brief_replies: false,
                        guided_brief_replies: false,
                        review_packet_findings: false,
                        duty: settings["duties"][0]["id"].as_str().unwrap().into(),
                    }),
                },
            )
            .await
            .unwrap();
        let identity = store
            .bind_source_identity(
                &admin,
                app,
                BindSource {
                    principal_id: worker,
                    subject: "lab-worker".into(),
                    credential: "worker-only".into(),
                    expires_at: Utc::now() + chrono::Duration::hours(1),
                },
                &key,
            )
            .await
            .unwrap();
        let task = store
            .submit(&admin, seat, "Inventory", json!({}), "source-research")
            .await
            .unwrap()
            .id;
        let runtime = Runtime::new(std::time::Duration::from_secs(20)).unwrap();
        assert_eq!(
            runtime.step(&store, Some(&key)).await.unwrap(),
            Step::Yielded { task_id: task }
        );
        let pinned: i64 =
            sqlx::query_scalar("SELECT count(*) FROM task_knowledge_dependencies WHERE task_id=$1")
                .bind(task)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(pinned, 1);
        let accounts = store.worker_source_accounts(&admin, app).await.unwrap();
        assert_eq!(accounts[0]["identity"], json!(identity));
        assert!(!accounts.to_string().contains("worker-only"));
        let citation: Uuid = sqlx::query_scalar(
            "SELECT citation_id FROM task_knowledge_dependencies WHERE task_id=$1",
        )
        .bind(task)
        .fetch_one(&pool)
        .await
        .unwrap();
        let inaccessible = json!({"knowledge_citations":[citation]});
        assert!(matches!(
            store
                .submit(&admin, seat, "Unseen item", inaccessible, "unseen")
                .await,
            Err(Error::Denied)
        ));
        sqlx::query("UPDATE knowledge_object_rights SET expires_at=statement_timestamp() WHERE principal_id=$1")
            .bind(worker).execute(&pool).await.unwrap();
        let resumed = Store::from_pool(pool.clone()).await.unwrap();
        assert_eq!(
            runtime.step(&resumed, Some(&key)).await.unwrap(),
            Step::Held { task_id: task }
        );
        assert_eq!(models.load(Ordering::SeqCst), 2);
        let attempts: i32 =
            sqlx::query_scalar("SELECT upstream_reads FROM task_research WHERE task_id=$1")
                .bind(task)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(attempts as usize, reads.load(Ordering::SeqCst));
        assert!(attempts >= 4);
        let visible: bool = sqlx::query_scalar("SELECT task_knowledge_current($1)")
            .bind(task)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!visible);
        // A different task now depends on the same item only through an
        // existing handbook edition. A changed read must stop before inference.
        sqlx::query("INSERT INTO seat_handbook_versions(id,seat_id,revision,role_digest,approved_by,entries,sources)
            SELECT gen_random_uuid(),s.id,1,s.role_digest,$2,$3,
                jsonb_build_array(jsonb_build_object('citation_id',d.citation_id,'collection_id',d.collection_id,
                    'binding',d.binding,'generation',d.generation,'revision',d.revision,'digest',d.digest))
            FROM seats s JOIN task_knowledge_dependencies d ON d.principal_id=s.principal_id
            WHERE s.id=$1 AND d.task_id=$4")
            .bind(seat).bind(admin.id()).bind(json!([{"section":"contact","title":"Coordinator","guidance":"Check the directory."}]))
            .bind(task).execute(&pool).await.unwrap();
        let next = store
            .submit(&admin, seat, "Routing exception", json!({}), "next-job")
            .await
            .unwrap();
        let before = reads.load(Ordering::SeqCst);
        assert_eq!(
            runtime.step(&store, Some(&key)).await.unwrap(),
            Step::Held { task_id: next.id }
        );
        assert_eq!(reads.load(Ordering::SeqCst), before + 1);
        assert_eq!(models.load(Ordering::SeqCst), 2);
        store
            .revoke_source_identity(&admin, identity)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM knowledge_object_rights WHERE principal_id=$1",
        )
        .bind(worker)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 0);
        server.abort();
    }
}
