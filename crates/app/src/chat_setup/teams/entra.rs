//! Create only the Entra application object. No upsert, credentials or grants.
use super::{digest, publish};
use anyhow::{Result, anyhow, bail, ensure};
use publish::{GRAPH, id};
use reqwest::{
    Client, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct RegisterBot {
    /// Expected Microsoft Entra tenant.
    #[arg(long)]
    tenant_id: Uuid,
    /// Entra member object ID of the person registering the application.
    #[arg(long)]
    operator_id: Uuid,
    /// Stable Teams package manifest ID. This is not the new bot client ID.
    #[arg(long)]
    app_id: Uuid,
    /// A distinct name for this bot registration in the company directory.
    #[arg(long)]
    display_name: String,
    /// Private regular file containing the operator's delegated Graph token.
    #[arg(long)]
    token_file: PathBuf,
    /// Existing private, durable directory shared by the operators for this tenant.
    #[arg(long)]
    journal_dir: PathBuf,
    /// Omit for read-only review or reconciliation.
    #[arg(long)]
    confirm_create_sha256: Option<String>,
}

impl RegisterBot {
    fn plan(&self) -> Result<Value> {
        ensure!(
            !self.tenant_id.is_nil() && !self.operator_id.is_nil() && !self.app_id.is_nil(),
            "use nonzero tenant, operator and Teams manifest IDs"
        );
        let name = &self.display_name;
        ensure!(
            (1..=128).contains(&name.len())
                && name.trim() == name
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ._-()'".contains(c)),
            "use a distinct bot name of up to 128 bytes with letters, numbers, spaces or ._-()'"
        );
        let mut plan = json!({
            "operation":"teams.register_bot.v1", "tenant_id":self.tenant_id,
            "operator_id":self.operator_id, "app_id":self.app_id,
            "method":"POST", "url":format!("{GRAPH}/applications"),
            "body":{"displayName":name, "signInAudience":"AzureADMyOrg",
                "description":format!("OpenEmployee Teams personal bot {}", self.app_id),
                "requiredResourceAccess":[]}
        });
        plan.sort_all_objects();
        Ok(plan)
    }
}

pub(super) async fn run(args: RegisterBot) -> Result<Value> {
    register(args, &publish::client().https_only(true).build()?, GRAPH).await
}

struct Directory<'a> {
    client: &'a Client,
    root: &'a str,
    auth: HeaderValue,
}

impl Directory<'_> {
    fn read(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.root))
            .header(AUTHORIZATION, self.auth.clone())
    }

    async fn object(&self, path: &str, fields: &str) -> Result<Value> {
        let response = self.read(path).query(&[("$select", fields)]).send().await?;
        ensure!(
            response.status() == StatusCode::OK,
            "Graph object unavailable"
        );
        publish::response_json(response).await
    }

    async fn lookup(&self, field: &str, value: &str) -> Result<Option<Uuid>> {
        let filter = format!("{field} eq '{}'", value.replace('\'', "''"));
        let request = self
            .read("/applications")
            .query(&[("$filter", filter.as_str()), ("$select", "id")]);
        // Description equality is an advanced directory query. Keep the
        // independent name read on the normal index; stop if they disagree.
        let rows = if field == "description" {
            publish::advanced(request).await?
        } else {
            publish::collection(request).await?
        };
        match rows.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(identifier(&one["id"])?)),
            _ => bail!("ambiguous registration"),
        }
    }
}

fn identifier(value: &Value) -> Result<Uuid> {
    id(value)
        .filter(|v| !v.is_nil())
        .ok_or_else(|| anyhow!("missing Graph identifier"))
}

#[derive(Debug, PartialEq)]
struct Identity {
    object: Uuid,
    client: Uuid,
}

impl Identity {
    fn parse(app: &Value) -> Result<Self> {
        Ok(Self {
            object: identifier(&app["id"])?,
            client: identifier(&app["appId"])?,
        })
    }

    fn receipt(&self, approval: &str) -> Value {
        json!({"create_sha256":approval, "object_id":self.object, "bot_id":self.client})
    }
}

impl Directory<'_> {
    async fn observed(&self, body: &Value) -> Result<Option<Identity>> {
        let name = self
            .lookup("displayName", body["displayName"].as_str().unwrap())
            .await?;
        let marker = self
            .lookup("description", body["description"].as_str().unwrap())
            .await?;
        ensure!(name == marker, "conflicting name or marker");
        let Some(object) = name else { return Ok(None) };
        let current = self.object(&format!("/applications/{object}"),
            "id,appId,displayName,description,signInAudience,requiredResourceAccess,identifierUris,keyCredentials,passwordCredentials,appRoles,web,spa,publicClient,api,isFallbackPublicClient"
        ).await?;
        let identity = Identity::parse(&current)?;
        ensure!(
            identity.object == object
                && ["displayName", "description", "signInAudience"]
                    .iter()
                    .all(|p| current[p] == body[p])
                && [
                    "/requiredResourceAccess",
                    "/identifierUris",
                    "/keyCredentials",
                    "/passwordCredentials",
                    "/appRoles",
                    "/web/redirectUris",
                    "/spa/redirectUris",
                    "/publicClient/redirectUris",
                    "/api/oauth2PermissionScopes",
                    "/api/preAuthorizedApplications"
                ]
                .iter()
                .all(|key| current
                    .pointer(key)
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty))
                && current
                    .get("isFallbackPublicClient")
                    .is_some_and(|v| v.is_null() || v == false),
            "registration differs from the initial approved shape"
        );
        Ok(Some(identity))
    }
}

