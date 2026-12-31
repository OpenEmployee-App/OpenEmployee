use super::*;
use crate::{api::CredentialKey, execute::Runtime};
use axum::Extension;
use openemployee_store::{
    BindSource, Delegate, Error, Keyring, NewSource, ResearchPolicy, ResearchSettings,
    SelectSource, Step,
};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

mod independent;
mod matrix;

#[derive(Clone, Copy, PartialEq)]
enum Scenario {
    Live,
    Indexed,
    Departure,
    DeliveryDeparture,
    Independent,
    NoPriorSearch,
    LiveWithdrawal,
    Matrix,
    Mixed,
    BeforeDispatch,
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn delegated_worker_reads_are_private_version_bound_and_not_transferable(pool: sqlx::PgPool) {
    review(pool, Scenario::Live).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn delegated_reread_withdraws_the_employees_changed_indexed_copy(pool: sqlx::PgPool) {
    review(pool, Scenario::Indexed).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn departure_during_a_personal_read_withholds_the_returned_draft(pool: sqlx::PgPool) {
    review(pool, Scenario::Departure).await;
}

async fn review(pool: sqlx::PgPool, scenario: Scenario) {
    let synchronized = !matches!(scenario, Scenario::Live | Scenario::LiveWithdrawal);
    let disputed = matches!(scenario, Scenario::NoPriorSearch | Scenario::LiveWithdrawal);
    let depart = scenario == Scenario::Departure;
    let independent = matches!(
        scenario,
        Scenario::Independent | Scenario::DeliveryDeparture | Scenario::Matrix | Scenario::Mixed
    );
    let gate = Arc::new(independent::ReadGate::default());
    let upstream = gate.clone();
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let seen = reads.clone();
    let request_arrived = Arc::new(tokio::sync::Notify::new());
    let release_reply = Arc::new(tokio::sync::Notify::new());
    let on_request = request_arrived.clone();
    let before_reply = release_reply.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (store, admin, seat) = crate::workspace::tests::workspace_fixture(
        pool.clone(),
        &format!("{base}/model"),
        &["document.read"],
    )
    .await;
    let app=routes()
        .route("/repos/owner/repo/issues",get(move|headers:HeaderMap|async move{
            assert_eq!(headers[header::AUTHORIZATION],"Bearer index-only");
            let mut docs=vec![json!({"number":19,"state":"open","title":"Terms","body":"Internal: due Friday",
                "updated_at":"2026-01-10T10:00:00Z"})];
            if scenario==Scenario::Matrix { docs.push(matrix::invoice()); }
            Json(docs.into_iter().map(|doc|repository_tests::github_row(&headers,"owner/repo",doc)).collect::<Vec<_>>())
        }))
        .route("/repos/owner/repo/issues/20",get(move|headers:HeaderMap|async move{
            if scenario==Scenario::Matrix && headers[header::AUTHORIZATION]=="Bearer personal-only" {
                return Ok(Json(repository_tests::github_row(&headers,"owner/repo",matrix::invoice())));
            }
            Err(StatusCode::NOT_FOUND)
        }))
        .route("/repos/owner/repo/issues/19",get(move|headers:HeaderMap|{
            let (seen, upstream)=(seen.clone(), upstream.clone());
            async move{
                let worker = headers[header::AUTHORIZATION]=="Bearer worker-only";
                let current = if worker {
                    assert!(independent);
                    upstream.worker_reads.fetch_add(1,Ordering::SeqCst);
                    true
                } else {
                    assert_eq!(headers[header::AUTHORIZATION],"Bearer personal-only");
                    let n=seen.fetch_add(1,Ordering::SeqCst);
                    upstream.before_response().await?;
                    disputed || independent || n<3+usize::from(synchronized)
                };
                Ok::<_,StatusCode>(Json(repository_tests::github_row(&headers,"owner/repo",json!({"number":19,"state":"open","title":"Terms","body":if current {"Internal: due Friday"}else{"Internal: due Monday"},
                    "updated_at":"2026-01-10T10:00:00Z"}))))
            }
        }))
        .route("/model",post(move |Json(req):Json<Value>|{
            let (arrived,release)=(on_request.clone(),before_reply.clone());
            async move{
            let input=req["messages"][1]["content"].as_str().unwrap();
            assert!(input.contains("Internal: due Friday") && input.contains("Check the deadline"));
            assert!(!input.contains("personal-only")&&!input.contains("unrelated"));
            assert!(req.get("tools").is_none());
            if depart {
                arrived.notify_one();
                release.notified().await;
            }
            Json(json!({"choices":[{"message":{"content":json!({"report":"Deadline: Friday"}).to_string()}}]}))
        }})).layer(Extension(CredentialKey(Some(key.clone())))).with_state(store.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let employee = store.add_employee(&admin, "Employee").await.unwrap().id;
    let issued = store.employee_session(&admin, employee).await.unwrap();
    let local = store.authenticate(&issued).await.unwrap();
    let token = store.employee_session(&admin, employee).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE digest=$1")
        .bind({
            use sha2::Digest;
            sha2::Sha256::digest(token.as_bytes()).to_vec()
        })
        .execute(&pool)
        .await
        .unwrap();
    let verified = store.authenticate(&token).await.unwrap();
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let connection = store
        .register_knowledge_source(
            &admin,
            NewSource {
                label: "Project".into(),
                endpoint: format!("{base}/repos/owner/repo"),
                provider: "github.issues".into(),
                index_credential: synchronized.then(|| "index-only".into()),
            },
            Some(&key),
        )
        .await
        .unwrap();
    let collection = store
        .select_source(
            &admin,
            connection,
            SelectSource {
                label: "Issues".into(),
                external_id: "issues".into(),
                synchronized,
            },
        )
        .await
        .unwrap();
    let config = store.research_settings(&admin, seat).await.unwrap();
    let worker = serde_json::from_value(config["principal_id"].clone()).unwrap();
    for (n, principal_id) in [employee, worker].into_iter().enumerate() {
        store
            .set_collection_grant(
                &admin,
                collection,
                n as i64 + 1,
                principal_id,
                Some(CollectionGrant {
                    principal_id,
                    can_publish: false,
                    can_delegate: principal_id == employee,
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
    }
    let duty = config["duties"][0]["id"].as_str().unwrap().to_owned();
    store
        .configure_research(
            &admin,
            seat,
            ResearchSettings {
                revision: 0,
                role_digest: config["role_digest"].as_str().unwrap().into(),
                policy: Some(ResearchPolicy {
                    duty: duty.clone(),
                    collections: [collection].into(),
                    deep: false,
                    longer_brief_replies: false,
                    brief_reply_tokens: None,
                    direct_brief_replies: false,
                    guided_brief_replies: false,
                    review_packet_findings: false,
                }),
            },
        )
        .await
        .unwrap();
    let personal_identity = store
        .bind_source_identity(
            &verified,
            connection,
            BindSource {
                principal_id: employee,
                subject: "account".into(),
                credential: "personal-only".into(),
                expires_at: Utc::now() + chrono::Duration::days(7),
            },
            &key,
        )
        .await
        .unwrap();
    let grant = |standing| Delegate {
        id: Uuid::new_v4(),
        collection,
        seat,
        item: "19".into(),
        purpose: "Check the deadline".into(),
        duty: duty.clone(),
        standing,
        expires_at: Utc::now() + chrono::Duration::days(3),
    };
    assert!(matches!(
        store.delegate_source(&local, grant(false)).await,
        Err(Error::Denied)
    ));
    let id = store
        .delegate_source(&verified, grant(false))
        .await
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let proof = || {
        sqlx::query_scalar::<_, chrono::DateTime<Utc>>(
            "SELECT expires_at FROM knowledge_object_rights WHERE principal_id=$1",
        )
        .bind(employee)
        .fetch_one(&pool)
    };
    if synchronized {
        assert!(poll(&store, &key).await.unwrap());
    }
    let prior = if synchronized && scenario != Scenario::NoPriorSearch {
        client
            .post(format!(
                "{base}/api/v1/knowledge/collections/{collection}/lookup"
            ))
            .bearer_auth(&token)
            .json(&json!({"query":"Friday"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let hits = store
            .search_knowledge(
                &verified,
                KnowledgeQuery {
                    collection_id: Some(collection),
                    query: "Friday".into(),
                    limit: None,
                },
            )
            .await
            .unwrap();
        Some((hits[0].citation_id, proof().await.unwrap()))
    } else {
        None
    };
    let choices = store
        .delegation_choices(&verified, collection)
        .await
        .unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0]["seat"], seat.to_string());
    assert!(store.delegation_choices(&local, collection).await.is_err());
    let input = |id: Uuid| json!({"personal_research":id,"request":"unrelated"});
    if matches!(
        scenario,
        Scenario::Matrix | Scenario::Mixed | Scenario::BeforeDispatch
    ) {
        let paths = independent::Paths {
            store: &store,
            admin: &admin,
            employee: &verified,
            worker,
            connection,
            collection,
            seat,
            client: &client,
            key: &key,
            base: &base,
            token: &token,
            gate: &gate,
        };
        if scenario == Scenario::Mixed {
            Box::pin(paths.check_mixed(id, prior.unwrap().0)).await;
        } else if scenario == Scenario::BeforeDispatch {
            Box::pin(paths.before_dispatch(id)).await;
        } else {
            Box::pin(paths.matrix(id, &issued, personal_identity)).await;
        }
        server.abort();
        return;
    }
    assert!(
        store
            .submit(&local, seat, "Private review", input(id), "issued")
            .await
            .is_err()
    );
    let task = store
        .submit(&verified, seat, "Private review", input(id), "verified")
        .await
        .unwrap();
    assert_eq!(
        store
            .submit(&verified, seat, "Private review", input(id), "verified")
            .await
            .unwrap()
            .id,
        task.id
    );
    assert!(
        store
            .submit(&verified, seat, "Private review", input(id), "second")
            .await
            .is_err()
    );
    let runtime = Runtime::new(std::time::Duration::from_secs(10)).unwrap();
    if depart {
        let other = Store::from_pool(pool.clone()).await.unwrap();
        let leave = async {
            tokio::time::timeout(
                std::time::Duration::from_secs(8),
                request_arrived.notified(),
            )
            .await
            .unwrap();
            independent::close(&other, &admin, employee).await;
            release_reply.notify_one();
        };
        let (result, ()) = tokio::join!(runtime.step(&store, Some(&key)), leave);
        assert_eq!(result.unwrap(), Step::Held { task_id: task.id });
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "no second personal read after departure"
        );
        assert!(store.authenticate(&issued).await.is_err());
        assert!(store.authenticate(&token).await.is_err());
        assert!(proof().await.is_err());
        assert!(
            store
                .resolve_knowledge_hit(&verified, prior.unwrap().0)
                .await
                .is_err()
        );
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT d.report IS NULL AND a.revoked_at IS NOT NULL
            AND i.revoked_at IS NOT NULL AND octet_length(i.secret)=0
            FROM task_delegations d JOIN knowledge_delegations a ON a.id=d.grant_id
            JOIN knowledge_identities i ON i.id=a.identity_id WHERE a.id=$1 AND d.task_id=$2"
            )
            .bind(id)
            .bind(task.id)
            .fetch_one(&pool)
            .await
            .unwrap()
        );
        assert!(store.personal_evidence(&admin, task.id).await.is_err());
        server.abort();
        return;
    }
    assert_eq!(
        runtime.step(&store, Some(&key)).await.unwrap(),
        Step::Held { task_id: task.id }
    );
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2 + usize::from(prior.is_some())
    );
    if independent || disputed {
        let paths = independent::Paths {
            store: &store,
            admin: &admin,
            employee: &verified,
            connection,
            worker,
            collection,
            seat,
            client: &client,
            key: &key,
            base: &base,
            token: &token,
            gate: &gate,
        };
        if scenario == Scenario::DeliveryDeparture {
            Box::pin(paths.close_during_delivery(task.id, grant(true))).await;
        } else if scenario == Scenario::Independent {
            Box::pin(paths.exercise(task.id, personal_identity, grant(true))).await;
        } else {
            Box::pin(paths.newer_denial(task.id, grant(true), synchronized)).await;
        }
        server.abort();
        return;
    }
    let report = |session: &str| {
        client
            .get(format!(
                "{base}/api/v1/knowledge/tasks/{}/private-report",
                task.id
            ))
            .bearer_auth(session)
            .send()
    };
    assert_eq!(
        report(&issued).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let body: Value = report(&token)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["report"], "Deadline: Friday");
    if let Some((citation, expiry)) = prior {
        assert_eq!(proof().await.unwrap(), expiry);
        assert!(
            store
                .resolve_knowledge_hit(&verified, citation)
                .await
                .is_ok()
        );
    }
    let view = store.delegated_sources(&verified).await.unwrap();
    assert_eq!(view[0].tasks[0]["ready"], true);
    assert_eq!(report(&token).await.unwrap().status(), StatusCode::CONFLICT);
    if let Some((citation, _)) = prior {
        assert!(matches!(
            store.resolve_knowledge_hit(&verified, citation).await,
            Err(Error::NotFound)
        ));
    }
    assert!(
        !serde_json::to_string(&store.detail(&admin, task.id).await.unwrap())
            .unwrap()
            .contains("Friday")
    );
    let standing = store.delegate_source(&verified, grant(true)).await.unwrap();
    let a = store
        .submit(&verified, seat, "Another", input(standing), "again")
        .await
        .unwrap();
    let b = store
        .submit(&verified, seat, "Additional", input(standing), "more")
        .await
        .unwrap();
    let check = |id: Uuid| {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM active_task_delegations WHERE task_id=$1
        AND valid_until<=now()+interval '24 hours')",
        )
        .bind(id)
        .fetch_one(&pool)
    };
    assert!(check(a.id).await.unwrap() && check(b.id).await.unwrap());
    store
        .revise(&verified, a.id, 1, "Changed", json!({}))
        .await
        .unwrap();
    assert!(!check(a.id).await.unwrap());
    let moving = store
        .submit(&verified, seat, "Move", input(standing), "move")
        .await
        .unwrap();
    let (team, model, role, digest): (Uuid, Uuid, String, String) =
        sqlx::query_as("SELECT team_id,primary_model,role,role_digest FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    let standby = store
        .deploy(
            &admin,
            openemployee_store::Deploy {
                team_id: team,
                name: "Standby".into(),
                role,
                digest,
                mode: openemployee_domain::Mode::Supervised,
                primary: model,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    store.transfer(&admin, moving.id, standby, 1).await.unwrap();
    assert!(!check(moving.id).await.unwrap());
    let expired = store
        .submit(&verified, seat, "Expired", input(standing), "expired")
        .await
        .unwrap();
    sqlx::query("UPDATE task_delegations SET expires_at=clock_timestamp() WHERE task_id=$1")
        .bind(expired.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!check(expired.id).await.unwrap());
    store.revoke_delegation(&verified, standing).await.unwrap();
    assert!(!check(b.id).await.unwrap());
    store.cancel(&verified, task.id, 1).await.unwrap();
    assert!(store.personal_evidence(&verified, task.id).await.is_err());
    let membership = store.delegate_source(&verified, grant(true)).await.unwrap();
    let leave = store
        .submit(&verified, seat, "Exit", input(membership), "leave")
        .await
        .unwrap();
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(employee)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!check(leave.id).await.unwrap());
    sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
        .bind(employee)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!check(leave.id).await.unwrap());
    server.abort();
}
