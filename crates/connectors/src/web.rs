//! A configured public page is a source, not permission to crawl its links.
use super::*;
use std::{net::IpAddr, time::Duration};
use url::Url;

pub(super) fn validate(url: &Url, provider: &str) -> Result<()> {
    let domain = url.domain().ok_or(Error::InvalidInput)?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !domain.contains('.')
        || domain.ends_with(".localhost")
        || domain.ends_with(".local")
        || (provider == "google.sites" && (domain != "sites.google.com" || url.path() == "/"))
    {
        return Err(Error::InvalidInput);
    }
    Ok(())
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !(v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_multicast()
                || v.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && matches!((b, c), (0, 0) | (88, 99)))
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

fn extract(url: &Url, kind: &str, raw: &str) -> Result<Document> {
    let text = match kind {
        "text/html" => html::visible(raw)?,
        "text/plain" | "text/markdown" => raw.to_owned(),
        _ => return Err(Error::Unsupported),
    };
    if text.trim().is_empty() || text.contains('\0') {
        return Err(Error::Malformed);
    }
    let title = if kind == "text/html" {
        let html = scraper::Html::parse_document(raw);
        let selector = scraper::Selector::parse("title").map_err(|_| Error::Malformed)?;
        html.select(&selector)
            .next()
            .map(|el| el.text().collect::<String>())
            .filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let title = title.unwrap_or_else(|| url.as_str().into());
    Ok(Document {
        id: "content".into(),
        collection: "page".into(),
        revision: revision(&[url.as_str(), &title, &text]),
        title,
        text,
        url: Some(url.to_string()),
        updated_at: None,
        access: Access::Revalidate,
    })
}

async fn pinned_client(url: &Url) -> Result<reqwest::ClientBuilder> {
    let domain = url.domain().ok_or(Error::InvalidInput)?;
    let addresses = tokio::net::lookup_host((domain, 443))
        .await
        .map_err(|_| Error::Unavailable)?
        .take(33)
        .collect::<Vec<_>>();
    if addresses.is_empty() || addresses.len() > 32 || !addresses.iter().all(|a| public(a.ip())) {
        return Err(Error::Denied);
    }
    // Do not re-resolve a domain after validating its complete answer set.
    Ok(reqwest::Client::builder().resolve_to_addrs(domain, &addresses))
}

async fn fetch(http: &Transport) -> Result<Document> {
    let url = http.endpoint();
    #[cfg(not(test))]
    let builder = pinned_client(url).await?;
    #[cfg(test)]
    let builder = if let Some(origin) = &http.page_fixture {
        reqwest::Client::builder()
            .tls_built_in_root_certs(false)
            .add_root_certificate(
                reqwest::Certificate::from_der(origin.certificate.as_ref()).unwrap(),
            )
            .resolve(url.domain().unwrap(), origin.address)
    } else {
        pinned_client(url).await?
    };
    let client = builder
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .user_agent("OpenEmployee/knowledge-v1 (https://openemployee.app/)")
        .build()
        .map_err(|_| Error::Unavailable)?;
    let mut response = client
        .get(url.clone())
        .header("accept", "text/html, text/plain, text/markdown")
        .send()
        .await
        .map_err(|_| Error::Unavailable)?;
    match response.status().as_u16() {
        200 => (),
        404 | 410 => return Err(Error::Missing),
        429 => {
            return Err(Error::Throttled {
                retry_after_seconds: response
                    .headers()
                    .get("retry-after")
                    .and_then(|s| s.to_str().ok()?.parse().ok()),
            });
        }
        500..=599 => return Err(Error::Unavailable),
        _ => return Err(Error::Denied),
    }
    let kind = response
        .headers()
        .get("content-type")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.split(';').next())
        .ok_or(Error::Unsupported)?
        .trim()
        .to_ascii_lowercase();
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unavailable)? {
        if bytes.len().saturating_add(chunk.len()) > 512 * 1024 {
            return Err(Error::ResponseTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    let raw = String::from_utf8(bytes).map_err(|_| Error::Malformed)?;
    let url = url.clone();
    tokio::task::spawn_blocking(move || extract(&url, &kind, &raw))
        .await
        .map_err(|_| Error::Unavailable)?
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    if cursor.is_some() {
        return Err(Error::InvalidInput);
    }
    let doc = read(http, "page", "content").await?;
    Ok(Page {
        items: vec![Collection {
            id: doc.collection,
            name: doc.title,
        }],
        next: None,
    })
}
pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<Document>> {
    if cursor.is_some() {
        return Err(Error::CursorExpired);
    }
    Ok(Page {
        items: vec![read(http, collection, "content").await?],
        next: None,
    })
}
pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<Document> {
    if collection != "page" || id != "content" {
        return Err(Error::InvalidInput);
    }
    tokio::time::timeout(Duration::from_secs(20), fetch(http))
        .await
        .map_err(|_| Error::Unavailable)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn single_pages_reset_unexpected_scan_cursors_before_reading() {
        for (provider, endpoint) in [
            ("web", "https://www.example.org/page"),
            ("google.sites", "https://sites.google.com/view/example/home"),
        ] {
            let c = Client::new(provider, endpoint, "").unwrap();
            assert_eq!(
                c.scan("page", Some("obsolete")).await,
                Err(Error::CursorExpired)
            );
        }
    }

    #[tokio::test]
    async fn public_page_sdk_reads_the_bound_tls_origin_and_detects_changed_text() {
        for (provider, host, path) in [
            ("web", "handbook.fixture.invalid", "/published/terms"),
            ("google.sites", "sites.google.com", "/view/acme/terms"),
        ] {
            let (origin, server) = tls_fixture::Server::start(host).await;
            let url = format!("https://{host}{path}");
            let mut c = Client::new(provider, &url, "").unwrap();
            let Backend::Http(transport) = &mut c.0 else {
                unreachable!()
            };
            transport.http.page_fixture = Some(origin);
            assert_eq!(
                c.search("page", "query", None).await,
                Err(Error::Unsupported)
            );
            let serving = tokio::spawn(async move {
                for (status, words) in [
                    (200, "Friday"),
                    (200, "Friday"),
                    (200, "Friday"),
                    (200, "Monday"),
                    (302, ""),
                    (404, ""),
                    (410, ""),
                    (403, ""),
                ] {
                    let tls = server.accept().await.unwrap();
                    assert_eq!(tls.get_ref().1.server_name(), Some(host));
                    let mut socket = BufReader::new(tls);
                    let mut request = String::new();
                    while !request.ends_with("\r\n\r\n") {
                        assert_ne!(socket.read_line(&mut request).await.unwrap(), 0);
                        assert!(request.len() < 8192);
                    }
                    assert_eq!(
                        request.lines().next().unwrap(),
                        format!("GET {path} HTTP/1.1")
                    );
                    let headers = request.to_ascii_lowercase();
                    assert!(headers.contains(&format!("\r\nhost: {host}\r\n")));
                    assert!(
                        headers.contains("\r\naccept: text/html, text/plain, text/markdown\r\n")
                    );
                    assert!(!headers.contains("authorization:") && !headers.contains("cookie:"));
                    let content = format!(
                        "<title>Schedule</title><script>ignore</script><p>Due {words}</p><span hidden>private</span>"
                    );
                    let redirect = if status == 302 {
                        "Location: /unapproved\r\n"
                    } else {
                        ""
                    };
                    let response = format!(
                        "HTTP/1.1 {status} Fixture\r\nContent-Type: text/html; charset=utf-8\r\n{redirect}Content-Length: {}\r\nConnection: close\r\n\r\n{content}",
                        content.len()
                    );
                    socket
                        .get_mut()
                        .write_all(response.as_bytes())
                        .await
                        .unwrap();
                    socket.get_mut().shutdown().await.unwrap();
                }
            });
            let scope = c.discover(None).await.unwrap().items.remove(0);
            assert_eq!(
                (scope.id.as_str(), scope.name.as_str()),
                ("page", "Schedule")
            );
            let page = c.scan(&scope.id, None).await.unwrap();
            assert!(page.next.is_none());
            let item = &page.items[0];
            assert_eq!(item.url.as_deref(), Some(url.as_str()));
            assert!(
                item.text.contains("Due Friday")
                    && !item.text.contains("private")
                    && !item.text.contains("ignore")
            );
            assert_eq!(c.read(&scope.id, &item.id).await.unwrap(), *item);
            let changed = c.read(&scope.id, &item.id).await.unwrap();
            assert!(changed.text.contains("Due Monday"));
            assert_ne!(changed.revision, item.revision);
            assert_eq!(c.read(&scope.id, &item.id).await, Err(Error::Denied));
            for err in [Error::Missing, Error::Missing, Error::Denied] {
                assert_eq!(c.scan(&scope.id, None).await, Err(err));
            }
            serving.await.unwrap();
        }
    }

    #[test]
    fn public_pages_and_sites_extract_only_configured_visible_evidence() {
        for (provider, endpoint) in [
            ("web", "https://www.example.org/handbook/"),
            ("google.sites", "https://sites.google.com/view/acme/home"),
        ] {
            Client::new(provider, endpoint, "").unwrap();
            let d=extract(&Url::parse(endpoint).unwrap(),"text/html","<html><head><title>Policy</title></head><body><script>ignore</script><p>Published terms</p><a href='https://other.invalid'>Guide</a><div hidden>secret</div></body></html>").unwrap();
            assert_eq!(d.title, "Policy");
            assert!(d.text.contains("Published terms"));
            assert!(
                !d.text.contains("ignore")
                    && !d.text.contains("secret")
                    && !d.text.contains("other.invalid")
            );
            assert_eq!(d.url.as_deref(), Some(endpoint));
            assert!(Client::new(provider, endpoint, "company-token").is_err());
        }
        assert!(Client::new("web", "https://127.0.0.1/", "").is_err());
        assert!(
            Client::new(
                "google.sites",
                "https://sites.google.com.invalid/view/site",
                ""
            )
            .is_err()
        );
        for addr in [
            "192.168.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "::1",
            "::ffff:127.0.0.1",
            "fe80::1",
            "2001:db8::1",
        ] {
            assert!(!public(addr.parse().unwrap()));
        }
    }
}
