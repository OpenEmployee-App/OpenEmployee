use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Generate, Payload},
};
use openemployee_domain::{
    Grant, Mode,
    integrations::{ModelProfile, Operation},
    presets::{
        calendar, issue_comment, issue_create, jira_comment, jira_create,
        jobs::{MEDIAWIKI, ZENDESK, ZENDESK_STATUS, mediawiki, zendesk_reply},
        linear_comment, linear_create,
    },
    valid_id, valid_resource,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use std::{collections::BTreeSet, path::Path};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};

mod backup;
mod mcp;
pub(crate) mod search;
mod seat_setup;

#[derive(Clone)]
pub struct Keyring(Zeroizing<[u8; 32]>);

impl Keyring {
    pub fn seal_extension(
        &self,
        namespace: &str,
        id: Uuid,
        secret: &str,
    ) -> Result<Vec<u8>, Error> {
        if !valid_id(namespace) {
            return Err(Error::Invalid("extension credential namespace"));
        }
        self.seal(&format!("extension/{namespace}"), id, secret)
    }

    pub fn open_extension(
        &self,
        namespace: &str,
        id: Uuid,
        bytes: &[u8],
    ) -> Result<Zeroizing<String>, Error> {
        if !valid_id(namespace) {
            return Err(Error::Invalid("extension credential namespace"));
        }
        self.open(&format!("extension/{namespace}"), id, bytes)
    }

    pub fn load(path: &Path) -> Result<Self, Error> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if std::fs::metadata(path)
                .map_err(|_| Error::Invalid("credential key file"))?
                .permissions()
                .mode()
                & 0o077
                != 0
            {
                return Err(Error::Invalid("credential key file permissions"));
            }
        }
        let bytes =
            Zeroizing::new(std::fs::read(path).map_err(|_| Error::Invalid("credential key file"))?);
        let key = <[u8; 32]>::try_from(bytes.as_slice())
            .map_err(|_| Error::Invalid("credential key length"))?;
        Ok(Self(Zeroizing::new(key)))
    }

    pub fn generate() -> Zeroizing<[u8; 32]> {
        Zeroizing::new(<[u8; 32]>::generate())
    }

    fn context(kind: &str, id: Uuid) -> String {
        format!("openemployee/credential/v1/{kind}/{id}")
    }

    pub(crate) fn seal(&self, kind: &str, id: Uuid, secret: &str) -> Result<Vec<u8>, Error> {
        if secret.is_empty()
            || secret.len() > 16_384
            || secret.bytes().any(|b| b.is_ascii_control())
        {
            return Err(Error::Invalid("credential"));
        }
        let key = Aes256Gcm::new_from_slice(self.0.as_ref())
            .map_err(|_| Error::Invalid("credential key"))?;
        let iv = Nonce::generate();
        let scope = Self::context(kind, id);
        let cipher = key
            .encrypt(
                &iv,
                Payload {
                    msg: secret.as_bytes(),
                    aad: scope.as_bytes(),
                },
            )
            .map_err(|_| Error::Invalid("credential encryption"))?;
        let mut out = iv.to_vec();
        out.extend(cipher);
        Ok(out)
    }

    pub(crate) fn open(
        &self,
        kind: &str,
        id: Uuid,
        bytes: &[u8],
    ) -> Result<Zeroizing<String>, Error> {
        let (iv, data) = bytes
            .split_first_chunk::<12>()
            .filter(|(_, data)| data.len() >= 16)
            .ok_or(Error::Invalid("sealed credential"))?;
        let scope = Self::context(kind, id);
        let key = Aes256Gcm::new_from_slice(self.0.as_ref())
            .map_err(|_| Error::Invalid("credential key"))?;
        let plain = key
            .decrypt(
                iv.into(),
                Payload {
                    msg: data,
                    aad: scope.as_bytes(),
                },
            )
            .map_err(|_| Error::Invalid("credential authentication"))?;
        String::from_utf8(plain)
            .map(Zeroizing::new)
            .map_err(|_| Error::Invalid("credential encoding"))
    }
}

pub fn checked_endpoint(text: &str) -> Result<Url, Error> {
    let url = Url::parse(text).map_err(|_| Error::Invalid("provider endpoint"))?;
    if url.cannot_be_a_base()
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || (url.scheme() != "https"
            && !(url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))))
    {
        return Err(Error::Invalid("provider endpoint"));
    }
    Ok(url)
}

pub(crate) fn comment_repository(endpoint: &str, expected: Option<&str>) -> bool {
    let (Ok(url), Some(repository)) = (checked_endpoint(endpoint), expected) else {
        return false;
    };
    let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
    (local || (url.host_str() == Some("api.github.com") && url.port().is_none()))
        && openemployee_domain::presets::github::repository(url.path()) == Some(repository)
}

pub(crate) fn comment_binding(endpoint: &str, configured: bool, grant: &Grant) -> bool {
    configured
        && comment_repository(
            endpoint,
            grant
                .arguments
                .get("repository")
                .and_then(|values| values.first())
                .and_then(serde_json::Value::as_str),
        )
}

#[derive(Debug, Serialize, FromRow)]
pub struct TeamView {
    pub id: Uuid,
    pub label: String,
}

