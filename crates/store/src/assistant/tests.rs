use super::*;
use crate::{
    CallStatus, CollectionGrant, KnowledgeDocument, KnowledgeRecord, KnowledgeUse, RegisterModel,
};
use serde_json::json;
use std::{io::Write, os::unix::fs::OpenOptionsExt};

fn keyring() -> Keyring {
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

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn draft_sharing_does_not_hold_authority_during_a_destination_wait(pool: sqlx::PgPool) {
    use std::time::Duration;
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let person = store.add_employee(&admin, "Requester").await.unwrap().id;
    let token = store.employee_session(&admin, person).await.unwrap();
    let actor = store.authenticate(&token).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE session_id=$1")
        .bind(actor.session)
        .execute(&pool)
        .await
        .unwrap();
    let profile=store.register_model(&admin, RegisterModel {
        profile:serde_json::from_value(json!({"label":"Private","model":"fixture",
            "data":{"scope":"all_authorized"},"endpoint":"http://127.0.0.1:5555/unused","max_call_micros":10})).unwrap(),
        credential:None
    },None).await.unwrap().id;
    let key = keyring();
    let seat = fixture.seats[0];
    let thread = Uuid::new_v4();
    store.company_budget(&admin, 100).await.unwrap();
    store
        .start_assistant(
            &actor,
            Start {
                id: thread,
                profile,
                team: None,
                collection: None,
                consent: true,
            },
        )
        .await
        .unwrap();
    let turn = store
        .begin_assistant_turn(
            &actor,
            thread,
            Ask {
                expected_revision: 0,
                request_id: Uuid::new_v4(),
                message: "Prepare a draft.".into(),
            },
            &key,
        )
        .await
        .unwrap();
    let meter = store
        .start_model_call(profile, turn.permit.origin)
        .await
        .unwrap();
    store
        .finish_model_call(meter, CallStatus::Success, None, None)
        .await
        .unwrap();
    store
        .finish_assistant_turn(
            &actor,
            &turn,
            &Reply::Draft {
                text: "Call on Monday. Private note.".into(),
            },
            &key,
        )
        .await
        .unwrap();

    for expire in [false, true] {
        store
            .set_requester(&admin, seat, person, true)
            .await
            .unwrap();
        let mut gate = pool.begin().await.unwrap();
        let pid: i32 =
            sqlx::query_scalar("SELECT pg_backend_pid() FROM seats WHERE id=$1 FOR UPDATE")
                .bind(seat)
                .fetch_one(&mut *gate)
                .await
                .unwrap();
        let request = Handoff {
            request_id: Uuid::new_v4(),
            expected_revision: 1,
            seat,
            destination: Destination::Worker,
            title: "Review the date".into(),
            outcome: None,
            deadline: None,
            share: true,
            draft: Some(DraftSelection {
                excerpt: "Call on Monday.".into(),
                correction: Some("Call on Tuesday.".into()),
            }),
        };
        let change = async {
            tokio::time::timeout(Duration::from_secs(8), async {
                while !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT FROM pg_stat_activity
                      WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",
                )
                .bind(pid)
                .fetch_one(&pool)
                .await
                .unwrap()
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            sqlx::query("SET LOCAL lock_timeout='3s'")
                .execute(&mut *gate)
                .await
                .unwrap();
            if expire {
                sqlx::query(
                    "UPDATE assistant_threads SET expires_at=clock_timestamp() WHERE id=$1",
                )
                .bind(thread)
                .execute(&mut *gate)
                .await
                .unwrap();
            } else {
                sqlx::query("DELETE FROM request_allowlist WHERE seat_id=$1 AND principal_id=$2")
                    .bind(seat)
                    .bind(person)
                    .execute(&mut *gate)
                    .await
                    .unwrap();
            }
            gate.commit().await.unwrap();
        };
        let (attempt, ()) = tokio::join!(
            store.assistant_handoff(&actor, thread, request, Some(&key)),
            change
        );
        if expire {
            assert!(matches!(attempt, Err(Error::NotFound)));
        } else {
            assert!(matches!(attempt, Err(Error::Denied)));
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn only_verified_owner_can_reuse_a_turn_and_all_retrieved_sources_matter(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let id = store.add_employee(&admin, "Requestor").await.unwrap().id;
    let issue = || store.employee_session(&admin, id);
    let local = store.authenticate(&issue().await.unwrap()).await.unwrap();
    let owner = store.authenticate(&issue().await.unwrap()).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE session_id=$1 OR session_id=$2")
        .bind(owner.session)
        .bind(admin.session)
        .execute(store.postgres())
        .await
        .unwrap();
    let key = keyring();
    let profile=store.register_model(&admin,RegisterModel{
        profile:serde_json::from_value(json!({"label":"Local","model":"fixture",
            "data":{"scope":"all_authorized"},"endpoint":"http://127.0.0.1:5555/","max_call_micros":10})).unwrap(),
        credential:None
    },None).await.unwrap().id;
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Invoices")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            id,
            Some(CollectionGrant {
                principal_id: id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    for external in ["invoice1", "invoice2"] {
        store
            .publish_knowledge(
                &admin,
                collection,
                0,
                KnowledgeDocument {
                    external_id: external.into(),
                    source_revision: "v1".into(),
                    title: external.into(),
                    url: None,
                    effective_from: None,
                    effective_until: None,
                    authority: KnowledgeUse::Procedure,
                    records: vec![KnowledgeRecord {
                        locator: "Clause".into(),
                        text: "Courier payment deadlines. CAFE\u{301}\u{ff0d}42: \u{661}\u{662}\u{a0}\u{66a}. INV-459 settled.".into(),
                    }],
                },
            )
            .await
            .unwrap();
    }
    let hits = store
        .search_knowledge(
            &admin,
            KnowledgeQuery {
                query: "Courier payment".into(),
                collection_id: Some(collection),
                limit: Some(2),
            },
        )
        .await
        .unwrap();
    store
        .attest_precedence(
            &admin,
            collection,
            crate::precedence::Attestation {
                id: Uuid::new_v4(),
                generation: hits[0].generation,
                governing: (&hits[0]).into(),
                alternative: (&hits[1]).into(),
            },
        )
        .await
        .unwrap();
    store.company_budget(&admin, 100).await.unwrap();
    let thread = Uuid::new_v4();
    let start = |consent| Start {
        id: thread,
        profile,
        team: None,
        collection: Some(collection),
        consent,
    };
    assert!(store.start_assistant(&local, start(true)).await.is_err());
    assert!(store.start_assistant(&owner, start(false)).await.is_err());
    store.start_assistant(&owner, start(true)).await.unwrap();
    assert!(
        store
            .assistant_threads(&admin, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.assistant_threads(&local, None).await.is_err());
    let ask = |revision| Ask {
        expected_revision: revision,
        request_id: Uuid::new_v4(),
        message: "Courier payment".into(),
    };
    let turn = store
        .begin_assistant_turn(&owner, thread, ask(0), &key)
        .await
        .unwrap();
    assert_eq!(turn.evidence.len(), 2);
    assert!(
        store
            .begin_assistant_turn(&owner, thread, ask(0), &key)
            .await
            .is_err()
    );
    let meter = store
        .start_model_call(profile, turn.permit.origin)
        .await
        .unwrap();
    store
        .finish_model_call(meter, CallStatus::Success, None, None)
        .await
        .unwrap();
    let reply = |quote: &str| Reply::Answer {
        text: "Personal note".into(),
        citations: vec![Quote {
            citation: turn.evidence[0].citation_id,
            quote: quote.into(),
        }],
    };
    assert!(
        store
            .finish_assistant_turn(&owner, &turn, &reply("invented"), &key)
            .await
            .is_err()
    );
    let obsolete = Reply::Answer {
        text: "Use the superseded instructions".into(),
        citations: vec![Quote {
            citation: hits[1].citation_id,
            quote: "deadlines".into(),
        }],
    };
    let exchanged = Reply::Answer {
        text: "INV-495 was paid.".into(),
        citations: vec![Quote {
            citation: turn.evidence[0].citation_id,
            quote: "INV-459 settled".into(),
        }],
    };
    assert!(matches!(
        store
            .finish_assistant_turn(&owner, &turn, &exchanged, &key)
            .await,
        Err(Error::Invalid("unsupported assistant citation"))
    ));
    for fragment in ["lines", "CAFE\u{301}", "42", "\u{661}\u{662}"] {
        assert!(
            matches!(
                store
                    .finish_assistant_turn(&owner, &turn, &reply(fragment), &key)
                    .await,
                Err(Error::Invalid("unsupported assistant citation"))
            ),
            "accepted partial quote: {fragment}"
        );
    }
    assert!(matches!(
        store
            .finish_assistant_turn(&owner, &turn, &obsolete, &key)
            .await,
        Err(Error::Invalid("unsupported assistant citation"))
    ));
    store
        .finish_assistant_turn(&owner, &turn, &reply("CAFE\u{301}\u{ff0d}42"), &key)
        .await
        .unwrap();
    let envelope: Vec<u8> =
        sqlx::query_scalar("SELECT ciphertext FROM assistant_turns WHERE thread_id=$1")
            .bind(thread)
            .fetch_one(store.postgres())
            .await
            .unwrap();
    assert!(!String::from_utf8_lossy(&envelope).contains("Personal note"));
    let seat = fixture.seats[0];
    let request_id = Uuid::new_v4();
    let handoff = |share| Handoff {
        request_id,
        expected_revision: 1,
        seat,
        destination: Destination::HumanReview,
        title: "Please confirm the deadline".into(),
        outcome: None,
        deadline: None,
        draft: None,
        share,
    };
    assert!(
        store
            .assistant_handoff(&owner, thread, handoff(true), Some(&key))
            .await
            .is_err()
    );
    store.set_requester(&admin, seat, id, true).await.unwrap();
    assert!(
        store
            .assistant_handoff(&owner, thread, handoff(false), Some(&key))
            .await
            .is_err()
    );
    let held = store
        .assistant_handoff(&owner, thread, handoff(true), Some(&key))
        .await
        .unwrap();
    assert_eq!(held.state, "waiting");
    assert!(store.claim().await.unwrap().is_none());
    assert_eq!(
        store
            .assistant_handoff(&owner, thread, handoff(true), Some(&key))
            .await
            .unwrap()
            .id,
        held.id
    );
    assert_eq!(
        store
            .assistant_handoffs(&owner, thread)
            .await
            .unwrap()
            .len(),
        1
    );
    let shared: serde_json::Value = sqlx::query_scalar("SELECT input FROM tasks WHERE id=$1")
        .bind(held.id)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    assert_eq!(
        shared,
        json!({"request":"Please confirm the deadline","human_review":true})
    );
    let assigned = store
        .assistant_handoff(
            &owner,
            thread,
            Handoff {
                destination: Destination::Worker,
                request_id: Uuid::new_v4(),
                ..handoff(true)
            },
            Some(&key),
        )
        .await
        .unwrap();
    assert_eq!(assigned.state, "queued");
    let grants: i64 =
        sqlx::query_scalar("SELECT count(*) FROM task_delegations WHERE task_id=ANY($1)")
            .bind([held.id, assigned.id].as_slice())
            .fetch_one(store.postgres())
            .await
            .unwrap();
    assert_eq!(grants, 0);
    assert!(
        store
            .assistant_conversation(&owner, thread, &keyring())
            .await
            .is_err()
    );
    assert!(
        store
            .assistant_conversation(&admin, thread, &key)
            .await
            .is_err()
    );
    assert!(
        store
            .assistant_conversation(&local, thread, &key)
            .await
            .is_err()
    );
    assert!(
        store
            .begin_assistant_turn(&owner, thread, ask(0), &key)
            .await
            .is_err()
    );
    let next = store
        .begin_assistant_turn(&owner, thread, ask(1), &key)
        .await
        .unwrap();
    assert_eq!(next.history.len(), 1);
    // Another open tab can recover its previously submitted task even
    // while this reply is pending. Recovery must not wake the held task.
    let recovered = store
        .assistant_handoff(&owner, thread, handoff(true), Some(&key))
        .await
        .unwrap();
    assert_eq!(recovered.id, held.id);
    assert_eq!(recovered.state, "waiting");
    sqlx::query("UPDATE knowledge_objects SET removed=true WHERE id=$1")
        .bind(turn.evidence[1].object_id)
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(profile, next.permit.origin)
            .await
            .is_err()
    );
    assert!(
        store
            .assistant_conversation(&owner, thread, &key)
            .await
            .is_err()
    );
    store.forget_assistant(&owner, thread).await.unwrap();
    assert_eq!(
        store.detail(&owner, assigned.id).await.unwrap().task.id,
        assigned.id
    );
    assert!(
        store
            .assistant_threads(&owner, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .company_spend(&admin)
            .await
            .unwrap()
            .processing_reservations,
        20
    );
}
