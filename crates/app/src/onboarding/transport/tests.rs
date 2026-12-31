use super::*;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::SocketAddr;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpSocket},
};

struct Route {
    first: SocketAddr,
    next: SocketAddr,
    attempts: AtomicUsize,
}

impl Resolve for Route {
    fn resolve(&self, name: Name) -> Resolving {
        assert_eq!(name.as_str(), "model.test");
        let address = match self.attempts.fetch_add(1, Ordering::SeqCst) {
            0 => self.first,
            _ => self.next,
        };
        Box::pin(async move { Ok(Box::new(std::iter::once(address)) as Addrs) })
    }
}

fn post(first: SocketAddr, next: SocketAddr) -> (reqwest::RequestBuilder, Arc<Route>) {
    let url = reqwest::Url::parse("http://model.test/round").unwrap();
    let route = Arc::new(Route {
        first,
        next,
        attempts: AtomicUsize::new(0),
    });
    let builder = client(&url, Duration::from_secs(3)).dns_resolver(route.clone());
    let request = builder
        .build()
        .unwrap()
        .post(url)
        .json(&json!({"model":"example"}));
    (request, route)
}

#[tokio::test]
async fn only_one_extra_connection_is_available_after_a_real_refusal() {
    // Keep the port bound without listening, so another test cannot take it.
    let socket = TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let closed = socket.local_addr().unwrap();
    let (always_down, route) = post(closed, closed);
    assert!(always_down.send().await.unwrap_err().is_connect());
    assert_eq!(route.attempts.load(Ordering::SeqCst), 2);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (recovered, route) = post(closed, listener.local_addr().unwrap());
    let router = Router::new().route(
        "/round",
        axum::routing::post(|Json(body): Json<Value>| async move {
            assert_eq!(body, json!({"model":"example"}));
            StatusCode::OK
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    assert_eq!(recovered.send().await.unwrap().status(), StatusCode::OK);
    assert_eq!(route.attempts.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn a_lost_response_after_receiving_the_request_cannot_trigger_replay() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (request, route) = post(address, address);
    let server = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await.unwrap();
        let mut buf = [0; 1024];
        let mut used = 0;
        while !buf[..used].ends_with(br#"{"model":"example"}"#) {
            let n = connection.read(&mut buf[used..]).await.unwrap();
            assert!(n > 0);
            used += n;
        }
    });
    assert!(request.send().await.is_err());
    server.await.unwrap();
    assert_eq!(route.attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn status_codes_and_error_messages_never_authorize_another_post() {
    for status in [400, 408, 422, 429, 500, 502, 503] {
        let status = StatusCode::from_u16(status).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (request, route) = post(addr, addr);
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let router = Router::new().route(
            "/round",
            axum::routing::post(move || {
                seen.fetch_add(1, Ordering::SeqCst);
                async move {
                    (
                        status,
                        Json(json!({"error":{"message":"Connection refused. Retry now!"}})),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        assert_eq!(request.send().await.unwrap().status(), status);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(route.attempts.load(Ordering::SeqCst), 1);
        server.abort();
    }
}
