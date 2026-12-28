//! A registered progress source can send text records, never application code.
use super::*;
use axum::body::Body;
use openemployee_store::PreviewAccess;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, convert::Infallible, sync::Mutex};
use tokio::{
    sync::mpsc,
    time::{Instant, sleep, sleep_until, timeout, timeout_at},
};

pub(super) const PATH: &str = "/_openemployee/progress";
const MIME: &str = "application/x-ndjson";
const MAX_BYTES: usize = 128 * 1024;
const MAX_LINE: usize = 4096;
const MAX_LINES: usize = 128;
const STREAMS: usize = 8;
const LIFETIME: Duration = Duration::from_secs(60);
const PACE: Duration = Duration::from_millis(200);
const COMPLETE: &[u8] = b"{\"complete\":true}\n";

type Viewer = (Uuid, Uuid);

pub(super) struct Progress {
    pub services: HashSet<Uuid>,
    active: Mutex<HashSet<Viewer>>,
}

impl Progress {
    pub fn new(services: Vec<Uuid>) -> Self {
        Self {
            services: services.into_iter().collect(),
            active: Mutex::default(),
        }
    }

    fn reserve(self: &Arc<Self>, viewer: Viewer) -> Result<Reservation, StatusCode> {
        let mut active = self.active.lock().expect("preview reservations");
        if active.len() >= STREAMS || !active.insert(viewer) {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        Ok(Reservation {
            progress: self.clone(),
            viewer,
        })
    }
}

struct Reservation {
    progress: Arc<Progress>,
    viewer: Viewer,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.progress
            .active
            .lock()
            .expect("preview reservations")
            .remove(&self.viewer);
    }
}

pub(super) fn request(
    current: &PreviewAccess,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<(), StatusCode> {
    if uri.path() != PATH
        || uri.query().is_some()
        || *method != Method::GET
        || headers
            .get("x-openemployee-preview")
            .is_none_or(|value| value != "progress")
        || headers
            .get_all(header::ORIGIN)
            .iter()
            .any(|value| value.as_bytes() != current.origin.as_bytes())
        || headers
            .get_all("sec-fetch-site")
            .iter()
            .any(|value| value != "same-origin")
    {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(())
}

pub(super) fn reader(label: &str) -> Response {
    let nonce = Uuid::new_v4().simple().to_string();
    let title = label
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let html = include_str!("progress.html")
        .replace("@nonce@", &nonce)
        .replace("@service@", &title);
    let policy = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; connect-src 'self'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'"
    );
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CONTENT_SECURITY_POLICY, &policy),
        ],
        html,
    )
        .into_response()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    message: String,
}

struct Records {
    response: reqwest::Response,
    chunk: Bytes,
    remaining: usize,
    lines: usize,
}

