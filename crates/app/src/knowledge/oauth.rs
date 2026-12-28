//! Reader-account OAuth. Returning from a provider stages a review only.
use super::{
    oauth_provider::{Config, Tokens},
    *,
};
use crate::api::CredentialKey;
use axum::{
    Extension,
    response::{Html, Redirect},
};
use openemployee_store::{
    Error, Human, Keyring,
    reader_oauth::{Challenge, Client, Issued, Refresh, Registration},
};
use zeroize::Zeroizing;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/sources/{connection}/oauth", get(status).put(register))
        .route(
            "/sources/{connection}/oauth/registrations/{registration}",
            delete(remove),
        )
        .route("/sources/{connection}/oauth/start", post(start))
        .route("/sources/{connection}/oauth/confirm", post(confirm))
        .route("/sources/{connection}/oauth/cancel", post(cancel))
        .route("/oauth/{provider}/callback", get(callback))
        .route("/oauth/complete", get(complete))
        .route("/oauth/incomplete", get(incomplete))
}

fn config<'a>(client: &'a Client, secret: &'a str) -> Result<Config<'a>, Error> {
    let conf = Config {
        provider: &client.provider,
        endpoint: &client.endpoint,
        tenant: &client.tenant,
        client_id: &client.client_id,
        client_secret: secret,
        redirect_uri: &client.redirect_uri,
    };
    if conf.scopes()? != client.scopes {
        return Err(Error::Denied);
    }
    Ok(conf)
}

fn issued(t: &Tokens) -> Issued<'_> {
    Issued {
        label: t.account_label.as_deref(),
        subject: &t.subject,
        access: &t.access_token,
        refresh: &t.refresh_token,
        expires_at: t.expires_at,
    }
}

