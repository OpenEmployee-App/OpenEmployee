use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, header},
    routing::get,
};
use openemployee_domain::{
    Grant, Mode, RolePack,
    integrations::{DataRule, ModelProfile},
};
use openemployee_store::{Deploy, NewConnection, RegisterModel};
use std::sync::{Arc, Mutex};

fn patch(field: &str, independent: bool, versioned: bool) -> Operation {
    let mut definition = json!({
        "capability":format!("invoice.{field}.set"),
        "method":"patch",
        "path":[{"kind":"literal","text":"items"},{"kind":"resource"}],
        "resource_depth":1,
        "arguments":{"value":{"kind":"text","required":true}},
        "body":{(field):{"$arg":"value"}},
        "independent_patch":independent,
        "verification":{
            "kind":"readback",
            "path":[{"kind":"literal","text":"items"},{"kind":"resource"}],
            "pointer":format!("/{field}"),
            "argument":"value"
        }
    });
    if versioned {
        definition["etag_argument"] = json!("version");
        definition["arguments"]["version"] = json!({"kind":"text","required":true});
    }
    serde_json::from_value(definition).unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn disjoint_writes_can_proceed_while_overlaps_and_stale_versions_are_held(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Shared records", "Operator").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Reviewers").await.unwrap();
    let operations = vec![
        patch("status", true, true),
        patch("note", true, false),
        patch("title", false, false),
    ];
    let mut pack: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    pack.capabilities = operations.iter().map(|op| op.capability.clone()).collect();
    let digest = store.publish_role(&admin, pack.clone()).await.unwrap();

    let state = Arc::new(Mutex::new(("open".to_string(), 0)));
    let mock = Router::new().route(
        "/items/invoice-1",
        get({
            let state = state.clone();
            move |headers: HeaderMap| {
                let state = state.clone();
                async move {
                    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
                    let current = state.lock().unwrap();
                    (
                        [(
                            header::ETAG,
                            if current.1 == 0 { "\"v2\"" } else { "\"v3\"" },
                        )],
                        Json(json!({"status":current.0})),
                    )
                }
            }
        })
        .patch({
            let state = state.clone();
            move |headers: HeaderMap, Json(change): Json<Value>| {
                let state = state.clone();
                async move {
                    assert_eq!(headers[header::IF_MATCH], "\"v2\"");
                    assert_eq!(change, json!({"status":"matched"}));
                    let mut target = state.lock().unwrap();
                    target.0 = "matched".to_string();
                    target.1 += 1;
                    Json(json!({"status":target.0}))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let provider = tokio::spawn(async move {
        axum::serve(listener, mock).await.unwrap();
    });
    let model = store
        .register_model(
            &admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Fixture model".into(),
                    endpoint: endpoint.clone(),
                    model: "fixture".into(),
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    data: DataRule::AllAuthorized,
                    teams: Default::default(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let con = store
        .register_connection(
            &admin,
            NewConnection {
                team_id: Some(team.id),
                label: "Invoice fixtures".into(),
                provider: "fixture-http".into(),
                endpoint,
                credential: None,
                operations,
            },
            None,
        )
        .await
        .unwrap();

    let mut proposed = BTreeMap::new();
    for (index, field) in ["status", "note", "status", "title"]
        .into_iter()
        .enumerate()
    {
        let capability = format!("invoice.{field}.set");
        let binding = store
            .allow_binding(
                &admin,
                team.id,
                Grant {
                    capability: capability.clone(),
                    connection: con.id,
                    resource: "invoice-1".into(),
                    include_children: false,
                    require_review: false,
                    expires_at: None,
                    arguments: Default::default(),
                },
            )
            .await
            .unwrap();
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team.id,
                    name: format!("Worker {index}"),
                    role: pack.role.clone(),
                    digest: digest.clone(),
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings: [binding].into(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        let task = store
            .submit(
                &admin,
                seat,
                "Edit invoice",
                json!({}),
                &format!("edit-{index}"),
            )
            .await
            .unwrap();
        let lease = store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task.id);
        let mut effect: Effect = serde_json::from_value(json!({
            "capability":capability,"target":{"connection":con.id,"resource":"invoice-1"},
            "arguments":{"value":"matched"}
        }))
        .unwrap();
        if field == "status" {
            effect.arguments.insert(
                "version".into(),
                json!(if index == 0 { r#""v1""# } else { r#""v2""# }),
            );
        }
        let proposal = store.propose(&lease, effect).await.unwrap();
        assert!(matches!(
            store.prepare_live(&lease, proposal).await.unwrap(),
            Preparation::WaitingReview
        ));
        proposed.insert(task.id, (index, proposal));
    }
    for (task, (_, id)) in &proposed {
        let pending = store.detail(&admin, *task).await.unwrap().review.unwrap();
        assert_eq!(pending.id, *id);
        store.approve(&admin, *id, &pending.digest).await.unwrap();
    }
    let mut active = BTreeMap::new();
    for _ in 0..proposed.len() {
        let lease = store.claim_live().await.unwrap().unwrap();
        let (index, id) = proposed[&lease.task_id()];
        active.insert(index, (lease, id));
    }
    let (first, first_id) = &active[&0];
    let (note, note_id) = &active[&1];
    let (overlap, overlap_id) = &active[&2];
    let (whole, whole_id) = &active[&3];
    let (a, b) = tokio::join!(
        store.prepare_live(first, *first_id),
        store.prepare_live(note, *note_id)
    );
    let Preparation::Dispatch(a) = a.unwrap() else {
        panic!("expected first patch dispatch")
    };
    let Preparation::Dispatch(b) = b.unwrap() else {
        panic!("expected disjoint patch dispatch")
    };
    assert!(matches!(
        store.prepare_live(overlap, *overlap_id).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.prepare_live(whole, *whole_id).await,
        Err(Error::Conflict(_))
    ));

    // No receipt leaves the note locked even after its lease is gone.
    let note_attempt = b.id();
    store
        .finish_live(note, *b, ProviderResult::Uncertain)
        .await
        .unwrap();
    // No attempt identifier went to the provider. A GET cannot distinguish
    // this note from the same text added by a different author.
    assert!(
        store
            .detail(&admin, note.task_id())
            .await
            .unwrap()
            .result_check
            .is_none()
    );
    assert!(matches!(
        store
            .prepare_live_reconciliation(&admin, note_attempt)
            .await,
        Err(Error::Conflict(_))
    ));
    let runtime = Runtime::new(Duration::from_secs(2)).unwrap();
    let result = runtime.exchange(&store, first, &a, None).await;
    assert!(matches!(result, ProviderResult::NotDispatched));
    assert_eq!(state.lock().unwrap().1, 0);
    store.finish_live(first, *a, result).await.unwrap();
    assert!(matches!(
        store.prepare_live(whole, *whole_id).await,
        Err(Error::Conflict(_))
    ));
    let Preparation::Dispatch(fresh) = store.prepare_live(overlap, *overlap_id).await.unwrap()
    else {
        panic!("expected a patch to its own field after version recheck");
    };
    let result = runtime.exchange(&store, overlap, &fresh, None).await;
    assert!(matches!(result, ProviderResult::Verified { .. }));
    store.finish_live(overlap, *fresh, result).await.unwrap();
    assert_eq!(state.lock().unwrap().1, 1);
    provider.abort();
}
