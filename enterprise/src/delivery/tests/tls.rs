//! Loopback only. Each receiver gets a fresh CA; no process-wide trust changes.
use super::*;
use axum::serve::Listener;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use std::net::SocketAddr;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc},
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
    server::TlsStream,
};

mod reviews;
mod rollout;

pub(crate) use reviews::{
    check_access_receipts, check_device_receipts, check_directory_receipts, check_host_receipts,
    check_posture_receipts, check_review_receipts,
};

struct Receiver {
    tcp: TcpListener,
    tls: TlsAcceptor,
    rejected: Arc<Notify>,
}

impl Receiver {
    async fn bind() -> (Self, reqwest::Certificate) {
        let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca.distinguished_name
            .push(DnType::OrganizationName, "Local test CA");
        let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
        let trust = reqwest::Certificate::from_der(ca.der()).unwrap();
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["127.0.0.1".into()])
            .unwrap()
            .signed_by(&key, &ca)
            .unwrap();
        #[expect(deprecated, reason = "Use the same provider as the delivery client")]
        let provider = tokio_rustls::rustls::crypto::ring::default_provider();
        let config = ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
            )
            .unwrap();
        let receiver = Self {
            tcp: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            tls: TlsAcceptor::from(Arc::new(config)),
            rejected: Arc::new(Notify::new()),
        };
        (receiver, trust)
    }
}

impl Listener for Receiver {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (socket, peer) = self.tcp.accept().await.unwrap();
            assert!(peer.ip().is_loopback());
            match self.tls.accept(socket).await {
                Ok(connection) => return (connection, peer),
                Err(_) => self.rejected.notify_one(),
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.tcp.local_addr()
    }
}

struct Attempt {
    channel: BufReader<TlsStream<TcpStream>>,
    key: String,
    payload: Vec<u8>,
}

impl Attempt {
    async fn receive(listener: &mut Receiver, path: &str, auth: &str) -> Self {
        // A raw TLS response lets the fixture cut off even a valid JSON
        // prefix before the declared HTTP message is complete.
        let (socket, _) = listener.accept().await;
        let mut channel = BufReader::new(socket);
        let mut row = String::new();
        channel.read_line(&mut row).await.unwrap();
        assert_eq!(row, format!("POST {path} HTTP/1.1\r\n"));
        let mut headers = HeaderMap::new();
        loop {
            row.clear();
            assert!(channel.read_line(&mut row).await.unwrap() > 0);
            if row == "\r\n" {
                break;
            }
            let (key, value) = row.trim_end().split_once(':').unwrap();
            headers.insert(
                key.parse::<axum::http::HeaderName>().unwrap(),
                value.trim().parse().unwrap(),
            );
        }
        assert_eq!(headers["authorization"], auth);
        let key = headers["idempotency-key"].to_str().unwrap().to_owned();
        let len: usize = headers["content-length"].to_str().unwrap().parse().unwrap();
        assert!(len < 4096);
        let mut payload = vec![0; len];
        channel.read_exact(&mut payload).await.unwrap();
        Self {
            channel,
            key,
            payload,
        }
    }

    async fn respond(mut self, status: &str, data: &str, truncate: bool) {
        let length = data.len() + usize::from(truncate);
        let response = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{data}"
        );
        let socket = self.channel.get_mut();
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    }
}

async fn restart(pool: &PgPool, licenses: &Licenses, trust: &reqwest::Certificate) -> Delivery {
    let mut service = Delivery::open(pool.clone(), licenses.clone())
        .await
        .unwrap();
    service.client = Delivery::client_builder()
        .add_root_certificate(trust.clone())
        .build()
        .unwrap();
    service
}

