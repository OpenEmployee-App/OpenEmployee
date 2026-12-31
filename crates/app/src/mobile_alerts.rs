//! Explicitly configured provider delivery. Provider acceptance does not prove
//! that a human saw, opened or approved the underlying Work Desk decision.
use anyhow::ensure;
use openemployee_store::{
    Keyring, Store,
    mobile::{ManagedAlertCheck, OperatorAlert, OperatorAlertTarget},
};
use reqwest::{Client, RequestBuilder};
use serde_json::json;
use std::{path::PathBuf, time::Duration};

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(long, value_enum)]
    channel: Channel,
    /// A private, rotating APNs provider JWT or FCM OAuth2 access-token file.
    #[arg(long)]
    token_file: PathBuf,
    /// Firebase project ID. Required only for FCM.
    #[arg(long)]
    project: Option<String>,
    /// Check one device; exit even if it has no new decisions.
    #[arg(long)]
    once: bool,
    /// Select only the reviewed device and event from a private JSON file.
    #[arg(long, requires = "once")]
    target_file: Option<PathBuf>,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Channel {
    Apns,
    ApnsSandbox,
    Fcm,
}

impl Args {
    fn name(&self) -> &'static str {
        match self.channel {
            Channel::Apns => "apns",
            Channel::ApnsSandbox => "apns_sandbox",
            Channel::Fcm => "fcm",
        }
    }

    fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            self.target_file.is_none() || self.once,
            "A target requires --once."
        );
        match (&self.channel, self.project.as_deref()) {
            (Channel::Fcm, Some(project))
                if (6..=30).contains(&project.len())
                    && project.as_bytes()[0].is_ascii_lowercase()
                    && !project.ends_with('-')
                    && project
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') =>
            {
                Ok(())
            }
            (Channel::Apns | Channel::ApnsSandbox, None) => Ok(()),
            _ => anyhow::bail!("Set a valid Firebase project ID for FCM only."),
        }
    }

    #[cfg(target_os = "linux")]
    fn target(&self, path: &std::path::Path) -> anyhow::Result<OperatorAlertTarget> {
        use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
        use std::{fs::File, io::Read, os::unix::fs::MetadataExt};
        let file: File = openat2(
            CWD,
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?
        .into();
        let meta = file.metadata()?;
        ensure!(
            meta.is_file()
                && meta.uid() == rustix::process::geteuid().as_raw()
                && meta.mode() & 0o7777 == 0o600
                && meta.nlink() == 1
                && meta.len() <= 4096,
            "Use an owner-only regular target file (0600, at most 4096 bytes)."
        );
        let mut bytes = zeroize::Zeroizing::new(Vec::new());
        file.take(4097).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 4096, "Invalid alert target.");
        let target: OperatorAlertTarget =
            serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("Invalid alert target."))?;
        ensure!(target.valid_for(self.name()), "Invalid alert target.");
        Ok(target)
    }

    #[cfg(not(target_os = "linux"))]
    fn target(&self, _: &std::path::Path) -> anyhow::Result<OperatorAlertTarget> {
        anyhow::bail!("Private alert target files require Linux.")
    }

    fn build(&self, client: &Client, alert: &OperatorAlert) -> RequestBuilder {
        let link = format!("openemployee://review/{}", alert.task);
        match self.channel {
            Channel::Fcm => {
                let project = self.project.as_deref().expect("validated FCM project");
                client
                    .post(format!(
                        "https://fcm.googleapis.com/v1/projects/{project}/messages:send"
                    ))
                    .json(&json!({"message":{"token":alert.token.as_str(),
                        "data":{"link":link},"android":{"ttl":"0s","priority":"high"}}}))
            }
            Channel::Apns | Channel::ApnsSandbox => {
                let host = if matches!(self.channel, Channel::Apns) {
                    "api.push.apple.com"
                } else {
                    "api.sandbox.push.apple.com"
                };
                client
                    .post(format!("https://{host}/3/device/{}", alert.token.as_str()))
                    .version(reqwest::Version::HTTP_2)
                    .header("apns-topic", "app.openemployee.mobile")
                    .header("apns-id", alert.id.to_string())
                    .header("apns-push-type", "alert")
                    .header("apns-expiration", "0")
                    .json(&json!({"aps":{"alert":{"title":"OpenEmployee",
                            "body":"An item needs your attention."}},"link":link}))
            }
        }
    }

    async fn step(
        &self,
        client: &Client,
        store: &Store,
        key: &Keyring,
        check: Option<ManagedAlertCheck>,
    ) -> anyhow::Result<bool> {
        let target = self
            .target_file
            .as_deref()
            .map(|p| self.target(p))
            .transpose()?;
        let auth = crate::private_file(&self.token_file)?;
        ensure!(
            auth.bytes().all(|b| b.is_ascii_graphic()),
            "Invalid provider token file."
        );
        let alert = match target {
            Some(target) => store
                .claim_operator_alert(key, self.name(), check, &target)
                .await?
                .ok_or_else(|| anyhow::anyhow!("No eligible alert for this target."))?,
            None => match store.next_operator_alert(key, self.name(), check).await? {
                Some(alert) => alert,
                None => return Ok(false),
            },
        };
        // Do not log the response body, URL, request or transport error: every
        // one may include a device token. A transport failure is not a refusal.
        let result = self
            .build(client, &alert)
            .bearer_auth(auth.as_str())
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Mobile alert delivery unconfirmed."))?;
        let accepted = result.status() == reqwest::StatusCode::OK;
        store.finish_operator_alert(alert.id, accepted).await?;
        ensure!(accepted, "Mobile alert provider refused the request.");
        Ok(true)
    }
}