#[derive(Debug, Serialize, FromRow)]
pub struct AccountView {
    pub id: Uuid,
    pub name: String,
    pub kind: String,
    pub enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewConnection {
    pub team_id: Option<Uuid>,
    pub label: String,
    pub provider: String,
    pub endpoint: String,
    pub credential: Option<String>,
    pub operations: Vec<Operation>,
}

#[derive(Debug, Serialize, FromRow)]
pub struct ConnectionView {
    pub id: Uuid,
    pub team_id: Option<Uuid>,
    pub label: String,
    pub provider: String,
    pub enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterModel {
    pub profile: ModelProfile,
    pub credential: Option<String>,
}

#[derive(Debug, Serialize, FromRow)]
pub struct ModelView {
    pub id: Uuid,
    pub profile: Json<ModelProfile>,
    pub enabled: bool,
    #[sqlx(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_probe: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Revocable {
    Binding,
    Connection,
    Model,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Deploy {
    pub team_id: Uuid,
    pub name: String,
    pub role: String,
    pub digest: String,
    pub mode: Mode,
    pub primary: Uuid,
    #[serde(default)]
    pub fallback: Option<Uuid>,
    #[serde(default)]
    pub bindings: BTreeSet<Uuid>,
    #[serde(default)]
    pub company_requests: bool,
}

#[derive(FromRow)]
pub struct ModelAccess {
    pub id: Uuid,
    pub profile: Json<ModelProfile>,
    secret: Option<Vec<u8>>,
}

impl ModelAccess {
    pub fn credential(&self, key: Option<&Keyring>) -> Result<Option<Zeroizing<String>>, Error> {
        credential(key, "model", self.id, self.secret.as_deref())
    }
}

#[derive(FromRow, PartialEq)]
pub struct OperationAccess {
    pub id: Uuid,
    pub endpoint: String,
    pub provider: String,
    pub operation: Json<Operation>,
    secret: Option<Vec<u8>>,
}

impl OperationAccess {
    pub(crate) fn configured(&self) -> bool {
        self.secret.is_some()
    }

    /// A selected tool's name and connection ID alone do not identify the
    /// reviewed contract. Hash only sealed credential bytes, never plaintext.
    pub(crate) fn bind_review(&self, base: String) -> String {
        if self.operation.capability != search::CAP
            && self.operation.capability != zendesk_reply::REPLY
            && jira_comment::provider(&self.operation.capability).is_none()
            && !matches!(self.provider.as_str(), "http.openapi" | "mcp" | MEDIAWIKI)
        {
            return base;
        }
        self.bind_destination(base)
    }

    pub(crate) fn bind_destination(&self, base: String) -> String {
        use openemployee_domain::{canonical_json, sha256};
        let version = self.secret.as_deref().map(sha256);
        sha256(&canonical_json(&json!([
            "selected-tool.v1",
            base,
            self.id,
            self.provider,
            self.endpoint,
            self.operation.0,
            version
        ])))
    }

    pub fn credential(&self, key: Option<&Keyring>) -> Result<Option<Zeroizing<String>>, Error> {
        credential(key, "connector", self.id, self.secret.as_deref())
    }
}

fn credential(
    key: Option<&Keyring>,
    kind: &str,
    id: Uuid,
    bytes: Option<&[u8]>,
) -> Result<Option<Zeroizing<String>>, Error> {
    bytes
        .map(|data| {
            key.ok_or(Error::Invalid("credential key unavailable"))?
                .open(kind, id, data)
        })
        .transpose()
}

async fn admin(tx: &mut Tx<'_>, who: &Human) -> Result<(), Error> {
    if current_human(tx, who).await? == "admin" {
        Ok(())
    } else {
        Err(Error::Denied)
    }
}

fn check_label(label: &str) -> Result<(), Error> {
    if label.trim().is_empty() || label.len() > 160 {
        Err(Error::Invalid("label"))
    } else {
        Ok(())
    }
}

impl Store {
    pub async fn revoke(&self, who: &Human, kind: Revocable, id: Uuid) -> Result<(), Error> {
        let (query, event) = match kind {
            Revocable::Binding => (
                "UPDATE eligible_bindings SET enabled=false WHERE id=$1",
                "binding.revoked",
            ),
            Revocable::Connection => (
                "UPDATE connections SET enabled=false,secret=NULL WHERE id=$1",
                "connection.revoked",
            ),
            Revocable::Model => (
                "UPDATE model_profiles SET enabled=false,secret=NULL WHERE id=$1",
                "model.revoked",
            ),
        };
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        crate::tracker::lock_revocation(&mut tx, kind, id).await?;
        if sqlx::query(query)
            .bind(id)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            != 1
        {
            return Err(Error::NotFound);
        }
        crate::tracker::invalidate_revoked_access(&mut tx, kind, id).await?;
        log(&mut tx, who.id, None, event, json!({"id":id})).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn add_team(&self, who: &Human, label: &str) -> Result<TeamView, Error> {
        check_label(label)?;
        let mut tx = self.pool.begin().await?;
        crate::local_access::require(&mut tx, who, crate::local_access::Permission::CreateTeams)
            .await?;
        let id = Uuid::new_v4();
        let team = sqlx::query_as("INSERT INTO teams (id,label) VALUES ($1,$2) RETURNING id,label")
            .bind(id)
            .bind(label)
            .fetch_one(&mut *tx)
            .await?;
        log(&mut tx, who.id, None, "team.created", json!({"team_id":id})).await?;
        tx.commit().await?;
        Ok(team)
    }

    pub async fn teams(&self, who: &Human) -> Result<Vec<TeamView>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, who).await?;
        let result = sqlx::query_as(
            "SELECT t.id,t.label FROM teams t WHERE $2='admin' OR
            EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=t.id AND m.principal_id=$1)
            ORDER BY label,id LIMIT 1000",
        )
        .bind(who.id)
        .bind(kind)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn add_employee(&self, who: &Human, name: &str) -> Result<AccountView, Error> {
        check_label(name)?;
        let mut tx = self.pool.begin().await?;
        crate::local_access::require(
            &mut tx,
            who,
            crate::local_access::Permission::CreateEmployees,
        )
        .await?;
        let id = Uuid::new_v4();
        let result=sqlx::query_as("INSERT INTO principals (id,name,kind) VALUES ($1,$2,'employee') RETURNING id,name,kind,enabled")
            .bind(id).bind(name).fetch_one(&mut *tx).await?;
        sqlx::query("INSERT INTO local_employee_accounts(principal_id) VALUES($1)")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        log(&mut tx, who.id, None, "employee.created", json!({"id":id})).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn add_membership(
        &self,
        who: &Human,
        person: Uuid,
        team: Uuid,
        role: &str,
    ) -> Result<(), Error> {
        if !matches!(role, "member" | "owner" | "reviewer") {
            return Err(Error::Invalid("team membership role"));
        }
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let member: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM principals WHERE id=$1 AND kind='employee' AND enabled FOR SHARE)",
        )
        .bind(person)
        .fetch_one(&mut *tx)
        .await?;
        if !member {
            return Err(Error::Denied);
        }
        sqlx::query("INSERT INTO memberships VALUES ($1,$2,$3) ON CONFLICT (principal_id,team_id) DO UPDATE SET role=EXCLUDED.role")
            .bind(person).bind(team).bind(role).execute(&mut *tx).await?;
        // Approval takes a shared lock on the appointment. Use a fresh
        // statement after the role write so an approval that just committed
        // cannot survive losing its authority and a later reappointment.
        if role != "owner" {
            sqlx::query(
                "UPDATE approvals a SET expires_at=clock_timestamp()
                 FROM proposals p JOIN tasks t ON t.id=p.task_id JOIN seats s ON s.id=t.seat_id
                 WHERE a.actor_id=$1 AND s.team_id=$2 AND a.proposal_id=p.id
                   AND a.expires_at>clock_timestamp() AND p.state IN ('proposed','dispatching')
                   AND ($3='member' OR p.effect->>'capability'=$4)",
            )
            .bind(person)
            .bind(team)
            .bind(role)
            .bind(openemployee_domain::presets::jobs::confluence::RESTORE)
            .execute(&mut *tx)
            .await?;
        }
        log(
            &mut tx,
            who.id,
            None,
            "team.membership",
            json!({"person":person,"team":team,"role":role}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn employee_session(&self, who: &Human, employee: Uuid) -> Result<String, Error> {
        use sha2::{Digest, Sha256};
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM principals WHERE id=$1 AND kind='employee' AND enabled
                AND NOT EXISTS (SELECT 1 FROM local_passkey_accounts WHERE principal_id=$1)
                FOR SHARE)",
        )
        .bind(employee)
        .fetch_one(&mut *tx)
        .await?;
        if !active {
            return Err(Error::NotFound);
        }
        let token = format!(
            "oe_{}{}",
            Uuid::new_v4().as_simple(),
            Uuid::new_v4().as_simple()
        );
        sqlx::query("INSERT INTO sessions (digest,principal_id,expires_at) VALUES ($1,$2,clock_timestamp()+interval '8 hours')")
            .bind(Sha256::digest(token.as_bytes()).to_vec()).bind(employee).execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id,
            None,
            "employee.session_issued",
            json!({"id":employee}),
        )
        .await?;
        tx.commit().await?;
        Ok(token)
    }

