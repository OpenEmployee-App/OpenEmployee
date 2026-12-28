//! Install one approved organization app in one user's personal Teams scope.
use super::{digest, package::App, publish};
use anyhow::{Result, anyhow, bail, ensure};
use publish::{GRAPH, id};
use reqwest::{
    Client, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(clap::Args)]
pub(super) struct InstallUser {
    /// Exact personal Teams ZIP reviewed and submitted to the tenant catalog.
    #[arg(long)]
    package: PathBuf,
    /// Reviewed ZIP digest. This alone never authorizes an installation.
    #[arg(long)]
    approve_sha256: String,
    /// Expected Microsoft Entra tenant ID.
    #[arg(long)]
    tenant_id: Uuid,
    /// Graph catalog ID of the approved organization app, not the manifest or bot ID.
    #[arg(long)]
    catalog_id: Uuid,
    /// Exact target Entra member object ID. No email, team or group targets.
    #[arg(long)]
    user_id: Uuid,
    /// Private regular file containing the authorized Graph access token.
    #[arg(long)]
    token_file: PathBuf,
    /// Confirm the exact reviewed installation. Omit for read-only preflight or reconciliation.
    #[arg(long)]
    confirm_install_sha256: Option<String>,
}

pub(super) async fn run(args: InstallUser) -> Result<Value> {
    install(args, &publish::client().https_only(true).build()?, GRAPH).await
}

fn identifier(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| {
            (1..=1024).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+-/=".contains(&b))
        })
        .ok_or_else(|| anyhow!("missing or invalid Teams resource identifier"))
}

fn is_catalog(value: &Value, app: &App, catalog: Uuid) -> bool {
    id(&value["id"]) == Some(catalog)
        && id(&value["externalId"]) == Some(app.id)
        && value["distributionMethod"]
            .as_str()
            .is_some_and(|d| d.eq_ignore_ascii_case("organization"))
}

// The definition resource table calls teamsAppId the manifest ID; Graph's
// own examples return the catalog ID. Require both IDs on the parent app
// independently and never use this ambiguous field to construct a request.
fn published(value: &Value, app: &App, catalog: Uuid) -> bool {
    let owner = id(&value["teamsAppId"]);
    (owner == Some(catalog) || owner == Some(app.id))
        && value["version"] == app.version
        && value["publishingState"] == "published"
        && value
            .get("requiredResourceSpecificApplicationPermissions")
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
}

fn no_permissions(set: &Value) -> bool {
    set["resourceSpecificPermissions"]
        .as_array()
        .is_some_and(Vec::is_empty)
        && set
            .get("resourceSpecificPermissions@odata.nextLink")
            .is_none()
        && set
            .get("resourceSpecificPermissions@odata.count")
            .is_none_or(|count| count.as_u64() == Some(0))
}

fn unprivileged(definition: &Value) -> bool {
    let auth = &definition["authorization"];
    auth["clientAppId"].is_null() && no_permissions(&auth["requiredPermissionSet"])
}

struct Graph<'a> {
    client: &'a Client,
    root: &'a str,
    auth: HeaderValue,
    args: &'a InstallUser,
    app: &'a App,
}

impl Graph<'_> {
    fn read(&self, path: &str) -> reqwest::RequestBuilder {
        self.client
            .get(format!("{}{path}", self.root))
            .header(AUTHORIZATION, self.auth.clone())
    }

    async fn verify_target(&self) -> Result<()> {
        let response = self
            .read(&format!("/users/{}", self.args.user_id))
            .query(&[("$select", "id,accountEnabled,userType")])
            .send()
            .await?;
        ensure!(response.status() == StatusCode::OK, "user read failed");
        let user = publish::response_json(response).await?;
        ensure!(
            id(&user["id"]) == Some(self.args.user_id)
                && user["userType"] == "Member"
                && user["accountEnabled"] == true,
            "target is not the expected enabled tenant member"
        );
        Ok(())
    }

    async fn definition(&self) -> Result<String> {
        let rows = publish::collection(self.read("/appCatalogs/teamsApps").query(&[
            ("$filter", format!("externalId eq '{}'", self.app.id)),
            ("$expand", "appDefinitions($expand=bot)".to_owned()),
        ]))
        .await?;
        let [item] = rows.as_slice() else {
            bail!("expected exactly one catalog entry")
        };
        ensure!(
            is_catalog(item, self.app, self.args.catalog_id)
                && item.get("appDefinitions@odata.nextLink").is_none()
                && item
                    .get("appDefinitions@odata.count")
                    .is_none_or(|n| n.as_u64() == Some(1)),
            "catalog identity or definition listing does not match"
        );
        // The POST binds only a catalog ID, never a version. Do not choose
        // between superseded, pending or otherwise ambiguous definitions.
        let Some([def]) = item["appDefinitions"].as_array().map(Vec::as_slice) else {
            bail!("expected exactly one catalog definition")
        };
        ensure!(
            published(def, self.app, self.args.catalog_id)
                && id(&def["bot"]["id"]) == Some(self.app.bot_id)
                && unprivileged(def),
            "expected a published matching personal bot without resource-specific grants"
        );
        Ok(identifier(&def["id"])?.to_owned())
    }

    async fn installed(&self, path: &str, definition: &str) -> Result<Option<String>> {
        let rows = publish::collection(self.read(path).query(&[
            (
                "$filter",
                format!("teamsApp/externalId eq '{}'", self.app.id),
            ),
            ("$expand", "teamsApp,teamsAppDefinition".to_owned()),
        ]))
        .await?;
        let row = match rows.as_slice() {
            [] => return Ok(None),
            [one] => one,
            _ => bail!("ambiguous user installation"),
        };
        let def = &row["teamsAppDefinition"];
        ensure!(
            is_catalog(&row["teamsApp"], self.app, self.args.catalog_id)
                && published(def, self.app, self.args.catalog_id)
                && identifier(&def["id"])? == definition
                && (def.get("authorization").is_none() || unprivileged(def))
                && def
                    .get("bot")
                    .is_none_or(|b| id(&b["id"]) == Some(self.app.bot_id))
                && (row["consentedPermissionSet"].is_null()
                    || no_permissions(&row["consentedPermissionSet"])),
            "incompatible user installation"
        );
        Ok(Some(identifier(&row["id"])?.to_owned()))
    }
}

