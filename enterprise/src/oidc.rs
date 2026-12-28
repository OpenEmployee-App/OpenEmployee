use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{Duration, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};
use openemployee_store::{Human, Keyring, Store, checked_endpoint};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool, types::Json as DbJson};
use uuid::Uuid;

use crate::licenses::{Licenses, LoginTerm};

const NAMESPACE: &str = "enterprise.oidc";
const CALLBACK: &str = "/api/v1/enterprise/oidc/callback";
const COOKIE: &str = "__Host-oe-oidc-state";
const HANDOFF: &str = "__Host-oe-oidc-handoff";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    issuer: String,
    client_id: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_url: String,
    redirect_uri: String,
}

impl Settings {
    fn validate(&self) -> anyhow::Result<()> {
        for url in [
            &self.issuer,
            &self.authorization_endpoint,
            &self.token_endpoint,
            &self.jwks_url,
            &self.redirect_uri,
        ] {
            anyhow::ensure!(url.len() <= 2048);
            checked_endpoint(url)?;
        }
        anyhow::ensure!(
            checked_endpoint(&self.redirect_uri)?.path() == CALLBACK,
            "redirect URI does not point to the OIDC callback"
        );
        anyhow::ensure!(safe_value(&self.client_id, 256), "invalid OIDC client ID");
        Ok(())
    }
}

fn safe_value(value: &str, len: usize) -> bool {
    !value.trim().is_empty() && value.len() <= len && !value.chars().any(char::is_control)
}

#[derive(FromRow)]
struct Config {
    id: Uuid,
    settings: DbJson<Settings>,
    secret: Option<Vec<u8>>,
}

#[derive(FromRow)]
struct Challenge {
    nonce: String,
    verifier: String,
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    code: String,
}

#[derive(Deserialize)]
struct Exchange {
    id_token: String,
}

#[derive(Deserialize)]
struct IdentityToken {
    sub: String,
    nonce: String,
    iat: i64,
    exp: i64,
    azp: Option<String>,
    aud: Audience,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Several(Vec<String>),
}

#[derive(Clone)]
pub struct Identity {
    core: Store,
    licenses: Licenses,
    key: Option<std::sync::Arc<Keyring>>,
    client: reqwest::Client,
}

fn unavailable() -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}
fn unauthorized() -> StatusCode {
    StatusCode::UNAUTHORIZED
}
fn db(_: sqlx::Error) -> StatusCode {
    unavailable()
}

impl Identity {
    pub async fn open(
        core: Store,
        licenses: Licenses,
        key: Option<std::sync::Arc<Keyring>>,
    ) -> anyhow::Result<Self> {
        let mut tx = core.postgres().begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(include_str!("oidc_bindings.sql"))
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS oe_oidc_settings(
            singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
            id uuid NOT NULL UNIQUE,
            settings jsonb NOT NULL,
            secret bytea
        );
        CREATE TABLE IF NOT EXISTS oe_oidc_challenges(
            digest text PRIMARY KEY,
            config_id uuid NOT NULL,
            nonce text NOT NULL,
            verifier text NOT NULL,
            expires_at timestamptz NOT NULL
        );
        CREATE TABLE IF NOT EXISTS oe_oidc_handoffs(
            digest text PRIMARY KEY,
            config_id uuid NOT NULL,
            principal_id uuid NOT NULL REFERENCES principals(id),
            expires_at timestamptz NOT NULL
        );
        CREATE TABLE IF NOT EXISTS oe_oidc_sessions(
            digest bytea PRIMARY KEY REFERENCES sessions(digest)
        );
        CREATE INDEX IF NOT EXISTS oe_oidc_pending_person ON oe_oidc_handoffs(principal_id);
        CREATE OR REPLACE FUNCTION oe_oidc_withdraw_handoffs() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            DELETE FROM oe_oidc_handoffs WHERE principal_id=NEW.id;
            RETURN NEW;
        END
        $$;
        CREATE OR REPLACE TRIGGER oe_oidc_withdraw_handoffs AFTER UPDATE OF enabled ON principals
            FOR EACH ROW WHEN (OLD.enabled AND NOT NEW.enabled)
            EXECUTE FUNCTION oe_oidc_withdraw_handoffs();
        ",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(std::time::Duration::from_secs(10))
            .build()?;
        Ok(Self {
            core,
            licenses,
            key,
            client,
        })
    }

