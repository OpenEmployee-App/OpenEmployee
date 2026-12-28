use super::{CALLBACK, Identity, LoginTerm, Settings, UNAVAILABLE, db, unauthorized};
use axum::{
    Form, Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{SecondsFormat, Utc};
use flate2::{Compression, write::DeflateEncoder};
use openemployee_domain::sha256;
use openemployee_store::checked_endpoint;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Write;
use uuid::Uuid;

const COOKIE: &str = "__Host-oe-saml-state";
pub(super) const HANDOFF: &str = "__Host-oe-saml-handoff";

#[derive(Deserialize)]
struct Posted {
    #[serde(rename = "RelayState")]
    relay: String,
    #[serde(rename = "SAMLResponse")]
    response: String,
}

pub(super) fn routes(identity: Identity) -> Router {
    Router::new()
        .route("/api/v1/enterprise/saml/login", get(login))
        .route(
            CALLBACK,
            post(callback).layer(DefaultBodyLimit::max(262144)),
        )
        .route_layer(axum::middleware::map_response(crate::signin::recover))
        .route("/api/v1/enterprise/saml/available", get(available))
        .route("/api/v1/enterprise/saml/metadata", get(metadata))
        .route("/api/v1/enterprise/saml/complete", post(complete))
        .with_state(identity)
}

pub(super) fn random_text() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

async fn available(State(site): State<Identity>) -> Json<Value> {
    Json(json!({"enabled":site.config().await.is_ok()}))
}

async fn metadata(State(site): State<Identity>) -> Result<Response, StatusCode> {
    let (config, _) = site.config().await?;
    let s = &config.settings;
    Ok(([(header::CONTENT_TYPE, "application/samlmetadata+xml"),(header::CACHE_CONTROL,"no-store")],
        format!(r#"<md:EntityDescriptor xmlns:md="urn:oasis:names:tc:SAML:2.0:metadata" entityID="{}">
<md:SPSSODescriptor AuthnRequestsSigned="false" WantAssertionsSigned="true" protocolSupportEnumeration="urn:oasis:names:tc:SAML:2.0:protocol">
<md:NameIDFormat>urn:oasis:names:tc:SAML:2.0:nameid-format:persistent</md:NameIDFormat>
<md:AssertionConsumerService Binding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST" Location="{}" index="0" isDefault="true"/>
</md:SPSSODescriptor></md:EntityDescriptor>"#,s.sp_entity_id,s.callback)).into_response())
}

fn authn_request(settings: &Settings, request: &str) -> Result<String, StatusCode> {
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let message = format!(
        r#"<p:AuthnRequest xmlns:p="urn:oasis:names:tc:SAML:2.0:protocol" xmlns:a="urn:oasis:names:tc:SAML:2.0:assertion"
ID="{request}" Version="2.0" IssueInstant="{now}" Destination="{}" AssertionConsumerServiceURL="{}"
ProtocolBinding="urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST"><a:Issuer>{}</a:Issuer>
<p:NameIDPolicy Format="urn:oasis:names:tc:SAML:2.0:nameid-format:persistent" SPNameQualifier="{}" AllowCreate="false"/>
<p:RequestedAuthnContext Comparison="exact"><a:AuthnContextClassRef>{}</a:AuthnContextClassRef></p:RequestedAuthnContext>
</p:AuthnRequest>"#,
        settings.sso_endpoint,
        settings.callback,
        settings.sp_entity_id,
        settings.sp_entity_id,
        settings.authn_context
    );
    let mut compressed = DeflateEncoder::new(Vec::new(), Compression::fast());
    compressed
        .write_all(message.as_bytes())
        .map_err(|_| UNAVAILABLE)?;
    Ok(STANDARD.encode(compressed.finish().map_err(|_| UNAVAILABLE)?))
}

fn redirect(location: &str) -> Response {
    let mut response = Redirect::to(location).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn set_cookie(name: &str, value: &str, seconds: u16) -> HeaderValue {
    // The IdP's cross-site top-level POST needs the state cookie. The
    // separate handoff never travels to another site.
    let same_site = if name == COOKIE { "None" } else { "Strict" };
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; Max-Age={seconds}; Secure; HttpOnly; SameSite={same_site}"
    ))
    .expect("generated SAML cookie")
}

fn token(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|c| c.is_ascii_hexdigit())
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|item| item.trim().split_once('='))
        .filter_map(|(key, value)| (key == name).then_some(value));
    let value = values.next()?;
    (values.next().is_none() && token(value)).then_some(value)
}

async fn login(State(site): State<Identity>) -> Result<Response, StatusCode> {
    let (config, _) = site.config().await?;
    let relay = random_text();
    let browser = random_text();
    let request = format!("_{}", Uuid::new_v4().simple());
    let encoded = authn_request(&config.settings, &request)?;
    let mut target = checked_endpoint(&config.settings.sso_endpoint).map_err(|_| UNAVAILABLE)?;
    target
        .query_pairs_mut()
        .extend_pairs([("SAMLRequest", &encoded), ("RelayState", &relay)]);
    let mut tx = site.pool().begin().await.map_err(db)?;
    let (_, license_id, revision, until) = site.grant(&mut tx, Some(config.id)).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:saml:challenge',0))")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    sqlx::query("DELETE FROM oe_saml_challenges WHERE expires_at<=clock_timestamp()")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let added = sqlx::query(
        "INSERT INTO oe_saml_challenges(digest,browser_digest,request_id,config_id,expires_at)
        SELECT $1,$2,$3,$4,LEAST($5,clock_timestamp()+interval '5 minutes')
        WHERE (SELECT count(*) FROM oe_saml_challenges)<2000",
    )
    .bind(LoginTerm(license_id, revision).digest(COOKIE, &relay))
    .bind(sha256(browser.as_bytes()))
    .bind(request)
    .bind(config.id)
    .bind(until)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    if added.rows_affected() != 1 {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    tx.commit().await.map_err(db)?;
    let mut response = redirect(target.as_str());
    response
        .headers_mut()
        .append(header::SET_COOKIE, set_cookie(COOKIE, &browser, 300));
    Ok(response)
}

async fn callback(
    State(site): State<Identity>,
    headers: HeaderMap,
    Form(posted): Form<Posted>,
) -> Result<Response, StatusCode> {
    let browser = cookie(&headers, COOKIE).ok_or_else(unauthorized)?;
    if !token(&posted.relay) {
        return Err(unauthorized());
    }
    let (config, term) = site.config().await?;
    let request:String=sqlx::query_scalar("DELETE FROM oe_saml_challenges
        WHERE digest=$1 AND browser_digest=$2 AND config_id=$3 AND expires_at>clock_timestamp() RETURNING request_id")
        .bind(term.digest(COOKIE, &posted.relay)).bind(sha256(browser.as_bytes())).bind(config.id)
        .fetch_optional(site.pool()).await.map_err(db)?.ok_or_else(unauthorized)?;
    let assertion = site
        .verifier
        .verify(&config, &request, &posted.response)
        .await?;
    let ticket = site.handoff(&config, assertion, term).await?;
    let mut response = redirect("/#saml");
    response
        .headers_mut()
        .append(header::SET_COOKIE, set_cookie(COOKIE, "", 0));
    response
        .headers_mut()
        .append(header::SET_COOKIE, set_cookie(HANDOFF, &ticket, 60));
    Ok(response)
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
    let ticket = cookie(&headers, HANDOFF).ok_or(StatusCode::NO_CONTENT)?;
    let token = site.complete(ticket).await?;
    let mut response = Json(json!({"token":token})).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(header::SET_COOKIE, set_cookie(HANDOFF, "", 0));
    Ok(response)
}
