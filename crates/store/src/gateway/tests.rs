use super::*;
use crate::{CallStatus, RegisterModel, UsageQuery};

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn service_scope_survives_key_rotation_and_fences_every_meter(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let session = store.bootstrap("Clients", "Admin").await.unwrap();
    let admin = store.authenticate(&session).await.unwrap();
    let employee = Human::internal(store.add_employee(&admin, "Employee").await.unwrap().id);
    let team = store.add_team(&admin, "Finance").await.unwrap().id;
    let register = |source: &str| RegisterModel {
        profile: serde_json::from_value(json!({"label":"Billing","model":"test",
            "endpoint":"http://127.0.0.1:5555/","data":{"scope":"sources","names":[source]},
            "teams":[team],"max_call_micros":20}))
        .unwrap(),
        credential: None,
    };
    let profile = store
        .register_model(&admin, register(SOURCE), None)
        .await
        .unwrap()
        .id;
    let blocked = store
        .register_model(&admin, register("role.onboarding"), None)
        .await
        .unwrap()
        .id;
    let expiry = Utc::now() + chrono::Duration::hours(1);
    let service = |profile_id| NewService {
        label: "Calculator".into(),
        team_id: Some(team),
        expires_at: expiry,
        requests_per_minute: 20,
        daily_ceiling: 60,
        daily_tokens: 300,
        max_output_tokens: 20,
        models: vec![Binding {
            alias: "billing".into(),
            profile_id,
            operation: Operation::Chat,
        }],
    };
    assert!(matches!(
        store
            .create_gateway_service(&employee, service(profile))
            .await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.create_gateway_service(&admin, service(blocked)).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .create_gateway_service(
                &admin,
                NewService {
                    team_id: None,
                    ..service(profile)
                }
            )
            .await,
        Err(Error::Denied)
    ));
    let id = store
        .create_gateway_service(&admin, service(profile))
        .await
        .unwrap();
    assert!(
        store
            .issue_gateway_key(&admin, id, expiry + chrono::Duration::hours(1))
            .await
            .is_err()
    );
    let first = store.issue_gateway_key(&admin, id, expiry).await.unwrap();
    let next = store.issue_gateway_key(&admin, id, expiry).await.unwrap();
    assert!(store.authenticate(&first.secret).await.is_err());
    assert!(store.gateway_models(&session).await.is_err());
    assert_eq!(
        store.gateway_models(&next.secret).await.unwrap()[0]["id"],
        "billing"
    );
    let request = |request_id| Request {
        request_id,
        operation: Operation::Chat,
        alias: "billing".into(),
        input_bytes: 80,
        max_output_tokens: None,
    };
    store.company_budget(&admin, 40).await.unwrap();
    let request_id = Uuid::new_v4();
    let pending = store
        .reserve_gateway(&first.secret, request(request_id))
        .await
        .unwrap();
    store
        .revoke_gateway(&admin, id, Some(first.id))
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(profile, pending.origin())
            .await
            .is_err()
    );
    assert!(matches!(
        store
            .reserve_gateway(&next.secret, request(request_id))
            .await,
        Err(Error::Conflict(DUPLICATE))
    ));
    // No call was dispatched before rotation. Keep the reservation visible
    // only to admins, never through another service or as a reported zero.
    let held = store.gateway_request(&admin, id, request_id).await.unwrap();
    assert_eq!(held["status"], "reserved");
    assert_eq!(held["reserved_micros"], 20);
    assert_eq!(held["reserved_tokens"], 100);
    for field in [
        "call_id",
        "input_tokens",
        "output_tokens",
        "cost_nanos",
        "cost_source",
    ] {
        assert_eq!(held.get(field), Some(&Value::Null));
    }
    assert!(matches!(
        store.gateway_request(&employee, id, request_id).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .gateway_request(&admin, Uuid::new_v4(), request_id)
            .await,
        Err(Error::NotFound)
    ));
    let inspection: Value = sqlx::query_scalar(
        "SELECT detail FROM history WHERE actor_id=$1 AND event='usage.inspected'",
    )
    .bind(admin.id())
    .fetch_one(store.postgres())
    .await
    .unwrap();
    assert_eq!(inspection, json!({"service": id,"request":null}));
    let reserve = || store.reserve_gateway(&next.secret, request(Uuid::new_v4()));
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    let (a, b) = tokio::join!(
        store.reserve_gateway(&next.secret, request(ids[0])),
        store.reserve_gateway(&next.secret, request(ids[1]))
    );
    let (permitted, accepted) = match (a, b) {
        (Ok(p), Err(Error::Conflict(LIMITED))) => (p, ids[0]),
        (Err(Error::Conflict(LIMITED)), Ok(p)) => (p, ids[1]),
        _ => panic!("exactly one concurrent request should fit the company cap"),
    };
    assert!(store.check_gateway_result(&permitted).await.is_err());
    let meter = store
        .start_model_call(profile, permitted.origin())
        .await
        .unwrap();
    assert!(
        store
            .start_model_call(profile, permitted.origin())
            .await
            .is_err()
    );
    store
        .finish_model_call(meter, CallStatus::Success, None, Some(500))
        .await
        .unwrap();
    store.check_gateway_result(&permitted).await.unwrap();

    // A team's model grant restricts service dispatch. It does not make
    // company-wide gateway charges or the client request ID visible to it.
    let receipt = store.gateway_request(&admin, id, accepted).await.unwrap();
    let call = serde_json::from_value::<Uuid>(receipt["call_id"].clone()).unwrap();
    assert_ne!(call, accepted);
    assert_eq!(receipt["request_id"], json!(accepted));
    assert_eq!(receipt["cost_nanos"], "500");
    assert_eq!(receipt["reserved_micros"], 20);
    let gateway = |team, request| UsageQuery {
        team,
        request,
        purpose: Some("gateway".into()),
        ..Default::default()
    };
    let company = store
        .usage_report(&admin, gateway(None, None))
        .await
        .unwrap();
    assert_eq!(company["recent"].as_array().unwrap().len(), 1);
    let detail = store
        .usage_report(&admin, gateway(None, Some(call)))
        .await
        .unwrap();
    assert_eq!(detail["request"], company["recent"][0]);
    assert_eq!(detail["request"]["cost_nanos"], receipt["cost_nanos"]);
    assert_eq!(detail["request"]["cost_source"], "reported");
    assert_eq!(detail["request"]["reserved_micros"], 20);
    assert_eq!(company["coverage"]["finished_unmetered"], 1);
    assert!(!company.to_string().contains(&accepted.to_string()));
    assert!(!company.to_string().contains(&next.secret));
    store
        .add_membership(&admin, employee.id(), team, "owner")
        .await
        .unwrap();
    let owner = store
        .authenticate(&store.employee_session(&admin, employee.id()).await.unwrap())
        .await
        .unwrap();
    let scoped = store
        .usage_report(&owner, gateway(Some(team), None))
        .await
        .unwrap();
    assert_eq!(scoped["recent"], json!([]));
    assert_eq!(scoped["coverage"]["reserved_micros"], "0");
    assert!(scoped["budget"].is_null());
    assert!(matches!(
        store
            .usage_report(&owner, gateway(Some(team), Some(call)))
            .await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.gateway_request(&owner, id, accepted).await,
        Err(Error::Denied)
    ));
    store.company_budget(&admin, 1000).await.unwrap();
    assert!(matches!(
        store
            .reserve_gateway(
                &next.secret,
                Request {
                    input_bytes: 81,
                    ..request(Uuid::new_v4())
                }
            )
            .await,
        Err(Error::Conflict(LIMITED))
    ));
    reserve().await.unwrap();
    assert!(matches!(reserve().await, Err(Error::Conflict(LIMITED))));
    let services = store.gateway_services(&admin).await.unwrap();
    assert_eq!(services[0]["today"]["reserved_tokens"], 300);
    assert_eq!(services[0]["today"]["known_nanos"], 500);
    assert_eq!(services[0]["today"]["reserved_micros"], 60);
    let with_totals = store
        .gateway_request_snapshot(&admin, id, request_id, true)
        .await
        .unwrap();
    assert_eq!(with_totals["status"], "reserved");
    assert!(with_totals["cost_nanos"].is_null());
    assert_eq!(with_totals["today"], services[0]["today"]);
    assert_eq!(with_totals["today_coverage"], services[0]["today_coverage"]);
    let day = &with_totals["today_coverage"];
    assert_eq!(day["dispatched"], 1);
    assert_eq!(day["finished_unpriced"], 0);
    assert_eq!(day["metered"], 0);
    assert!(day["tokens"].is_null());
    assert_eq!(day["known_nanos"], "500");
    assert!(matches!(
        store
            .gateway_request_snapshot(&owner, id, request_id, true)
            .await,
        Err(Error::Denied)
    ));
    assert!(!services[0].to_string().contains(&first.secret));
    sqlx::query("UPDATE gateway_keys SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(next.id)
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(store.check_gateway_result(&permitted).await.is_err());
    assert!(store.gateway_models(&next.secret).await.is_err());
    store.revoke_gateway(&admin, id, None).await.unwrap();
    let history = || ActivityQuery {
        service: Some(id),
        ..Default::default()
    };
    assert!(matches!(
        store.gateway_activity(&owner, history()).await,
        Err(Error::Denied)
    ));
    let overview = store
        .gateway_activity(&admin, ActivityQuery::default())
        .await
        .unwrap();
    let activity = store.gateway_activity(&admin, history()).await.unwrap();
    assert_eq!(overview["total"], activity["total"]);
    assert_eq!(overview["groups"][0]["label"], "Calculator");
    assert_eq!(overview["groups"][0]["state"], "revoked");
    assert_eq!(overview["recent"], json!([]));
    assert_eq!(activity["groups"][0]["alias"], "billing");
    assert_eq!(activity["total"]["requests"], 3);
    assert_eq!(activity["total"]["dispatched"], 1);
    assert_eq!(activity["total"]["reserved_micros"], "60");
    assert_eq!(activity["total"]["known_nanos"], "500");
    assert!(activity["total"]["tokens"].is_null());
    let reserved = store
        .gateway_activity(
            &admin,
            ActivityQuery {
                status: Some("reserved".into()),
                ..history()
            },
        )
        .await
        .unwrap();
    assert_eq!(reserved["recent"].as_array().unwrap().len(), 2);
    assert_eq!(reserved["total"]["unpriced"], 0);
    assert!(reserved["total"]["known_nanos"].is_null());
    for value in [
        &first.secret,
        &next.secret,
        &accepted.to_string(),
        &request_id.to_string(),
    ] {
        assert!(!activity.to_string().contains(value));
    }
    for selector in [
        ActivityQuery {
            alias: Some("billing".into()),
            ..Default::default()
        },
        ActivityQuery {
            alias: Some("other".into()),
            ..history()
        },
        ActivityQuery {
            before: Some(accepted),
            ..history()
        },
        ActivityQuery {
            status: Some("invalid".into()),
            ..history()
        },
        ActivityQuery {
            from: Some(Utc::now().date_naive() - chrono::Days::new(90)),
            ..history()
        },
    ] {
        assert!(store.gateway_activity(&admin, selector).await.is_err());
    }
    assert_eq!(
        store.gateway_request(&admin, id, request_id).await.unwrap(),
        held
    );
    assert!(store.issue_gateway_key(&admin, id, expiry).await.is_err());
    store.revoke_gateway(&admin, id, None).await.unwrap();
    assert!(matches!(
        store.gateway_services(&owner).await,
        Err(Error::Denied)
    ));
    let events: Vec<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT actor_id, event, detail FROM history WHERE event LIKE 'gateway.%' ORDER BY seq",
    )
    .fetch_all(store.postgres())
    .await
    .unwrap();
    let (a, e) = (admin.id(), employee.id());
    assert_eq!(
        events
            .iter()
            .map(|(actor, event, _)| (*actor, event.as_str()))
            .collect::<Vec<_>>(),
        [
            (e, "gateway.service_creation_denied"),
            (a, "gateway.service_creation_denied"),
            (a, "gateway.service_creation_denied"),
            (a, "gateway.service_created"),
            (a, "gateway.key_issue_denied"),
            (a, "gateway.key_issued"),
            (a, "gateway.key_issued"),
            (a, "gateway.revoked"),
            (a, "gateway.services_inspected"),
            (a, "gateway.revoked"),
            (a, "gateway.key_issue_denied"),
            (a, "gateway.already_revoked"),
            (e, "gateway.services_inspection_denied"),
        ]
    );
    for (_, event, detail) in events {
        if event.ends_with("_denied") || event == "gateway.services_inspected" {
            assert_eq!(detail, json!({}));
        }
        assert!(!detail.to_string().contains("oeg_"));
    }
}