    fn pool(&self) -> &PgPool {
        self.core.postgres()
    }

    async fn config(&self) -> Result<Config, StatusCode> {
        sqlx::query_as("SELECT id,settings,secret FROM oe_oidc_settings WHERE singleton")
            .fetch_optional(self.pool())
            .await
            .map_err(db)?
            .ok_or(StatusCode::NOT_FOUND)
    }

    pub async fn configure(
        &self,
        recovery: &Human,
        settings: Settings,
        secret: Option<&str>,
    ) -> anyhow::Result<()> {
        self.licenses.require().await?;
        anyhow::ensure!(
            self.core.is_admin(recovery).await?,
            "test a local recovery administrator session first"
        );
        settings.validate()?;
        let id = Uuid::new_v4();
        let sealed = secret
            .map(|value| -> anyhow::Result<_> {
                Ok(self
                    .key
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("configure the operator credential key"))?
                    .seal_extension(NAMESPACE, id, value)?)
            })
            .transpose()?;
        let mut tx = self.pool().begin().await?;
        sqlx::query("INSERT INTO oe_oidc_settings(id,settings,secret) VALUES($1,$2,$3)
           ON CONFLICT(singleton) DO UPDATE SET id=excluded.id,settings=excluded.settings,secret=excluded.secret")
            .bind(id).bind(DbJson(settings)).bind(sealed).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM oe_oidc_challenges")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM oe_oidc_handoffs")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE sessions SET revoked_at=clock_timestamp() FROM oe_oidc_sessions o
            WHERE sessions.digest=o.digest AND revoked_at IS NULL",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO history(actor_id,event) VALUES($1,'oidc.configured')")
            .bind(recovery.id())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn bind(
        &self,
        recovery: &Human,
        subject: &str,
        employee: Uuid,
    ) -> anyhow::Result<()> {
        self.licenses.require().await?;
        anyhow::ensure!(
            self.core.is_admin(recovery).await?,
            "a local recovery administrator is required"
        );
        anyhow::ensure!(safe_value(subject, 256), "invalid identity subject");
        let config = self
            .config()
            .await
            .map_err(|_| anyhow::anyhow!("configure OIDC first"))?;
        let mut tx = self.pool().begin().await?;
        let added=sqlx::query("INSERT INTO oe_oidc_bindings(issuer,client_id,subject,principal_id)
           SELECT $1,$2,$3,id FROM principals WHERE id=$4 AND enabled AND kind='employee' ON CONFLICT DO NOTHING")
            .bind(&config.settings.issuer).bind(&config.settings.client_id).bind(subject).bind(employee)
            .execute(&mut *tx).await?;
        anyhow::ensure!(
            added.rows_affected() == 1,
            "subject is already bound or employee is unavailable"
        );
        sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'oidc.employee_bound',jsonb_build_object('id',$2::uuid))")
            .bind(recovery.id()).bind(employee).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn handoff(
        &self,
        config: &Config,
        identity: &IdentityToken,
        expected: LoginTerm,
    ) -> Result<String, StatusCode> {
        let ticket = random_text();
        let mut tx = self.pool().begin().await.map_err(db)?;
        let (license_id, revision, cutoff) = self
            .licenses
            .managed_identity_grant(&mut tx)
            .await
            .map_err(crate::api::error)?;
        // The provider exchange ran outside this transaction.
        if LoginTerm(license_id, revision) != expected {
            return Err(unauthorized());
        }
        let until = cutoff.min(Utc::now() + Duration::seconds(60));
        let current: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM oe_oidc_settings WHERE singleton FOR SHARE")
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        if current != Some(config.id) {
            return Err(unauthorized());
        }
        let person:Uuid=sqlx::query_scalar("SELECT p.id FROM principals p JOIN oe_oidc_bindings b ON b.principal_id=p.id
            WHERE b.issuer=$1 AND b.client_id=$2 AND b.subject=$3 AND p.enabled AND p.kind='employee' FOR SHARE OF p")
            .bind(&config.settings.issuer).bind(&config.settings.client_id).bind(&identity.sub)
            .fetch_optional(&mut *tx).await.map_err(db)?.ok_or_else(unauthorized)?;
        sqlx::query("DELETE FROM oe_oidc_handoffs WHERE expires_at<=clock_timestamp()")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        sqlx::query("INSERT INTO oe_oidc_handoffs VALUES($1,$2,$3,$4)")
            .bind(expected.digest(HANDOFF, &ticket))
            .bind(config.id)
            .bind(person)
            .bind(until)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(ticket)
    }

    async fn complete(&self, ticket: &str) -> Result<String, StatusCode> {
        let mut tx = self.pool().begin().await.map_err(db)?;
        // Serialize the issued session with a concurrent license correction.
        let (license_id, license_revision, term_until) = self
            .licenses
            .managed_identity_grant(&mut tx)
            .await
            .map_err(crate::api::error)?;
        let until = term_until.min(Utc::now() + Duration::hours(8));
        let current: Uuid =
            sqlx::query_scalar("SELECT id FROM oe_oidc_settings WHERE singleton FOR SHARE")
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?
                .ok_or_else(unauthorized)?;
        // Departure locks the employee before withdrawing pending handoffs.
        // Use the same order and consume only a still-live handoff.
        let person: Uuid = sqlx::query_scalar(
            "WITH employee AS MATERIALIZED (
                SELECT p.id FROM principals p JOIN oe_oidc_handoffs h ON h.principal_id=p.id
                WHERE h.digest=$1 AND h.config_id=$2 AND p.enabled AND p.kind='employee' FOR SHARE OF p
            )
            DELETE FROM oe_oidc_handoffs h USING employee e
            WHERE h.digest=$1 AND h.config_id=$2 AND h.principal_id=e.id
            AND h.expires_at>clock_timestamp() RETURNING h.principal_id",
        )
        .bind(LoginTerm(license_id, license_revision).digest(HANDOFF, ticket))
        .bind(current)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .ok_or_else(unauthorized)?;
        let token = format!("oe_{}", random_text());
        let digest = Sha256::digest(token.as_bytes()).to_vec();
        let saved = sqlx::query(
            "INSERT INTO sessions(digest,principal_id,expires_at,proof_kind)
            SELECT $1,$2,$3,'oidc' WHERE $3>clock_timestamp()",
        )
        .bind(&digest)
        .bind(person)
        .bind(until)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if saved.rows_affected() != 1 {
            return Err(unauthorized());
        }
        self.licenses
            .record_identity_session(&mut tx, &digest, license_id, license_revision, until)
            .await
            .map_err(crate::api::error)?;
        sqlx::query("INSERT INTO oe_oidc_sessions(digest) VALUES($1)")
            .bind(&digest)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        sqlx::query("INSERT INTO history(actor_id,event) VALUES($1,'oidc.signed_in')")
            .bind(person)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(token)
    }
}

