use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use leptos::prelude::*;
use openemployee_store::{ConfigureDelivery, CreateLink, Link, Store, checked_endpoint};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::{
    api::{ApiError, CredentialKey, actor},
    artifacts::{Artifacts, serve_blob},
};

pub async fn configure(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    Json(body): Json<ConfigureDelivery>,
) -> Result<StatusCode, ApiError> {
    store
        .configure_external_delivery(&actor(&store, &headers).await?, body, key.0.as_deref())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    after: Option<Uuid>,
    active: Option<Uuid>,
}

pub async fn recipients(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    method: Method,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Response, ApiError> {
    let who = actor(&store, &headers).await?;
    let no_cache = [(header::CACHE_CONTROL, "private, no-store")];
    if let Some(link) = page.active {
        if method != Method::HEAD || page.after.is_some() {
            return Err(ApiError::BadInput("Check a single invitation separately."));
        }
        store.recheck_external_invitation(&who, id, link).await?;
        return Ok((StatusCode::NO_CONTENT, no_cache).into_response());
    }
    if method == Method::HEAD {
        let tag = store.external_recipient_tag(&who, id, page.after).await?;
        let status = if headers
            .get(header::IF_MATCH)
            .is_some_and(|value| value == tag.as_str())
        {
            StatusCode::NO_CONTENT
        } else {
            StatusCode::PRECONDITION_FAILED
        };
        return Ok((status, no_cache).into_response());
    }
    let result = store.external_recipients(&who, id, page.after).await?;
    let tag = Store::recipient_tag(id, page.after, &result);
    Ok((no_cache, [(header::ETAG, tag)], Json(result)).into_response())
}

pub async fn make(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<CreateLink>,
) -> Result<impl IntoResponse, ApiError> {
    let link: Link = store
        .external_link(&actor(&store, &headers).await?, id, body)
        .await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(link),
    ))
}

pub async fn revoke(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_external_link(&actor(&store, &headers).await?, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn challenge(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    Path(token): Path<String>,
) -> Result<StatusCode, ApiError> {
    let mail = store.verification_mail(&token).await?;
    let credential = mail.credential(key.0.as_deref())?;
    let endpoint = checked_endpoint(&mail.endpoint)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .map_err(|_| ApiError::BadInput("Email verification is unavailable."))?;
    let request = client
        .post(endpoint)
        .json(&json!({"recipient":mail.recipient,"code":mail.code,
        "expires_at":mail.expires_at,"purpose":"artifact_download"}));
    let request = if let Some(secret) = credential {
        request.bearer_auth(secret.as_str())
    } else {
        request
    };
    if request
        .send()
        .await
        .is_ok_and(|response| response.status().is_success())
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Ok(StatusCode::SERVICE_UNAVAILABLE)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verify {
    code: String,
}

pub async fn download(
    State(store): State<Store>,
    Extension(files): Extension<Artifacts>,
    Path(token): Path<String>,
    Json(verify): Json<Verify>,
) -> Result<Response, ApiError> {
    let access = store.begin_external_download(&token, &verify.code).await?;
    serve_blob(store, files, access).await
}

pub async fn confirm(
    State(store): State<Store>,
    Path(token): Path<String>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let mut tags = headers.get_all(crate::artifacts::FILE_GRANT).iter();
    let result = match tags.next().and_then(|v| v.to_str().ok()) {
        Some(tag) if tags.next().is_none() => store.confirm_external_download(&token, tag).await,
        _ => Err(openemployee_store::Error::NotFound),
    };
    let status = if result.is_ok() {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    };
    (status, [(header::CACHE_CONTROL, "private, no-store")])
}

pub async fn script() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        include_str!("../assets/shared.js"),
    )
}

pub async fn page() -> impl IntoResponse {
    let html=view!{
        <html lang="en">
          <head>
            <meta charset="utf-8"/>
            <meta name="viewport" content="width=device-width, initial-scale=1"/>
            <title>"Shared file | OpenEmployee"</title>
            <link rel="stylesheet" href="/assets/desk.css"/>
            <script type="module" src="/assets/shared.js"></script>
          </head>
          <body class="shared-download">
            <header class="masthead"><span class="brand"><span class="emblem">"OE"</span>"OpenEmployee"</span></header>
            <main>
              <section class="download-card">
                <p class="eyebrow">"Private file"</p>
                <h1>"Verify your email"</h1>
                <p>"We'll send a one-time code to the address chosen by the person sharing this file."</p>
                <button id="send-code" type="button">"Email me a code"</button>
                <p id="verification-status" role="status"></p>
                <form id="verify">
                  <label for="verification-code">"Verification code"</label>
                  <input required id="verification-code" spellcheck="false" autocomplete="one-time-code"
                    autocapitalize="none" autocorrect="off" pattern="[a-fA-F0-9]{8}" maxlength="8"
                    aria-describedby="verification-hint" placeholder="8 characters"/>
                  <small id="verification-hint">"Use the most recent code. It expires in 10 minutes or when the link expires."</small>
                  <button type="submit">"Download file"</button>
                </form>
              </section>
            </main>
          </body>
        </html>
    }.to_html();
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
            ),
        ],
        Html(format!("<!doctype html>{html}")),
    )
}