pub(crate) async fn run(
    args: Args,
    store: Store,
    key: Keyring,
    check: Option<ManagedAlertCheck>,
) -> anyhow::Result<()> {
    args.validate()?;
    let client = Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(10))
        .build()?;
    loop {
        let status = args.step(&client, &store, &key, check).await;
        if args.once {
            status?;
            break;
        }
        let delay = match status {
            Ok(true) => 50,
            Ok(false) => 1000,
            Err(_) => {
                eprintln!("Mobile alert not confirmed. Check provider access and delivery status.");
                5000
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep(Duration::from_millis(delay)) => (),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    use zeroize::Zeroizing;

    #[cfg(target_os = "linux")]
    #[test]
    fn alert_target_requires_one_shot_private_typed_input() {
        use clap::Parser;
        use std::{
            fs,
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink},
        };

        let command = [
            "openemployee",
            "mobile-alerts",
            "--channel",
            "apns",
            "--token-file",
            "provider",
            "--target-file",
            "selection",
        ];
        assert!(crate::Args::try_parse_from(command).is_err());
        let args = crate::Args::try_parse_from(command.into_iter().chain(["--once"])).unwrap();
        let crate::Command::MobileAlerts(args) = args.command else {
            unreachable!()
        };
        let file = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let body = json!({"principal_id":Uuid::new_v4(),"device_id":Uuid::new_v4(),"task_id":Uuid::new_v4(),
            "kind":"approve","revision":5,"channel":"apns","requested_at":"2026-12-30T15:30:00.234567Z",
            "proposal_id":Uuid::new_v4(),"digest":"a".repeat(64)});
        fs::OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create_new(true)
            .open(&file)
            .unwrap()
            .write_all(body.to_string().as_bytes())
            .unwrap();
        assert!(args.target(&file).is_ok());
        let link = file.with_extension("link");
        symlink(&file, &link).unwrap();
        assert!(args.target(&link).is_err());
        fs::remove_file(&link).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(args.target(&file).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let json = body.to_string();
        for bad in [
            json.replacen(
                '{',
                r#"{"device_id":"00000000-0000-4000-8000-000000000101","#,
                1,
            ),
            json.replacen('{', r#"{"unrecognized":"must-not-appear-in-errors","#, 1),
            json.replace("apns", "apns_sandbox"),
            json.replace("234567Z", "234567001Z"),
            json.replace("approve", "verify"),
            json.replace("revision", "Revision"),
            "x".repeat(4097),
        ] {
            fs::write(&file, bad).unwrap();
            let err = args.target(&file).err().expect("Invalid selector accepted");
            assert!(!err.to_string().contains("must-not-appear-in-errors"));
        }
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn notification_service_is_fixed_and_payload_never_contains_review_details() {
        let alert = OperatorAlert {
            id: Uuid::new_v4(),
            task: Uuid::new_v4(),
            token: Zeroizing::new("a".repeat(64)),
        };
        let mut args = Args {
            channel: Channel::Fcm,
            token_file: PathBuf::new(),
            project: Some("../example.org".into()),
            once: true,
            target_file: None,
        };
        assert!(args.validate().is_err());
        let client = Client::builder().no_proxy().build().unwrap();
        for (channel, host) in [
            (Channel::Fcm, "fcm.googleapis.com"),
            (Channel::Apns, "api.push.apple.com"),
            (Channel::ApnsSandbox, "api.sandbox.push.apple.com"),
        ] {
            args.channel = channel;
            args.project = matches!(channel, Channel::Fcm).then(|| "oe-fixtures".to_owned());
            args.validate().unwrap();
            let request = args.build(&client, &alert).build().unwrap();
            assert_eq!(request.url().host_str(), Some(host));
            let body: serde_json::Value =
                serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
            let link = format!("openemployee://review/{}", alert.task);
            if matches!(channel, Channel::Fcm) {
                assert_eq!(
                    body,
                    json!({"message":{"token":alert.token.as_str(),
                    "data":{"link":link},"android":{"ttl":"0s","priority":"high"}}})
                );
            } else {
                assert_eq!(request.version(), reqwest::Version::HTTP_2);
                assert_eq!(request.headers()["apns-expiration"], "0");
                assert_eq!(
                    body,
                    json!({"aps":{"alert":{"title":"OpenEmployee","body":"An item needs your attention."}},"link":link})
                );
            }
        }
    }
}