fn encryption(k: &CredentialKey) -> Result<&Keyring, Error> {
    k.0.as_deref().ok_or(Error::Conflict(
        "the installation credential key is not configured",
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    provider: String,
    endpoint: String,
    tenant: String,
    client_id: String,
    client_secret: String,
    redirect_uri: String,
}

async fn register(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Json(spec): Json<Register>,
) -> Result<Json<Value>, ApiError> {
    let client_secret = Zeroizing::new(spec.client_secret);
    let actor = actor(&store, &headers).await?;
    if headers.contains_key(header::ORIGIN) || !store.is_admin(&actor).await? {
        return Err(Error::Denied.into());
    }
    let conf = Config {
        provider: &spec.provider,
        endpoint: &spec.endpoint,
        tenant: &spec.tenant,
        client_id: &spec.client_id,
        client_secret: &client_secret,
        redirect_uri: &spec.redirect_uri,
    };
    conf.validate()?;
    let scopes = conf.scopes()?;
    let id = store
        .register_reader_app(
            &actor,
            connection,
            Registration {
                provider: spec.provider,
                endpoint: spec.endpoint,
                tenant: spec.tenant,
                client_id: spec.client_id,
                client_secret,
                redirect_uri: spec.redirect_uri,
                scopes,
            },
            encryption(&key)?,
        )
        .await?;
    Ok(Json(json!({"registration":id})))
}

async fn remove(
    State(store): State<Store>,
    Path((connection, registration)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .remove_reader_app(&actor(&store, &headers).await?, connection, registration)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn status(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .reader_connection_status(&actor(&store, &headers).await?, connection)
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    registration: Uuid,
}

fn random() -> Result<Zeroizing<String>, Error> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut buf = [0; 32];
    SystemRandom::new()
        .fill(&mut buf)
        .map_err(|_| Error::Denied)?;
    Ok(Zeroizing::new(hex::encode(buf)))
}

fn cookie_name(state: &str) -> String {
    format!(
        "__Host-oe-reader-{}",
        &openemployee_domain::sha256(state.as_bytes())[..24]
    )
}

fn correlation(state: &str, nonce: &str) -> Result<header::HeaderValue, Error> {
    let age = if nonce.is_empty() { 0 } else { 600 };
    let mut h = header::HeaderValue::from_str(&format!(
        "{}={nonce}; Max-Age={age}; Path=/; Secure; HttpOnly; SameSite=Lax",
        cookie_name(state)
    ))
    .map_err(|_| Error::Denied)?;
    h.set_sensitive(true);
    Ok(h)
}

async fn start(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<Start>,
) -> Result<Response, ApiError> {
    let who = actor(&store, &headers).await?;
    let key = encryption(&key)?;
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .ok_or(Error::Denied)?;
    if headers.get_all(header::ORIGIN).iter().count() != 1
        || headers
            .get("sec-fetch-site")
            .is_some_and(|v| v != "same-origin")
    {
        return Err(Error::Denied.into());
    }
    let (state, browser, verifier) = (random()?, random()?, random()?);
    let (flow, client) = store
        .begin_reader_consent(
            &who,
            connection,
            Challenge {
                registration: input.registration,
                origin,
                state: &state,
                verifier: &verifier,
                browser: &browser,
            },
            key,
        )
        .await?;
    let secret = client.secret(key)?;
    let url = config(&client, &secret)?.authorize(&state, &verifier)?;
    Ok((
        [(header::SET_COOKIE, correlation(&state, &browser)?)],
        Json(json!({"flow":flow,"url":url})),
    )
        .into_response())
}

#[derive(Deserialize)]
struct Return {
    state: String,
    code: Option<String>,
    error: Option<String>,
}

#[derive(Clone)]
struct ProviderTransport {
    #[cfg(test)]
    fixture: String,
}

async fn exchange(
    store: &Store,
    provider: &str,
    response: &Return,
    headers: &HeaderMap,
    key: &Keyring,
    _transport: Option<Extension<ProviderTransport>>,
) -> Result<(), Error> {
    let name = cookie_name(&response.state);
    let mut markers = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|s| s.trim().split_once('='))
        .filter_map(|(k, v)| (k == name).then_some(v));
    let browser = markers.next().ok_or(Error::Denied)?;
    if markers.next().is_some() {
        return Err(Error::Denied);
    }
    let grant = store
        .take_reader_consent(provider, &response.state, browser, key)
        .await?;
    if response.error.is_some() {
        return Err(Error::Denied);
    }
    let code = response.code.as_deref().ok_or(Error::Denied)?;
    let secret = grant.client.secret(key)?;
    let profile = config(&grant.client, &secret)?;
    let tokens = match _transport {
        #[cfg(test)]
        Some(t) => {
            profile
                .exchange_at(code, &grant.verifier, &t.fixture)
                .await?
        }
        _ => profile.exchange(code, &grant.verifier).await?,
    };
    store
        .stage_reader_consent(grant, issued(&tokens), key)
        .await
}

async fn callback(
    State(store): State<Store>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    transport: Option<Extension<ProviderTransport>>,
    input: Result<Query<Return>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let mut result = Redirect::to("/api/v1/knowledge/oauth/incomplete").into_response();
    if let (Ok(Query(input)), Some(key)) = (input, key.0.as_deref()) {
        if exchange(&store, &provider, &input, &headers, key, transport)
            .await
            .is_ok()
        {
            result = Redirect::to("/api/v1/knowledge/oauth/complete").into_response();
        }
        if let Ok(clear) = correlation(&input.state, "") {
            result.headers_mut().insert(header::SET_COOKIE, clear);
        }
    }
    result.headers_mut().insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    result
}

fn landing(html: &'static str) -> Response {
    (
        [
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; frame-ancestors 'none'; base-uri 'none'",
            ),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Html(html),
    )
        .into_response()
}
async fn complete() -> Response {
    landing(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Review your account</title><main><h1>One more step</h1><p>Return to OpenEmployee and choose Check sign-in. Review the account before connecting it.</p></main></html>"#,
    )
}
async fn incomplete() -> Response {
    landing(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Sign-in incomplete</title><main><h1>Sign-in was not completed</h1><p>Return to OpenEmployee, check the connection and start again if needed.</p></main></html>"#,
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Flow {
    flow: Uuid,
}

async fn cancel(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<Flow>,
) -> Result<StatusCode, ApiError> {
    store
        .cancel_reader_consent(&actor(&store, &headers).await?, connection, input.flow)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn confirm(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<Flow>,
) -> Result<Json<Value>, ApiError> {
    let id = store
        .confirm_reader_consent(
            &actor(&store, &headers).await?,
            connection,
            input.flow,
            encryption(&key)?,
        )
        .await?;
    Ok(Json(json!({"identity":id})))
}

pub(super) async fn renew(
    store: &Store,
    who: &Human,
    connection: Uuid,
    key: Option<&Keyring>,
) -> Result<(), Error> {
    let Some(key) = key else { return Ok(()) };
    let Refresh::Pending(grant) = store.reserve_reader_refresh(who, connection, key).await? else {
        return Ok(());
    };
    let secret = grant.client.secret(key)?;
    let profile = config(&grant.client, &secret)?;
    let reply = profile.refresh(&grant.refresh_token, &grant.subject).await;
    store
        .finish_reader_refresh(who, *grant, reply.as_ref().ok().map(issued), key)
        .await
}