fn random_text() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn routes(identity: Identity) -> Router {
    Router::new()
        .route("/api/v1/enterprise/oidc/login", get(login))
        .route(CALLBACK, get(callback))
        .route_layer(axum::middleware::map_response(crate::signin::recover))
        .route("/api/v1/enterprise/oidc/available", get(available))
        .route("/api/v1/enterprise/oidc/complete", post(complete))
        .with_state(identity)
}

async fn available(State(site): State<Identity>) -> Json<Value> {
    Json(json!({"enabled":site.licenses.require().await.is_ok() && site.config().await.is_ok()}))
}

async fn login(State(site): State<Identity>) -> Result<Response, StatusCode> {
    site.licenses.require().await.map_err(crate::api::error)?;
    let cfg = site.config().await?;
    let state = random_text();
    let nonce = random_text();
    let verifier = random_text();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut tx = site.pool().begin().await.map_err(db)?;
    let (license_id, revision, cutoff) = site
        .licenses
        .managed_identity_grant(&mut tx)
        .await
        .map_err(crate::api::error)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:oidc:challenge',0))")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    sqlx::query("DELETE FROM oe_oidc_challenges WHERE expires_at<=clock_timestamp()")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM oe_oidc_challenges")
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    if queued >= 2000 {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    sqlx::query(
        "INSERT INTO oe_oidc_challenges(digest,config_id,nonce,verifier,expires_at)
        VALUES($1,$2,$3,$4,least(clock_timestamp()+interval '5 minutes',$5))",
    )
    .bind(LoginTerm(license_id, revision).digest(COOKIE, &state))
    .bind(cfg.id)
    .bind(&nonce)
    .bind(verifier)
    .bind(cutoff)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;
    let mut url =
        checked_endpoint(&cfg.settings.authorization_endpoint).map_err(|_| unavailable())?;
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("scope", "openid"),
        ("client_id", &cfg.settings.client_id),
        ("redirect_uri", &cfg.settings.redirect_uri),
        ("state", &state),
        ("nonce", &nonce),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    let cookie = HeaderValue::from_str(&format!(
        "{COOKIE}={state}; Path=/; Max-Age=300; Secure; HttpOnly; SameSite=Lax"
    ))
    .map_err(|_| unavailable())?;
    let mut response = Redirect::to(url.as_str()).into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn bounded_json<T: DeserializeOwned>(
    mut response: reqwest::Response,
) -> Result<T, StatusCode> {
    if !response.status().is_success() {
        return Err(unauthorized());
    }
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + part.len() > 128_000 {
            return Err(unavailable());
        }
        bytes.extend_from_slice(&part);
    }
    serde_json::from_slice(&bytes).map_err(|_| unauthorized())
}

fn verify_id_token(
    settings: &Settings,
    nonce: &str,
    keys: &JwkSet,
    token: &str,
) -> Result<IdentityToken, StatusCode> {
    if token.len() > 16_384 {
        return Err(unauthorized());
    }
    let header = decode_header(token).map_err(|_| unauthorized())?;
    let kid = header.kid.ok_or_else(unauthorized)?;
    if header.alg != Algorithm::RS256 || !safe_value(&kid, 256) {
        return Err(unauthorized());
    }
    let jwk = keys.find(&kid).ok_or_else(unauthorized)?;
    if !matches!(
        &jwk.algorithm,
        jsonwebtoken::jwk::AlgorithmParameters::RSA(_)
    ) {
        return Err(unauthorized());
    }
    let key = DecodingKey::from_jwk(jwk).map_err(|_| unauthorized())?;
    let mut validation = Validation::new(Algorithm::RS256);
    validation.set_issuer(&[&settings.issuer]);
    validation.set_audience(&[&settings.client_id]);
    validation.set_required_spec_claims(&["exp", "sub", "iss", "aud"]);
    validation.validate_nbf = true;
    validation.leeway = 5;
    let claim = decode::<IdentityToken>(token, &key, &validation)
        .map_err(|_| unauthorized())?
        .claims;
    let now = Utc::now().timestamp();
    let correct_audience = match &claim.aud {
        Audience::One(value) => value == &settings.client_id,
        Audience::Several(values) => {
            values.iter().any(|v| v == &settings.client_id)
                && (values.len() == 1 || claim.azp.as_deref() == Some(settings.client_id.as_str()))
        }
    };
    if !correct_audience
        || claim
            .azp
            .as_deref()
            .is_some_and(|v| v != settings.client_id)
        || claim.nonce != nonce
        || !safe_value(&claim.sub, 256)
        || claim.iat > now + 30
        || claim.iat < now - 600
        || claim.exp <= now
    {
        return Err(unauthorized());
    }
    Ok(claim)
}

async fn callback(
    State(site): State<Identity>,
    headers: HeaderMap,
    Query(query): Query<Callback>,
) -> Result<Response, StatusCode> {
    let term = LoginTerm::from(&site.licenses.require().await.map_err(crate::api::error)?);
    let state = &query.state;
    let browser = cookie(&headers, COOKIE);
    if state.len() != 64 || browser != Some(state.as_str()) || !safe_value(&query.code, 4096) {
        return Err(unauthorized());
    }
    let cfg = site.config().await?;
    let challenge: Challenge = sqlx::query_as(
        "DELETE FROM oe_oidc_challenges WHERE digest=$1 AND config_id=$2
        AND expires_at>clock_timestamp() RETURNING nonce,verifier",
    )
    .bind(term.digest(COOKIE, state))
    .bind(cfg.id)
    .fetch_optional(site.pool())
    .await
    .map_err(db)?
    .ok_or_else(unauthorized)?;
    let endpoint = checked_endpoint(&cfg.settings.token_endpoint).map_err(|_| unavailable())?;
    let mut req = site.client.post(endpoint).form(&[
        ("grant_type", "authorization_code"),
        ("client_id", cfg.settings.client_id.as_str()),
        ("code", query.code.as_str()),
        ("code_verifier", challenge.verifier.as_str()),
        ("redirect_uri", cfg.settings.redirect_uri.as_str()),
    ]);
    if let Some(secret) = &cfg.secret {
        let decoded = site
            .key
            .as_ref()
            .ok_or_else(unavailable)?
            .open_extension(NAMESPACE, cfg.id, secret)
            .map_err(|_| unavailable())?;
        req = req.basic_auth(&cfg.settings.client_id, Some(decoded.as_str()));
    }
    let exchanged: Exchange = bounded_json(req.send().await.map_err(|_| unavailable())?).await?;
    let keys: JwkSet = bounded_json(
        site.client
            .get(checked_endpoint(&cfg.settings.jwks_url).map_err(|_| unavailable())?)
            .send()
            .await
            .map_err(|_| unavailable())?,
    )
    .await?;
    let identity = verify_id_token(&cfg.settings, &challenge.nonce, &keys, &exchanged.id_token)?;
    let ticket = site.handoff(&cfg, &identity, term).await?;
    let mut response = Redirect::to("/").into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
        .headers_mut()
        .append(header::SET_COOKIE, expired_cookie(COOKIE));
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{HANDOFF}={ticket}; Path=/; Max-Age=60; Secure; HttpOnly; SameSite=Strict"
        ))
        .map_err(|_| unavailable())?,
    );
    Ok(response)
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(';')
                .filter_map(|part| part.trim().split_once('='))
                .find_map(|(k, v)| (k == name).then_some(v))
        })
}

