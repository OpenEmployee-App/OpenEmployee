use super::*;
use crate::entitlement::tests::{claims, issue, signer};
use axum::http::header;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use flate2::read::DeflateDecoder;
use serde_json::Value;
use std::{
    collections::HashMap, io::Read, os::unix::fs::DirBuilderExt, path::PathBuf, process::Command,
};

struct Idp(PathBuf);

impl Drop for Idp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Idp {
    fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("saml-test-{}", Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&folder)
            .unwrap();
        let idp = Self(folder);
        let tmp = format!("-J-Djava.io.tmpdir={}", idp.0.display());
        let classes = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("saml");
        assert!(
            Command::new(verifier::java_tool("javac"))
                .args([
                    "-J-XX:-UsePerfData",
                    &tmp,
                    "--release",
                    "17",
                    "-Xlint:all",
                    "-Werror",
                    "-d"
                ])
                .arg(&idp.0)
                .arg(classes.join("SamlVerifier.java"))
                .arg(classes.join("tests/FixtureIdp.java"))
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new(verifier::java_tool("keytool"))
                .args([
                    "-J-XX:-UsePerfData",
                    &tmp,
                    "-genkeypair",
                    "-storetype",
                    "PKCS12",
                    "-alias",
                    "synthetic",
                    "-keystore"
                ])
                .arg(idp.0.join("fixture.p12"))
                .args([
                    "-storepass",
                    "fixture-only",
                    "-keyalg",
                    "RSA",
                    "-keysize",
                    "2048",
                    "-validity",
                    "1",
                    "-dname",
                    "CN=synthetic.example.test"
                ])
                .output()
                .unwrap()
                .status
                .success()
        );
        idp
    }

    fn sign(&self, request: &str, mode: &str, id: &str) -> (String, String) {
        let result = Command::new(verifier::java_tool("java"))
            .args(["-XX:-UsePerfData", "-XX:ActiveProcessorCount=1", "-cp"])
            .arg(&self.0)
            .arg("FixtureIdp")
            .arg(self.0.join("fixture.p12"))
            .args([request, mode, id])
            .output()
            .unwrap();
        assert!(result.status.success());
        let output = String::from_utf8(result.stdout).unwrap();
        let (cert, form) = output.split_once('\n').unwrap();
        (cert.into(), form.into())
    }
}

fn settings() -> Settings {
    Settings {
        idp_entity_id: "https://idp.example.test/issuer".into(),
        sp_entity_id: "https://desk.example.test/saml".into(),
        sso_endpoint: "https://idp.example.test/login".into(),
        callback: format!("https://desk.example.test{CALLBACK}"),
        authn_context: "urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport".into(),
        require_signed_response: true,
    }
}

pub(crate) struct LocalDirectory {
    site: Identity,
    _issuer: Idp,
}

impl LocalDirectory {
    pub(crate) async fn new(store: Store, licenses: Licenses, owner: &Human) -> Self {
        let issuer = Idp::new();
        let mut site = Identity::open(store, licenses).await.unwrap();
        site.verifier.classes = issuer.0.clone();
        let (certificate, _) = issuer.sign("_setup", "ok", "mapping");
        site.configure(owner, settings(), certificate)
            .await
            .unwrap();
        Self {
            site,
            _issuer: issuer,
        }
    }

    pub(crate) async fn map(&self, owner: &Human, subject: &str, id: Uuid, add: bool) {
        self.site.bind(owner, subject, id, add).await.unwrap();
    }

    pub(crate) async fn change_pair(&self, owner: &Human, issuer: &str, service: &str) {
        let (current, _) = self.site.config().await.unwrap();
        let mut options = settings();
        options.idp_entity_id = issuer.into();
        options.sp_entity_id = service.into();
        self.site
            .configure(owner, options, current.certificate)
            .await
            .unwrap();
    }
}