pub async fn disable(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .disable_external_delivery(&actor(&store, &headers).await?)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use crate::artifacts::BlobStore;
    use axum::{Router, routing::post};
    use std::sync::{Arc, Mutex};

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn recipient_pages_are_private_revocable_and_never_return_a_link(pool: sqlx::PgPool) {
        use openemployee_store::{Draft, PublishAudience};
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let employee = store.add_employee(&admin, "Colleague").await.unwrap().id;
        let other = store
            .authenticate(&store.employee_session(&admin, employee).await.unwrap())
            .await
            .unwrap();
        let task = store
            .submit(
                &admin,
                fixture.seats[0],
                "Statement",
                json!({}),
                "external-access",
            )
            .await
            .unwrap();
        let file = store
            .save_artifact(
                &admin,
                Draft {
                    task: task.id,
                    label: "Statement".into(),
                    prior: None,
                    days: 2,
                },
                &"b".repeat(64),
                23,
            )
            .await
            .unwrap();
        assert!(
            store
                .external_recipients(&admin, file.id, None)
                .await
                .is_err()
        );
        store
            .publish_artifact(&admin, file.id, PublishAudience::Team)
            .await
            .unwrap();
        assert_eq!(
            store
                .external_recipients(&admin, file.id, None)
                .await
                .unwrap()["status"],
            "unconfigured"
        );
        store
            .configure_external_delivery(
                &admin,
                ConfigureDelivery {
                    endpoint: "https://mail.example.org/deliver".into(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let mut ids = vec![];
        for n in 0..27 {
            let link = store
                .external_link(
                    &admin,
                    file.id,
                    CreateLink {
                        recipient: format!("customer-{n}@example.org"),
                        days: 5,
                    },
                )
                .await
                .unwrap();
            assert_eq!(link.expires_at, file.expires_at);
            ids.push(link.id);
        }
        assert!(
            store
                .external_recipients(&other, file.id, None)
                .await
                .is_err()
        );
        let first = store
            .external_recipients(&admin, file.id, None)
            .await
            .unwrap();
        assert_eq!(first["status"], "available");
        ids.sort();
        let rows = first["items"].as_array().unwrap();
        assert_eq!(rows.len(), 25);
        for (row, id) in rows.iter().zip(&ids) {
            assert_eq!(row["id"], json!(id));
            assert_eq!(row.as_object().unwrap().len(), 3);
            assert!(row["recipient"].as_str().unwrap().ends_with("@example.org"));
            assert_eq!(row["expires_at"], json!(file.expires_at));
        }
        let cursor = ids[24];
        assert_eq!(first["next_after"], json!(cursor));
        let tag = Store::recipient_tag(file.id, None, &first);
        assert_eq!(
            store
                .external_recipient_tag(&admin, file.id, None)
                .await
                .unwrap(),
            tag
        );
        assert_ne!(
            store
                .external_recipient_tag(&admin, file.id, Some(cursor))
                .await
                .unwrap(),
            tag
        );
        assert!(
            store
                .external_recipient_tag(&other, file.id, None)
                .await
                .is_err()
        );
        // Reading an invitation never requires traversing every earlier page.
        store
            .recheck_external_invitation(&admin, file.id, ids[26])
            .await
            .unwrap();
        assert!(
            store
                .recheck_external_invitation(&other, file.id, cursor)
                .await
                .is_err()
        );
        assert!(store.revoke_external_link(&other, cursor).await.is_err());
        store.revoke_external_link(&admin, cursor).await.unwrap();
        assert!(
            store
                .recheck_external_invitation(&admin, file.id, cursor)
                .await
                .is_err()
        );
        assert_ne!(
            store
                .external_recipient_tag(&admin, file.id, None)
                .await
                .unwrap(),
            tag
        );
        let last = store
            .external_recipients(&admin, file.id, Some(cursor))
            .await
            .unwrap();
        assert_eq!(last["items"].as_array().unwrap().len(), 2);
        assert_eq!(last["items"][0]["id"], json!(ids[25]));
        assert!(last["next_after"].is_null());
        store.disable_external_delivery(&admin).await.unwrap();
        assert!(
            store
                .recheck_external_invitation(&admin, file.id, ids[26])
                .await
                .is_err()
        );
        assert_eq!(
            store
                .external_recipients(&admin, file.id, None)
                .await
                .unwrap()["items"],
            json!([])
        );
        let audits: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM history WHERE event='admin.artifact_recipients_inspected'
             AND task_id=$1 AND detail::text NOT LIKE '%example.org%'",
        )
        .bind(task.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(audits, 4);
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn external_download_requires_intended_email_code_and_consumes_it(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let root = std::env::temp_dir().join(format!("oe-shared-artifact-{}", Uuid::new_v4()));
        let raw = b"approved synthetic report";
        let files = Arc::new(BlobStore::open(&root).unwrap());
        let hash = files.write(raw).await.unwrap();
        let art = Artifacts(Some(files));
        let task = store
            .submit(
                &admin,
                fixture.seats[0],
                "Fixture report",
                json!({}),
                "external-artifact",
            )
            .await
            .unwrap();
        let draft = store
            .save_artifact(
                &admin,
                openemployee_store::Draft {
                    task: task.id,
                    label: "Report".into(),
                    prior: None,
                    days: 30,
                },
                &hash,
                raw.len() as i64,
            )
            .await
            .unwrap();

        let code = Arc::new(Mutex::new(None::<String>));
        let delivery = Router::new().route(
            "/deliver",
            post({
                let code = code.clone();
                move |Json(body): Json<serde_json::Value>| {
                    assert_eq!(body["recipient"], "recipient@example.com");
                    assert_eq!(body["purpose"], "artifact_download");
                    *code.lock().unwrap() = body["code"].as_str().map(str::to_owned);
                    async { StatusCode::ACCEPTED }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/deliver", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, delivery).await.unwrap();
        });
        let link_request = || CreateLink {
            recipient: "recipient@example.com".into(),
            days: 5,
        };
        assert!(
            store
                .external_link(&admin, draft.id, link_request())
                .await
                .is_err()
        );
        store
            .configure_external_delivery(
                &admin,
                ConfigureDelivery {
                    endpoint,
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        assert!(
            store
                .external_link(&admin, draft.id, link_request())
                .await
                .is_err()
        );
        store
            .publish_artifact(&admin, draft.id, openemployee_store::PublishAudience::Team)
            .await
            .unwrap();
        let link = store
            .external_link(&admin, draft.id, link_request())
            .await
            .unwrap();
        let token = link.path.trim_start_matches("/shared/").to_string();
        assert!(
            store
                .verify_external_download(&token, "00000000")
                .await
                .is_err()
        );
        assert_eq!(
            challenge(
                State(store.clone()),
                Extension(CredentialKey(None)),
                Path(token.clone())
            )
            .await
            .ok(),
            Some(StatusCode::NO_CONTENT)
        );
        let code = code.lock().unwrap().clone().unwrap();
        let fetch = || {
            download(
                State(store.clone()),
                Extension(art.clone()),
                Path(token.clone()),
                Json(Verify { code: code.clone() }),
            )
        };
        let response = fetch().await.ok().unwrap();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/octet-stream"
        );
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap()
                .as_ref(),
            raw
        );
        assert!(fetch().await.is_err());
        let new = store
            .external_link(&admin, draft.id, link_request())
            .await
            .unwrap();
        store.disable_external_delivery(&admin).await.unwrap();
        assert!(
            store
                .verification_mail(new.path.trim_start_matches("/shared/"))
                .await
                .is_err()
        );
        server.abort();
        tokio::fs::remove_dir_all(root).await.unwrap();
    }
}
