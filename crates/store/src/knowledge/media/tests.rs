use super::*;
use crate::{CallStatus, CollectionGrant, RegisterModel};
use std::time::Instant;

mod drive;

async fn mark(store: &Store, run: &Run) {
    let meter = store
        .start_model_call(run.permit.model.id, run.permit.origin)
        .await
        .unwrap();
    store
        .finish_model_call(meter, CallStatus::Success, None, None)
        .await
        .unwrap();
}

fn yes(config: Uuid) -> Consent {
    Consent {
        configuration: config,
        request_id: Uuid::new_v4(),
        process: true,
        recording: true,
        transcribe: false,
    }
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn pre_coverage_recording_retains_real_gaps_but_not_a_claim_of_completeness(
    pool: sqlx::PgPool,
) {
    use sqlx::migrate::Migrator;
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 152)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let old = Store { pool: pool.clone() };
    let token = old.bootstrap("Media", "Owner").await.unwrap();
    let owner = old.authenticate(&token).await.unwrap();
    let collection = old
        .create_collection(&owner, Uuid::new_v4(), "Recordings")
        .await
        .unwrap();
    let profile = old
        .register_model(
            &owner,
            RegisterModel {
                profile: serde_json::from_value(json!({"label":"Fixture","model":"synthetic",
            "data":{"scope":"all_authorized"},"endpoint":"http://127.0.0.1:5111/model",
            "max_call_micros":0}))
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let config = old
        .configure_media(
            &owner,
            collection,
            Update {
                expected: None,
                settings: Some(Settings {
                    profile_id: profile,
                    team_id: None,
                    dimensions: 2,
                    model_revision: "v1".into(),
                }),
            },
        )
        .await
        .unwrap()
        .unwrap();
    let doc = crate::KnowledgeDocument {
        external_id: "meeting".into(),
        title: "Review".into(),
        source_revision: "v1".into(),
        url: None,
        authority: crate::KnowledgeUse::Reference,
        effective_from: None,
        effective_until: None,
        records: (0..4)
            .map(|i| crate::KnowledgeRecord {
                locator: format!("Clip {i}"),
                text: "Meeting record".into(),
            })
            .collect(),
    };
    let receipt = old
        .publish_knowledge(&owner, collection, 0, doc.clone())
        .await
        .unwrap();
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1 ORDER BY ordinal")
            .bind(receipt.object_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(ids.len(), 4);
    for (i, (start_ms, end_ms)) in [
        (30000, 39001),
        (10000, 20000),
        (20000, 25001),
        (50000, 60000),
    ]
    .iter()
    .enumerate()
    {
        sqlx::query("INSERT INTO knowledge_media_segments(citation_id,config_id,source_sha256,projection_sha256,locator,embedding)
            VALUES($1,$2,repeat('a',64),repeat('b',64),$3,ARRAY[1.,0.])")
            .bind(ids[i]).bind(config).bind(json!({"kind":"audio","start_ms":start_ms,"end_ms":end_ms}))
            .execute(&pool).await.unwrap();
    }
    let upgraded = Store::from_pool(pool).await.unwrap();
    let proof = upgraded.media_provenance(&owner, ids[0]).await.unwrap();
    assert!(proof.get("transcript").is_none());
    assert_eq!(
        proof["coverage"],
        json!({"kind":"audio","intervals_ms":[[10000,25001],[30000,39001],[50000,60000]],
        "gaps_ms":[[0,10000],[25001,30000],[39001,50000]],"truncated":null})
    );
    let newer = crate::KnowledgeDocument {
        source_revision: "v2".into(),
        ..doc
    };
    upgraded
        .publish_knowledge(&owner, collection, receipt.revision, newer)
        .await
        .unwrap();
    assert!(upgraded.media_provenance(&owner, ids[0]).await.is_err());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn cross_modal_ranking_requires_current_coverage_and_an_independent_reader(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store
        .bootstrap("Local media", "Administrator")
        .await
        .unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let member = store.add_employee(&admin, "Editor").await.unwrap();
    let source = store
        .create_collection(&admin, Uuid::new_v4(), "Photos")
        .await
        .unwrap();
    let reader = store
        .authenticate(&store.employee_session(&admin, member.id).await.unwrap())
        .await
        .unwrap();
    let unverified = store
        .authenticate(&store.employee_session(&admin, member.id).await.unwrap())
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE session_id=$1 OR session_id=$2")
        .bind(admin.session)
        .bind(reader.session)
        .execute(store.postgres())
        .await
        .unwrap();
    let grant = || {
        Some(CollectionGrant {
            principal_id: member.id,
            can_publish: false,
            can_delegate: false,
            expires_at: None,
        })
    };
    let epoch = store
        .set_collection_grant(&admin, source, 1, member.id, grant())
        .await
        .unwrap();
    store.company_budget(&admin, 200).await.unwrap();
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: serde_json::from_value(
                    json!({"label":"Fixture","model":"synthetic","data":{"scope":"all_authorized"},
            "endpoint":"http://127.0.0.1:5111/model","max_call_micros":5}),
                )
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let settings = || Update {
        expected: None,
        settings: Some(Settings {
            profile_id: profile,
            team_id: None,
            dimensions: 2,
            model_revision: "v1".into(),
        }),
    };
    assert!(
        store
            .configure_media(&reader, source, settings())
            .await
            .is_err()
    );
    let config = store
        .configure_media(&admin, source, settings())
        .await
        .unwrap()
        .unwrap();
    assert!(
        store
            .configure_media(&admin, source, settings())
            .await
            .is_err()
    );
    assert!(
        store
            .media_scope(
                &reader,
                source,
                Consent {
                    process: false,
                    ..yes(config)
                },
                InputKind::Text,
                None
            )
            .await
            .is_err()
    );
    assert!(
        store
            .media_scope(
                &reader,
                source,
                Consent {
                    recording: false,
                    ..yes(config)
                },
                InputKind::Audio,
                None
            )
            .await
            .is_err()
    );
    assert!(
        store
            .media_scope(&unverified, source, yes(config), InputKind::Text, None)
            .await
            .is_err()
    );
    let file = |name: &str, revision: i64| Source {
        external_id: name.into(),
        title: format!("Meeting {name}"),
        expected_revision: revision,
        sha256: openemployee_domain::sha256(format!("{name}:{revision}").as_bytes()),
    };
    let transcribe = || Consent {
        transcribe: true,
        ..yes(config)
    };
    for (kind, document) in [
        (InputKind::Audio, None),
        (InputKind::Video, Some(file("film", 0))),
    ] {
        assert!(
            store
                .media_scope(&admin, source, transcribe(), kind, document)
                .await
                .is_err()
        );
    }
    let scope = store
        .media_scope(
            &admin,
            source,
            transcribe(),
            InputKind::Audio,
            Some(file("recording", 0)),
        )
        .await
        .unwrap();
    let reserved = store.reserve_media(&admin, scope).await.unwrap();
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_model_sources":["knowledge.media.transcript"]}))
        .bind(admin.id())
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(matches!(
        store
            .start_model_call(profile, reserved.permit.origin)
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .media_scope(
                &admin,
                source,
                transcribe(),
                InputKind::Audio,
                Some(file("recording", 0))
            )
            .await,
        Err(Error::Denied)
    ));
    assert!(
        store
            .media_scope(
                &reader,
                source,
                yes(config),
                InputKind::Video,
                Some(file("board", 0))
            )
            .await
            .is_err()
    );
    for (name, kind, location, vector) in [
        (
            "board",
            InputKind::Video,
            Locator::Video { at_ms: 5000 },
            vec![1., 0.],
        ),
        (
            "minutes",
            InputKind::Audio,
            Locator::Audio {
                start_ms: 0,
                end_ms: 9500,
            },
            vec![0., 1.],
        ),
        (
            "diagram",
            InputKind::Pdf,
            Locator::Image {
                page: Some(2),
                canvas: [160, 160],
                region: [0, 0, 80, 80],
            },
            vec![0.8, 0.6],
        ),
    ] {
        let scope = store
            .media_scope(&admin, source, yes(config), kind, Some(file(name, 0)))
            .await
            .unwrap();
        let run = store.reserve_media(&admin, scope).await.unwrap();
        mark(&store, &run).await;
        let mut locations = vec![location];
        if kind == InputKind::Video {
            locations.extend([Locator::Video { at_ms: 20000 }, Locator::Video { at_ms: 0 }]);
        }
        let mut vectors = vec![vec![-1., 0.]; locations.len()];
        vectors[0] = vector;
        let review = store
            .stage_media(
                &admin,
                &run,
                locations
                    .into_iter()
                    .map(|locator| Segment {
                        locator,
                        projection_sha256: "b".repeat(64),
                        description: "Schedule".into(),
                        transcript: None,
                    })
                    .collect(),
                vectors,
                true,
            )
            .await
            .unwrap();
        if kind == InputKind::Video {
            assert_eq!(
                json!(review.coverage),
                json!({"kind":"video","sample_times_ms":[0,5000,20000],
                "soundtrack_indexed":false,"truncated":true})
            );
        }
        assert!(
            store
                .pending_media(&reader, source)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(store.pending_media(&admin, source).await.unwrap().len(), 1);
        assert!(
            store
                .publish_media(&admin, review.id, "changed", true)
                .await
                .is_err()
        );
        assert!(
            store
                .publish_media(&admin, review.id, &review.digest, false)
                .await
                .is_err()
        );
        let receipt = store
            .publish_media(&admin, review.id, &review.digest, true)
            .await
            .unwrap();
        assert_eq!(
            receipt,
            store
                .publish_media(&admin, review.id, &review.digest, true)
                .await
                .unwrap()
        );
    }
    let reserve = async |kind| {
        let scope = store
            .media_scope(&reader, source, yes(config), kind, None)
            .await
            .unwrap();
        store.reserve_media(&reader, scope).await.unwrap()
    };
    let audio = reserve(InputKind::Audio).await;
    mark(&store, &audio).await;
    let rows = store
        .search_media(&reader, &audio, None, vec![vec![3., 0.]], 6, Instant::now())
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].hit.external_id, "board");
    let cited = rows[0].hit.citation_id;
    // The other two frames did not match, yet they were also indexed.
    assert_eq!(
        json!(rows[0].coverage),
        json!({"kind":"video","sample_times_ms":[0,5000,20000],
        "soundtrack_indexed":false,"truncated":true})
    );
    assert_eq!(
        store.media_provenance(&reader, cited).await.unwrap()["coverage"],
        json!(rows[0].coverage)
    );
    assert!(rows[1].coverage.is_none());
    assert_eq!(
        store.media_provenance(&reader, cited).await.unwrap()["locator"]["at_ms"],
        5000
    );
    let text = reserve(InputKind::Text).await;
    mark(&store, &text).await;
    let rows = store
        .search_media(
            &reader,
            &text,
            Some("minutes"),
            vec![vec![1., 0.]],
            8,
            Instant::now(),
        )
        .await
        .unwrap();
    assert_eq!(rows[0].hit.external_id, "minutes");
    assert_eq!(rows[0].location.label(), "Audio / 0-9500 ms");
    assert_eq!(
        json!(rows[0].coverage),
        json!({"kind":"audio","intervals_ms":[[0,9500]],
        "gaps_ms":[],"truncated":true})
    );
    let before = reserve(InputKind::Image).await;
    let changed = store
        .set_collection_grant(&admin, source, epoch, member.id, None)
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(profile, before.permit.origin)
            .await
            .is_err()
    );
    assert!(store.media_provenance(&reader, cited).await.is_err());
    store
        .set_collection_grant(&admin, source, changed, member.id, grant())
        .await
        .unwrap();
    assert!(
        store
            .search_media(&reader, &audio, None, vec![vec![1., 0.]], 8, Instant::now())
            .await
            .is_err()
    );
    let stale = reserve(InputKind::Text).await;
    mark(&store, &stale).await;
    store
        .configure_media(
            &admin,
            source,
            Update {
                expected: Some(config),
                settings: None,
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .search_media(
                &reader,
                &stale,
                Some("board"),
                vec![vec![1., 0.]],
                8,
                Instant::now()
            )
            .await
            .is_err()
    );
}
