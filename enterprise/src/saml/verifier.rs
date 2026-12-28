use super::{Config, StatusCode, subject, unauthorized};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command, sync::Semaphore};

static SLOTS: Semaphore = Semaphore::const_new(2);

// Only the fixture may use a job-local JDK. A deployed verifier always
// launches the administrator-installed runtime at the fixed system path.
pub(super) fn java_tool(name: &str) -> PathBuf {
    #[cfg(test)]
    if let Some(home) = std::env::var_os("JAVA_HOME").map(PathBuf::from)
        && home.is_absolute()
    {
        return home.join("bin").join(name);
    }
    PathBuf::from("/usr/bin").join(name)
}

#[derive(Clone)]
pub(super) struct Verifier {
    pub(super) classes: PathBuf,
}

pub(super) struct Assertion {
    pub(super) name: String,
    pub(super) response: String,
    pub(super) assertion: String,
    pub(super) expires: DateTime<Utc>,
    pub(super) session_end: DateTime<Utc>,
}

impl Default for Verifier {
    fn default() -> Self {
        Self {
            classes: "/usr/lib/openemployee/saml".into(),
        }
    }
}

fn timestamp(value: &str) -> Result<DateTime<Utc>, StatusCode> {
    value
        .parse()
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .ok_or_else(unauthorized)
}

impl Verifier {
    pub(super) fn available(&self) -> bool {
        self.classes.join("SamlVerifier.class").is_file() && java_tool("java").is_file()
    }

    async fn invoke(&self, input: &str) -> Result<String, StatusCode> {
        let _slot = SLOTS
            .try_acquire()
            .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
        let invalid = StatusCode::SERVICE_UNAVAILABLE;
        if input.len() > 204800 || !self.available() {
            return Err(invalid);
        }
        let call = async {
            // No configuration, browser input, inherited JVM flags or credentials
            // in command arguments or the child environment.
            let mut child = Command::new(java_tool("java"))
                .env_clear()
                .args([
                    "-XX:-UsePerfData",
                    "-XX:-CreateCoredumpOnCrash",
                    "-XX:ErrorFile=/dev/null",
                    "-XX:+UseSerialGC",
                    "-Xms8m",
                    "-Xmx48m",
                    "-Xss512k",
                    "-XX:ActiveProcessorCount=1",
                    "-XX:MaxMetaspaceSize=48m",
                    "-cp",
                ])
                .arg(&self.classes)
                .arg("SamlVerifier")
                .kill_on_drop(true)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| invalid)?;
            let mut stdin = child.stdin.take().ok_or(invalid)?;
            stdin
                .write_all(input.as_bytes())
                .await
                .map_err(|_| invalid)?;
            drop(stdin);
            let result = child.wait_with_output().await.map_err(|_| invalid)?;
            if !result.status.success() || result.stdout.len() > 2048 {
                return Err(unauthorized());
            }
            String::from_utf8(result.stdout).map_err(|_| invalid)
        };
        tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .map_err(|_| invalid)?
    }

    pub(super) async fn certificate_expiry(
        &self,
        encoded: &str,
    ) -> Result<DateTime<Utc>, StatusCode> {
        timestamp(&self.invoke(encoded).await?)
    }

    pub(super) async fn verify(
        &self,
        cfg: &Config,
        request: &str,
        payload: &str,
    ) -> Result<Assertion, StatusCode> {
        let s = &cfg.settings;
        if payload.len() > 180_000 || payload.is_empty() {
            return Err(unauthorized());
        }
        let encoded = payload
            .chars()
            .filter(|ch| !ch.is_ascii_whitespace())
            .collect::<String>();
        if !encoded
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
        {
            return Err(unauthorized());
        }
        let input = [
            &cfg.certificate[..],
            &s.idp_entity_id,
            &s.sp_entity_id,
            &s.callback,
            &s.authn_context,
            if s.require_signed_response {
                "true"
            } else {
                "false"
            },
            request,
            &encoded,
        ]
        .join("\n");
        let output = self.invoke(&input).await?;
        let fields = output.lines().collect::<Vec<_>>();
        let [name, response, assertion, expires, session_end] = fields.as_slice() else {
            return Err(unauthorized());
        };
        let name = String::from_utf8(STANDARD.decode(name).map_err(|_| unauthorized())?)
            .map_err(|_| unauthorized())?;
        subject(&name).map_err(|_| unauthorized())?;
        Ok(Assertion {
            name,
            response: (*response).to_owned(),
            assertion: (*assertion).to_owned(),
            expires: timestamp(expires)?,
            session_end: timestamp(session_end)?,
        })
    }
}
