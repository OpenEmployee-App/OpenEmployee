use axum::{Router, body::Body, extract::Request, http::Response};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const TOKEN: &str = "fixture-bearer-123";

pub struct Exchange {
    path: String,
    status: u16,
    body: String,
    headers: Vec<(&'static str, &'static str)>,
    request_body: Option<Value>,
    auth: Option<String>,
    signing_region: Option<&'static str>,
    expected_headers: Vec<(&'static str, &'static str)>,
}

pub fn reply(path: &str, body: Value) -> Exchange {
    Exchange {
        path: path.into(),
        status: 200,
        body: body.to_string(),
        headers: vec![],
        request_body: None,
        auth: Some(format!("Bearer {TOKEN}")),
        signing_region: None,
        expected_headers: vec![],
    }
}

impl Exchange {
    #[allow(dead_code)]
    pub fn signed(mut self, region: &'static str) -> Self {
        self.signing_region = Some(region);
        self
    }
    #[allow(dead_code)]
    pub fn anonymous(mut self) -> Self {
        self.auth = None;
        self
    }
    #[allow(dead_code)]
    pub fn authorization(mut self, value: String) -> Self {
        self.auth = Some(value);
        self
    }
    #[allow(dead_code)]
    pub fn text(mut self, body: &str) -> Self {
        self.body = body.to_owned();
        self
    }
    #[allow(dead_code)]
    pub fn expect_header(mut self, key: &'static str, value: &'static str) -> Self {
        self.expected_headers.push((key, value));
        self
    }
    #[allow(dead_code)]
    pub fn post(mut self, value: Value) -> Self {
        self.request_body = Some(value);
        self
    }
    #[allow(dead_code)]
    pub fn status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }
    #[allow(dead_code)]
    pub fn header(mut self, key: &'static str, value: &'static str) -> Self {
        self.headers.push((key, value));
        self
    }
}

pub struct Fixture {
    pub url: String,
    queue: Arc<Mutex<VecDeque<Exchange>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
        if !std::thread::panicking() {
            assert!(
                self.queue.lock().unwrap().is_empty(),
                "missing provider request"
            );
        }
    }
}

pub async fn fixture(requests: Vec<Exchange>) -> Fixture {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut requests = requests;
    for exchange in &mut requests {
        exchange.body = exchange.body.replace("{{origin}}", &url);
    }
    let queue = Arc::new(Mutex::new(VecDeque::from(requests)));
    let shared = queue.clone();
    let app = Router::new().fallback(move |req: Request| {
        let shared = shared.clone();
        async move {
            let exchange = shared
                .lock()
                .unwrap()
                .pop_front()
                .expect("unplanned provider request");
            assert_eq!(req.uri().to_string(), exchange.path);
            if let Some(region) = exchange.signing_region {
                let auth = req.headers()["authorization"].to_str().unwrap();
                assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=fixture-user/"));
                assert!(auth.contains(&format!("/{region}/s3/aws4_request,")));
                assert!(auth.contains("x-amz-content-sha256;x-amz-date"));
                assert_eq!(auth.split("Signature=").last().unwrap().len(), 64);
                assert_eq!(req.headers()["x-amz-date"].len(), 16);
                assert!(!auth.contains("fixture-signing-secret"));
            } else if let Some(auth) = exchange.auth {
                assert_eq!(req.headers()["authorization"], auth);
            } else {
                assert!(req.headers().get("authorization").is_none());
            }
            for (key, value) in exchange.expected_headers {
                assert_eq!(req.headers()[key], value);
            }
            if let Some(expected) = exchange.request_body {
                assert_eq!(req.method(), "POST");
                let bytes = axum::body::to_bytes(req.into_body(), 65536).await.unwrap();
                if expected.is_null() {
                    assert!(bytes.is_empty());
                } else {
                    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
                }
            } else {
                assert_eq!(req.method(), "GET");
            }
            let mut response = Response::builder().status(exchange.status);
            for (name, value) in exchange.headers {
                response = response.header(name, value);
            }
            response.body(Body::from(exchange.body)).unwrap()
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Fixture { url, queue, server }
}
