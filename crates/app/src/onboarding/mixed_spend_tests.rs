use super::*;
use openemployee_store::{
    Deploy, ProcessingPurpose, ProcessingRequest, SeatBudget, gateway, media,
};

// Six independent transactions need their own connections while a separate
// observer holds the company ledger. No call to a provider is required.
#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn worker_study_index_media_answer_and_gateway_share_one_remaining_call(pool: sqlx::PgPool) {
    let f = study_fixture(pool.clone(), None).await;
    f.server.abort();
    let s = &f.store;
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(f.editor.id())
        .execute(&pool)
        .await
        .unwrap();
    let profile = s.directory(&f.editor).await.unwrap().pop().unwrap();
    let worker = s
        .deploy(
            &f.editor,
            Deploy {
                team_id: f.team,
                name: "Assigned work".into(),
                role: profile.role,
                digest: profile.role_digest,
                mode: openemployee_domain::Mode::Supervised,
                primary: f.model,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    s.seat_budget(
        &f.editor,
        worker,
        SeatBudget {
            daily_ceiling: 24,
            priority_reserve: 0,
            reserve_priority: 80,
        },
    )
    .await
    .unwrap();
    s.configure_study(&f.editor, f.seat, study_config(f.collection, 1, 24))
        .await
        .unwrap();
    let task = s
        .submit(&f.editor, worker, "Confirm shipment", json!({}), "work")
        .await
        .unwrap();
    let lease = s.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task.id);
    let evidence = study_evidence(&f).await;
    let configuration = s
        .configure_media(
            &f.editor,
            f.collection,
            media::Update {
                expected: None,
                settings: Some(media::Settings {
                    profile_id: f.model,
                    team_id: Some(f.team),
                    dimensions: 2,
                    model_revision: "fixture".into(),
                }),
            },
        )
        .await
        .unwrap()
        .unwrap();
    let expires_at = chrono::Utc::now() + chrono::Duration::hours(2);
    let service = s
        .create_gateway_service(
            &f.editor,
            gateway::NewService {
                label: "Ledger".into(),
                team_id: Some(f.team),
                expires_at,
                requests_per_minute: 10,
                daily_ceiling: 48,
                daily_tokens: 1024,
                max_output_tokens: 8,
                models: vec![gateway::Binding {
                    alias: "local".into(),
                    profile_id: f.model,
                    operation: gateway::Operation::Chat,
                }],
            },
        )
        .await
        .unwrap();
    let key = s
        .issue_gateway_key(&f.editor, service, expires_at)
        .await
        .unwrap();
    let clients = sqlx::postgres::PgPoolOptions::new()
        .min_connections(6)
        .max_connections(6)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(
                    "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL REPEATABLE READ",
                )
                .execute(connection)
                .await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let db = Store::from_pool(clients.clone()).await.unwrap();

    // First prove every path is independently eligible. In the next wave
    // only one can fit, and every loss must be a budget denial.
    for (limit, expected) in [(72, 6), (84, 1)] {
        s.company_budget(&f.editor, limit).await.unwrap();
        let media = db
            .media_scope(
                &f.editor,
                f.collection,
                media::Consent {
                    configuration,
                    request_id: Uuid::new_v4(),
                    process: true,
                    recording: false,
                    transcribe: false,
                },
                media::InputKind::Text,
                None,
            )
            .await
            .unwrap();
        let index = ProcessingRequest {
            purpose: ProcessingPurpose::Indexing,
            profile: f.model,
            team: Some(f.team),
            request_id: Uuid::new_v4(),
            sources: vec!["knowledge.search".into()],
        };
        let gateway = gateway::Request {
            request_id: Uuid::new_v4(),
            operation: gateway::Operation::Chat,
            alias: "local".into(),
            input_bytes: 40,
            max_output_tokens: None,
        };
        let mut gate = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE company_spend IN EXCLUSIVE MODE")
            .execute(&mut *gate)
            .await
            .unwrap();
        let release = async {
            tokio::time::timeout(Duration::from_secs(20),async {
                loop {
                    let waiting:i64=sqlx::query_scalar("SELECT count(DISTINCT pid) FROM pg_locks
                        WHERE locktype='relation' AND relation='company_spend'::regclass
                        AND mode='RowShareLock' AND NOT granted AND pg_backend_pid()=ANY(pg_blocking_pids(pid))")
                        .fetch_one(&mut *gate).await.unwrap();
                    if waiting==6 { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.expect("all six admissions must reach the same budget");
            gate.commit().await.unwrap();
        };
        let (work, study, index, media, answer, gateway, ()) = tokio::join!(
            db.plan_live(&lease),
            db.claim_study(),
            db.reserve_processing(&f.editor, index),
            db.reserve_media(&f.editor, media),
            db.reserve_knowledge(&f.editor, f.model, Some(f.team), Uuid::new_v4(), &evidence),
            db.reserve_gateway(&key.secret, gateway),
            release
        );
        let study = study.unwrap();
        let mut accepted = usize::from(study.is_some());
        for result in [
            work.map(drop),
            index.map(drop),
            media.map(drop),
            answer.map(drop),
            gateway.map(drop),
        ] {
            match result {
                Ok(()) => accepted += 1,
                Err(Error::Conflict(_)) => {}
                Err(err) => panic!("unexpected admission error: {err}"),
            }
        }
        assert_eq!(accepted, expected);
        let receipt = s.company_spend(&f.editor).await.unwrap();
        assert_eq!(
            receipt.task_reservations + receipt.processing_reservations,
            limit
        );
        assert_eq!(receipt.probe_reservations, 0);
        if let Some(study) = study {
            s.finish_study(study.id, None).await.unwrap();
        }
        sqlx::query("UPDATE seat_study_settings SET next_scan=clock_timestamp() WHERE seat_id=$1")
            .bind(f.seat)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    clients.close().await;
}
