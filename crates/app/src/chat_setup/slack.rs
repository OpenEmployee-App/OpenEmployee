use crate::execute::bounded_json;
use openemployee_store::{
    Error, Human, Keyring, Store,
    slack_setup::{Created, Exchange, Plan, slack_id},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use zeroize::Zeroizing;

#[derive(Clone)]
pub(super) struct Slack {
    client: reqwest::Client,
    base: String,
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

const UNCONFIRMED: &str =
    "Slack app creation is unconfirmed. Check Your Apps in Slack before making another request.";

// Validation runs before the journal reservation. A refusal after the reservation
// has its own receipt; a transport failure there must stay ambiguous.
#[derive(Debug)]
pub(super) enum CreateFailure {
    Validation(String),
    Rejected(String),
    Other(Error),
}

impl From<Error> for CreateFailure {
    fn from(value: Error) -> Self {
        Self::Other(value)
    }
}

impl std::fmt::Display for CreateFailure {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(reason) => write!(fmt, "No create request was sent. {reason}"),
            Self::Rejected(reason) => fmt.write_str(reason),
            Self::Other(error) => error.fmt(fmt),
        }
    }
}

impl std::error::Error for CreateFailure {}

pub(super) enum ManifestFailure {
    Unconfirmed,
    Refused(String),
}

fn throttled(headers: &reqwest::header::HeaderMap) -> String {
    let mut hints = headers.get_all(reqwest::header::RETRY_AFTER).iter();
    let delay = hints
        .next()
        .filter(|_| hints.next().is_none())
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|v| *v > 0);
    let wait = match delay {
        Some(1) => "Wait at least 1 second".to_string(),
        Some(seconds) => format!("Wait at least {seconds} seconds"),
        None => "Wait".to_string(),
    };
    format!("Slack's request limit was reached. {wait} before retrying.")
}

fn failure(value: &Value) -> Option<&'static str> {
    if value["ok"] != false {
        return None;
    }
    match value["error"].as_str()? {
        "invalid_auth" | "not_authed" | "token_expired" | "token_revoked" | "account_inactive" => {
            Some("Slack rejected the configuration token. Check the workspace and token expiry.")
        }
        "missing_scope" | "not_allowed_token_type" | "access_denied" | "not_allowed" => {
            Some("Slack requires app configuration write permission for this workspace.")
        }
        "invalid_manifest" | "invalid_arguments" | "invalid_arg_name" => {
            Some("Slack rejected the app manifest. Check the app name and HTTPS callback origin.")
        }
        "team_not_found" | "invalid_team_id" => Some("Slack rejected the workspace ID."),
        "ratelimited" | "rate_limited" => {
            Some("Slack's request limit was reached. Wait before retrying.")
        }
        _ => None,
    }
}