struct Journal {
    attempt: PathBuf,
    receipt: PathBuf,
}

impl Journal {
    fn open(args: &RegisterBot) -> Result<Self> {
        let meta = fs::symlink_metadata(&args.journal_dir)?;
        ensure!(
            args.journal_dir.is_absolute() && meta.is_dir() && meta.mode() & 0o077 == 0,
            "use an absolute private registration journal directory (mode 0700)"
        );
        let base = format!("teams-{}-{}.registration", args.tenant_id, args.app_id);
        Ok(Self {
            attempt: args.journal_dir.join(format!("{base}.attempt.json")),
            receipt: args.journal_dir.join(format!("{base}.identity.json")),
        })
    }

    fn attempted(&self, review: &Value) -> Result<bool> {
        if !self.attempt.try_exists()? {
            ensure!(
                !self.receipt.try_exists()?,
                "missing registration attempt; check the original journal"
            );
            return Ok(false);
        }
        ensure!(
            publish::read_file(&self.attempt, 8192, true)? == serde_json::to_vec_pretty(review)?,
            "a different or incomplete registration attempt exists; check the original review"
        );
        Ok(true)
    }

    fn identify(&self, identity: &Identity, approval: &str) -> Result<()> {
        let record = identity.receipt(approval);
        if !self.receipt.try_exists()? {
            return publish::reserve(&self.receipt, &record);
        }
        ensure!(
            publish::read_file(&self.receipt, 1024, true)? == serde_json::to_vec_pretty(&record)?,
            "the Entra application no longer matches the recorded identity"
        );
        Ok(())
    }
}

async fn register(args: RegisterBot, client: &Client, root: &str) -> Result<Value> {
    let plan = args.plan()?;
    let approval = digest(&serde_json::to_vec(&plan)?);
    if let Some(given) = &args.confirm_create_sha256 {
        ensure!(
            given == &approval,
            "review the exact tenant, operator, app ID and bot name again"
        );
    }
    let journal = Journal::open(&args)?;
    let review = json!({"plan":plan, "create_sha256":approval});
    let attempted = journal.attempted(&review)?;
    let directory = Directory {
        client,
        root,
        auth: publish::authorization(&args.token_file)?,
    };
    publish::verify_tenant(client, root, &directory.auth, args.tenant_id).await?;
    let operator = directory
        .object("/me", "id,accountEnabled,userType")
        .await
        .map_err(|_| {
            anyhow!("cannot verify the delegated Graph operator; no registration attempted")
        })?;
    ensure!(
        id(&operator["id"]) == Some(args.operator_id)
            && operator["accountEnabled"] == true
            && operator["userType"] == "Member",
        "use the expected enabled member's delegated Graph token"
    );

    let body = &plan["body"];
    let existing = directory.observed(body).await.map_err(|_| anyhow!(
        "conflicting, incomplete or unreadable Entra registration; check the directory and original journal"
    ))?;
    let report = |identity: &Identity, status: &str| {
        json!({
            "status":status, "object_id":identity.object, "bot_id":identity.client,
            "plan":plan, "create_sha256":approval
        })
    };
    if let Some(identity) = existing {
        ensure!(
            attempted,
            "an application already exists without a matching attempt; verify it separately"
        );
        journal.identify(&identity, &approval)?;
        return Ok(report(&identity, "observed_existing"));
    }
    ensure!(
        !attempted,
        "registration attempt already recorded but no matching object is visible; check again without confirmation"
    );
    if args.confirm_create_sha256.is_none() {
        return Ok(json!({"status":"review_required", "plan":plan, "create_sha256":approval}));
    }

    let request = client
        .post(format!("{root}/applications"))
        .header(AUTHORIZATION, directory.auth.clone())
        .json(body)
        .build()
        .map_err(|_| anyhow!("could not prepare the registration"))?;
    publish::reserve(&journal.attempt, &review)?;
    let acknowledged = match client.execute(request).await {
        Ok(response) if response.status() == StatusCode::CREATED => {
            publish::response_json(response)
                .await
                .ok()
                .and_then(|v| Identity::parse(&v).ok())
        }
        _ => None,
    };
    // Preserve an acknowledged identity even if replication delays the independent GET.
    if let Some(received) = &acknowledged {
        journal.identify(received, &approval)?;
    }
    let Ok(Some(identity)) = directory.observed(body).await else {
        bail!(
            "Entra registration unconfirmed. Keep the journal and recheck without --confirm-create-sha256."
        );
    };
    journal.identify(&identity, &approval)?;
    let status = if acknowledged.is_some() {
        "created_verified"
    } else {
        "observed_after_unconfirmed_post"
    };
    Ok(report(&identity, status))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
