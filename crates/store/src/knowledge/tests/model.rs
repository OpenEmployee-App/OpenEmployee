use super::*;
use crate::{CallOrigin, CallStatus, ProcessingPurpose, ProcessingRequest, RegisterModel};

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn knowledge_dispatch_requires_the_same_session_and_every_manifest(pool: sqlx::PgPool) {
    let (store, admin, reader, collection) = setup(pool.clone()).await;
    let other = store
        .authenticate(&store.employee_session(&admin, reader.id()).await.unwrap())
        .await
        .unwrap();
    let profile = store
        .register_model(
            &admin,
            RegisterModel {
                profile: serde_json::from_value(
                    json!({"label":"Fixture","endpoint":"http://127.0.0.1:1",
            "model":"fixture","data":{"scope":"all_authorized"},"max_call_micros":0}),
                )
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    store.company_budget(&admin, 0).await.unwrap();
    let mut manifests = vec![];
    let mut inputs = vec![];
    for (name, text) in [
        ("E-183", "Sample before tax."),
        ("E-196", "Rates vary by region."),
        ("E-225", "Includes freight."),
    ] {
        store
            .publish_knowledge(&reader, collection, 0, doc(name, "v1", text))
            .await
            .unwrap();
        let hit = store
            .search_knowledge(&reader, query(name))
            .await
            .unwrap()
            .remove(0);
        manifests.push(
            store
                .record_evidence(&reader, profile, std::slice::from_ref(&hit))
                .await
                .unwrap(),
        );
        inputs.push(hit);
    }
    let bare = ProcessingRequest {
        purpose: ProcessingPurpose::Knowledge,
        profile,
        team: None,
        request_id: Uuid::new_v4(),
        sources: vec!["knowledge.search".into()],
    };
    assert!(store.reserve_processing(&reader, bare).await.is_err());
    assert!(
        store
            .reserve_knowledge(&admin, profile, None, Uuid::new_v4(), &manifests)
            .await
            .is_err()
    );
    for invalid in [
        vec![],
        vec![manifests[0], manifests[0]],
        vec![manifests[0], Uuid::new_v4()],
    ] {
        assert!(
            store
                .reserve_knowledge(&reader, profile, None, Uuid::new_v4(), &invalid)
                .await
                .is_err()
        );
    }
    let reserve = || store.reserve_knowledge(&reader, profile, None, Uuid::new_v4(), &manifests);
    let permitted = reserve().await.unwrap();
    let meter = store
        .start_model_call(profile, permitted.origin)
        .await
        .unwrap();
    store
        .finish_model_call(meter, CallStatus::Success, None, None)
        .await
        .unwrap();
    store.check_processing(&reader, &permitted).await.unwrap();
    assert!(store.check_processing(&other, &permitted).await.is_err());
    let changed = reserve().await.unwrap();
    let CallOrigin::Processing(id) = changed.origin else {
        unreachable!()
    };
    // Same authorized collections, same operator and model; reversing the
    // saved manifest order must still invalidate the submitted context.
    sqlx::query("UPDATE knowledge_model_evidence SET manifests=$2 WHERE reservation_id=$1")
        .bind(id)
        .bind(manifests.iter().rev().copied().collect::<Vec<_>>())
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(profile, changed.origin)
            .await
            .is_err()
    );
    let missing = reserve().await.unwrap();
    store
        .remove_knowledge(&reader, collection, inputs[2].object_id, 1)
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(profile, missing.origin)
            .await
            .is_err()
    );
    assert!(store.check_processing(&reader, &permitted).await.is_err());
    let stale = store
        .reserve_knowledge(&reader, profile, None, Uuid::new_v4(), &manifests[..2])
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE session_id=$1")
        .bind(reader.session)
        .execute(&pool)
        .await
        .unwrap();
    assert!(store.start_model_call(profile, stale.origin).await.is_err());
    let reissued = store
        .reserve_knowledge(&other, profile, None, Uuid::new_v4(), &manifests[..2])
        .await
        .unwrap();
    store
        .attest_precedence(
            &other,
            collection,
            precedence::Attestation {
                id: Uuid::new_v4(),
                generation: 1,
                governing: precedence::Passage::from(&inputs[0]),
                alternative: precedence::Passage::from(&inputs[1]),
            },
        )
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(profile, reissued.origin)
            .await
            .is_err()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}