impl Slack {
    pub(super) fn new() -> Result<Self, Error> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| Error::Invalid("Slack HTTP client"))?;
        Ok(Self {
            client,
            base: "https://slack.com/api".into(),
        })
    }

    pub(super) async fn manifest_request(
        &self,
        method: &str,
        token: &str,
        body: &Value,
    ) -> Result<Value, ManifestFailure> {
        let response = self
            .client
            .post(format!("{}/apps.manifest.{method}", self.base))
            .bearer_auth(token)
            .json(body)
            .send()
            .await
            .map_err(|_| ManifestFailure::Unconfirmed)?;
        if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(ManifestFailure::Refused(throttled(response.headers())));
        }
        let value = bounded_json(response, 64 * 1024, Some(token))
            .await
            .ok_or(ManifestFailure::Unconfirmed)?;
        if let Some(reason) = failure(&value) {
            return Err(ManifestFailure::Refused(reason.into()));
        }
        Ok(value)
    }

    pub(super) async fn exchange(
        &self,
        claim: &Exchange,
        code: &str,
    ) -> Result<Zeroizing<String>, Error> {
        let failed =
            || Error::Conflict("Slack did not confirm this installation. Review the app in Slack.");
        let response = self
            .client
            .post(format!("{}/oauth.v2.access", self.base))
            .basic_auth(&claim.client_id, Some(claim.secret.as_str()))
            .form(&[
                ("code", code),
                ("redirect_uri", claim.plan.callback().as_str()),
            ])
            .send()
            .await
            .map_err(|_| failed())?;
        let mut value = bounded_json(response, 64 * 1024, Some(&claim.secret))
            .await
            .ok_or_else(failed)?;
        let granted = value["scope"]
            .as_str()
            .ok_or_else(failed)?
            .split(',')
            .map(str::trim)
            .collect::<BTreeSet<_>>();
        if value["ok"] != true
            || value["token_type"] != "bot"
            || value["app_id"] != claim.app_id
            || value["team"]["id"] != claim.plan.workspace
            || value["is_enterprise_install"] == true
            || !value["bot_user_id"]
                .as_str()
                .is_some_and(|v| slack_id(v, 'U') || slack_id(v, 'W'))
            || granted != claim.plan.scopes().into_iter().collect()
            || value.get("refresh_token").is_some()
            || value["authed_user"].get("access_token").is_some()
        {
            return Err(failed());
        }
        match value["access_token"].take() {
            Value::String(token)
                if token.starts_with("xoxb-")
                    && token.len() > 5
                    && token.bytes().all(|b| b.is_ascii_graphic()) =>
            {
                Ok(Zeroizing::new(token))
            }
            _ => Err(failed()),
        }
    }

    pub(super) async fn create(
        &self,
        store: &Store,
        actor: &Human,
        key: &Keyring,
        plan: &Plan,
        digest: &str,
        token: Zeroizing<String>,
    ) -> Result<(), CreateFailure> {
        if !store.is_admin(actor).await? {
            return Err(Error::Denied.into());
        }
        let preview = plan.preview()?;
        if preview["digest"] != digest {
            return Err(Error::Conflict("The Slack setup changed. Preview it again.").into());
        }
        if let Some(old) = store.slack_setups(actor, Some(plan.id)).await?.first() {
            if old.digest == digest && matches!(old.state.as_str(), "created" | "installed") {
                return Ok(());
            }
            return Err(Error::Conflict(
                "Check the existing setup. A create request was already recorded.",
            )
            .into());
        }
        if token.is_empty() || token.len() > 4096 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Invalid("configuration token").into());
        }
        let mut body = json!({"manifest":preview["manifest"].to_string()});
        let validation = self
            .manifest_request("validate", &token, &body)
            .await
            .map_err(|failure| {
                CreateFailure::Validation(match failure {
                    ManifestFailure::Unconfirmed => "Slack did not confirm validation.".into(),
                    ManifestFailure::Refused(reason) => reason,
                })
            })?;
        if validation["ok"] != true
            || validation
                .get("errors")
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
        {
            return Err(CreateFailure::Validation(
                "Slack did not validate the app manifest.".into(),
            ));
        }
        if plan.organization_token {
            body["team_id"] = json!(plan.workspace);
        }
        store.reserve_slack_setup(actor, plan, digest).await?;
        let reply = match self.manifest_request("create", &token, &body).await {
            Ok(reply) => reply,
            Err(ManifestFailure::Unconfirmed) => Value::Null,
            Err(ManifestFailure::Refused(reason)) => {
                store.slack_setup_incomplete(plan.id, digest, true).await?;
                return Err(CreateFailure::Rejected(reason));
            }
        };
        let credentials = &reply["credentials"];
        if reply["ok"] == true
            && let (Some(app_id), Some(client_id), Some(client_secret), Some(signing_secret)) = (
                reply["app_id"].as_str(),
                credentials["client_id"].as_str(),
                credentials["client_secret"].as_str(),
                credentials["signing_secret"].as_str(),
            )
        {
            let receipt = Created {
                app_id,
                client_id,
                client_secret,
                signing_secret,
            };
            if store
                .record_slack_creation(actor, plan, receipt, key)
                .await
                .is_ok()
            {
                return Ok(());
            }
        }
        store.slack_setup_incomplete(plan.id, digest, false).await?;
        Err(Error::Conflict(UNCONFIRMED).into())
    }
}
