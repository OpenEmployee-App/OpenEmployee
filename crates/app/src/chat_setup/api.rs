use super::slack::{CreateFailure, Slack};
use crate::api::{ApiError, CredentialKey, actor};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use openemployee_store::{Error, Human, Store, chat_routing::Route, slack_setup::Plan};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) fn routes() -> Router<Store> {
    routes_with_client(Slack::new().ok())
}

pub(super) fn routes_with_client(client: Option<Slack>) -> Router<Store> {
    Router::new()
        .route("/api/v1/chat-setup/teams/preview", post(teams_preview))
        .route("/api/v1/chat-setup/teams", post(teams_create))
        .route("/api/v1/chat-setup/teams/{id}", get(teams_status))
        .route("/api/v1/chat-setup/teams/package", post(teams_package))
        .route("/api/v1/chat-setup/google/preview", post(google_preview))
        .route("/api/v1/chat-setup/google", post(google_create))
        .route("/api/v1/chat-setup/google/{id}", get(google_status))
        .route("/api/v1/chat-setup/receivers/{id}", get(receiver_status))
        .route("/api/v1/chat-setup/intake", get(apps).post(connect))
        .route("/api/v1/chat-setup/intake/preview", post(review))
        .route("/api/v1/chat-setup/slack", get(list).post(create))
        .route("/api/v1/chat-setup/slack/preview", post(preview))
        .route("/api/v1/chat-setup/slack/{id}", get(slack_status))
        .route("/api/v1/chat-setup/slack/{id}/install", post(install))
        .route(
            "/api/v1/chat-setup/slack/{id}/callback",
            get(callback).layer(axum::middleware::map_response(slack_return)),
        )
        .layer(Extension(client))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .merge(super::webex::routes(super::webex::Service::default()))
        .merge(crate::mattermost::routes())
        .merge(crate::line_works::routes())
        .merge(super::zoom::intake::routes())
        .merge(super::discord::intake::routes())
        .merge(super::matrix::intake::routes())
        .merge(super::rocket_chat::intake::routes())
        .merge(super::cliq::intake::routes())
        .route(
            "/api/v1/ingress/google-chat/{id}",
            post(crate::google_chat::receive).layer(DefaultBodyLimit::max(128 * 1024)),
        )
        .layer(axum::middleware::map_response(
            |mut r: Response| async move {
                r.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                r.headers_mut().insert(
                    header::REFERRER_POLICY,
                    HeaderValue::from_static("no-referrer"),
                );
                r
            },
        ))
}

async fn teams_preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(plan): Json<openemployee_store::TeamsSetup>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    Ok(Json(plan.preview()?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamsCreate {
    plan: openemployee_store::TeamsSetup,
    digest: String,
}

async fn teams_create(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<TeamsCreate>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    let id = store
        .register_teams_receiver(&who, &input.plan, &input.digest)
        .await?;
    Ok(Json(json!({"connection":id})))
}

async fn teams_status(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(store.teams_receiver_status(&who, id).await?))
}

async fn teams_package(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(request): Json<super::teams::desk::Request>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    let bot = store.teams_access(request.connection).await?;
    tokio::task::spawn_blocking(move || request.build(bot.tenant, bot.bot_app_id))
        .await
        .map_err(|_| ApiError::BadInput("Could not prepare the Teams package."))?
        .map(Json)
}

async fn google_preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(plan): Json<openemployee_store::google_chat::Setup>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    Ok(Json(plan.preview()?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoogleCreate {
    plan: openemployee_store::google_chat::Setup,
    digest: String,
}

async fn google_create(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<GoogleCreate>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        store
            .configure_google_chat(&who, &input.plan, &input.digest)
            .await?,
    ))
}

async fn google_status(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(store.google_chat_receiver_status(&who, id).await?))
}

async fn apps(State(store): State<Store>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(json!({"items":store.chat_apps(&who).await?})))
}

