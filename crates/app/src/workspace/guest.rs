use base64::{Engine as _, engine::general_purpose::STANDARD};
use openemployee_store::CodeJob;
use serde_json::{Value, json};
use std::time::Duration;

pub enum Completion {
    NotStarted,
    Finished(Value),
    Uncertain,
}

fn isolated_domain(raw: &str) -> bool {
    roxmltree::Document::parse(raw).is_ok_and(|xml| {
        let Some(devices) = xml
            .root_element()
            .children()
            .find(|node| node.has_tag_name("devices"))
        else {
            return false;
        };
        devices.children().filter(|n| n.is_element()).all(|n| {
            // Q35 adds these inert defaults to live XML even when the
            // controller defines no sound hardware or host watchdog.
            if n.has_tag_name("audio") {
                return n.attribute("type") == Some("none")
                    && !n.children().any(|child| child.is_element());
            }
            if n.has_tag_name("watchdog") {
                return n.attribute("model") == Some("itco")
                    && n.attribute("action") == Some("reset")
                    && n.children()
                        .filter(|child| child.is_element())
                        .all(|child| child.has_tag_name("alias"));
            }
            matches!(
                n.tag_name().name(),
                "emulator"
                    | "disk"
                    | "controller"
                    | "channel"
                    | "input"
                    | "video"
                    | "memballoon"
                    | "rng"
                    | "serial"
                    | "console"
                    | "address"
            )
        }) && devices
            .children()
            .filter(|n| n.has_tag_name("disk"))
            .all(|n| n.attribute("type") == Some("file"))
            && devices
                .children()
                .filter(|n| n.has_tag_name("channel"))
                .all(|n| {
                    n.children().any(|target| {
                        target.has_tag_name("target")
                            && target.attribute("name") == Some("org.qemu.guest_agent.0")
                    })
                })
    })
}

async fn agent(domain: &str, request: Value) -> Option<Value> {
    let body = super::virsh(&[
        "qemu-agent-command",
        domain,
        "--timeout",
        "3",
        &request.to_string(),
    ])
    .await
    .ok()?;
    if body.len() > 128_000 {
        return None;
    }
    serde_json::from_str::<Value>(&body)
        .ok()?
        .get("return")
        .cloned()
}

pub async fn ready(seat: uuid::Uuid) -> bool {
    let name = super::linux::domain_name(seat);
    super::virsh(&["dumpxml", &name])
        .await
        .is_ok_and(|xml| isolated_domain(&xml))
        && agent(&name, json!({"execute":"guest-ping"}))
            .await
            .is_some()
}

pub async fn run_code(job: &CodeJob) -> Completion {
    let Ok(text) = serde_json::to_vec(&job.request) else {
        return Completion::NotStarted;
    };
    run(
        job.seat_id,
        &text,
        &[],
        if job.request.project.is_some() {
            105
        } else {
            23
        },
    )
    .await
}

pub async fn inspect(
    job: &openemployee_store::BrowserJob,
) -> Vec<openemployee_domain::browser::Form> {
    if let Completion::Finished(result) =
        run(job.seat_id, job.page.as_bytes(), &["inspect-form"], 23).await
        && result["exit_code"] == 0
        && let Some(forms) = result["stdout"].as_str()
    {
        return serde_json::from_str(forms).unwrap_or_default();
    }
    Vec::new()
}

async fn run(seat: uuid::Uuid, text: &[u8], args: &[&str], timeout: u64) -> Completion {
    let name = super::linux::domain_name(seat);
    let request = json!({"execute":"guest-exec","arguments":{
        "path":"/usr/local/libexec/openemployee-guest-runner","arg":args,
        "input-data":STANDARD.encode(text),"capture-output":true
    }});
    let Some(pid) = agent(&name, request)
        .await
        .and_then(|reply| reply["pid"].as_i64())
    else {
        return Completion::Uncertain;
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout);
    while tokio::time::Instant::now() < deadline {
        if let Some(reply) = agent(
            &name,
            json!({"execute":"guest-exec-status","arguments":{"pid":pid}}),
        )
        .await
            && reply["exited"] == true
        {
            if reply["exitcode"] != 0 || reply["out-truncated"] == true {
                return Completion::Uncertain;
            }
            let result = reply["out-data"]
                .as_str()
                .and_then(|s| STANDARD.decode(s).ok())
                .filter(|bytes| bytes.len() <= 60_000)
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            if let Some(result) = result
                && result["exit_code"].as_i64().is_some()
                && result["stdout"].is_string()
                && result["stderr"].is_string()
            {
                return Completion::Finished(result);
            }
            return Completion::Uncertain;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    Completion::Uncertain
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    #[test]
    fn live_q35_defaults_do_not_require_an_external_device() {
        let xml = "<domain type='kvm'><devices><disk type='file' device='disk'/>
            <channel type='unix'><target type='virtio' name='org.qemu.guest_agent.0'/></channel>
            <audio id='1' type='none'/><video><model type='none'/></video>
            <watchdog model='itco' action='reset'><alias name='watchdog0'/></watchdog>
            </devices></domain>";
        assert!(isolated_domain(xml));
        for (from, to) in [
            ("audio id='1' type='none'", "audio id='1' type='pulseaudio'"),
            (
                "<alias name='watchdog0'/>",
                "<source path='/dev/watchdog'/>",
            ),
            ("model='itco'", "model='i6300esb'"),
            ("action='reset'", "action='dump'"),
            ("</devices>", "<interface type='network'/></devices>"),
        ] {
            assert!(!isolated_domain(&xml.replace(from, to)));
        }
    }

    #[test]
    fn externally_connected_domains_cannot_run_computation() {
        assert!(!isolated_domain(
            "<domain><devices><interface type='network'/></devices></domain>"
        ));
        assert!(!isolated_domain(
            "<domain><devices><filesystem/></devices></domain>"
        ));
        assert!(!isolated_domain(
            "<domain><devices><hostdev/></devices></domain>"
        ));
        assert!(isolated_domain(
            "<domain><devices><disk type='file'/></devices></domain>"
        ));
    }
}
