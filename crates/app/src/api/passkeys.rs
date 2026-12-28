//! User-verifying browser passkeys. The cookie only authenticates an
//! explicit same-origin Desk request with a matching in-memory CSRF value.
use super::{ApiError, actor};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use openemployee_store::{
    Store,
    passkeys::{Registration, Site},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const COOKIE: &str = "__Host-oe-passkey";
const HEADER: &str = "x-openemployee-desk";

pub(crate) fn install(app: Router, store: Store) -> anyhow::Result<Router> {
    let origin = match std::env::var("OPENEMPLOYEE_PASSKEY_ORIGIN") {
        Ok(origin) if !origin.is_empty() => origin,
        Ok(_) | Err(std::env::VarError::NotPresent) => return Ok(app),
        Err(e) => return Err(e.into()),
    };
    let site = Site::new(&origin)?;
    Ok(app
        .merge(routes().with_state(store))
        .layer(middleware::from_fn_with_state(site.clone(), browser))
        .layer(Extension(site)))
}

pub(super) async fn available(site: Option<Extension<Site>>) -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"enabled":site.is_some()})),
    )
}

fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/local/passkeys", get(status))
        .route(
            "/api/v1/local/passkeys/register/start",
            post(register_start),
        )
        .route(
            "/api/v1/local/passkeys/register/finish",
            post(register_finish),
        )
        .route("/api/v1/local/passkeys/recover/start", post(recover_start))
        .route(
            "/api/v1/local/passkeys/recover/finish",
            post(recover_finish),
        )
        .route("/api/v1/local/passkeys/remove", post(remove))
        .route("/api/v1/local/passkeys/login/start", post(login_start))
        .route("/api/v1/local/passkeys/login/finish", post(login_finish))
        .route("/api/v1/local/passkeys/oidc", post(oidc))
        .route("/api/v1/local/passkeys/logout", post(logout))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::map_response(|mut r: Response| async move {
            r.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            r
        }))
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|item| item.trim().split_once('='))
        .filter_map(|(name, v)| (name == COOKIE).then_some(v));
    let token = values.next()?;
    (values.next().is_none() && token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(token)
}

async fn browser(State(site): State<Site>, mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    let desk = headers.get(HEADER);
    let checked = desk.is_some()
        || (request.uri().path().starts_with("/api/v1/local/passkeys/")
            && request.method() == "POST");
    if checked
        && (!request.uri().path().starts_with("/api/v1/")
            || headers
                .get("sec-fetch-site")
                .is_none_or(|v| v != "same-origin")
            || headers
                .get(header::ORIGIN)
                .is_some_and(|v| v != site.origin())
            || (request.method() != "GET" && !headers.contains_key(header::ORIGIN)))
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(proof) = desk {
        let Some(token) = cookie(headers) else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        if headers.contains_key(header::AUTHORIZATION)
            || proof.len() != 32
            || !proof.as_bytes().iter().all(u8::is_ascii_hexdigit)
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        let Ok(proof) = proof.to_str() else {
            return StatusCode::FORBIDDEN.into_response();
        };
        let Ok(mut authorization) = HeaderValue::from_str(&format!("Bearer oe_{token}{proof}"))
        else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        authorization.set_sensitive(true);
        request
            .headers_mut()
            .insert(header::AUTHORIZATION, authorization);
    }
    next.run(request).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Label {
    label: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recover {
    label: String,
    code: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Id {
    id: Uuid,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponseBody {
    id: Uuid,
    credential: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignIn {
    id: Uuid,
    credential: Value,
    oidc: Option<String>,
}

async fn status(
    State(store): State<Store>,
    Extension(site): Extension<Site>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(store.passkey_status(&site, &who).await?))
}

async fn register_start(
    State(store): State<Store>,
    Extension(site): Extension<Site>,
    headers: HeaderMap,
    Json(req): Json<Label>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        store
            .start_passkey_registration(&site, Some(&who), None, &req.label)
            .await?,
    ))
}

async fn recover_start(
    State(store): State<Store>,
    Extension(site): Extension<Site>,
    Json(req): Json<Recover>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .start_passkey_registration(&site, None, Some(&req.code), &req.label)
            .await?,
    ))
}

async fn register_finish(
    State(store): State<Store>,
    Extension(site): Extension<Site>,
    headers: HeaderMap,
    Json(req): Json<ResponseBody>,
) -> Result<Json<Registration>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        store
            .register_passkey(&site, Some(&who), req.id, req.credential)
            .await?,
    ))
}

async fn recover_finish(
    State(store): State<Store>,
    Extension(site): Extension<Site>,
    Json(req): Json<ResponseBody>,
) -> Result<Json<Registration>, ApiError> {
    Ok(Json(
        store
            .register_passkey(&site, None, req.id, req.credential)
            .await?,
    ))
}

async fn remove(
    State(store): State<Store>,
    Extension(site): Extension<Site>,
    headers: HeaderMap,
    Json(req): Json<Id>,
) -> Result<StatusCode, ApiError> {
    let who = actor(&store, &headers).await?;
    store.remove_passkey(&site, &who, req.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn login_start(
    State(store): State<Store>,
    Extension(site): Extension<Site>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(store.start_passkey_login(&site).await?))
}

async fn login_finish(
    State(store): State<Store>,
    Extension(site): Extension<Site>,
    Json(req): Json<SignIn>,
) -> Result<Response, ApiError> {
    let token = store
        .passkey_login(&site, req.id, req.credential, req.oidc.as_deref())
        .await?;
    browser_grant(&token)
}

// Keep independent random halves in the secure cookie and the current page.
// Neither is a standalone bearer. Rotate both on a change of proof.
pub(crate) fn browser_grant(token: &str) -> Result<Response, ApiError> {
    let secret = token
        .strip_prefix("oe_")
        .filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(ApiError::Unauthenticated)?;
    let (cookie_part, proof) = secret.split_at(32);
    let mut cookie = HeaderValue::from_str(&format!(
        "{COOKIE}={cookie_part}; Path=/; Secure; HttpOnly; SameSite=Strict"
    ))
    .map_err(|_| ApiError::Unauthenticated)?;
    cookie.set_sensitive(true);
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({"desk":proof}))).into_response())
}

async fn oidc(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(ApiError::Unauthenticated)?;
    Ok(Json(
        json!({"required":store.needs_passkey_for_oidc(token).await?}),
    ))
}

async fn logout(State(store): State<Store>, headers: HeaderMap) -> Result<Response, ApiError> {
    let who = actor(&store, &headers).await?;
    store.close_passkey_session(&who).await?;
    Ok((
        [(
            header::SET_COOKIE,
            "__Host-oe-passkey=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0",
        )],
        StatusCode::NO_CONTENT,
    )
        .into_response())
}
