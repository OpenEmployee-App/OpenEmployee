use super::*;
use openemployee_domain::presets::Preset;
use openemployee_store::{
    NewConnection, Revocable, TeamsBinding, TeamsConfig, TeamsIntake, TeamsRoute,
};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_group_gap_during_acceptance_keeps_the_teams_request_and_reply_route_held(pool: PgPool) {
    interrupted_teams_request(pool, Removal::Route).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn rejoining_a_group_during_the_audit_wait_does_not_restore_a_teams_offer(pool: PgPool) {
    interrupted_teams_request(pool, Removal::Member).await;
}

enum Removal {
    Route,
    Member,
}

async fn interrupted_teams_request(pool: PgPool, remove: Removal) {
    let chat = Chat::new(pool).await;
    let f = &chat.fixture;
    let group = f.group_only().await;
    let (task, case, proof) = chat.offer().await;
    let current = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_build_array(t.input,t.revision,t.state,to_jsonb(r))
             FROM tasks t JOIN task_reply_routes r ON t.id=r.task_id WHERE t.id=$1",
        )
        .bind(task)
        .fetch_one(&f.pool)
    };
    let original = current().await.unwrap();
    let hold = f.pause_read().await;
    let change = async {
        f.waiting().await;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            match remove {
                Removal::Route => f.group(group, 1, true, false).await,
                Removal::Member => {
                    // Neither edit may wait on the unchanged seat assignment.
                    f.group(group, 1, false, true).await;
                    f.group(group, 2, true, true).await;
                }
            }
        })
        .await
        .expect("group edit waited on the decision's seat lock");
        hold.commit().await.unwrap();
    };
    let path = format!("quarantine/{case}/accept");
    tokio::join!(f.call(&f.author, &path, Some(proof), STALE), change);
    // Re-adding a route references the locked seat, so it can only finish
    // after the interrupted task revision has rolled back.
    if matches!(remove, Removal::Route) {
        f.group(group, 2, true, true).await;
    }
    assert_eq!(current().await.unwrap(), original);
    assert_eq!(
        f.call(&f.token, "quarantine?history=true", None, StatusCode::OK)
            .await["items"][0]["status"],
        "stale"
    );
    assert!(f.core.claim_live().await.unwrap().is_none());
    let settled: bool = sqlx::query_scalar(
        "SELECT seat_request_granted($1,$2) AND NOT EXISTS(
          SELECT FROM oe_audit_evidence WHERE task_id=$3 AND event IN ('task.revised','quarantine.mask_accepted'))",
    ).bind(f.seat).bind(f.employee.id()).bind(task).fetch_one(&f.pool).await.unwrap();
    assert!(settled);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn only_the_bound_requester_releases_the_mask_without_moving_the_thread(pool: PgPool) {
    let chat = Chat::new(pool).await;
    let f = &chat.fixture;
    let (task, id, proof) = chat.offer().await;
    install(&f.pool).await.unwrap();
    let path = format!("quarantine/{id}/accept");
    let route = || {
        sqlx::query_scalar::<_, Value>(
            "SELECT to_jsonb(r) FROM task_reply_routes r WHERE task_id=$1",
        )
        .bind(task)
        .fetch_one(&f.pool)
    };
    let prior = route().await.unwrap();
    let (_, other, _) = chat.offer().await;
    f.call(
        &f.author,
        &format!("quarantine/{other}/accept"),
        Some(proof.clone()),
        STALE,
    )
    .await;
    f.call(
        &f.author,
        &path,
        Some(proof.clone()),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(&f.author, &path, Some(proof), STALE).await;
    assert_eq!(route().await.unwrap(), prior);
    let lease = f.core.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task);
    let plan = f.core.plan_live(&lease).await.unwrap();
    assert_eq!(
        plan.input,
        json!({"source":"teams","request":"Check reference [redacted] and [redacted] with finance."})
    );
    assert!(plan.tools.is_empty());
    let history = f
        .call(&f.token, "quarantine?history=true", None, StatusCode::OK)
        .await;
    assert_eq!(history["items"][0]["id"], id);
    assert_eq!(history["items"][0]["status"], "released");
    assert_eq!(history["items"][0]["source"], "teams");
    let retained:Vec<(String,Uuid)>=sqlx::query_as(
        "SELECT event,actor_id FROM oe_audit_evidence WHERE task_id=$1 AND event LIKE 'quarantine.%' ORDER BY seq")
        .bind(task).fetch_all(&f.pool).await.unwrap();
    assert_eq!(
        retained,
        [
            ("quarantine.mask_offered".to_owned(), f.admin.id()),
            ("quarantine.mask_previewed".to_owned(), f.employee.id()),
            ("quarantine.mask_accepted".to_owned(), f.employee.id()),
        ]
    );
    f.core
        .revoke(&f.admin, Revocable::Connection, chat.connection)
        .await
        .unwrap();
    assert!(matches!(
        f.core
            .start_model_call(
                plan.model.id,
                openemployee_store::CallOrigin::Task(plan.reservation)
            )
            .await,
        Err(Error::Denied)
    ));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&f.pool)
            .await
            .unwrap(),
        0
    );
    assert!(matches!(f.core.plan_live(&lease).await, Err(Error::Denied)));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn rebind_policy_and_revocation_close_the_old_review_without_releasing_content(pool: PgPool) {
    let chat = Chat::new(pool).await;
    let f = &chat.fixture;
    let other = f.core.authenticate(&f.other).await.unwrap();
    for reason in ["rebind", "policy", "remove_requester", "revoke"] {
        let (task, id, proof) = chat.offer().await;
        match reason {
            "rebind" => {
                chat.bind(other.id()).await;
                chat.bind(f.employee.id()).await;
            }
            "remove_requester" => {
                for allowed in [false, true] {
                    f.core
                        .set_requester(&f.admin, f.seat, f.employee.id(), allowed)
                        .await
                        .unwrap();
                }
            }
            "policy" => {
                let source = format!("connection.{}", chat.connection.simple());
                for (revision, denied) in [(0, vec![source]), (1, vec![])] {
                    f.call(
                        &f.token,
                        "policy",
                        Some(json!({"expected_revision":revision,
                        "rules":{"deny_model_sources":denied}})),
                        StatusCode::OK,
                    )
                    .await;
                }
            }
            _ => f
                .core
                .revoke(&f.admin, Revocable::Connection, chat.connection)
                .await
                .unwrap(),
        }
        f.call(
            &f.author,
            &format!("quarantine/{id}/preview"),
            Some(json!({})),
            STALE,
        )
        .await;
        f.call(
            &f.author,
            &format!("quarantine/{id}/accept"),
            Some(proof),
            STALE,
        )
        .await;
        assert_eq!(
            f.call(&f.author, "quarantine/mine", None, StatusCode::OK)
                .await["items"],
            json!([])
        );
        assert_eq!(
            f.call(&f.token, "quarantine", None, StatusCode::OK).await["items"],
            json!([])
        );
        let history = f
            .call(&f.token, "quarantine?history=true", None, StatusCode::OK)
            .await;
        assert_eq!(history["items"][0]["id"], id);
        assert_eq!(history["items"][0]["status"], "stale");
        let held: (String, i64) = sqlx::query_as("SELECT state,revision FROM tasks WHERE id=$1")
            .bind(task)
            .fetch_one(&f.pool)
            .await
            .unwrap();
        assert_eq!(held, ("waiting".to_string(), 1));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM oe_audit_evidence WHERE event='quarantine.mask_accepted'"
        )
        .fetch_one(&f.pool)
        .await
        .unwrap(),
        0
    );
}