async fn install(args: InstallUser, client: &Client, root: &str) -> Result<Value> {
    ensure!(
        !args.tenant_id.is_nil() && !args.catalog_id.is_nil() && !args.user_id.is_nil(),
        "provide nonzero tenant, catalog and user IDs"
    );
    let (_, app) = publish::reviewed_package(&args.package, &args.approve_sha256)?;
    let graph = Graph {
        client,
        root,
        auth: publish::authorization(&args.token_file)?,
        args: &args,
        app: &app,
    };
    publish::verify_tenant(client, root, &graph.auth, args.tenant_id).await?;
    graph.verify_target().await.map_err(|_| {
        anyhow!("could not verify the enabled Entra member; no installation attempted")
    })?;
    let definition = graph.definition().await.map_err(|_| {
        anyhow!("could not verify one approved catalog definition, bot and permissions; no installation attempted")
    })?;
    let path = format!("/users/{}/teamwork/installedApps", args.user_id);
    let body = json!({
        "teamsApp@odata.bind": format!("{GRAPH}/appCatalogs/teamsApps/{}", args.catalog_id)
    });
    let mut plan = json!({
        "operation": "teams.install_user.v1",
        "tenant_id": args.tenant_id, "user_id": args.user_id,
        "catalog_id": args.catalog_id, "app_id": app.id, "bot_id": app.bot_id,
        "version": app.version, "definition_id": definition, "package_sha256": args.approve_sha256,
        "method": "POST", "url": format!("{GRAPH}{path}"), "body": body
    });
    plan.sort_all_objects();
    let approval = digest(&serde_json::to_vec(&plan)?);
    if let Some(confirm) = &args.confirm_install_sha256 {
        ensure!(
            confirm == &approval,
            "installation confirmation does not match; review the current target and definition again"
        );
    }
    let current = graph.installed(&path, &definition).await.map_err(|_| {
        anyhow!(
            "incomplete, conflicting or unreadable personal installation; no installation attempted"
        )
    })?;
    if let Some(installation) = current {
        return Ok(
            json!({"status":"already_installed","installation_id":installation,"plan":plan}),
        );
    }
    let marker = args.package.with_file_name(format!(
        "teams-{}-{}-{}.install.attempt.json",
        args.tenant_id, app.id, args.user_id
    ));
    ensure!(
        !marker.try_exists()?,
        "prior Teams installation attempt recorded but no matching installation observed; reconcile before another attempt"
    );
    if args.confirm_install_sha256.is_none() {
        return Ok(json!({"status":"review_required","plan":plan,"install_sha256":approval}));
    }
    let request = client
        .post(format!("{root}{path}"))
        .header(AUTHORIZATION, graph.auth.clone())
        .json(&body)
        .build()
        .map_err(|_| anyhow!("could not prepare the personal installation"))?;
    publish::reserve(&marker, &json!({"plan":plan,"install_sha256":approval}))?;

    // Graph returns 201 without a receipt body. Read even after a lost reply:
    // observing the requested state need not mean our POST caused it.
    let code = client.execute(request).await.ok().map(|r| r.status());
    let Ok(Some(installation)) = graph.installed(&path, &definition).await else {
        let status = code
            .map(|s| s.as_u16().to_string())
            .unwrap_or_else(|| "unknown".into());
        bail!(
            "Teams install POST status {status}; outcome unconfirmed. Keep the attempt record and check again without --confirm-install-sha256."
        );
    };
    let status = if code == Some(StatusCode::CREATED) {
        "installed_verified"
    } else {
        "observed_after_unconfirmed_post"
    };
    Ok(
        json!({"status":status,"installation_id":installation,"plan":plan,"install_sha256":approval}),
    )
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