impl Records {
    async fn open(client: &reqwest::Client, endpoint: &str) -> Result<Self, StatusCode> {
        let url = checked_endpoint(endpoint).map_err(|_| StatusCode::NOT_FOUND)?;
        let response = client
            .get(url)
            .header(header::ACCEPT, MIME)
            .header(header::ACCEPT_ENCODING, "identity")
            .timeout(LIFETIME)
            .send()
            .await
            .map_err(upstream_error)?;
        validate_response(&response, MAX_BYTES)?;
        let kind = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or_default();
        if !kind.eq_ignore_ascii_case(MIME)
            && !kind.eq_ignore_ascii_case("application/x-ndjson; charset=utf-8")
        {
            return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        Ok(Self {
            response,
            chunk: Bytes::new(),
            remaining: MAX_BYTES,
            lines: 0,
        })
    }

    async fn read(&mut self) -> Result<Option<Bytes>, StatusCode> {
        // Raw chunks can split a UTF-8 character, or contain many records.
        let mut line = Vec::new();
        loop {
            if self.chunk.is_empty() {
                let Some(chunk) = self.response.chunk().await.map_err(upstream_error)? else {
                    return if line.is_empty() && self.lines > 0 {
                        Ok(None)
                    } else {
                        Err(StatusCode::BAD_GATEWAY)
                    };
                };
                self.remaining = self
                    .remaining
                    .checked_sub(chunk.len())
                    .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?;
                self.chunk = chunk;
            }
            let end = self.chunk.iter().position(|b| *b == b'\n');
            let take = end.unwrap_or(self.chunk.len());
            if take > MAX_LINE - line.len() || self.lines >= MAX_LINES {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            line.extend_from_slice(&self.chunk.split_to(take));
            if end.is_some() {
                let _newline = self.chunk.split_to(1);
                let record: Update =
                    serde_json::from_slice(&line).map_err(|_| StatusCode::BAD_GATEWAY)?;
                if record.message.trim().is_empty() || record.message.chars().any(char::is_control)
                {
                    return Err(StatusCode::BAD_GATEWAY);
                }
                self.lines += 1;
                let mut safe = serde_json::to_vec(&record).map_err(|_| StatusCode::BAD_GATEWAY)?;
                safe.push(b'\n');
                return Ok(Some(safe.into()));
            }
        }
    }

    async fn next(&mut self) -> Result<Option<Bytes>, StatusCode> {
        timeout(IDLE, self.read())
            .await
            .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
    }
}

struct Visit {
    store: Store,
    auth: String,
    cookie: String,
    access: PreviewAccess,
}

impl Visit {
    async fn check(&self) -> Result<(), StatusCode> {
        let result = timeout(RECHECK, self.store.preview_access(&self.auth, &self.cookie))
            .await
            .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?;
        if result.is_ok_and(|current| current == self.access) {
            Ok(())
        } else {
            Err(StatusCode::NOT_FOUND)
        }
    }

    async fn withdrawn(&self) -> StatusCode {
        let mut ticks = tokio::time::interval_at(Instant::now() + RECHECK, RECHECK);
        loop {
            ticks.tick().await;
            if let Err(status) = self.check().await {
                return status;
            }
        }
    }
}

async fn transfer(
    mut records: Records,
    first: Bytes,
    out: &mpsc::Sender<Bytes>,
) -> Result<(), StatusCode> {
    let mut next = Some(first);
    while let Some(message) = next {
        timeout(IDLE, out.send(message))
            .await
            .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
            .map_err(|_| StatusCode::GONE)?;
        next = records.next().await?;
    }
    let _ = timeout(IDLE, out.send(Bytes::from_static(COMPLETE))).await;
    Ok(())
}

fn stream(
    visit: Arc<Visit>,
    records: Records,
    first: Bytes,
    deadline: Instant,
    reservation: Reservation,
    slot: OwnedSemaphorePermit,
) -> Body {
    let (out, mut incoming) = mpsc::channel(1);
    let monitor = visit.clone();
    // Continue to enforce access and time limits when a downstream client
    // stops reading. No request task survives a disconnected viewer.
    tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = out.closed() => (),
            _ = sleep_until(deadline) => (),
            _ = monitor.withdrawn() => (),
            _ = transfer(records, first, &out) => (),
        }
    });
    Body::from_stream(async_stream::stream! {
        let _held = (reservation, slot);
        while let Some(message) = incoming.recv().await {
            // A queued frame may have waited behind a stalled client.
            if !matches!(timeout_at(deadline, visit.check()).await, Ok(Ok(()))) || Instant::now() >= deadline {
                break;
            }
            let finished = message == COMPLETE;
            yield Ok::<Bytes, Infallible>(message);
            if finished { break; }
            sleep(PACE).await;
        }
    })
}

pub(super) async fn serve(
    state: &Gateway,
    auth: &str,
    cookie: &str,
    access: PreviewAccess,
    slot: OwnedSemaphorePermit,
) -> Result<Response, StatusCode> {
    let visit = Visit {
        store: state.store.clone(),
        auth: auth.into(),
        cookie: cookie.into(),
        access,
    };
    let reservation = state
        .progress
        .reserve((visit.access.service_id, visit.access.viewer))?;
    let deadline = Instant::now() + LIFETIME;
    let open = async {
        let mut records = Records::open(&state.client, &visit.access.endpoint).await?;
        let first = records.next().await?.ok_or(StatusCode::BAD_GATEWAY)?;
        visit.check().await?;
        Ok::<_, StatusCode>((records, first))
    };
    let (records, first) = tokio::select! {
        biased;
        failure = visit.withdrawn() => return Err(failure),
        ready = open => ready?,
    };
    let body = stream(Arc::new(visit), records, first, deadline, reservation, slot);
    Ok((
        [
            (header::CONTENT_TYPE, MIME),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "private, no-store, no-transform"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'; frame-ancestors 'none'",
            ),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        body,
    )
        .into_response())
}
