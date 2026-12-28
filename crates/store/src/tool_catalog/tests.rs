use super::*;
use openemployee_domain::presets::Preset;

fn profile() -> ModelProfile {
    serde_json::from_value(json!({
        "label":"Local model", "model":"example", "endpoint":"https://private.invalid/",
        "data":{"scope":"all_authorized"}
    }))
    .unwrap()
}

fn role() -> RolePack {
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json")).unwrap();
    role.capabilities = vec![
        "tracker.issue.read".into(),
        "tracker.issue.rename".into(),
        "web.search".into(),
    ];
    role
}

#[test]
fn classification_uses_the_wire_operation_not_a_tool_name() {
    let connection = Uuid::new_v4();
    let candidate = |provider: &str, op: Value| Candidate {
        id: Uuid::new_v4(),
        provider: provider.into(),
        grant_spec: json!({"connection":connection, "capability":op["capability"], "resource":"demo"}),
        definition: op,
    };
    let model = profile();
    let role = role();
    let controls = CompanyControls::default();
    let describe = |row: Candidate, mode| row.describe(&role, mode, &model, &controls, Utc::now());
    let fake_read = json!({
        "capability":"tracker.issue.read", "method":"post", "path":[{"kind":"literal","text":"mcp"}],
        "mcp":{"name":"read_only","protocol_version":"2025-06-18"},
        "verification":{"kind":"receipt","pointer":"/result/structuredContent/receipt"}
    });
    assert!(describe(candidate("mcp", fake_read.clone()), Mode::Shadow).is_none());
    let tool = describe(candidate("mcp", fake_read), Mode::Supervised).unwrap();
    assert_eq!(tool.effect, EffectKind::Write);
    assert_eq!(tool.review, "required");
    assert!(!tool.title.to_lowercase().contains("read"));
    // The exact built-in Linear GraphQL query is allowed as a read.
    let read = json!(openemployee_domain::presets::linear_issue_read());
    let tool = describe(candidate("linear", read), Mode::Shadow).unwrap();
    assert_eq!(tool.effect, EffectKind::Read);
    assert_eq!(tool.review, "checked_at_use");
    let search = json!(Preset::Searxng.operations()[0]);
    let mut scoped = candidate("searxng", search);
    scoped.grant_spec["resource"] = json!("public");
    let tool = describe(scoped, Mode::Autonomous).unwrap();
    assert_eq!(tool.review, "required");
}

#[test]
fn expired_or_changed_binding_does_not_appear_in_search() {
    let connection = Uuid::new_v4();
    let id = Uuid::new_v4();
    let now = Utc::now();
    let role = role();
    let model = profile();
    let mut operation = json!(Preset::Linear.operations()[1]);
    let mut grant = json!({
        "connection":connection,"capability":"tracker.issue.rename","resource":"ENG-21",
        "arguments":{"title":["Private draft"]},"expires_at":now
    });
    let describe = |definition: &Value, grant: &Value| {
        Candidate {
            id,
            provider: "linear".into(),
            grant_spec: grant.clone(),
            definition: definition.clone(),
        }
        .describe(
            &role,
            Mode::Supervised,
            &model,
            &CompanyControls::default(),
            now,
        )
    };
    assert!(describe(&operation, &grant).is_none());
    grant["expires_at"] = json!(now + chrono::Duration::hours(1));
    assert!(describe(&operation, &grant).is_some());
    operation["arguments"]["title"]["allowed"] = json!(["Different title"]);
    assert!(describe(&operation, &grant).is_none());
    assert!(describe(&json!({}), &grant).is_none());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn changes_to_employee_access_and_data_policy_take_effect_on_the_next_read(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Project team").await.unwrap().id;
    let model = store
        .register_model(
            &admin,
            crate::RegisterModel {
                profile: profile(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let app = store
        .register_connection(
            &admin,
            crate::NewConnection {
                label: "Issues".into(),
                provider: "linear".into(),
                endpoint: "https://private.invalid/issues".into(),
                operations: Preset::Linear.operations(),
                team_id: Some(team),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let mut bindings = Vec::new();
    for capability in ["tracker.issue.read", "tracker.issue.rename"] {
        let grant = serde_json::from_value(json!({
            "connection":app,"capability":capability,"resource":"ENG-21"
        }))
        .unwrap();
        bindings.push(store.allow_binding(&admin, team, grant).await.unwrap());
    }
    let role = role();
    let digest = store.publish_role(&admin, role.clone()).await.unwrap();
    let seat = store
        .deploy(
            &admin,
            crate::Deploy {
                team_id: team,
                name: "Coordinator".into(),
                role: role.role,
                digest,
                mode: Mode::Shadow,
                primary: model,
                fallback: None,
                company_requests: false,
                bindings: bindings.iter().copied().collect(),
            },
        )
        .await
        .unwrap();
    let get = || store.seat_tools(&admin, seat, Search::default());
    let page = get().await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, bindings[0]);
    assert_eq!(page.items[0].review, "checked_at_use");
    sqlx::query("UPDATE seats SET paused=true WHERE id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    assert!(get().await.unwrap().items.is_empty());
    sqlx::query("UPDATE seats SET paused=false,mode='supervised' WHERE id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(get().await.unwrap().items.len(), 2);
    // The binding remains valid but its source is no longer permitted.
    let source = format!("connection.{}", app.simple());
    for (permitted, expected) in [
        (vec!["human.request"], 0),
        (vec!["human.request", &source], 2),
    ] {
        sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{data}',$2) WHERE id=$1")
            .bind(model)
            .bind(json!({"scope":"sources","names":permitted}))
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(get().await.unwrap().items.len(), expected);
    }
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"require_review":["tracker.issue.read"],"deny_capabilities":["tracker.issue.rename"]}))
        .bind(admin.id()).execute(&pool).await.unwrap();
    let reviewed = get().await.unwrap();
    assert_eq!(reviewed.items.len(), 1);
    assert_eq!(reviewed.items[0].review, "required");
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(2,$1,$2)")
        .bind(json!({"deny_model_sources":[source]}))
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(get().await.unwrap().items.is_empty());
    sqlx::query(
        "INSERT INTO company_control_versions(revision,rules,created_by) VALUES(3,'{}',$1)",
    )
    .bind(admin.id())
    .execute(&pool)
    .await
    .unwrap();
    // A changed eligible binding cannot silently replace the deployed grant.
    sqlx::query("UPDATE eligible_bindings SET grant_spec=jsonb_set(grant_spec,'{resource}',to_jsonb('ENG-22'::text)) WHERE id=$1")
        .bind(bindings[0]).execute(&pool).await.unwrap();
    let current = get().await.unwrap();
    assert_eq!(current.items.len(), 1);
    assert_eq!(current.items[0].id, bindings[1]);
    store
        .revoke(&admin, crate::Revocable::Connection, app)
        .await
        .unwrap();
    assert!(get().await.unwrap().items.is_empty());
}