fn expired_cookie(name: &str) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{name}=; Path=/; Max-Age=0; Secure; HttpOnly; SameSite=Strict"
    ))
    .expect("fixed OIDC cookie name")
}

async fn complete(
    State(site): State<Identity>,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if headers
        .get("x-openemployee-login")
        .and_then(|v| v.to_str().ok())
        != Some("complete")
    {
        return Err(unauthorized());
    }
    let ticket = cookie(&headers, HANDOFF)
        .filter(|value| value.len() == 64)
        .ok_or(StatusCode::NO_CONTENT)?;
    let token = site.complete(ticket).await?;
    Ok((
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::SET_COOKIE, expired_cookie(HANDOFF)),
        ],
        Json(json!({"token":token})),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entitlement::tests::{claims, issue, signer};
    use axum::Form;
    use jsonwebtoken::{EncodingKey, Header, encode};
    use rsa::{PrivateKey, pkcs1::EncodeRsaPrivateKey, traits::PublicKeyParts};
    use std::{
        collections::HashMap,
        sync::{Arc, Mutex},
    };

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn oidc_code_challenge_and_handoff_are_single_use_with_local_recovery(pool: PgPool) {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let recovery = core
            .bootstrap("OIDC fixture", "Recovery administrator")
            .await
            .unwrap();
        let admin = core.authenticate(&recovery).await.unwrap();
        let employee = core
            .add_employee(&admin, "Directory fixture")
            .await
            .unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let identity = Identity::open(core.clone(), licenses.clone(), None)
            .await
            .unwrap();
        assert_eq!(
            licenses.verify_identity_session(&recovery).await.unwrap(),
            None
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let settings = Settings {
            issuer: format!("{base}/fixture-idp"),
            client_id: "fixture-client".into(),
            authorization_endpoint: format!("{base}/authorize"),
            token_endpoint: format!("{base}/token"),
            jwks_url: format!("{base}/jwks"),
            redirect_uri: format!("{base}{CALLBACK}"),
        };
        assert!(
            identity
                .configure(&admin, settings.clone(), None)
                .await
                .is_err()
        );
        let mut term = claims(org, Utc::now());
        licenses.import(&issue(&issuer, &term)).await.unwrap();
        identity
            .configure(&admin, settings.clone(), None)
            .await
            .unwrap();
        assert!(
            identity
                .bind(&admin, "local-admin", admin.id())
                .await
                .is_err()
        );
        identity
            .bind(&admin, "subject-123", employee.id)
            .await
            .unwrap();

        let rsa = PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap();
        let key = Arc::new(EncodingKey::from_rsa_der(
            rsa.to_pkcs1_der().unwrap().as_bytes(),
        ));
        let jwks = json!({"keys":[{"kty":"RSA","alg":"RS256","use":"sig","kid":"fixture",
            "n":URL_SAFE_NO_PAD.encode(rsa.n_bytes()),"e":URL_SAFE_NO_PAD.encode(rsa.e_bytes())}]});
        let expected = Arc::new(Mutex::new(None::<(String, String)>));
        let exchanging = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let fixture = Router::new()
            .route(
                "/jwks",
                get(move || {
                    let set = jwks.clone();
                    async move { Json(set) }
                }),
            )
            .route(
                "/token",
                post({
                    let expected = expected.clone();
                    let settings = settings.clone();
                    let exchanging = exchanging.clone();
                    let resume = resume.clone();
                    move |Form(form): Form<HashMap<String, String>>| {
                        let expected = expected.clone();
                        let settings = settings.clone();
                        let key = key.clone();
                        let exchanging = exchanging.clone();
                        let resume = resume.clone();
                        async move {
                            if form["code"] == "delayed" {
                                exchanging.notify_one();
                                resume.notified().await;
                            } else {
                                assert_eq!(form["code"], "fixture-code");
                            }
                            assert_eq!(form["redirect_uri"], settings.redirect_uri);
                            let (nonce, challenge) = expected.lock().unwrap().clone().unwrap();
                            assert_eq!(
                                URL_SAFE_NO_PAD
                                    .encode(Sha256::digest(form["code_verifier"].as_bytes())),
                                challenge
                            );
                            let now = Utc::now().timestamp();
                            let mut header = Header::new(Algorithm::RS256);
                            header.kid = Some("fixture".into());
                            let actual = encode(
                                &header,
                                &json!({"iss":settings.issuer,"aud":settings.client_id,
                        "nonce":nonce,"sub":"subject-123","iat":now,"exp":now+600}),
                                &key,
                            )
                            .unwrap();
                            Json(json!({"id_token":actual}))
                        }
                    }
                }),
            );
        let app = routes(identity.clone()).merge(fixture);
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let login_url = format!("{base}/api/v1/enterprise/oidc/login");
        let begin = || async {
            let login = client.get(&login_url).send().await.unwrap();
            assert_eq!(login.status(), StatusCode::SEE_OTHER);
            let target =
                reqwest::Url::parse(login.headers()[header::LOCATION].to_str().unwrap()).unwrap();
            let params: HashMap<_, _> = target.query_pairs().into_owned().collect();
            let state_cookie = login.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned();
            *expected.lock().unwrap() =
                Some((params["nonce"].clone(), params["code_challenge"].clone()));
            (params["state"].clone(), state_cookie)
        };
        let callback_url = format!("{base}{CALLBACK}");
        let callback = |state: &str| {
            client
                .get(&callback_url)
                .query(&[("state", state), ("code", "fixture-code")])
        };
        let (state, state_cookie) = begin().await;
        let enter = || callback(&state);
        let mut future = term.clone();
        future.revision += 1;
        future.valid_from = term.valid_until;
        future.valid_until += Duration::days(30);
        assert!(
            licenses
                .import(&issue(&issuer, &future))
                .await
                .unwrap()
                .pending
                .is_some()
        );
        assert_eq!(
            enter().send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        let interrupted = enter()
            .header("sec-fetch-dest", "document")
            .send()
            .await
            .unwrap();
        assert_eq!(interrupted.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(interrupted.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            interrupted.headers()[header::REFERRER_POLICY],
            "no-referrer"
        );
        let page = interrupted.text().await.unwrap();
        assert!(page.contains(r#"<a href="/">Return to sign in</a>"#));
        assert!(!page.contains("fixture-code") && !page.contains(&state));
        let landed = enter()
            .header(header::COOKIE, &state_cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(landed.status(), StatusCode::SEE_OTHER);
        assert_eq!(landed.headers()[header::LOCATION], "/");
        assert_eq!(
            enter()
                .header(header::COOKIE, &state_cookie)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let ticket = landed
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .find_map(|v| {
                let v = v.to_str().ok()?;
                (v.starts_with(HANDOFF)).then(|| v.split(';').next().unwrap().to_owned())
            })
            .unwrap();
        let complete = || {
            client
                .post(format!("{base}/api/v1/enterprise/oidc/complete"))
                .header(header::COOKIE, &ticket)
                .header("x-openemployee-login", "complete")
        };
        let session: Value = complete()
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let account = core
            .authenticate(session["token"].as_str().unwrap())
            .await
            .unwrap();
        assert_eq!(account.id(), employee.id);
        assert!(core.independently_verified(&account).await.unwrap());
        assert_eq!(
            licenses
                .verify_identity_session(session["token"].as_str().unwrap())
                .await
                .unwrap(),
            Some(true)
        );
        // A session emitted by an older binary has no captured signed grant;
        // the upgraded official build rejects it instead of guessing a term.
        let legacy_token = format!("oe_{}", random_text());
        let legacy_digest = Sha256::digest(legacy_token.as_bytes()).to_vec();
        sqlx::query("INSERT INTO sessions(digest,principal_id,expires_at,proof_kind) VALUES($1,$2,clock_timestamp()+interval '1 hour','oidc')")
            .bind(&legacy_digest).bind(employee.id).execute(&pool).await.unwrap();
        assert_eq!(
            licenses
                .verify_identity_session(&legacy_token)
                .await
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            complete().send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        // Model an enrolled passkey paired with this login. Only its parent
        // carries the Enterprise grant; the child is issued by Core.
        sqlx::query(
            "INSERT INTO local_passkey_accounts(principal_id,origin,require_oidc)
            VALUES($1,'https://desk.example',true)",
        )
        .bind(employee.id)
        .execute(&pool)
        .await
        .unwrap();
        let key: Uuid = sqlx::query_scalar(
            "INSERT INTO local_passkeys(principal_id,credential_id,credential,label)
             VALUES($1,'test','{}','Fixture') RETURNING id",
        )
        .bind(employee.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let paired = format!("oe_{}", random_text());
        sqlx::query("INSERT INTO sessions(digest,principal_id,expires_at,passkey_id,passkey_parent,proof_kind,last_used_at)
            SELECT $1,principal_id,expires_at,$2,session_id,'oidc',clock_timestamp()
            FROM sessions WHERE digest=$3")
            .bind(Sha256::digest(paired.as_bytes()).to_vec())
            .bind(key)
            .bind(Sha256::digest(session["token"].as_str().unwrap().as_bytes()).to_vec())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(core.authenticate(&paired).await.unwrap().id(), employee.id);
        assert_eq!(
            licenses.verify_identity_session(&paired).await.unwrap(),
            Some(true)
        );
        let handoff = || async {
            let (state, cookie) = begin().await;
            let landed = callback(&state)
                .header(header::COOKIE, cookie)
                .send()
                .await
                .unwrap();
            assert_eq!(landed.status(), StatusCode::SEE_OTHER);
            landed
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .find_map(|v| {
                    v.to_str()
                        .ok()?
                        .strip_prefix(HANDOFF)?
                        .strip_prefix('=')?
                        .split(';')
                        .next()
                        .map(str::to_owned)
                })
                .unwrap()
        };
        // The provider has returned a valid identity, but the browser has
        // not exchanged it yet. Another login is waiting on the provider.
        let pending = handoff().await;
        let (interrupted, cookie) = begin().await;
        // A signed correction must bound a live session and an unclaimed
        // sign-in. A later extension cannot revive either deadline.
        term.revision = future.revision + 1;
        let cutoff = Utc::now() + Duration::seconds(30);
        term.valid_until = cutoff;
        licenses.import(&issue(&issuer, &term)).await.unwrap();
        term.revision += 1;
        term.valid_until += Duration::days(1);
        licenses.import(&issue(&issuer, &term)).await.unwrap();
        assert_eq!(
            licenses
                .verify_identity_session(session["token"].as_str().unwrap())
                .await
                .unwrap(),
            Some(false),
            "renewal must not extend a session issued by the old revision"
        );
        assert_eq!(
            licenses.verify_identity_session(&paired).await.unwrap(),
            Some(false),
            "a paired passkey cannot outlive its parent grant"
        );
        let deadlines: Vec<chrono::DateTime<Utc>> = sqlx::query_scalar(
            "SELECT expires_at FROM sessions WHERE proof_kind='oidc'
             UNION ALL SELECT expires_at FROM oe_oidc_handoffs",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            deadlines.len(),
            4,
            "current, paired and legacy sessions plus one handoff"
        );
        assert!(
            deadlines
                .iter()
                .all(|d| d.timestamp_micros() == cutoff.timestamp_micros())
        );
        let late = callback(&interrupted)
            .header(header::COOKIE, cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(
            (late.status(), identity.complete(&pending).await.err()),
            (StatusCode::UNAUTHORIZED, Some(StatusCode::UNAUTHORIZED))
        );
        // Simulate an upgrade with a still-live, unscoped challenge and ticket.
        sqlx::raw_sql("DELETE FROM oe_oidc_challenges; DELETE FROM oe_oidc_handoffs")
            .execute(&pool)
            .await
            .unwrap();
        let legacy = handoff().await;
        let (old_state, old_cookie) = begin().await;
        assert_eq!(
            sqlx::query("UPDATE oe_oidc_challenges SET digest=$1")
                .bind(openemployee_domain::sha256(old_state.as_bytes()))
                .execute(&pool)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
        assert_eq!(
            sqlx::query("UPDATE oe_oidc_handoffs SET digest=$1")
                .bind(openemployee_domain::sha256(legacy.as_bytes()))
                .execute(&pool)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
        assert_eq!(
            callback(&old_state)
                .header(header::COOKIE, old_cookie)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            identity.complete(&legacy).await.err(),
            Some(StatusCode::UNAUTHORIZED)
        );
        // The IdP may return a valid token only after the operator has
        // corrected the signed term. Recovery must work during the wait.
        let (state, cookie) = begin().await;
        let delayed = client
            .get(&callback_url)
            .query(&[("state", state.as_str()), ("code", "delayed")])
            .header(header::COOKIE, cookie);
        let (late, ()) = tokio::join!(delayed.send(), async {
            tokio::time::timeout(std::time::Duration::from_secs(10), exchanging.notified())
                .await
                .expect("the provider never received the code");
            assert!(core.authenticate(&recovery).await.is_ok());
            term.revision += 1;
            licenses.import(&issue(&issuer, &term)).await.unwrap();
            resume.notify_one();
        });
        let late = late.unwrap();
        assert_eq!(late.status(), StatusCode::UNAUTHORIZED);
        assert!(late.headers().get(header::SET_COOKIE).is_none());
        let pending = handoff().await;
        for enabled in [false, true] {
            sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
                .bind(employee.id)
                .bind(enabled)
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(
            identity.complete(&pending).await.err(),
            Some(StatusCode::UNAUTHORIZED)
        );
        sqlx::query("DELETE FROM oe_entitlements")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            client.get(&login_url).send().await.unwrap().status(),
            StatusCode::PAYMENT_REQUIRED
        );
        assert!(core.authenticate(&recovery).await.is_ok());
        assert_eq!(
            licenses.verify_identity_session(&recovery).await.unwrap(),
            None
        );
        server.abort();
    }
}
