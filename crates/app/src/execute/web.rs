use openemployee_domain::{Effect, sha256};
use openemployee_store::{ProviderResult, page_url};
use reqwest::{Response, Url};
use scraper::Html;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

const MAX_PAGE: usize = 256 * 1024;
const MAX_TEXT: usize = 32_000;

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 88 && c == 99)
                || (a == 198 && matches!(b, 18 | 19)))
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..0x4000).contains(&a)
                && a != 0x2002
                && !(a == 0x2001 && (b <= 0x1ff || b == 0xdb8))
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

fn visible(source: &str) -> String {
    let html = Html::parse_document(source);
    let mut out = String::new();
    for node in html.tree.nodes() {
        let Some(text) = node.value().as_text() else {
            continue;
        };
        if node.ancestors().enumerate().any(|(depth, ancestor)| {
            depth >= 64
                || ancestor.value().as_element().is_some_and(|e| {
                    matches!(
                        e.name(),
                        "head"
                            | "script"
                            | "style"
                            | "template"
                            | "noscript"
                            | "iframe"
                            | "object"
                            | "svg"
                            | "form"
                    ) || e.attr("hidden").is_some()
                        || e.attr("aria-hidden") == Some("true")
                })
        }) {
            continue;
        }
        for word in text.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
            if out.len() > MAX_TEXT {
                return out;
            }
        }
    }
    out
}