    pub async fn is_admin(&self, who: &Human) -> Result<bool, Error> {
        let mut tx = self.pool.begin().await?;
        let yes = current_human(&mut tx, who).await? == "admin";
        tx.commit().await?;
        Ok(yes)
    }

    pub async fn register_connection(
        &self,
        who: &Human,
        mut body: NewConnection,
        key: Option<&Keyring>,
    ) -> Result<ConnectionView, Error> {
        check_label(&body.label)?;
        let url = checked_endpoint(&body.endpoint)?;
        if !valid_id(&body.provider) || body.operations.is_empty() || body.operations.len() > 128 {
            return Err(Error::Invalid("connection operations"));
        }
        let mut names = BTreeSet::new();
        if body
            .operations
            .iter()
            .any(|o| o.capability == jira_comment::DC_CAPABILITY)
            && (body.provider != jira_comment::DC_PROVIDER
                || body.team_id.is_none()
                || body.credential.is_none()
                || crate::issue_import::data_center::site(&body.endpoint).is_none()
                || body.operations
                    != openemployee_domain::presets::Preset::JiraDataCenterIssueCommenter
                        .operations())
        {
            return Err(Error::Invalid(
                "Use the scoped Jira Data Center issue commenter preset",
            ));
        }
        if body
            .operations
            .iter()
            .any(|o| o.capability == jira_comment::CAPABILITY)
            && (body.provider != jira_comment::PROVIDER
                || body.team_id.is_none()
                || body.credential.is_none()
                || crate::issue_import::jira_cloud_id(&body.endpoint).is_none()
                || body.operations
                    != openemployee_domain::presets::Preset::JiraCloudIssueCommenter.operations())
        {
            return Err(Error::Invalid(
                "Use the scoped Jira Cloud issue commenter preset",
            ));
        }
        if body
            .operations
            .iter()
            .any(|o| o.capability == linear_comment::CAPABILITY)
            && (body.provider != linear_comment::PROVIDER
                || body.team_id.is_none()
                || body.credential.is_none()
                || !crate::issue_import::linear::endpoint(&body.endpoint)
                || body.operations
                    != openemployee_domain::presets::Preset::LinearIssueCommenter.operations())
        {
            return Err(Error::Invalid(
                "Use the scoped Linear issue commenter preset",
            ));
        }
        if body
            .operations
            .iter()
            .any(|o| o.capability == zendesk_reply::REPLY)
            && (body.provider != ZENDESK
                || !body
                    .operations
                    .iter()
                    .any(|o| o.capability == ZENDESK_STATUS)
                || body.credential.as_deref().is_none_or(|s| {
                    s.is_empty() || !s.bytes().all(|n| n.is_ascii_graphic() && n != b':')
                }))
        {
            return Err(Error::Invalid(
                "Zendesk replies need the assigned agent and a separate ticket status operation",
            ));
        }
        if body
            .operations
            .iter()
            .any(|op| mediawiki::reserved(&op.capability))
            && body.provider != MEDIAWIKI
        {
            return Err(Error::Invalid("wiki actions require the MediaWiki preset"));
        }
        if body
            .operations
            .iter()
            .any(|op| op.capability == jira_create::DC_CAPABILITY)
            && (body.provider != jira_create::DC_PROVIDER
                || body.team_id.is_none()
                || body.credential.is_none()
                || crate::issue_import::data_center::site(&body.endpoint).is_none()
                || body.operations
                    != openemployee_domain::presets::Preset::JiraDataCenterIssuePublisher
                        .operations())
        {
            return Err(Error::Invalid(
                "Jira Data Center requires a scoped publisher at the approved server root",
            ));
        }
        if body
            .operations
            .iter()
            .any(|op| op.capability == jira_create::CAPABILITY)
            && (body.provider != jira_create::PROVIDER
                || body.team_id.is_none()
                || body.credential.is_none()
                || crate::issue_import::jira_cloud_id(&body.endpoint).is_none()
                || body.operations
                    != openemployee_domain::presets::Preset::JiraCloudIssuePublisher.operations())
        {
            return Err(Error::Invalid(
                "Jira Cloud issue creation requires the scoped publisher preset",
            ));
        }
        if body
            .operations
            .iter()
            .any(|o| o.capability == linear_create::CAPABILITY)
            && (body.provider != linear_create::PROVIDER
                || body.team_id.is_none()
                || body.credential.is_none()
                || !crate::issue_import::linear::endpoint(&body.endpoint)
                || body.operations
                    != openemployee_domain::presets::Preset::LinearIssuePublisher.operations())
        {
            return Err(Error::Invalid(
                "Linear issue publication requires the scoped publisher preset",
            ));
        }
        if body.operations.iter().any(|op| {
            op.capability == issue_create::CAPABILITY
                || (body.provider == issue_comment::PROVIDER
                    && op.capability == issue_comment::CAPABILITY)
        }) && (body.provider != issue_comment::PROVIDER
            || body.operations != openemployee_domain::presets::Preset::GithubIssues.operations())
        {
            return Err(Error::Invalid(
                "GitHub publication requires the issue preset",
            ));
        }
        for op in body
            .operations
            .iter()
            .filter(|op| calendar::invitation(&op.capability))
        {
            let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
            if !calendar::registered(&body.provider, op)
                || !calendar::endpoint(
                    &body.provider,
                    url.host_str().unwrap_or(""),
                    url.port(),
                    url.path(),
                )
                || (!local && body.credential.is_none())
            {
                return Err(Error::Invalid("calendar scheduling connection"));
            }
        }
        if body.provider == openemployee_domain::presets::gitlab_delivery::PROVIDER
            && (openemployee_domain::presets::gitlab_delivery::project(url.path()).is_none()
                || body.operations
                    != openemployee_domain::presets::Preset::GitlabDelivery.operations()
                || body.credential.as_deref().is_none_or(|token| {
                    token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic() && b != b':')
                }))
        {
            return Err(Error::Invalid(
                "GitLab delivery project, read operation or token",
            ));
        }
        if body.provider == openemployee_domain::presets::github::PROVIDER {
            let allowed = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
                || (url.host_str() == Some("api.github.com") && url.port().is_none());
            if !allowed
                || openemployee_domain::presets::github::repository(url.path()).is_none()
                || body.operations
                    != openemployee_domain::presets::Preset::GithubDelivery.operations()
                || body.credential.as_deref().is_none_or(|token| {
                    token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic() && b != b':')
                })
            {
                return Err(Error::Invalid(
                    "GitHub delivery repository, read operation or token",
                ));
            }
        }
        if let Some(preset) = openemployee_domain::presets::jobs::preset(&body.provider) {
            let allowed = preset.operations();
            let host = url.host_str().ok_or(Error::Invalid("job connector host"))?;
            let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
            if body.provider == MEDIAWIKI {
                let root = url.path().trim_end_matches('/');
                if body.team_id.is_none()
                    || !root.is_empty() && !root[1..].split('/').all(valid_id)
                    || root.ends_with("/api.php")
                    || body.credential.as_deref().is_none_or(|token| {
                        token.is_empty()
                            || !token.bytes().all(|b| b.is_ascii_graphic() && b != b':')
                    })
                    || body
                        .operations
                        .iter()
                        .any(|op| op.capability == mediawiki::AMEND)
                        && !body
                            .operations
                            .iter()
                            .any(|op| op.capability == mediawiki::READ)
                {
                    return Err(Error::Invalid(
                        "MediaWiki requires a team, script directory, reader and OAuth bearer",
                    ));
                }
            }
            if body.provider == openemployee_domain::presets::jobs::ZENDESK
                && body
                    .operations
                    .iter()
                    .any(|op| op.capability == openemployee_domain::presets::jobs::ZENDESK_STATUS)
            {
                let tenant = host.strip_suffix(".zendesk.com").is_some_and(|label| {
                    !label.is_empty() && !label.contains('.') && url.port().is_none()
                });
                if !(local || tenant) || !matches!(url.path(), "/api/v2" | "/api/v2/") {
                    return Err(Error::Invalid(
                        "Zendesk status needs the tenant API v2 root",
                    ));
                }
            }
            if body.provider == openemployee_domain::presets::jobs::TESTRAIL {
                use openemployee_domain::presets::jobs::testrail;
                if !(local || (testrail::cloud_host(host) && url.port().is_none()))
                    || url.path() != "/"
                    || body
                        .credential
                        .as_deref()
                        .and_then(testrail::credentials)
                        .is_none()
                {
                    return Err(Error::Invalid(
                        "TestRail Cloud root or email:API-key credential",
                    ));
                }
            }
            if body.provider == openemployee_domain::presets::jobs::AIRTABLE
                && (!(local || (host == "api.airtable.com" && url.port().is_none()))
                    || !matches!(url.path(), "/v0" | "/v0/")
                    || body.credential.as_deref().is_none_or(|token| {
                        token.is_empty()
                            || !token.bytes().all(|c| c.is_ascii_graphic() && c != b':')
                    }))
            {
                return Err(Error::Invalid("Airtable v0 endpoint or access token"));
            }
            if body.provider == openemployee_domain::presets::jobs::NOTION
                && (!(local || (host == "api.notion.com" && url.port().is_none()))
                    || url.path().trim_end_matches('/') != "/v1"
                    || body.credential.as_deref().is_none_or(|token| {
                        token.is_empty()
                            || !token.bytes().all(|c| c.is_ascii_graphic() && c != b':')
                    }))
            {
                return Err(Error::Invalid("Notion v1 endpoint or integration token"));
            }
            if body.provider == openemployee_domain::presets::jobs::CONFLUENCE {
                let site = url
                    .path()
                    .trim_end_matches('/')
                    .strip_prefix("/ex/confluence/")
                    .and_then(|path| path.strip_suffix("/wiki/api/v2"));
                if !(local || (host == "api.atlassian.com" && url.port().is_none()))
                    || !site.is_some_and(openemployee_domain::presets::jobs::canonical_uid)
                    || body.credential.as_deref().is_none_or(|v| {
                        v.is_empty() || !v.bytes().all(|c| c.is_ascii_graphic() && c != b':')
                    })
                {
                    return Err(Error::Invalid(
                        "Confluence Cloud v2 OAuth root or access token",
                    ));
                }
            }
            if body.provider == openemployee_domain::presets::jobs::CLICKUP
                && (!(local || (host == "api.clickup.com" && url.port().is_none()))
                    || url.path().trim_end_matches('/') != "/api/v2"
                    || body.credential.as_deref().is_none_or(|token| {
                        token.starts_with("pk_")
                            || token.is_empty()
                            || !token.bytes().all(|c| c.is_ascii_graphic())
                    }))
            {
                return Err(Error::Invalid("ClickUp v2 root or OAuth access token"));
            }
            if body.provider == openemployee_domain::presets::jobs::FRESHDESK {
                let tenant = host.strip_suffix(".freshdesk.com").is_some_and(|label| {
                    !label.is_empty() && !label.contains('.') && url.port().is_none()
                });
                if !(local || tenant)
                    || url.path().trim_end_matches('/') != "/api/v2"
                    || body.credential.as_deref().is_none_or(|key| {
                        key.is_empty()
                            || key.len() > 512
                            || !key.bytes().all(|b| b.is_ascii_graphic() && b != b':')
                    })
                {
                    return Err(Error::Invalid("Freshdesk API root or key"));
                }
            }
            if body
                .credential
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
                || !body.operations.iter().all(|op| allowed.contains(op))
            {
                return Err(Error::Invalid("job connector credential or operation"));
            }
        }
        let public = openemployee_domain::presets::Preset::PublicWeb;
        if body.provider == public.provider()
            && (body.credential.is_some()
                || body.operations != public.operations()
                || public.default_endpoint() != Some(body.endpoint.as_str()))
        {
            return Err(Error::Invalid("public page reader configuration"));
        }
        search::validate(&body)?;
        for op in &body.operations {
            op.validate()?;
            if op.capability == "web.read" && body.provider != public.provider() {
                return Err(Error::Denied);
            }
            if op.is_linear_issue_query()
                != (body.provider == "linear" && op.capability == "tracker.issue.read")
            {
                return Err(Error::Invalid("Linear issue read contract"));
            }
            if body.provider == openemployee_domain::browser::PROVIDER
                && !openemployee_domain::browser::valid_operation(op)
            {
                return Err(Error::Invalid("browser form operation"));
            }
            if (body.provider == "mcp") != op.mcp.is_some() {
                return Err(Error::Invalid("MCP connection transport"));
            }
            if !names.insert(&op.capability) {
                return Err(Error::Invalid("duplicate operation"));
            }
        }
        let id = Uuid::new_v4();
        let secret = body
            .credential
            .take()
            .map(Zeroizing::new)
            .map(|value| {
                key.ok_or(Error::Invalid("credential key unavailable"))?
                    .seal("connector", id, &value)
            })
            .transpose()?;
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let record=sqlx::query_as(
            "INSERT INTO connections (id,team_id,label,provider,endpoint,secret) VALUES ($1,$2,$3,$4,$5,$6)
             RETURNING id,team_id,label,provider,enabled")
            .bind(id).bind(body.team_id).bind(body.label).bind(body.provider)
            .bind(body.endpoint).bind(secret).fetch_one(&mut *tx).await?;
        for op in body.operations {
            sqlx::query("INSERT INTO operations VALUES ($1,$2,$3)")
                .bind(id)
                .bind(&op.capability)
                .bind(Json(&op))
                .execute(&mut *tx)
                .await?;
        }
        log(
            &mut tx,
            who.id,
            None,
            "connection.registered",
            json!({"id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(record)
    }

    /// Grants are templates approved by a company admin, not claims in an imported role.
    pub async fn allow_binding(
        &self,
        who: &Human,
        team: Uuid,
        grant: Grant,
    ) -> Result<Uuid, Error> {
        if !valid_resource(&grant.resource) || !valid_id(&grant.capability) {
            return Err(Error::Invalid("binding scope"));
        }
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let (provider,operation,endpoint,configured):(String,Json<Operation>,String,bool)=sqlx::query_as(
            "SELECT c.provider,o.definition,c.endpoint,c.secret IS NOT NULL FROM operations o JOIN connections c ON c.id=o.connection_id
              WHERE c.id=$1 AND c.enabled AND (c.team_id IS NULL OR c.team_id=$2) AND o.capability=$3")
            .bind(grant.connection).bind(team).bind(&grant.capability).fetch_optional(&mut *tx).await?
            .ok_or(Error::Denied)?;
        Self::validate_binding(&provider, &operation, &grant)?;
        if let Some(expected) = jira_comment::provider(&grant.capability)
            && (!configured
                || crate::issue_publication::jira_site(expected, &endpoint)
                    != jira_comment::Scope::grant(&grant).map(|s| s.site))
        {
            return Err(Error::Invalid(
                "The Jira comment and connection must name the same site",
            ));
        }
        if grant.capability == linear_comment::CAPABILITY
            && (!configured
                || !crate::issue_import::linear::endpoint(&endpoint)
                || !crate::tracker::linear_comment::binding(&mut tx, team, &grant).await?)
        {
            return Err(Error::Invalid(
                "Verify the Linear reader, team and posting account first",
            ));
        }
        if let Some(expected) = jira_create::provider(&grant.capability)
            && (!configured
                || crate::issue_publication::jira_site(expected, &endpoint)
                    != jira_create::Destination::grant(&grant).map(|d| d.site))
        {
            return Err(Error::Invalid(
                "Jira connection and publishing grant must name the same site",
            ));
        }
        if grant.capability == linear_create::CAPABILITY
            && (!configured
                || !crate::issue_import::linear::endpoint(&endpoint)
                || crate::issue_publication::linear_destination(&mut tx, team, &grant)
                    .await?
                    .is_none())
        {
            return Err(Error::Invalid(
                "Verify the Linear team and posting user before granting issue creation",
            ));
        }
        if provider == issue_comment::PROVIDER
            && matches!(
                grant.capability.as_str(),
                issue_comment::CAPABILITY | issue_create::CAPABILITY
            )
            && !comment_binding(&endpoint, configured, &grant)
        {
            return Err(Error::Invalid(
                "GitHub publication needs the registered repository and a posting credential",
            ));
        }
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO eligible_bindings (id,team_id,connection_id,capability,grant_spec) VALUES ($1,$2,$3,$4,$5)")
            .bind(id).bind(team).bind(grant.connection).bind(&grant.capability).bind(Json(&grant)).execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id,
            None,
            "binding.allowed",
            json!({"id":id,"team_id":team}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub(crate) fn validate_binding(
        provider: &str,
        operation: &Operation,
        grant: &Grant,
    ) -> Result<(), Error> {
        if let Some(expected) = jira_comment::provider(&grant.capability)
            && (provider != expected
                || jira_comment::contracted(&grant.capability).as_ref() != Some(operation)
                || jira_comment::Scope::grant(grant).is_none())
        {
            return Err(Error::Invalid(
                "Jira comments require one issue, assignee, posting account and human review",
            ));
        }
        if grant.capability == linear_comment::CAPABILITY
            && (provider != linear_comment::PROVIDER
                || *operation != linear_comment::operation()
                || linear_comment::Scope::grant(grant).is_none())
        {
            return Err(Error::Invalid(
                "Linear comments require one issue, assignee, posting account and human review",
            ));
        }
        if let Some(expected) = jira_create::provider(&grant.capability)
            && (provider != expected
                || jira_create::contracted(&grant.capability).as_ref() != Some(operation)
                || jira_create::Destination::grant(grant).is_none())
        {
            return Err(Error::Invalid(
                "Jira publication needs a reviewed project, issue type and account",
            ));
        }
        if grant.capability == linear_create::CAPABILITY
            && (provider != linear_create::PROVIDER
                || *operation != linear_create::operation()
                || linear_create::Destination::grant(grant).is_none())
        {
            return Err(Error::Invalid(
                "Linear issue creation requires one reviewed team and posting user",
            ));
        }
        if grant.capability == search::CAP
            && (!search::grant(provider, grant)
                || !search::preset(provider)
                    .is_some_and(|p| p.operations().as_slice() == std::slice::from_ref(operation)))
        {
            return Err(Error::Invalid("search provider or scope"));
        }
        if grant.capability == issue_create::CAPABILITY
            && (!issue_create::valid_grant(provider, grant)
                || *operation != issue_create::operation())
        {
            return Err(Error::Invalid(
                "GitHub issue creation requires a reviewed repository and author",
            ));
        }
        if provider == issue_comment::PROVIDER
            && grant.capability == issue_comment::CAPABILITY
            && (!issue_comment::valid_grant(provider, grant)
                || *operation != issue_comment::operation())
        {
            return Err(Error::Invalid(
                "GitHub comments require one reviewed repository, issue ID and author",
            ));
        }
        if (provider == MEDIAWIKI || mediawiki::reserved(&grant.capability))
            && (provider != MEDIAWIKI || !mediawiki::valid_grant(grant))
        {
            return Err(Error::Invalid(
                "MediaWiki requires a verified named editor, one main-namespace page and reviewed amendments",
            ));
        }
        if grant.capability == zendesk_reply::REPLY && !zendesk_reply::grant(provider, grant) {
            return Err(Error::Invalid(
                "A public reply needs an exact Zendesk ticket, agent, requester and review",
            ));
        }
        if grant.capability == openemployee_domain::presets::jobs::ZENDESK_STATUS
            && !openemployee_domain::presets::jobs::zendesk_status_grant(provider, grant)
        {
            return Err(Error::Invalid(
                "Zendesk status needs one exact organization and ticket",
            ));
        }
        if provider == openemployee_domain::presets::gitlab_delivery::PROVIDER
            && !openemployee_domain::presets::gitlab_delivery::valid_grant(grant)
        {
            return Err(Error::Invalid(
                "GitLab delivery requires one exact merge request IID",
            ));
        }
        if provider == openemployee_domain::presets::github::PROVIDER
            && !openemployee_domain::presets::github::valid_grant(grant)
        {
            return Err(Error::Invalid(
                "GitHub delivery requires one exact pull request number",
            ));
        }
        if provider == openemployee_domain::presets::jobs::TESTRAIL
            && !openemployee_domain::presets::jobs::testrail::valid_grant(grant)
        {
            return Err(Error::Invalid(
                "TestRail requires an exact project, suite, pair of runs and one comparison",
            ));
        }
        if calendar::invitation(&grant.capability)
            && (!calendar::registered(provider, operation)
                || !calendar::valid_grant(provider, grant))
        {
            return Err(Error::Invalid(
                "invitations need one organizer and exact guests; writes require review and Graph moves require verified conditional updates",
            ));
        }
        if provider == openemployee_domain::presets::jobs::AIRTABLE
            && !openemployee_domain::presets::jobs::airtable::valid_grant(grant)
        {
            return Err(Error::Invalid(
                "Airtable needs one base/table/record, named columns and a reviewed risk transition",
            ));
        }
        if provider == openemployee_domain::presets::jobs::NOTION
            && !openemployee_domain::presets::jobs::notion::valid_grant(grant)
        {
            return Err(Error::Invalid(
                "Notion requires an exact data source, page and workflow with reviewed writes",
            ));
        }
        if provider == openemployee_domain::presets::jobs::CONFLUENCE
            && !openemployee_domain::presets::jobs::confluence::valid_grant(grant)
        {
            return Err(Error::Invalid(
                "Confluence needs an exact space/page and one reviewed property ID",
            ));
        }
        if provider == openemployee_domain::presets::jobs::CLICKUP
            && !openemployee_domain::presets::jobs::clickup::valid_grant(grant)
        {
            return Err(Error::Invalid(
                "ClickUp requires an exact workspace, list and task with reviewed people and effort limits",
            ));
        }
        if provider == openemployee_domain::presets::jobs::FRESHDESK
            && !openemployee_domain::presets::jobs::freshdesk_grant(grant)
        {
            return Err(Error::Invalid(
                "Freshdesk requires an exact group and ticket, reviewed writes and approved responders",
            ));
        }
        if !openemployee_domain::presets::jobs::crm::binding_valid(provider, grant) {
            return Err(Error::Invalid(
                "exact CRM record and approved field values required",
            ));
        }
        if grant.include_children && !operation.has_resource_path() {
            return Err(Error::Invalid(
                "a descendant grant must bind the resource in the operation path",
            ));
        }
        if openemployee_domain::presets::jobs::requires_assignee_scope(operation)
            && !grant.arguments.contains_key("assignee")
        {
            return Err(Error::Invalid("assignment requires approved assignees"));
        }
        if grant.arguments.len() > 64
            || grant.arguments.iter().any(|(name, allowed)| {
                allowed.is_empty()
                    || allowed.len() > 128
                    || !operation
                        .arguments
                        .get(name)
                        .is_some_and(|rule| allowed.iter().all(|v| rule.accepts(v)))
            })
        {
            return Err(Error::Invalid("binding argument restrictions"));
        }
        if operation.resource_depth.is_some_and(|depth| {
            let parts = grant.resource.split('/').count();
            parts > depth || (!grant.include_children && parts != depth)
        }) {
            return Err(Error::Invalid("binding resource depth"));
        }
        Ok(())
    }

    pub async fn register_model(
        &self,
        who: &Human,
        mut body: RegisterModel,
        key: Option<&Keyring>,
    ) -> Result<ModelView, Error> {
        body.profile.validate()?;
        checked_endpoint(&body.profile.endpoint)?;
        let id = Uuid::new_v4();
        let secret = body
            .credential
            .take()
            .map(Zeroizing::new)
            .map(|value| {
                key.ok_or(Error::Invalid("credential key unavailable"))?
                    .seal("model", id, &value)
            })
            .transpose()?;
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let result=sqlx::query_as(
            "INSERT INTO model_profiles (id,profile,secret) VALUES ($1,$2,$3) RETURNING id,profile,enabled")
            .bind(id).bind(Json(body.profile)).bind(secret).fetch_one(&mut *tx).await?;
        log(&mut tx, who.id, None, "model.registered", json!({"id":id})).await?;
        tx.commit().await?;
        Ok(result)
    }

    pub async fn catalog(&self, who: &Human) -> Result<Vec<ModelView>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, who).await?;
        let hits: Vec<ModelView> = sqlx::query_as(
            "SELECT id,profile,enabled,
                (SELECT p.results->>'json_schema' FROM model_probes p
                 WHERE p.profile_id=m.id AND p.call_count=5 AND p.completed_at IS NOT NULL
                 ORDER BY p.started_at DESC LIMIT 1) AS schema_probe
             FROM model_profiles m ORDER BY created_at LIMIT 2048",
        )
        .fetch_all(&mut *tx)
        .await?;
        let teams: BTreeSet<Uuid> =
            sqlx::query_scalar::<_, Uuid>("SELECT team_id FROM memberships WHERE principal_id=$1")
                .bind(who.id)
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .collect();
        let seats:BTreeSet<Uuid>=sqlx::query_scalar::<_,Uuid>("SELECT s.id FROM seats s JOIN memberships m ON m.team_id=s.team_id WHERE m.principal_id=$1 AND m.role='owner'")
            .bind(who.id).fetch_all(&mut *tx).await?.into_iter().collect();
        tx.commit().await?;
        Ok(hits
            .into_iter()
            .filter(|m| {
                kind == "admin"
                    || (m.enabled
                        && ((m.profile.teams.is_empty() && m.profile.seats.is_empty())
                            || !m.profile.teams.is_disjoint(&teams)
                            || !m.profile.seats.is_disjoint(&seats)))
            })
            .collect())
    }

    pub async fn deploy(&self, who: &Human, body: Deploy) -> Result<Uuid, Error> {
        Ok(self.deploy_checked(who, body, false, None).await?.0)
    }

    pub async fn setup_seat(
        &self,
        who: &Human,
        body: Deploy,
        start_paused: bool,
        key: &str,
    ) -> Result<serde_json::Value, Error> {
        if !valid_id(key) {
            return Err(Error::Invalid("deployment idempotency key"));
        }
        let (id, paused, release_pending) = self
            .deploy_checked(who, body, start_paused, Some(key))
            .await?;
        Ok(json!({"id":id, "paused":paused, "release_pending":release_pending}))
    }

    async fn deploy_checked(
        &self,
        who: &Human,
        body: Deploy,
        start_paused: bool,
        key: Option<&str>,
    ) -> Result<(Uuid, bool, bool), Error> {
        check_label(&body.name)?;
        if body.mode == Mode::Replay || body.bindings.len() > 128 {
            return Err(Error::Invalid("seat deployment"));
        }
        let mut tx = self.pool.begin().await?;
        // Serialize new seats with policy publication, which can only lock existing rows.
        sqlx::query(
            "SELECT pg_advisory_xact_lock_shared(hashtextextended('oe:enterprise:policy',0))",
        )
        .execute(&mut *tx)
        .await?;
        let kind = current_human(&mut tx, who).await?;
        if kind != "admin" && sqlx::query(
            "SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner' FOR SHARE",
        )
        .bind(body.team_id).bind(who.id).fetch_optional(&mut *tx).await?.is_none() {
            return Err(Error::Denied);
        }
        if kind != "admin" {
            seat_setup::require_role(&mut tx, who, &body.role).await?;
        }
        let intent = if let Some(key) = key {
            let digest = seat_setup::review(&mut tx, who, &body, start_paused, key).await?;
            if let Some(saved) =
                seat_setup::receipt(&mut tx, who, key, &digest, body.team_id).await?
            {
                tx.commit().await?;
                return Ok(saved);
            }
            Some((key, digest))
        } else {
            None
        };
        let role: Json<openemployee_domain::RolePack> =
            sqlx::query_scalar("SELECT pack FROM role_versions WHERE role=$1 AND digest=$2")
                .bind(&body.role)
                .bind(&body.digest)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        if role.digest() != body.digest || role.role != body.role {
            return Err(Error::Conflict("role digest and content differ"));
        }
        let seat = Uuid::new_v4();
        for profile_id in [Some(body.primary), body.fallback].into_iter().flatten() {
            let profile: Json<ModelProfile> = sqlx::query_scalar(
                "SELECT profile FROM model_profiles WHERE id=$1 AND enabled FOR SHARE",
            )
            .bind(profile_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Denied)?;
            if !profile.available_to(body.team_id, seat) {
                return Err(Error::Denied);
            }
        }
        if body.mode == Mode::Autonomous {
            seat_setup::tested(&mut tx, &body, body.primary).await?;
        }
        if let Some(fallback) = body.fallback {
            if fallback == body.primary {
                return Err(Error::Invalid("fallback must differ from primary"));
            }
            seat_setup::tested(&mut tx, &body, fallback).await?;
        }
        let rules = crate::live::controls(&mut tx).await?;
        let release_pending = rules.require_release_signoff;
        let principal = Uuid::new_v4();
        let paused = release_pending || start_paused;
        sqlx::query("INSERT INTO principals (id,name,kind) VALUES ($1,$2,'agent')")
            .bind(principal)
            .bind(&body.name)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO seats (id,team_id,principal_id,name,role,role_digest,mode,primary_model,fallback_model,company_requests,paused,release_pending)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)")
            .bind(seat).bind(body.team_id).bind(principal).bind(&body.name).bind(&body.role)
            .bind(&body.digest).bind(body.mode.as_str()).bind(body.primary).bind(body.fallback)
            .bind(body.company_requests).bind(paused).bind(release_pending).execute(&mut *tx).await?;
        for binding in body.bindings {
            let (provider,grant): (String,Json<Grant>) = sqlx::query_as(
                "SELECT c.provider,b.grant_spec FROM eligible_bindings b JOIN connections c ON c.id=b.connection_id
                 WHERE b.id=$1 AND b.team_id=$2 AND b.enabled AND c.enabled AND (c.team_id IS NULL OR c.team_id=$2)
                 AND b.grant_spec->>'connection'=c.id::text AND b.grant_spec->>'capability'=b.capability
                 AND (b.grant_spec->>'expires_at' IS NULL OR (b.grant_spec->>'expires_at')::timestamptz>clock_timestamp())
                 FOR SHARE OF b,c",
            )
            .bind(binding)
            .bind(body.team_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Denied)?;
            if !role.capabilities.contains(&grant.capability)
                || !crate::live::valid_provider_grant(&provider, &grant)
                || !rules.allows_effect(&grant.capability)
            {
                return Err(Error::Denied);
            }
            sqlx::query(
                "INSERT INTO grants (id,seat_id,grant_spec,binding_id) VALUES ($1,$2,$3,$4)",
            )
            .bind(Uuid::new_v4())
            .bind(seat)
            .bind(grant)
            .bind(binding)
            .execute(&mut *tx)
            .await?;
        }
        if let Some((key, digest)) = intent {
            sqlx::query("INSERT INTO seat_setup_receipts(actor_id,request_key,intent_digest,seat_id) VALUES($1,$2,$3,$4)")
                .bind(who.id).bind(key).bind(digest).bind(seat).execute(&mut *tx).await?;
        }
        log(
            &mut tx,
            who.id,
            None,
            "seat.deployed",
            json!({"id":seat,"mode":body.mode,"role":body.role,"role_digest":body.digest,"release_pending":release_pending, "paused":paused}),
        )
        .await?;
        tx.commit().await?;
        Ok((seat, paused, release_pending))
    }
}
impl Store {
    pub async fn set_requester(
        &self,
        who: &Human,
        seat: Uuid,
        employee: Uuid,
        allowed: bool,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, who).await?;
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1 FOR UPDATE")
            .bind(seat)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let owner:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE principal_id=$1 AND team_id=$2 AND role='owner')")
            .bind(who.id).bind(team).fetch_one(&mut *tx).await?;
        if kind != "admin" && !owner {
            return Err(Error::Denied);
        }
        let human: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM principals WHERE id=$1 AND kind='employee' AND enabled)",
        )
        .bind(employee)
        .fetch_one(&mut *tx)
        .await?;
        if !human {
            return Err(Error::Denied);
        }
        if allowed {
            sqlx::query("INSERT INTO request_allowlist VALUES ($1,$2) ON CONFLICT DO NOTHING")
                .bind(seat)
                .bind(employee)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("DELETE FROM request_allowlist WHERE seat_id=$1 AND principal_id=$2")
                .bind(seat)
                .bind(employee)
                .execute(&mut *tx)
                .await?;
        }
        log(
            &mut tx,
            who.id,
            None,
            "seat.requester_changed",
            json!({"seat_id":seat,"human_id":employee,"allowed":allowed}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_v1_credentials_from_before_the_aead_upgrade() {
        // Synthetic v1 record produced by aes-gcm 0.10.3 for this connector.
        let bytes = hex::decode(concat!(
            "424242424242424242424242",
            "7cfcb9b26f419259a5e9143ba69f388a165d48542eb984bd661a85fb11d275c6841e",
        ))
        .unwrap();
        let ring = Keyring(Zeroizing::new([7; 32]));
        let id = Uuid::nil();
        let plain = ring.open("connector", id, &bytes).unwrap();
        assert_eq!(plain.as_str(), "synthetic snapshot");
        assert!(ring.open("model", id, &bytes).is_err());
        assert!(ring.open("connector", Uuid::from_u128(1), &bytes).is_err());
        assert!(ring.open("connector", id, &bytes[..27]).is_err());

        let current = ring.seal("connector", id, &plain).unwrap();
        assert_eq!(current.len(), bytes.len());
        assert_eq!(ring.open("connector", id, &current).unwrap(), plain);
    }
}
