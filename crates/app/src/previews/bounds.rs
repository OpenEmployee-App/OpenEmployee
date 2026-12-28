//! Exercise the real gateway and Store. A local HTTP peer controls each reply.
use super::*;
use openemployee_store::{Human, WorkspaceProvider};
use std::{collections::BTreeSet, io::ErrorKind, net::SocketAddr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};

const HOST: &str = "bounded-preview";
const ORIGIN: &str = "preview.example.test";
const CONSOLE: &str = "console.example.test";
const START: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 64\r\nConnection: close\r\n\r\npartial";

struct Site {
    store: Store,
    owner: Human,
    seat: Uuid,
    service: Uuid,
    server: JoinHandle<()>,
    gateway: SocketAddr,
    upstream: TcpListener,
    client: reqwest::Client,
    session: String,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Site {
    async fn new(pool: sqlx::PgPool) -> Self {
        Self::configured(pool, false).await
    }

    async fn configured(pool: sqlx::PgPool, progress: bool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let owner = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        store
            .configure_workspace_host(HOST, WorkspaceProvider::Simulated, 1, 0)
            .await
            .unwrap();
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = store
            .add_preview_service(
                &owner,
                PreviewService {
                    seat,
                    host: HOST.into(),
                    label: "Bounded preview".into(),
                    endpoint: format!("http://{}/app", upstream.local_addr().unwrap()),
                    preview_origin: format!("https://{ORIGIN}"),
                    console_origin: format!("https://{CONSOLE}"),
                    max_seconds: 300,
                    daily_viewer_seconds: None,
                    viewers: BTreeSet::from([owner.id()]),
                },
            )
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway = listener.local_addr().unwrap();
        let app = if progress {
            bounded_router(store.clone(), MAX_ACTIVE, vec![service]).unwrap()
        } else {
            bounded_router(store.clone(), 1, vec![]).unwrap()
        };
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(DEADLINE + Duration::from_secs(5))
            .build()
            .unwrap();
        let mut site = Self {
            store,
            owner,
            seat,
            service,
            server,
            gateway,
            upstream,
            client,
            session: String::new(),
        };
        site.launch().await;
        let mut controller = site
            .store
            .workspace_controller(HOST, WorkspaceProvider::Simulated)
            .await
            .unwrap();
        let boot = controller.next().await.unwrap().unwrap();
        controller.finish(&boot, true).await.unwrap();
        site
    }

    async fn launch(&mut self) {
        let view = self
            .store
            .launch_preview(&self.owner, self.service, CONSOLE)
            .await
            .unwrap();
        let path = reqwest::Url::parse(&view.url).unwrap().path().to_owned();
        let url = format!("http://{}{path}", self.gateway);
        // A link checker must not consume the one-time entry.
        let head = self
            .client
            .head(&url)
            .header(header::HOST, ORIGIN)
            .send()
            .await
            .unwrap();
        assert_eq!(head.status(), StatusCode::METHOD_NOT_ALLOWED);
        let opened = self
            .client
            .get(&url)
            .header(header::HOST, ORIGIN)
            .send()
            .await
            .unwrap();
        assert_eq!(opened.status(), StatusCode::SEE_OTHER);
        self.session = opened.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .into();
    }

    fn request(&self) -> reqwest::RequestBuilder {
        self.client
            .get(format!("http://{}/", self.gateway))
            .header(header::HOST, ORIGIN)
            .header(header::COOKIE, &self.session)
    }

    fn feed(&self) -> reqwest::RequestBuilder {
        self.client
            .get(format!("http://{}{}", self.gateway, progress::PATH))
            .header(header::HOST, ORIGIN)
            .header(header::COOKIE, &self.session)
            .header("x-openemployee-preview", "progress")
            .bearer_auth("fixture-private")
    }

    async fn accept(&self) -> TcpStream {
        timeout(DEADLINE, async {
            let (mut peer, _) = self.upstream.accept().await.unwrap();
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                assert!(header.len() < 4096);
                header.push(peer.read_u8().await.unwrap());
            }
            assert!(header.starts_with(b"GET /app HTTP/1.1\r\n"));
            let request = String::from_utf8(header).unwrap().to_ascii_lowercase();
            assert!(!request.contains("cookie:"));
            assert!(!request.contains("authorization:"));
            assert!(!request.contains("x-openemployee-preview:"));
            assert!(!request.contains("fixture-private"));
            peer
        })
        .await
        .expect("upstream request")
    }

    async fn start(&self) -> (JoinHandle<reqwest::Response>, TcpStream) {
        let request = self.request();
        let reply = tokio::spawn(async move { request.send().await.unwrap() });
        (reply, self.accept().await)
    }

    async fn progress(&self) -> (JoinHandle<reqwest::Response>, TcpStream) {
        let request = self.feed();
        let reply = tokio::spawn(async move { request.send().await.unwrap() });
        (reply, self.accept().await)
    }

    async fn answer(&self, raw: &[u8]) -> reqwest::Response {
        let (reply, mut peer) = self.start().await;
        peer.write_all(raw).await.unwrap();
        peer.shutdown().await.unwrap();
        reply.await.unwrap()
    }
}

mod progress_tests;

async fn denied(response: reqwest::Response, expected: StatusCode) {
    assert_eq!(response.status(), expected);
    assert!(
        response.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store")
    );
    assert!(response.bytes().await.unwrap().is_empty());
}

