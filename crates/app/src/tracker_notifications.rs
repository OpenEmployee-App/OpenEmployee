use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use hmac::{Hmac, KeyInit, Mac};
use openemployee_store::{NotificationConfig, Store};
use serde_json::Value;
use sha2::Sha256;
use uuid::Uuid;

use crate::api::{ApiError, CredentialKey, actor};

pub async fn enable(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    Json(config): Json<NotificationConfig>,
) -> Result<StatusCode, ApiError> {
    let human = actor(&store, &headers).await?;
    let key = key
        .0
        .as_deref()
        .ok_or(ApiError::BadInput("The credential key is unavailable."))?;
    store
        .configure_tracker_notifications(&human, id, Some((config, key)))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn disable(
    State(store): State<Store>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    store
        .configure_tracker_notifications(&actor(&store, &headers).await?, id, None)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn verify<'a>(
    provider: &str,
    headers: &'a HeaderMap,
    body: &[u8],
    secret: &str,
) -> Option<&'a str> {
    let (signature, prefix, delivery) = match provider {
        "linear" => ("linear-signature", "", "linear-delivery"),
        "github.issues" => ("x-hub-signature-256", "sha256=", "x-github-delivery"),
        "jira.cloud" => (
            "x-hub-signature",
            "sha256=",
            "x-atlassian-webhook-identifier",
        ),
        _ => return None,
    };
    let tag = one(headers, signature)?.strip_prefix(prefix)?;
    if tag.len() != 64 {
        return None;
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(body);
    mac.verify_slice(&hex::decode(tag).ok()?).ok()?;
    one(headers, delivery)
}

fn targets(provider: &str, source: &str, data: &Value, now: i64) -> Result<Vec<String>, ApiError> {
    let invalid = || ApiError::BadInput("Missing issue reference.");
    let mut items = Vec::new();
    match provider {
        "linear" => {
            if data["organizationId"] != source
                || data["webhookTimestamp"]
                    .as_i64()
                    .is_none_or(|at| at.abs_diff(now) > 60_000)
            {
                return Err(ApiError::Unauthenticated);
            }
            if data["type"] != "Issue" {
                return Ok(items);
            }
            items.push(data["data"]["id"].as_str().ok_or_else(invalid)?.to_owned());
            if let Some(key) = data["data"]["identifier"].as_str() {
                items.push(key.into());
            }
        }
        "github.issues" => {
            if data["repository"]["id"]
                .as_u64()
                .is_none_or(|id| id.to_string() != source)
            {
                return Err(ApiError::Unauthenticated);
            }
            if data.get("issue").is_none() {
                return Ok(items);
            }
            items.push(
                data["issue"]["number"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or_else(invalid)?
                    .to_string(),
            );
            // Older deliveries only carried the repository-local number.
            if let Some(id) = data["issue"].get("id") {
                items.push(
                    id.as_u64()
                        .filter(|n| *n > 0)
                        .ok_or_else(invalid)?
                        .to_string(),
                );
            }
        }
        "jira.cloud" => {
            if !matches!(
                data["webhookEvent"].as_str(),
                Some("jira:issue_created" | "jira:issue_updated" | "jira:issue_deleted")
            ) {
                return Ok(items);
            }
            if data
                .pointer("/issue/fields/project/id")
                .and_then(Value::as_str)
                != Some(source)
            {
                return Err(ApiError::Unauthenticated);
            }
            items.push(data["issue"]["id"].as_str().ok_or_else(invalid)?.to_owned());
            if let Some(key) = data["issue"]["key"].as_str() {
                items.push(key.into());
            }
        }
        _ => return Err(ApiError::Unauthenticated),
    }
    Ok(items)
}

pub async fn event(
    State(store): State<Store>,
    Path(connection): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let access = store.tracker_notification_access(connection).await?;
    let secret = access.secret(key.0.as_deref().ok_or(ApiError::Unauthenticated)?)?;
    let delivery =
        verify(&access.provider, &headers, &body, &secret).ok_or(ApiError::Unauthenticated)?;
    let data: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadInput("Invalid tracker notification."))?;
    let items = targets(
        &access.provider,
        &access.source_id,
        &data,
        chrono::Utc::now().timestamp_millis(),
    )?;
    if !items.is_empty() {
        store
            .notify_tracker(
                access,
                delivery,
                &openemployee_domain::sha256(&body),
                &items,
            )
            .await?;
    }
    Ok(StatusCode::OK)
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn notification_targets_are_bounded_to_the_configured_source() {
        let github =
            json!({"repository":{"id":42},"issue":{"number":93},"sender":{"login":"admin"}});
        assert_eq!(
            targets("github.issues", "42", &github, 0).ok().unwrap(),
            ["93"]
        );
        assert!(targets("github.issues", "41", &github, 0).is_err());
        let mut moved = github.clone();
        moved["issue"]["id"] = json!(8910);
        assert_eq!(
            targets("github.issues", "42", &moved, 0).ok().unwrap(),
            ["93", "8910"]
        );
        for id in [json!(0), json!(-1), json!("93"), Value::Null] {
            moved["issue"]["id"] = id;
            assert!(targets("github.issues", "42", &moved, 0).is_err());
        }
        let jira = json!({"webhookEvent":"jira:issue_updated","issue":{"key":"OPS-7","id":"99","fields":{"project":{"id":"17"}}}});
        assert_eq!(
            targets("jira.cloud", "17", &jira, 0).ok().unwrap(),
            ["99", "OPS-7"]
        );
        assert!(targets("jira.cloud", "11", &jira, 0).is_err());
        let linear = json!({"type":"Issue","organizationId":"scope","webhookTimestamp":100000,"data":{"identifier":"OPS-7","id":"issue-id"}});
        assert_eq!(
            targets("linear", "scope", &linear, 100000).ok().unwrap(),
            ["issue-id", "OPS-7"]
        );
        assert!(targets("linear", "scope", &linear, 160001).is_err());
        assert!(targets("linear", "other", &linear, 100000).is_err());
    }
}