async fn failed_handshake(delivery: &Delivery, id: Uuid, key: &Keyring, rejected: &Notify) {
    assert!(!delivery.step(id, key).await.unwrap());
    tokio::time::timeout(Duration::from_secs(5), rejected.notified())
        .await
        .expect("the local TLS receiver must observe a failed handshake");
    let health = delivery.health(id).await.unwrap();
    assert_eq!(health.last_result.as_deref(), Some("unconfirmed"));
    assert_eq!((health.cursor, health.complete_through), (None, None));
    assert_eq!(
        (health.delivered, health.backlog, health.delayed),
        (0, 1, 1)
    );
    assert!(health.next_retry_at.is_some());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn https_and_hec_require_trust_and_retry_the_original_event(pool: PgPool) {
    let store = openemployee_store::Store::from_pool(pool.clone())
        .await
        .unwrap();
    let token = store.bootstrap("TLS fixture", "Operator").await.unwrap();
    let actor = store.authenticate(&token).await.unwrap().id();
    let (signer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    licenses
        .import(&issue(&signer, &claims(org, Utc::now())))
        .await
        .unwrap();
    let delivery = Delivery::open(pool.clone(), licenses).await.unwrap();
    let key = test_key();
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO history(actor_id,event,detail)
         VALUES($1,'fixture.receipt','{\"private\":true}') RETURNING seq",
    )
    .bind(actor)
    .fetch_one(&pool)
    .await
    .unwrap();

    for (format, path, auth) in [
        (Format::Https, "/audit", "Bearer fixture"),
        (
            Format::SplunkHec,
            "/services/collector/event",
            "Splunk fixture",
        ),
    ] {
        let (receiver, ca) = Receiver::bind().await;
        let addr = receiver.local_addr().unwrap();
        let rejected = receiver.rejected.clone();
        let (send, mut requests) = mpsc::unbounded_channel();
        let count = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            path,
            post(
                move |headers: HeaderMap, axum::Json(body): axum::Json<serde_json::Value>| {
                    let first = count.fetch_add(1, Ordering::SeqCst) == 0;
                    send.send((headers, body)).unwrap();
                    async move {
                        match (format, first) {
                            (Format::Https, true) => (StatusCode::SERVICE_UNAVAILABLE, ""),
                            (Format::Https, false) => (StatusCode::NO_CONTENT, ""),
                            (Format::SplunkHec, true) => (StatusCode::OK, r#"{"code":7}"#),
                            (Format::SplunkHec, false) => (StatusCode::OK, r#"{"code":0}"#),
                        }
                    }
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(receiver, app).await.unwrap() });
        let mut trusted = delivery.clone();
        trusted.client = Delivery::client_builder()
            .add_root_certificate(ca)
            .resolve("localhost", addr)
            .build()
            .unwrap();

        // The leaf covers the IP only. Trusting its issuer cannot authorize a different name.
        let wrong_name = format!("https://localhost:{}{}", addr.port(), path);
        let mismatch = delivery
            .configure(&wrong_name, format, seq, "fixture", &key)
            .await
            .unwrap();
        failed_handshake(&trusted, mismatch, &key, &rejected).await;
        let endpoint = format!("https://{addr}{path}");
        let id = delivery
            .configure(&endpoint, format, seq, "fixture", &key)
            .await
            .unwrap();
        failed_handshake(&delivery, id, &key, &rejected).await;
        assert!(requests.try_recv().is_err());
        assert!(!trusted.step(id, &key).await.unwrap());

        let due = || {
            sqlx::query("UPDATE oe_audit_deliveries SET next_at=now() WHERE destination=$1")
                .bind(id)
                .execute(&pool)
        };
        due().await.unwrap();
        assert!(!trusted.step(id, &key).await.unwrap());
        let waiting = trusted.health(id).await.unwrap();
        let rejected_class = match format {
            Format::Https => "unavailable",
            Format::SplunkHec => "rejected",
        };
        assert_eq!(waiting.last_result.as_deref(), Some(rejected_class));
        assert_eq!((waiting.cursor, waiting.first_pending), (None, Some(seq)));
        assert!(!trusted.step(id, &key).await.unwrap());
        due().await.unwrap();
        assert!(trusted.step(id, &key).await.unwrap());
        assert!(!trusted.step(id, &key).await.unwrap());
        let done = trusted.health(id).await.unwrap();
        assert_eq!((done.cursor, done.complete_through), (Some(seq), Some(seq)));
        assert_eq!((done.delivered, done.backlog, done.delayed), (1, 0, 0));

        let event_id = format!("{id}:{seq}");
        let (headers, body) = requests.try_recv().unwrap();
        let (retry_headers, retry_body) = requests.try_recv().unwrap();
        assert!(requests.try_recv().is_err());
        for h in [headers, retry_headers] {
            assert_eq!(h["authorization"], auth);
            assert_eq!(h["idempotency-key"], event_id);
        }
        assert_eq!(body, retry_body);
        let record = match format {
            Format::Https => {
                assert_eq!(body["id"], event_id);
                &body["event"]
            }
            Format::SplunkHec => {
                assert_eq!(body["event"]["event_id"], event_id);
                assert_eq!(body["sourcetype"], "openemployee:audit");
                &body["event"]["record"]
            }
        };
        assert_eq!(record["seq"], seq);
        assert_eq!(record["actor_id"], actor.to_string());
        assert_eq!(record["event"], "fixture.receipt");
        assert!(record.get("detail").is_none());
        server.abort();
    }
}