async fn closed(peer: &mut TcpStream) {
    let result = timeout(Duration::from_secs(2), peer.read_u8())
        .await
        .expect("upstream stayed connected");
    assert!(matches!(
        result.unwrap_err().kind(),
        ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset
    ));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn only_complete_static_replies_within_the_byte_limit_reach_viewers(pool: sqlx::PgPool) {
    let site = Site::new(pool).await;
    let upgrade = site
        .request()
        .header(header::UPGRADE, "websocket")
        .send()
        .await
        .unwrap();
    denied(upgrade, StatusCode::METHOD_NOT_ALLOWED).await;
    let fixed = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n",
        LIMIT + 1
    );
    denied(
        site.answer(fixed.as_bytes()).await,
        StatusCode::PAYLOAD_TOO_LARGE,
    )
    .await;
    for (response, expected) in [
        (
            "HTTP/1.1 206 Partial Content\r\nContent-Type: text/plain\r\n\r\npart",
            StatusCode::BAD_GATEWAY,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Type: text/html\r\n\r\nambiguous",
            StatusCode::BAD_GATEWAY,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\n\r\nencoded",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: event",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab",
            StatusCode::BAD_GATEWAY,
        ),
    ] {
        denied(site.answer(response.as_bytes()).await, expected).await;
    }
    denied(site.answer(START).await, StatusCode::BAD_GATEWAY).await;
    denied(
        site.answer(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\n\xff")
            .await,
        StatusCode::BAD_GATEWAY,
    )
    .await;
    let mut chunked = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n{LIMIT:x}\r\n").into_bytes();
    chunked.extend(std::iter::repeat_n(b'a', LIMIT));
    let mut excess = chunked.clone();
    excess.extend_from_slice(b"\r\n1\r\nb\r\n0\r\n\r\n");
    denied(site.answer(&excess).await, StatusCode::PAYLOAD_TOO_LARGE).await;
    chunked.extend_from_slice(b"\r\n0\r\n\r\n");
    let exact = site.answer(&chunked).await;
    assert_eq!(exact.status(), StatusCode::OK);
    assert_eq!(exact.bytes().await.unwrap().len(), LIMIT);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn idle_and_slow_replies_cannot_hold_gateway_capacity(pool: sqlx::PgPool) {
    let site = Site::new(pool).await;
    let (reply, mut stalled) = site.start().await;
    stalled.write_all(START).await.unwrap();
    denied(
        site.request().send().await.unwrap(),
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await;
    let idle = timeout(DEADLINE / 2, reply)
        .await
        .expect("idle limit")
        .unwrap();
    denied(idle, StatusCode::GATEWAY_TIMEOUT).await;
    closed(&mut stalled).await;

    // Regular progress must not extend the total time available to the service.
    let (mut reply, mut slow) = site.start().await;
    let started = Instant::now();
    slow.write_all(START).await.unwrap();
    let mut sent = 0;
    let result = loop {
        tokio::select! {
            response = &mut reply => break response.unwrap(),
            () = sleep(IDLE / 3) => {
                if slow.write_all(b"a").await.is_err() {
                    break reply.await.unwrap();
                }
                sent += 1;
            }
        }
    };
    assert!(sent >= 3 && started.elapsed() > DEADLINE - IDLE);
    denied(result, StatusCode::GATEWAY_TIMEOUT).await;
    let ready = site
        .answer(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nok")
        .await;
    assert_eq!(ready.text().await.unwrap(), "ok");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn disconnect_and_revocation_cancel_unfinished_previews(pool: sqlx::PgPool) {
    let mut site = Site::new(pool).await;
    let mut browser = TcpStream::connect(site.gateway).await.unwrap();
    browser
        .write_all(
            format!(
                "GET / HTTP/1.1\r\nHost: {ORIGIN}\r\nCookie: {}\r\n\r\n",
                site.session
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut upstream = site.accept().await;
    upstream.write_all(START).await.unwrap();
    drop(browser);
    closed(&mut upstream).await;
    assert_eq!(
        site.store
            .workspace(&site.owner, site.seat)
            .await
            .unwrap()
            .active_leases,
        1
    );

    // The completed old page must not be sent into a replacement visit.
    let (old, mut peer) = site.start().await;
    peer.write_all(START).await.unwrap();
    site.launch().await;
    let _ = peer.write_all(&[b'x'; 57]).await;
    denied(old.await.unwrap(), StatusCode::NOT_FOUND).await;

    // The upstream has no reason to finish, so the final access check alone
    // could not cancel this request until after the transport timeout.
    let (pending, mut peer) = site.start().await;
    peer.write_all(START).await.unwrap();
    site.store
        .revoke_preview(&site.owner, site.service)
        .await
        .unwrap();
    denied(pending.await.unwrap(), StatusCode::NOT_FOUND).await;
    closed(&mut peer).await;
    denied(site.request().send().await.unwrap(), StatusCode::NOT_FOUND).await;
    assert_eq!(
        site.store
            .workspace(&site.owner, site.seat)
            .await
            .unwrap()
            .active_leases,
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_late_page_does_not_cross_a_workspace_restart(pool: sqlx::PgPool) {
    let site = Site::new(pool.clone()).await;
    let (reply, mut old) = site.start().await;
    old.write_all(START).await.unwrap();
    // The same endpoint and visit can still be active after a restart.
    sqlx::query("UPDATE workspaces SET generation=generation+2 WHERE seat_id=$1")
        .bind(site.seat)
        .execute(&pool)
        .await
        .unwrap();
    let _ = old.write_all(&[b'x'; 57]).await;
    denied(reply.await.unwrap(), StatusCode::NOT_FOUND).await;
    let current = site
        .answer(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 3\r\n\r\nnew")
        .await;
    assert_eq!(current.text().await.unwrap(), "new");
}