struct Chat {
    fixture: Fixture,
    connection: Uuid,
    actor: Uuid,
    tenant: Uuid,
}

impl Chat {
    async fn new(pool: PgPool) -> Self {
        let fixture = Fixture::new(pool).await;
        let preset = Preset::Teams;
        let connection = fixture
            .core
            .register_connection(
                &fixture.admin,
                NewConnection {
                    provider: "teams".into(),
                    label: "Private channel".into(),
                    team_id: None,
                    endpoint: preset.default_endpoint().unwrap().into(),
                    operations: preset.operations(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let tenant = Uuid::new_v4();
        fixture
            .core
            .configure_teams(
                &fixture.admin,
                connection,
                TeamsConfig {
                    tenant,
                    bot_app_id: Uuid::new_v4(),
                    service_url: "https://example.invalid/fixture".into(),
                    jwks_endpoint: None,
                },
            )
            .await
            .unwrap();
        fixture
            .core
            .route_teams(
                &fixture.admin,
                connection,
                TeamsRoute {
                    conversation: "restricted-room".into(),
                    seat_id: fixture.seat,
                },
            )
            .await
            .unwrap();
        let mut private = rule("PRIVATE-NUMBER");
        private.source = format!("connection.{}", connection.simple());
        fixture
            .core
            .set_source_rules(
                &fixture.admin,
                fixture.seat,
                UpdateSources {
                    expected_revision: 1,
                    rules: vec![
                        private,
                        SourceRule {
                            id: "secondary".into(),
                            mode: DetectionMode::Redact,
                            ..rule("OTHER-CODE")
                        },
                    ],
                },
            )
            .await
            .unwrap();
        let chat = Self {
            fixture,
            connection,
            tenant,
            actor: Uuid::new_v4(),
        };
        chat.bind(chat.fixture.employee.id()).await;
        chat
    }

    async fn bind(&self, employee_id: Uuid) {
        let f = &self.fixture;
        f.core
            .bind_teams_actor(
                &f.admin,
                self.connection,
                TeamsBinding {
                    object_id: self.actor,
                    employee_id,
                },
            )
            .await
            .unwrap();
    }

    async fn blocked(&self) -> (Uuid, String) {
        let f = &self.fixture;
        let task = f
            .core
            .intake_teams(TeamsIntake {
                connection: self.connection,
                tenant: self.tenant,
                actor: self.actor,
                conversation: "restricted-room".into(),
                event_id: Uuid::new_v4().to_string(),
                text: "Check reference PRIVATE-NUMBER and OTHER-CODE with finance.".into(),
            })
            .await
            .unwrap()
            .task_id;
        let lease = f.core.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task);
        assert!(matches!(
            f.core.plan_live(&lease).await,
            Err(Error::Conflict("required content was blocked"))
        ));
        f.core.hold(&lease, "blocked").await.unwrap();
        let queue = f.call(&f.token, "quarantine", None, StatusCode::OK).await;
        let first = &queue["items"][0];
        assert_eq!(first["source"], "teams");
        assert_eq!(first["status"], "pending");
        for private in [
            "OTHER-CODE",
            "restricted-room",
            "Private channel",
            &self.actor.to_string(),
        ] {
            assert!(!queue.to_string().contains(private));
        }
        (task, first["id"].as_str().unwrap().to_owned())
    }

    async fn offer(&self) -> (Uuid, String, Value) {
        let (task, id) = self.blocked().await;
        let f = &self.fixture;
        f.offer(&id).await;
        let path = format!("quarantine/{id}/preview");
        f.call(&f.other, &path, Some(json!({})), MISSING).await;
        f.call(&f.token, &path, Some(json!({})), StatusCode::FORBIDDEN)
            .await;
        let preview = f
            .call(&f.author, &path, Some(json!({})), StatusCode::OK)
            .await;
        assert_eq!(
            preview["request"],
            "Check reference [redacted] and [redacted] with finance."
        );
        let proof = json!({"task_revision":preview["task_revision"],"digest":preview["digest"]});
        (task, id, proof)
    }
}
