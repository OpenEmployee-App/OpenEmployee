use super::*;
use axum::{
    Router,
    http::{StatusCode, Uri},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[tokio::test]
async fn rotations_are_bounded_and_outages_never_resurrect_expired_keys() {
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = requests.clone();
    let router = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let call = seen.fetch_add(1, Ordering::SeqCst) + 1;
        async move {
            assert!(!headers.contains_key(header::AUTHORIZATION));
            let mut body = json!({"keys":[{
                "kid":format!("generation-{call}"),"kty":"RSA","alg":"RS256","use":"sig",
                "e":"AQAB","n":URL_SAFE_NO_PAD.encode([0x91;256])
            }]})
            .to_string();
            let code = match uri.path() {
                "/keys" => StatusCode::OK,
                "/redirect" => StatusCode::TEMPORARY_REDIRECT,
                "/oversize" => {
                    body.push_str(&" ".repeat(65_536));
                    StatusCode::OK
                }
                _ => StatusCode::SERVICE_UNAVAILABLE,
            };
            (
                code,
                [
                    (header::CACHE_CONTROL, "public, max-age=120"),
                    (header::AGE, "45"),
                    (header::LOCATION, "/keys"),
                ],
                body,
            )
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let url = format!("{base}/keys");
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let mut cache = Cache::default();
    assert!(cache.resolve("generation-1", &url).await.is_some());
    assert!(cache.expires.unwrap() <= Instant::now() + Duration::from_secs(75));
    assert!(cache.resolve("generation-1", &url).await.is_some());
    assert!(cache.resolve("generation-2", &url).await.is_none());
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    // Advance only the refresh gate, not the old key's expiry.
    cache.refresh = None;
    assert!(cache.resolve("generation-2", &url).await.is_some());
    assert!(cache.resolve("generation-1", &url).await.is_none());
    cache.expires = Some(Instant::now());
    cache.refresh = None;
    assert!(
        cache
            .resolve("generation-2", &format!("{base}/offline"))
            .await
            .is_none()
    );
    assert!(cache.resolve("generation-2", &url).await.is_none());
    assert_eq!(requests.load(Ordering::SeqCst), 3);
    assert!(fetch(&format!("{base}/redirect")).await.is_none());
    assert!(fetch(&format!("{base}/oversize")).await.is_none());
    assert_eq!(requests.load(Ordering::SeqCst), 5);
    server.abort();
}

#[test]
fn provider_cache_instructions_can_only_shorten_the_local_limit() {
    for (line, expected) in [
        ("max-age=7200", 300),
        ("max-age=10", 10),
        ("no-store", 0),
        ("no-cache, max-age=30", 0),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(header::CACHE_CONTROL, line.parse().unwrap());
        assert_eq!(freshness(&headers).as_secs(), expected);
    }
}