async fn project(url: Url, mut response: Response) -> Option<Value> {
    if response.status() != reqwest::StatusCode::OK
        || response
            .content_length()
            .is_some_and(|n| n > MAX_PAGE as u64)
    {
        return None;
    }
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if !matches!(mime.as_str(), "text/plain" | "text/html") {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().saturating_add(chunk.len()) > MAX_PAGE {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let digest = sha256(&bytes);
    let raw = String::from_utf8(bytes).ok()?;
    let text = if mime == "text/html" {
        tokio::task::spawn_blocking(move || visible(&raw))
            .await
            .ok()?
    } else {
        raw
    };
    if text.trim().is_empty() || text.contains('\0') {
        return None;
    }
    let end = text.floor_char_boundary(text.len().min(MAX_TEXT));
    Some(
        json!({"url":url.as_str(),"sha256":digest,"media_type":mime,"excerpt":&text[..end],"truncated":end<text.len()}),
    )
}

async fn fetch(effect: &Effect, timeout: Duration) -> Option<Value> {
    let url = page_url(effect).ok()?;
    let name = url.domain()?;
    let addresses: Vec<SocketAddr> = tokio::net::lookup_host((name, 443))
        .await
        .ok()?
        .take(33)
        .collect();
    if addresses.is_empty() || addresses.len() > 32 || !addresses.iter().all(|s| public(s.ip())) {
        return None;
    }
    // A fresh client can use only the addresses checked for this request.
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .resolve_to_addrs(name, &addresses)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(timeout)
        .build()
        .ok()?;
    let response = client
        .get(url.clone())
        .header(reqwest::header::ACCEPT, "text/html, text/plain")
        .send()
        .await
        .ok()?;
    project(url, response).await
}

pub(super) async fn read(effect: &Effect, timeout: Duration) -> ProviderResult {
    match tokio::time::timeout(timeout, fetch(effect, timeout)).await {
        Ok(Some(evidence)) => ProviderResult::Verified { evidence },
        _ => ProviderResult::NotDispatched,
    }
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use openemployee_domain::Target;
    use uuid::Uuid;

    fn proposal(host: &str, url: &str) -> Effect {
        Effect {
            capability: "web.read".into(),
            target: Target {
                connection: Uuid::new_v4(),
                resource: host.into(),
            },
            arguments: [("url".into(), json!(url))].into(),
        }
    }

    #[test]
    fn reads_use_exact_host_and_only_public_destinations() {
        let url = "https://docs.example.com/help";
        assert!(page_url(&proposal("docs.example.com", url)).is_ok());
        assert!(page_url(&proposal("public", url)).is_ok());
        assert!(page_url(&proposal("example.com", url)).is_err());
        for invalid in [
            "https://user:pass@example.com",
            "https://127.0.0.1",
            "http://example.com/",
            "https://company.internal",
            "https://example.com:8443",
            "https://example.com/path#private",
            "https://example.com./",
            "https://[::1]/",
            "file:///page",
        ] {
            assert!(page_url(&proposal("public", invalid)).is_err());
        }
        for ip in [
            "127.0.0.1",
            "169.254.1.2",
            "192.168.7.9",
            "10.0.0.1",
            "100.64.0.1",
            "203.0.113.1",
            "::1",
            "::ffff:192.168.0.1",
            "fd00::7",
            "2001:db8::1",
        ] {
            assert!(!public(ip.parse().unwrap()));
        }
        assert!(public("93.184.216.34".parse().unwrap()));
        assert!(public("2606:4700:4700::1111".parse().unwrap()));
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn public_reader_requires_scoped_approval_after_egress_filter(pool: sqlx::PgPool) {
        use openemployee_domain::{Grant, Mode, presets::Preset};
        use openemployee_store::{Deploy, NewConnection, Preparation};
        let (store, admin, base) = crate::workspace::tests::workspace_fixture(
            pool.clone(),
            "http://127.0.0.1:1",
            &["web.read"],
        )
        .await;
        let (team, role, digest, primary): (Uuid, String, String, Uuid) =
            sqlx::query_as("SELECT team_id,role,role_digest,primary_model FROM seats WHERE id=$1")
                .bind(base)
                .fetch_one(&pool)
                .await
                .unwrap();
        let preset = Preset::PublicWeb;
        let config = |credential| NewConnection {
            label: "Public reader".into(),
            provider: preset.provider().into(),
            team_id: Some(team),
            endpoint: preset.default_endpoint().unwrap().into(),
            operations: preset.operations(),
            credential,
        };
        assert!(
            store
                .register_connection(&admin, config(Some("unwanted".into())), None)
                .await
                .is_err()
        );
        let connection = store
            .register_connection(&admin, config(None), None)
            .await
            .unwrap()
            .id;
        let host = "docs.example.com";
        let binding = store
            .allow_binding(
                &admin,
                team,
                Grant {
                    connection,
                    capability: "web.read".into(),
                    resource: host.into(),
                    arguments: Default::default(),
                    include_children: false,
                    require_review: false,
                    expires_at: None,
                },
            )
            .await
            .unwrap();
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team,
                    name: "Web reader".into(),
                    role,
                    digest,
                    primary,
                    mode: Mode::Shadow,
                    bindings: [binding].into(),
                    fallback: None,
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        store
            .set_source_rules(
                &admin,
                seat,
                serde_json::from_value(json!({"expected_revision":0,"rules":[
                    {"id":"marker","source":"egress.web.read","mode":"block","literal":"INTERNAL"}
                ]}))
                .unwrap(),
            )
            .await
            .unwrap();
        for (name, url) in [
            ("foreign", "https://other.example.com/"),
            ("blocked", "https://docs.example.com/?id=%49NTERNAL"),
            ("allowed", "https://docs.example.com/news"),
        ] {
            let task = store
                .submit(&admin, seat, "Read public news", json!({}), name)
                .await
                .unwrap();
            let lease = store.claim_live().await.unwrap().unwrap();
            let mut effect = proposal(host, url);
            effect.target.connection = connection;
            let id = store.propose(&lease, effect).await.unwrap();
            let prepared = store.prepare_live(&lease, id).await;
            if name != "allowed" {
                assert!(prepared.is_err());
                store.hold(&lease, "check_scope").await.unwrap();
                continue;
            }
            assert!(matches!(prepared, Ok(Preparation::WaitingReview)));
            let review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
            assert_eq!(review.effect.arguments["url"], url);
            store.approve(&admin, id, &review.digest).await.unwrap();
            let lease = store.claim_live().await.unwrap().unwrap();
            let Preparation::Dispatch(permit) = store.prepare_live(&lease, id).await.unwrap()
            else {
                panic!("no approved permit")
            };
            assert_eq!(page_url(permit.effect()).unwrap().as_str(), url);
            store
                .finish_live(&lease, *permit, ProviderResult::NotDispatched)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn public_read_projects_inert_bounded_evidence() {
        let url = Url::parse("https://docs.example.com/help").unwrap();
        let response = |code: u16, mime: &str, data: String| {
            Response::from(
                axum::http::Response::builder()
                    .status(code)
                    .header("content-type", mime)
                    .body(data)
                    .unwrap(),
            )
        };
        let html = "<head><title>private</title></head><main><p>Notice &amp; update</p><form>form draft</form><style>style text</style><script>code</script><span hidden>hidden</span><img src='/subresource'></main>";
        let evidence = project(
            url.clone(),
            response(200, "text/html; charset=UTF-8", html.into()),
        )
        .await
        .unwrap();
        assert_eq!(evidence["excerpt"], "Notice & update");
        assert_eq!(evidence["sha256"], sha256(html.as_bytes()));
        assert_eq!(evidence["url"], url.as_str());
        assert!(
            project(url.clone(), response(302, "text/html", html.into()))
                .await
                .is_none()
        );
        assert!(
            project(url.clone(), response(200, "application/xml", html.into()))
                .await
                .is_none()
        );
        assert!(
            project(
                url.clone(),
                response(200, "text/plain", "x".repeat(MAX_PAGE + 1))
            )
            .await
            .is_none()
        );
        let evidence = project(url, response(200, "text/plain", "x".repeat(MAX_TEXT + 2)))
            .await
            .unwrap();
        assert_eq!(evidence["truncated"], true);
        assert_eq!(evidence["excerpt"].as_str().unwrap().len(), MAX_TEXT);
    }
}