#[test]
fn settings_reject_unsupported_endpoints_and_request_injection() {
    let mut s = settings();
    s.validate().unwrap();
    s.callback = "http://127.0.0.1/api/v1/enterprise/saml/callback".into();
    assert!(s.validate().is_err());
    s = settings();
    s.sp_entity_id = "https://desk.example.test/\"".into();
    assert!(s.validate().is_err());
    s = settings();
    s.sso_endpoint.push_str("?query=other");
    assert!(s.validate().is_err());
    assert!(subject(" ").is_err());
    assert!(subject("worker\n73").is_err());
}

#[tokio::test]
#[ignore = "requires a local JDK 17 or newer"]
async fn signed_assertion_profile() {
    let idp = Idp::new();
    let verifier = verifier::Verifier {
        classes: idp.0.clone(),
    };
    let (certificate, response) = idp.sign("_request", "ok", "one");
    let mut config = Config {
        id: Uuid::new_v4(),
        settings: Json(settings()),
        certificate,
    };
    let signed = verifier
        .verify(&config, "_request", &response)
        .await
        .unwrap();
    assert_eq!(signed.name, "worker-73");
    assert_eq!(signed.response, "_responseone");
    assert_eq!(signed.assertion, "_assertionone");
    assert!(
        verifier
            .verify(&config, "_different", &response)
            .await
            .is_err()
    );
    let mut changed = String::from_utf8(STANDARD.decode(&response).unwrap()).unwrap();
    changed = changed.replace("worker-73", "worker-99");
    assert!(
        verifier
            .verify(&config, "_request", &STANDARD.encode(changed))
            .await
            .is_err()
    );
    for mode in [
        "audience",
        "unsigned",
        "expired",
        "assertion-only",
        "transient",
        "alias",
        "email",
    ] {
        let (_, message) = idp.sign("_request", mode, "two");
        assert_eq!(
            verifier.verify(&config, "_request", &message).await.err(),
            Some(StatusCode::UNAUTHORIZED),
            "{mode}"
        );
    }
    config.settings.require_signed_response = false;
    let (_, assertion_only) = idp.sign("_request", "assertion-only", "three");
    assert!(
        verifier
            .verify(&config, "_request", &assertion_only)
            .await
            .is_ok()
    );
    config.settings.authn_context = "urn:other".into();
    assert!(
        verifier
            .verify(&config, "_request", &assertion_only)
            .await
            .is_err()
    );
    config.settings = Json(settings());
    config.certificate = Idp::new().sign("_request", "ok", "four").0;
    assert!(
        verifier
            .verify(&config, "_request", &response)
            .await
            .is_err()
    );
}

struct Flow<'a> {
    client: &'a reqwest::Client,
    base: &'a str,
    idp: &'a Idp,
}

struct Pending {
    state: String,
    cookie: String,
    response: String,
}

