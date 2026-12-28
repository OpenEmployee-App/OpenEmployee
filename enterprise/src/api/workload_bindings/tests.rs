use super::*;
mod lifecycle;
use crate::{
    delivery::Delivery,
    entitlement::tests::{claims, issue, signer},
    licenses::Licenses,
};
use openemployee_domain::{Mode, RolePack};
use openemployee_store::{Deploy, Human, NewConnection, Store, TeamsConfig};

struct Fixture {
    pool: PgPool,
    site: Official,
    admin: Human,
    token: String,
    ordinary: String,
    connection: Uuid,
    request: Value,
    seat: Uuid,
    bot: Uuid,
    term: Claims,
    url: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        Self::create(pool, true).await
    }

    async fn create(pool: PgPool, lifecycle: bool) -> Self {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let token = core
            .bootstrap("Workload fixture", "Local owner")
            .await
            .unwrap();
        let admin = core.authenticate(&token).await.unwrap();
        let (signing, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let term = claims(licenses.status().await.unwrap().organization_id, Utc::now());
        licenses.import(&issue(&signing, &term)).await.unwrap();
        Delivery::install(&pool).await.unwrap();
        if lifecycle {
            install(&pool).await.unwrap();
        } else {
            sqlx::raw_sql(include_str!("../workload_bindings.sql"))
                .execute(&pool)
                .await
                .unwrap();
        }
        let team = core
            .add_team(&admin, "Internal operations")
            .await
            .unwrap()
            .id;
        let employee = core.add_employee(&admin, "Manager").await.unwrap().id;
        core.add_membership(&admin, employee, team, "owner")
            .await
            .unwrap();
        let ordinary = core.employee_session(&admin, employee).await.unwrap();
        let connection = core
            .register_connection(
                &admin,
                NewConnection {
                    team_id: Some(team),
                    label: "Channel lookups".into(),
                    provider: "teams".into(),
                    endpoint: Preset::Teams.default_endpoint().unwrap().into(),
                    credential: None,
                    operations: Preset::Teams.operations(),
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let tenant = Uuid::new_v4();
        let bot = Uuid::new_v4();
        core.configure_teams(
            &admin,
            connection,
            TeamsConfig {
                tenant,
                bot_app_id: bot,
                service_url: "https://smba.trafficmanager.net/amer/".into(),
                jwks_endpoint: None,
            },
        )
        .await
        .unwrap();
        let binding = core
            .allow_binding(
                &admin,
                team,
                Grant {
                    capability: CAPABILITY.into(),
                    connection,
                    resource: format!("{}/19:operations@thread.tacv2", Uuid::new_v4()),
                    include_children: false,
                    require_review: true,
                    expires_at: None,
                    arguments: Default::default(),
                },
            )
            .await
            .unwrap();
        let mut pack: RolePack =
            serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json"))
                .unwrap();
        pack.capabilities.push(CAPABILITY.into());
        let role = pack.role.clone();
        let digest = core.publish_role(&admin, pack).await.unwrap();
        let primary = core
            .register_model(
                &admin,
                serde_json::from_value(json!({"profile":{
                    "label":"Fixture","endpoint":"http://127.0.0.1:8000/v1","model":"fixture",
                    "data":{"scope":"all_authorized"},"max_call_micros":0
                }}))
                .unwrap(),
                None,
            )
            .await
            .unwrap()
            .id;
        let seat = core
            .deploy(
                &admin,
                Deploy {
                    team_id: team,
                    name: "Operations reviewer".into(),
                    role,
                    digest,
                    primary,
                    mode: Mode::Supervised,
                    fallback: None,
                    bindings: [binding].into(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        let request = json!({"seat_id":seat,"expected_seat_revision":1,"binding_id":binding,
            "tenant_id":tenant,"client_id":Uuid::new_v4(),"issuer":"https://issuer.example.test/worker","minutes":30});
        let site = Official { core, licenses };
        let app = routes().with_state(site.clone());
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://{}/api/v1/enterprise/workload-bindings",
            tcp.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        Self {
            pool,
            site,
            admin,
            token,
            ordinary,
            connection,
            request,
            seat,
            bot,
            term,
            url,
            server,
            client,
        }
    }

    async fn call(
        &self,
        token: &str,
        path: &str,
        body: Option<Value>,
        status: StatusCode,
    ) -> Value {
        let url = format!("{}{path}", self.url);
        let req = match body {
            Some(data) => self.client.post(url).json(&data),
            None => self.client.get(url).query(&[("seat_id", self.seat)]),
        };
        let res = req.bearer_auth(token).send().await.unwrap();
        assert_eq!(res.status(), status, "workload route {path}");
        if !status.is_success() || status == StatusCode::NO_CONTENT {
            return Value::Null;
        }
        assert_eq!(res.headers()["cache-control"], "no-store");
        let data: Value = res.json().await.unwrap();
        if path != "/withdrawal" {
            assert_eq!(data["provider_use"], "not_approved");
            assert_eq!(data["credential_issuance"], "unavailable");
        }
        data
    }

    async fn stage(&self) -> Value {
        self.call(
            &self.token,
            "",
            Some(self.request.clone()),
            StatusCode::CREATED,
        )
        .await
    }
    async fn status(&self) -> Value {
        self.call(&self.token, "", None, StatusCode::OK).await["status"].clone()
    }
}

fn confirmation(plan: &Value) -> Value {
    json!({"digest":plan["digest"],"identity":plan["registration"]["identity"]})
}
fn action(plan: &Value, suffix: &str) -> String {
    format!("/{}/{suffix}", plan["id"].as_str().unwrap())
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn install_preserves_review_without_implicitly_enrolling_it(pool: PgPool) {
    let f = Fixture::create(pool, false).await;
    let plan = f.stage().await;
    let reviewed = f
        .call(
            &f.token,
            &action(&plan, "review"),
            Some(confirmation(&plan)),
            StatusCode::OK,
        )
        .await;
    for _ in 0..2 {
        install(&f.pool).await.unwrap();
        let current = f.call(&f.token, "", None, StatusCode::OK).await;
        assert_eq!(current, reviewed);
        let guarded: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT seat_id,capability FROM public.oe_managed_source_guards")
                .fetch_all(&f.pool)
                .await
                .unwrap();
        assert_eq!(guarded, [(f.seat, CAPABILITY.into())]);
        let empty: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT FROM oe_workload_enrollments)
            AND NOT EXISTS(SELECT FROM oe_workload_issuance)",
        )
        .fetch_one(&f.pool)
        .await
        .unwrap();
        assert!(empty);
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn registration_checks_the_owner_and_exact_entra_permission_without_activation(pool: PgPool) {
    let f = Fixture::new(pool).await;
    f.call(
        &f.ordinary,
        "",
        Some(f.request.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    for (field, value, expected) in [
        ("tenant_id", json!(Uuid::new_v4()), STALE),
        ("client_id", json!(f.bot), STALE),
        ("binding_id", json!(Uuid::new_v4()), STALE),
        ("expected_seat_revision", json!(2), STALE),
        (
            "issuer",
            json!("https://issuer.example.test/worker?other"),
            INVALID,
        ),
        ("scope", json!("other"), INVALID),
        ("credential", json!("not-a-real-credential"), INVALID),
    ] {
        let mut invalid = f.request.clone();
        invalid[field] = value;
        f.call(&f.token, "", Some(invalid), expected).await;
    }
    let plan = f.stage().await;
    install(&f.pool).await.unwrap();
    assert_eq!(f.status().await, "staged");
    let access = &plan["registration"]["authority"];
    assert_eq!(access["name"], "Operations reviewer");
    assert_eq!(access["grant"]["require_review"], true);
    assert_eq!(access["grant"]["capability"], CAPABILITY);
    assert_eq!(access["grant"]["connection"], json!(f.connection));
    assert_eq!(
        plan["digest"],
        sha256(&canonical_json(&plan["registration"]))
    );
    f.call(&f.token, "", Some(f.request.clone()), STALE).await;
    let review = action(&plan, "review");
    let expected = confirmation(&plan);
    assert_eq!(
        expected["identity"]["audience"],
        "api://AzureADTokenExchange"
    );
    assert_eq!(
        expected["identity"]["scope"],
        "https://graph.microsoft.com/.default"
    );
    assert!(
        expected["identity"]["subject"]
            .as_str()
            .unwrap()
            .contains(&f.seat.to_string())
    );
    f.call(
        &f.ordinary,
        &review,
        Some(expected.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    for field in [
        "tenant_id",
        "client_id",
        "issuer",
        "subject",
        "audience",
        "resource",
        "scope",
        "application_role",
    ] {
        let mut different = expected.clone();
        different["identity"][field] = json!("another");
        f.call(&f.token, &review, Some(different), STALE).await;
    }
    let mut changed = expected.clone();
    changed["digest"] = json!("stale");
    f.call(&f.token, &review, Some(changed), STALE).await;
    let (first, second) = tokio::join!(
        f.client
            .post(format!("{}{review}", f.url))
            .bearer_auth(&f.token)
            .json(&expected)
            .send(),
        f.client
            .post(format!("{}{review}", f.url))
            .bearer_auth(&f.token)
            .json(&expected)
            .send(),
    );
    let mut statuses = [first.unwrap().status(), second.unwrap().status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, STALE]);
    assert_eq!(f.status().await, "reviewed");
    let checks:(bool,i64,i64)=sqlx::query_as("SELECT
        (SELECT secret IS NULL FROM connections WHERE id=$1),
        (SELECT count(*) FROM grants WHERE seat_id=$2),
        (SELECT count(*) FROM oe_audit_evidence WHERE class='identity' AND event='identity.workload_reviewed')")
        .bind(f.connection).bind(f.seat).fetch_one(&f.pool).await.unwrap();
    assert_eq!(checks, (true, 1, 1));
    let exposed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM history WHERE event LIKE 'identity.workload%'
        AND (detail::text LIKE '%issuer.example.test%' OR detail::text LIKE '%thread.tacv2%'))",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(!exposed);
    f.site
        .core
        .retire_workspace(&f.admin, f.seat, 30)
        .await
        .unwrap();
    assert_eq!(f.status().await, "stale");
    f.site
        .core
        .restore_workspace(&f.admin, f.seat)
        .await
        .unwrap();
    f.site
        .core
        .pause_seat(&f.admin, f.seat, false)
        .await
        .unwrap();
    assert_eq!(f.status().await, "stale");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expiry_blocks_review_but_allows_local_withdrawal_without_credential_fallback(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let plan = f.stage().await;
    let review = action(&plan, "review");
    let withdraw = action(&plan, "withdraw");
    let request = json!({"digest":plan["digest"]});
    // The original owner must acknowledge the preview. Model a second admin
    // whose account subsequently requires a company login and a passkey.
    let second: Uuid = sqlx::query_scalar(
        "INSERT INTO principals(id,kind,name)
        VALUES(gen_random_uuid(),'admin','Second admin') RETURNING id",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let other = f.site.core.recovery_session(second).await.unwrap();
    f.call(&other, &review, Some(confirmation(&plan)), STALE)
        .await;
    let parent: Uuid = sqlx::query_scalar(
        "UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1 RETURNING session_id",
    )
    .bind(second)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let linked = f.site.core.recovery_session(second).await.unwrap();
    sqlx::query(
        "INSERT INTO local_passkey_accounts(principal_id,origin,require_oidc)
        VALUES($1,'https://fixture.test',true)",
    )
    .bind(second)
    .execute(&f.pool)
    .await
    .unwrap();
    sqlx::query(
        "WITH key AS (INSERT INTO local_passkeys(principal_id,credential_id,credential,label)
        VALUES($1,$2,'{}','Fixture') RETURNING id)
        UPDATE sessions SET passkey_id=key.id,last_used_at=clock_timestamp(),passkey_parent=$3
        FROM key WHERE principal_id=$1 AND session_id<>$3",
    )
    .bind(second)
    .bind(second.as_bytes().as_slice())
    .bind(parent)
    .execute(&f.pool)
    .await
    .unwrap();
    f.call(&linked, "/withdrawal", None, StatusCode::FORBIDDEN)
        .await;
    f.call(
        &linked,
        &withdraw,
        Some(request.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    let (signing, _) = signer();
    let mut term = f.term.clone();
    term.revision += 1;
    term.valid_until = Utc::now() - chrono::Duration::seconds(1);
    sqlx::query("INSERT INTO oe_entitlements(organization_id,license_id,revision,token) VALUES($1,$2,$3,$4)")
        .bind(term.organization_id).bind(term.license_id).bind(i64::from(term.revision)).bind(issue(&signing,&term))
        .execute(&f.pool).await.unwrap();
    f.call(
        &f.token,
        &review,
        Some(confirmation(&plan)),
        StatusCode::PAYMENT_REQUIRED,
    )
    .await;
    f.call(
        &f.token,
        "",
        Some(f.request.clone()),
        StatusCode::PAYMENT_REQUIRED,
    )
    .await;
    f.call(
        &f.ordinary,
        &withdraw,
        Some(request.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    f.call(&f.token, "", None, StatusCode::PAYMENT_REQUIRED)
        .await;
    let receipt = f.call(&f.token, "/withdrawal", None, StatusCode::OK).await;
    assert_eq!(
        receipt,
        json!({"id":plan["id"],"seat_id":f.seat,"digest":plan["digest"]})
    );
    f.call(&f.token, &withdraw, Some(json!({"digest":"other"})), STALE)
        .await;
    f.call(
        &f.token,
        &withdraw,
        Some(request.clone()),
        StatusCode::NO_CONTENT,
    )
    .await;
    f.call(&f.token, "/withdrawal", None, StatusCode::NOT_FOUND)
        .await;
    term.revision += 1;
    term.valid_until = Utc::now() + chrono::Duration::days(31);
    f.site
        .licenses
        .import(&issue(&signing, &term))
        .await
        .unwrap();
    f.call(&f.token, &review, Some(confirmation(&plan)), STALE)
        .await;
    let next = f.stage().await;
    assert_ne!(next["digest"], plan["digest"]);
    f.call(&f.token, &withdraw, Some(request), STALE).await;
    // A healthy new term does not carry an old registration forward.
    term.revision += 1;
    f.site
        .licenses
        .import(&issue(&signing, &term))
        .await
        .unwrap();
    assert_eq!(f.status().await, "stale");
    f.call(
        &f.token,
        &action(&next, "review"),
        Some(confirmation(&next)),
        STALE,
    )
    .await;
    let unchanged: bool = sqlx::query_scalar(
        "SELECT c.secret IS NULL AND NOT EXISTS(
        SELECT FROM oe_workload_bindings WHERE reviewed_at IS NOT NULL)
        FROM connections c WHERE c.id=$1",
    )
    .bind(f.connection)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(unchanged);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn stale_or_unavailable_grants_cannot_be_substituted(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let first = f.stage().await;
    sqlx::query("UPDATE oe_workload_bindings SET expires_at=clock_timestamp()")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(f.status().await, "expired");
    f.call(
        &f.token,
        &action(&first, "review"),
        Some(confirmation(&first)),
        STALE,
    )
    .await;
    f.call(
        &f.token,
        &action(&first, "withdraw"),
        Some(json!({"digest":first["digest"]})),
        StatusCode::NO_CONTENT,
    )
    .await;
    let second = f.stage().await;
    // Inert bytes simulate a pre-existing credential. Do not decrypt it or
    // silently accept its identity, even at the already approved endpoint.
    sqlx::query("UPDATE connections SET secret='fixture'::bytea WHERE id=$1")
        .bind(f.connection)
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(f.status().await, "stale");
    f.call(
        &f.token,
        &action(&second, "review"),
        Some(confirmation(&second)),
        STALE,
    )
    .await;
    sqlx::query("UPDATE connections SET secret=NULL WHERE id=$1")
        .bind(f.connection)
        .execute(&f.pool)
        .await
        .unwrap();
    f.site
        .core
        .revoke(
            &f.admin,
            openemployee_store::Revocable::Binding,
            serde_json::from_value(f.request["binding_id"].clone()).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(f.status().await, "stale");
    f.call(
        &f.token,
        &action(&second, "review"),
        Some(confirmation(&second)),
        STALE,
    )
    .await;
}
