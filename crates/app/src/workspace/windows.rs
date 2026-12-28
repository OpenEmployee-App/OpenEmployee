use super::Backend;
use anyhow::{Context, ensure};
use openemployee_store::{VmAction, WorkspaceTransition, checked_endpoint};
use serde::Deserialize;
use serde_json::json;
use std::{fs::File, io::Read, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    host: String,
    endpoint: String,
    token: String,
    #[serde(default)]
    allow_provisioning: bool,
}

pub struct Bridge {
    client: reqwest::Client,
    config: Config,
}

impl Bridge {
    pub(super) async fn compare(&self, job: &openemployee_store::ExcelJob) -> Option<bool> {
        let request = json!({"version":1,"operation":"excel.compare","job":job});
        let response = self
            .client
            .post(&self.config.endpoint)
            .bearer_auth(&self.config.token)
            .header("idempotency-key", format!("excel:{}", job.id))
            .json(&request)
            .send()
            .await
            .ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        let proof = crate::execute::bounded_json(response, 4096, Some(&self.config.token)).await?;
        let matched = proof["matched"].as_bool()?;
        (proof == json!({"request":request,"read_only":true,"matched":matched})).then_some(matched)
    }

    pub(super) fn load(host: &str, backend: Backend, path: PathBuf) -> anyhow::Result<Self> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.permissions().mode() & 0o077 == 0 && meta.len() <= 16384,
            "Windows configuration must be a small private file"
        );
        let config: Config = serde_json::from_reader(file.take(16385))
            .map_err(|_| anyhow::anyhow!("invalid Windows configuration"))?;
        checked_endpoint(&config.endpoint)?;
        ensure!(
            config.host == host
                && config.allow_provisioning == matches!(backend, Backend::WindowsProvisioned),
            "Windows host or provisioning permission mismatch"
        );
        ensure!(
            (16..=8192).contains(&config.token.len())
                && config.token.bytes().all(|b| b.is_ascii_graphic()),
            "invalid Windows bridge credential"
        );
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { client, config })
    }

    pub(super) async fn apply(&self, transition: &WorkspaceTransition) -> anyhow::Result<bool> {
        let target = transition
            .windows_target
            .as_deref()
            .context("a Windows session binding is required")?;
        let (operation, state) = match (self.config.allow_provisioning, transition.action) {
            (false, VmAction::Start) => ("attach", "ready"),
            (false, VmAction::Stop) => ("detach", "released"),
            (true, VmAction::Start) => ("provision", "ready"),
            (true, VmAction::Stop) => ("release", "released"),
        };
        let request = json!({"version":1,"host":self.config.host,"seat_id":transition.seat_id,"generation":transition.generation,
            "operation":operation,"target":target});
        let idempotency = format!(
            "windows:{}:{}:{}",
            self.config.host, transition.seat_id, transition.generation
        );
        let res = self
            .client
            .put(&self.config.endpoint)
            .bearer_auth(&self.config.token)
            .header("idempotency-key", idempotency)
            .json(&request)
            .send()
            .await?;
        if res.status() != reqwest::StatusCode::OK {
            return Ok(false);
        }
        let reply = crate::execute::bounded_json(res, 4096, Some(&self.config.token)).await;
        Ok(reply.is_some_and(|proof| {
            proof["request"] == request && proof["state"] == state && proof["dedicated"] == true
        }))
    }
}
