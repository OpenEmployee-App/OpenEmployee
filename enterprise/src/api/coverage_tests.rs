use super::*;
use crate::entitlement::tests::{claims, issue, signer};
use openemployee_domain::{Mode, RolePack};
use openemployee_store::{Deploy, WorkspaceProvider, WorkspacePurpose, WorkspaceRequest};
use serde_json::{Value, json};

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn counts_deployments_including_pauses_not_people_drafts_or_assistants(pool: sqlx::PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let token = core
        .bootstrap("Coverage fixture", "Local admin")
        .await
        .unwrap();
    let admin = core.authenticate(&token).await.unwrap();
    let employee = core.add_employee(&admin, "Human operator").await.unwrap();
    let first = core.add_team(&admin, "Operations").await.unwrap().id;
    let second = core.add_team(&admin, "Projects").await.unwrap().id;
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let pack: RolePack =
        serde_json::from_str(include_str!("../../../fixtures/roles/operations.json")).unwrap();
    let role = pack.role.clone();
    let digest = core.publish_role(&admin, pack).await.unwrap();
    let model = core
        .register_model(
            &admin,
            serde_json::from_value(json!({"profile":{
                "label":"Test profile","endpoint":"http://127.0.0.1:8000/v1","model":"fixture",
                "data":{"scope":"all_authorized"},"max_call_micros":0
            }}))
            .unwrap(),
            None,
        )
        .await
        .unwrap()
        .id;

    // A draft, a personal assistant and an agent identity each have a different
    // lifecycle from a deployed employee. None adds a production seat.
    sqlx::query("INSERT INTO assistant_threads(id,owner_id,profile_id) VALUES($1,$2,$3)")
        .bind(Uuid::new_v4())
        .bind(employee.id)
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("WITH created AS (INSERT INTO onboarding_sessions(id,editor_id,team_id,create_key,brief_digest)
        VALUES($1,$2,$3,$4,'draft') RETURNING id)
        INSERT INTO onboarding_revisions(session_id,revision,request_id,change_kind,profile_id,state)
        SELECT id,1,$5,'draft',$6,'{}' FROM created")
        .bind(Uuid::new_v4()).bind(admin.id()).bind(first).bind(Uuid::new_v4())
        .bind(Uuid::new_v4()).bind(model).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO principals(id,name,kind) VALUES($1,'Unassigned','agent')")
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .unwrap();
    let empty = licenses.seat_coverage().await.unwrap();
    assert_eq!(empty.configured_production, 0);

    let deploy = |team_id, mode, name: &str| Deploy {
        team_id,
        mode,
        name: name.into(),
        role: role.clone(),
        digest: digest.clone(),
        primary: model,
        fallback: None,
        bindings: Default::default(),
        company_requests: false,
    };
    core.deploy(&admin, deploy(first, Mode::Shadow, "Shadow review"))
        .await
        .unwrap();
    sqlx::query("INSERT INTO model_replay_checks(profile_id,role,role_digest,evidence) VALUES($1,$2,$3,'{}')")
        .bind(model).bind(&role).bind(&digest).execute(&pool).await.unwrap();
    let auto = core
        .deploy(&admin, deploy(second, Mode::Autonomous, "Autonomous"))
        .await
        .unwrap();
    let worker = core
        .deploy(&admin, deploy(first, Mode::Supervised, "Supervised"))
        .await
        .unwrap();
    let staged = core
        .deploy(&admin, deploy(first, Mode::Supervised, "Pending release"))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE seats SET paused=true, release_pending=true, public_profile=false WHERE id=$1",
    )
    .bind(staged)
    .execute(&pool)
    .await
    .unwrap();
    core.pause_seat(&admin, auto, true).await.unwrap();
    let before = licenses.seat_coverage().await.unwrap();
    assert_eq!(
        (before.configured_production, before.paused_production),
        (3, 2)
    );
    assert_eq!(
        (before.supervised, before.autonomous, before.excluded_shadow),
        (2, 1, 1)
    );
    core.pause_seat(&admin, auto, false).await.unwrap();
    // This production employee only calls APIs. A workspace is never required
    // to leave coverage, and returning paused is still a configured seat.
    core.retire_workspace(&admin, auto, 30).await.unwrap();
    let archived_api = licenses.seat_coverage().await.unwrap();
    assert_eq!(
        (
            archived_api.configured_production,
            archived_api.paused_production,
            archived_api.excluded_retired,
            archived_api.autonomous
        ),
        (2, 1, 1, 0)
    );
    core.restore_workspace(&admin, auto).await.unwrap();
    let paused_api = licenses.seat_coverage().await.unwrap();
    assert_eq!(
        (
            paused_api.configured_production,
            paused_api.paused_production,
            paused_api.excluded_retired,
            paused_api.autonomous
        ),
        (3, 2, 0, 1)
    );
    core.pause_seat(&admin, auto, false).await.unwrap();
    core.configure_workspace_host("coverage", WorkspaceProvider::Simulated, 1, 0)
        .await
        .unwrap();
    core.request_workspace(
        &admin,
        worker,
        WorkspaceRequest {
            host: "coverage".into(),
            purpose: WorkspacePurpose::Code,
            seconds: 60,
        },
    )
    .await
    .unwrap();
    core.retire_workspace(&admin, worker, 30).await.unwrap();
    let retired = licenses.seat_coverage().await.unwrap();
    assert_eq!(
        (
            retired.configured_production,
            retired.paused_production,
            retired.excluded_retired
        ),
        (2, 1, 1)
    );
    core.restore_workspace(&admin, worker).await.unwrap();
    let restored = licenses.seat_coverage().await.unwrap();
    assert_eq!(
        (
            restored.configured_production,
            restored.paused_production,
            restored.excluded_retired
        ),
        (3, 2, 0)
    );

    // Contract terms never restrict deployment or alter the signed grant.
    let original = claims(empty.organization_id, Utc::now());
    let status = licenses.import(&issue(&issuer, &original)).await.unwrap();
    assert_eq!(status.seat_coverage.unwrap().configured_production, 3);
    for n in 1..=4 {
        core.deploy(
            &admin,
            deploy(second, Mode::Supervised, &format!("Extra {n}")),
        )
        .await
        .unwrap();
    }
    assert_eq!(
        licenses
            .status()
            .await
            .unwrap()
            .seat_coverage
            .unwrap()
            .configured_production,
        7
    );
    assert_eq!(licenses.require().await.unwrap(), original);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn admin_only_snapshot_excludes_replay_and_does_not_require_a_paid_grant(pool: sqlx::PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = core.seed_fixture().await.unwrap();
    let actor = core.authenticate(&fixture.admin_token).await.unwrap();
    let employee = core.add_employee(&actor, "Private employee").await.unwrap();
    let token = core.employee_session(&actor, employee.id).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let app = license_routes().with_state(Official { core, licenses });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!(
        "http://{}/api/v1/enterprise",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let coverage = format!("{root}/seat-coverage");
    let license = format!("{root}/license");
    let get = |url: &str| client.get(url).bearer_auth(&fixture.admin_token);
    assert_eq!(
        client.get(&coverage).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        client
            .get(&coverage)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .post(&coverage)
            .bearer_auth(&fixture.admin_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );

    let response = get(&coverage)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let snapshot: Value = response.json().await.unwrap();
    let org: Uuid = serde_json::from_value(snapshot["organization_id"].clone()).unwrap();
    let _: DateTime<Utc> = serde_json::from_value(snapshot["observed_at"].clone()).unwrap();
    assert_eq!(
        snapshot,
        json!({
            "organization_id":org,"observed_at":snapshot["observed_at"],
            "configured_production":0,"paused_production":0,"supervised":0,"autonomous":0,
            "excluded_shadow":0,"excluded_replay":3,"excluded_retired":0
        })
    );
    let status: Value = get(&license)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["state"], "unlicensed");
    assert_eq!(status["seat_coverage"]["excluded_replay"], 3);
    let signed = claims(org, Utc::now());
    let imported: Value = client
        .post(&license)
        .bearer_auth(&fixture.admin_token)
        .json(&json!({"key":issue(&issuer,&signed)}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imported["effective"], json!(signed));
    assert_eq!(imported["seat_coverage"]["configured_production"], 0);
    assert_eq!(imported["seat_coverage"]["excluded_replay"], 3);
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(actor.id())
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        get(&coverage).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    server.abort();
}