impl Flow<'_> {
    async fn login(&self, id: &str) -> Pending {
        let response = self
            .client
            .get(format!("{}/api/v1/enterprise/saml/login", self.base))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let location =
            reqwest::Url::parse(response.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        assert_eq!(location.host_str(), Some("idp.example.test"));
        let params: HashMap<_, _> = location.query_pairs().into_owned().collect();
        let compressed = STANDARD.decode(&params["SAMLRequest"]).unwrap();
        let mut xml = String::new();
        DeflateDecoder::new(compressed.as_slice())
            .read_to_string(&mut xml)
            .unwrap();
        let request = xml
            .split_once(" ID=\"")
            .or_else(|| xml.split_once("\nID=\""))
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        assert!(xml.contains("HTTP-POST") && xml.contains(&settings().callback));
        let cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
        assert!(cookie.contains("SameSite=None") && cookie.contains("Secure; HttpOnly"));
        assert!(!cookie.contains(&params["RelayState"]));
        Pending {
            state: params["RelayState"].clone(),
            cookie: cookie.split(';').next().unwrap().into(),
            response: self.idp.sign(request, "ok", id).1,
        }
    }

    fn callback(&self, pending: &Pending) -> reqwest::RequestBuilder {
        self.client.post(format!("{}{CALLBACK}", self.base)).form(&[
            ("RelayState", &pending.state),
            ("SAMLResponse", &pending.response),
        ])
    }

    async fn ticket(&self, pending: &Pending) -> String {
        let entered = self
            .callback(pending)
            .header(header::COOKIE, &pending.cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(entered.status(), StatusCode::SEE_OTHER);
        assert_eq!(entered.headers()[header::LOCATION], "/#saml");
        let cookie = entered
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok())
            .find(|h| h.starts_with("__Host-oe-saml-handoff="))
            .unwrap();
        assert!(cookie.contains("Secure; HttpOnly; SameSite=Strict"));
        cookie.split(';').next().unwrap().to_string()
    }

    fn exchange(&self, ticket: &str) -> reqwest::RequestBuilder {
        self.client
            .post(format!("{}/api/v1/enterprise/saml/complete", self.base))
            .header("x-openemployee-login", "complete")
            .header(header::COOKIE, ticket)
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster and local JDK 17 or newer"]
async fn saml_sign_in_is_bound_replay_safe_and_fenced_by_recovery(pool: PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let recovery = core.bootstrap("SAML fixture", "Local admin").await.unwrap();
    let admin = core.authenticate(&recovery).await.unwrap();
    let employee = core.add_employee(&admin, "Bound worker").await.unwrap();
    let (key, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    let idp = Idp::new();
    let mut site = Identity::open(core.clone(), licenses.clone())
        .await
        .unwrap();
    site.verifier.classes = idp.0.clone();
    let (cert, _) = idp.sign("_setup", "ok", "setup");
    assert!(
        site.configure(&admin, settings(), cert.clone())
            .await
            .is_err()
    );
    let mut entitlement = claims(org, Utc::now());
    licenses.import(&issue(&key, &entitlement)).await.unwrap();
    site.configure(&admin, settings(), cert.clone())
        .await
        .unwrap();
    assert!(
        site.bind(&admin, "worker-73", admin.id(), true)
            .await
            .is_err()
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = browser::routes(site.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let flow = Flow {
        client: &client,
        base: &base,
        idp: &idp,
    };
    let metadata = client
        .get(format!("{base}/api/v1/enterprise/saml/metadata"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        metadata.contains("WantAssertionsSigned=\"true\"")
            && metadata.contains(&settings().callback)
    );
    let unbound = flow.login("unbound").await;
    assert_eq!(
        flow.callback(&unbound)
            .header(header::COOKIE, &unbound.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    site.bind(&admin, "worker-73", employee.id, true)
        .await
        .unwrap();
    assert!(
        site.bind(&admin, "worker-73", employee.id, true)
            .await
            .is_err()
    );
    let pending = flow.login("initial").await;
    assert_eq!(
        flow.callback(&pending).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let ticket = flow.ticket(&pending).await;
    let mut future = entitlement.clone();
    future.revision += 1;
    future.valid_from = entitlement.valid_until;
    future.valid_until += Duration::days(30);
    assert!(
        licenses
            .import(&issue(&key, &future))
            .await
            .unwrap()
            .pending
            .is_some()
    );
    assert_eq!(
        flow.callback(&pending)
            .header(header::COOKIE, &pending.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let issued: Value = flow
        .exchange(&ticket)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = issued["token"].as_str().unwrap();
    let actor = core.authenticate(token).await.unwrap();
    assert_eq!(
        licenses.verify_identity_session(token).await.unwrap(),
        Some(true)
    );
    assert_eq!(actor.id(), employee.id);
    assert!(!core.independently_verified(&actor).await.unwrap());
    assert!(site.disable(&actor).await.is_err());
    assert_eq!(
        flow.exchange(&ticket).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    // Fresh request ID, same response and assertion IDs: durable replay denial.
    let duplicate = flow.login("initial").await;
    assert_eq!(
        flow.callback(&duplicate)
            .header(header::COOKIE, &duplicate.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let queued = flow.login("queued").await;
    let prior = flow.ticket(&flow.login("prior").await).await;
    entitlement.revision = future.revision + 1;
    entitlement.valid_until = Utc::now() + Duration::minutes(5);
    licenses.import(&issue(&key, &entitlement)).await.unwrap();
    assert_eq!(
        licenses.verify_identity_session(token).await.unwrap(),
        Some(false)
    );
    let cutoff: DateTime<Utc> =
        sqlx::query_scalar("SELECT expires_at FROM sessions WHERE proof_kind='saml'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(cutoff <= entitlement.valid_until);
    let late = flow
        .callback(&queued)
        .header(header::COOKIE, &queued.cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(
        (
            late.status(),
            flow.exchange(&prior).send().await.unwrap().status()
        ),
        (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED)
    );
    // Seed the exact legacy digest format for live, otherwise valid rows.
    sqlx::raw_sql("DELETE FROM oe_saml_challenges; DELETE FROM oe_saml_handoffs")
        .execute(&pool)
        .await
        .unwrap();
    let legacy = flow.ticket(&flow.login("legacy-ticket").await).await;
    let old = flow.login("legacy-challenge").await;
    assert_eq!(
        sqlx::query("UPDATE oe_saml_challenges SET digest=$1")
            .bind(sha256(old.state.as_bytes()))
            .execute(&pool)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    assert_eq!(
        sqlx::query("UPDATE oe_saml_handoffs SET digest=$1")
            .bind(sha256(legacy.split_once('=').unwrap().1.as_bytes()))
            .execute(&pool)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    assert_eq!(
        flow.callback(&old)
            .header(header::COOKIE, &old.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        flow.exchange(&legacy).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let waiting = flow.ticket(&flow.login("withdraw").await).await;
    site.bind(&admin, "worker-73", employee.id, false)
        .await
        .unwrap();
    assert!(core.authenticate(token).await.is_err());
    assert_eq!(
        flow.exchange(&waiting).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    site.bind(&admin, "worker-73", employee.id, true)
        .await
        .unwrap();

    let waiting = flow.ticket(&flow.login("disable").await).await;
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
            .bind(employee.id)
            .bind(enabled)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(
        flow.exchange(&waiting).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let stale = flow.login("stale").await;
    let waiting = flow.ticket(&flow.login("rotate").await).await;
    site.configure(&admin, settings(), cert).await.unwrap();
    assert_eq!(
        flow.exchange(&waiting).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        flow.callback(&stale)
            .header(header::COOKIE, &stale.cookie)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let waiting = flow.ticket(&flow.login("passkey").await).await;
    sqlx::query("INSERT INTO local_passkey_accounts(principal_id,origin,require_oidc) VALUES($1,'https://desk.example.test',true)")
        .bind(employee.id).execute(&pool).await.unwrap();
    assert_eq!(
        flow.exchange(&waiting).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    sqlx::query("DELETE FROM local_passkey_accounts WHERE principal_id=$1")
        .bind(employee.id)
        .execute(&pool)
        .await
        .unwrap();
    let waiting = flow.ticket(&flow.login("expired").await).await;
    // Preserve settings but simulate trading the active key for an expired signed term.
    entitlement.valid_until = Utc::now() - Duration::seconds(1);
    sqlx::query("UPDATE oe_entitlements SET token=$1 WHERE revision=$2")
        .bind(issue(&key, &entitlement))
        .bind(i64::from(entitlement.revision))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        flow.exchange(&waiting).send().await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        client
            .get(format!("{base}/api/v1/enterprise/saml/login"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::PAYMENT_REQUIRED
    );
    assert!(core.authenticate(&recovery).await.is_ok());
    site.disable(&admin).await.unwrap();
    let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM oe_saml_handoffs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(pending, 0);
    server.abort();
}