async fn receiver_status(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(store.chat_receiver_receipt(&who, id).await?))
}

async fn review(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(route): Json<Route>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(store.chat_route(&who, route, None).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connect {
    route: Route,
    digest: String,
}

async fn connect(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<Connect>,
) -> Result<Json<Value>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        store
            .chat_route(&who, input.route, Some(&input.digest))
            .await?,
    ))
}

pub(super) async fn administrator(store: &Store, headers: &HeaderMap) -> Result<Human, ApiError> {
    let who = actor(store, headers).await?;
    if !store.is_admin(&who).await? {
        return Err(Error::Denied.into());
    }
    Ok(who)
}

async fn list(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let who = administrator(&store, &headers).await?;
    let apps = store.slack_setups(&who, None).await?;
    Ok(Json(json!({"items":apps,"credential_key":key.0.is_some()})))
}

// A missing response may outlive the recent-attempts page. Reading the
// original journal entry never replays creation or starts installation.
async fn slack_status(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<openemployee_store::slack_setup::Registration>, ApiError> {
    let who = administrator(&store, &headers).await?;
    let record = store
        .slack_setups(&who, Some(id))
        .await?
        .pop()
        .filter(|row| row.spec.id == id)
        .ok_or(Error::NotFound)?;
    Ok(Json(record))
}

async fn preview(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(plan): Json<Plan>,
) -> Result<Json<Value>, ApiError> {
    administrator(&store, &headers).await?;
    Ok(Json(plan.preview()?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    plan: Plan,
    digest: String,
    configuration_token: String,
}

async fn create(
    State(store): State<Store>,
    Extension(client): Extension<Option<Slack>>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    request: Result<Json<Create>, JsonRejection>,
) -> Result<Response, ApiError> {
    let who = administrator(&store, &headers).await?;
    let Json(Create {
        plan,
        digest,
        configuration_token,
    }) = request.map_err(|_| ApiError::BadInput("Invalid Slack configuration request."))?;
    let token = Zeroizing::new(configuration_token);
    let key = key.0.as_deref().ok_or(ApiError::BadInput(
        "Configure an installation credential key first.",
    ))?;
    let result = client
        .ok_or(ApiError::BadInput("Slack client unavailable."))?
        .create(&store, &who, key, &plan, &digest, token)
        .await;
    let failure = match result {
        Ok(()) => return Ok(Json(json!({"connection":plan.id})).into_response()),
        Err(error) => error,
    };
    let code = match failure {
        CreateFailure::Other(error) => return Err(error.into()),
        CreateFailure::Validation(_) => "slack_validation_failed",
        CreateFailure::Rejected(_) => "slack_creation_rejected",
    };
    Ok((
        StatusCode::CONFLICT,
        Json(json!({"error":{"code":code, "message":failure.to_string()}})),
    )
        .into_response())
}

async fn install(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let who = administrator(&store, &headers).await?;
    if key.0.is_none() {
        return Err(ApiError::BadInput(
            "Configure an installation credential key first.",
        ));
    }
    let setup = store
        .slack_setups(&who, Some(id))
        .await?
        .pop()
        .ok_or(Error::NotFound)?;
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) != Some(setup.spec.origin.as_str())
    {
        return Err(ApiError::BadInput(
            "Open the Work Desk at the approved HTTPS origin to install this app.",
        ));
    }
    let state = Uuid::new_v4().simple().to_string();
    let browser = Uuid::new_v4().simple().to_string();
    let (plan, client) = store
        .begin_slack_install(&who, id, &state, &browser)
        .await?;
    let mut auth = Url::parse("https://slack.com/oauth/v2/authorize").expect("fixed Slack URL");
    auth.query_pairs_mut()
        .append_pair("client_id", &client)
        .append_pair("team", &plan.workspace)
        .append_pair("scope", &plan.scopes().join(","))
        .append_pair("redirect_uri", &plan.callback())
        .append_pair("state", &state);
    let cookie = format!(
        "__Host-oe-slack-{id}={browser}; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=600"
    );
    Ok((
        [(header::SET_COOKIE, cookie)],
        Json(json!({"authorize":auth.as_str()})),
    )
        .into_response())
}

#[derive(Deserialize)]
struct Return {
    code: Option<String>,
    state: String,
    error: Option<String>,
}

#[derive(Clone, Copy)]
enum SlackOutcome {
    Declined,
    Verified,
}

// Only a consumed challenge can confirm refusal or success. A generic error
// might occur after Slack approved the installation. Never echo the query.
async fn slack_return(headers: HeaderMap, mut response: Response) -> Response {
    if headers
        .get("sec-fetch-dest")
        .is_none_or(|v| v != "document")
    {
        return response;
    }
    let status = response.status();
    let (title, summary, next) = match response.extensions().get::<SlackOutcome>() {
        Some(SlackOutcome::Verified) => (
            "Slack installation verified",
            "Your app is installed. Check the Events URL in Slack.",
            "Then link the employee and channel to the worker.",
        ),
        Some(SlackOutcome::Declined) => (
            "Slack installation not approved",
            "The app registration is saved. This installation link can no longer be used.",
            "If you decide to continue, prepare a new link for the existing app.",
        ),
        None if status.is_client_error() || status.is_server_error() => (
            "Check Slack installation",
            "We couldn't confirm the installation in this tab. Slack may already have approved it.",
            "Check the existing app and workspace in Slack before preparing a new installation link. Don't create another app.",
        ),
        None => return response,
    };
    let body = format!(
        include_str!("../../assets/slack-return.html"),
        title = title,
        summary = summary,
        next = next
    );
    let policy = "default-src 'none'; style-src 'self'; font-src 'self'; img-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'";
    let mut page = (
        status,
        [(header::CONTENT_SECURITY_POLICY, policy)],
        axum::response::Html(body),
    )
        .into_response();
    // A stale redirect must leave a newer challenge in this browser alone.
    if let Some(cookie) = response.headers_mut().remove(header::SET_COOKIE) {
        page.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    page
}

fn verifier(headers: &HeaderMap, id: Uuid) -> Option<&str> {
    let name = format!("__Host-oe-slack-{id}");
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|line| line.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .filter_map(|(k, v)| (k == name).then_some(v));
    let first = values.next()?;
    (values.next().is_none() && first.len() == 32).then_some(first)
}

async fn callback(
    State(store): State<Store>,
    Extension(client): Extension<Option<Slack>>,
    Extension(key): Extension<CredentialKey>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    query: Result<Query<Return>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(input) = query.map_err(|_| ApiError::BadInput("Invalid Slack callback."))?;
    let key = key.0.as_deref().ok_or(Error::Denied)?;
    let browser = verifier(&headers, id).ok_or(Error::Denied)?;
    let claim = store
        .take_slack_install(id, &input.state, browser, key)
        .await?;
    let expired =
        format!("__Host-oe-slack-{id}=; Secure; HttpOnly; SameSite=Lax; Path=/; Max-Age=0");
    if input.error.is_some() {
        return Ok((
            StatusCode::BAD_REQUEST,
            Extension(SlackOutcome::Declined),
            [(header::SET_COOKIE, expired)],
            "Slack installation was not approved. Return to Administration > Chat apps.",
        )
            .into_response());
    }
    let code = Zeroizing::new(
        input
            .code
            .filter(|v| !v.is_empty() && v.len() <= 4096)
            .ok_or(Error::Denied)?,
    );
    let bot = client
        .ok_or(ApiError::BadInput("Slack client unavailable."))?
        .exchange(&claim, &code)
        .await?;
    store.install_slack_bot(&claim, &bot, key).await?;
    Ok((
        Extension(SlackOutcome::Verified),
        [(header::SET_COOKIE, expired)],
        "Slack installation verified. Close this tab, then refresh Administration > Chat apps to configure people and channels.",
    ).into_response())
}
