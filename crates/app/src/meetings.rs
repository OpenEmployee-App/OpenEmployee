//! The authenticated API approves a visit. Only the trusted host consumes
//! it and issues a room token. Neither operator secret crosses the media pipe.
use crate::api::{ApiError, CredentialKey, actor};
use anyhow::{Context, ensure};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{delete, get, post},
};
use openemployee_store::{
    Error, Keyring, Store,
    meetings::{Authorize, Desk, Segment, Visit, evidence, promise, valid_origin},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    fs::File, io::Read, os::unix::fs::PermissionsExt, path::PathBuf, process::Stdio, time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::{MissedTickBehavior, interval, timeout},
};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

#[derive(Clone)]
struct Site(Option<String>);

pub(crate) fn routes() -> Router<Store> {
    let origin = std::env::var("OPENEMPLOYEE_MEETING_ORIGIN")
        .ok()
        .filter(|v| valid_origin(v));
    Router::new()
        .route("/api/v1/tasks/{task}/meetings", get(desk).post(authorize))
        .route("/api/v1/tasks/{task}/meetings/{visit}", delete(revoke))
        .route("/api/v1/tasks/{task}/meeting-evidence", get(retained))
        .route(
            "/api/v1/tasks/{task}/meetings/{visit}/evidence",
            post(retain).delete(withdraw),
        )
        .route(
            "/api/v1/tasks/{task}/meetings/{visit}/evidence/search",
            post(search),
        )
        .route(
            "/api/v1/tasks/{task}/meetings/{visit}/evidence/decision",
            post(decide),
        )
        .route(
            "/api/v1/tasks/{task}/meetings/{visit}/evidence/frame",
            post(frame).layer(DefaultBodyLimit::max(16384)),
        )
        .route(
            "/api/v1/tasks/{task}/meetings/{visit}/promise",
            post(approve_promise),
        )
        .route(
            "/api/v1/tasks/{task}/meetings/{visit}/transcript",
            get(transcript),
        )
        .layer(DefaultBodyLimit::max(4096))
        .layer(Extension(Site(origin)))
        .layer(axum::middleware::map_response(
            |mut r: Response| async move {
                r.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                r
            },
        ))
}

async fn desk(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Extension(site): Extension<Site>,
) -> Result<Json<Desk>, ApiError> {
    let who = actor(&store, &headers).await?;
    Ok(Json(
        store
            .meeting_desk(&who, task, site.0.as_deref(), key.0.is_some())
            .await?,
    ))
}

async fn retained(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
) -> Result<Json<evidence::Overview>, ApiError> {
    Ok(Json(
        store
            .meeting_evidence_list(&actor(&store, &headers).await?, task)
            .await?,
    ))
}

async fn retain(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
    Extension(site): Extension<Site>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<evidence::Permission>,
) -> Result<Json<evidence::Retention>, ApiError> {
    let who = actor(&store, &headers).await?;
    if site.0.as_deref() != Some(&input.origin) || key.0.is_none() {
        return Err(Error::Denied.into());
    }
    Ok(Json(store.retain_meeting(&who, task, id, input).await?))
}

async fn withdraw(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    store
        .withdraw_meeting_evidence(&actor(&store, &headers).await?, task, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn frame(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<evidence::Frame>,
) -> Result<StatusCode, ApiError> {
    store
        .attach_meeting_frame(
            &actor(&store, &headers).await?,
            task,
            id,
            input,
            key.0.as_deref().ok_or(Error::Denied)?,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn search(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<evidence::Search>,
) -> Result<Json<evidence::Results>, ApiError> {
    Ok(Json(
        store
            .search_meeting_moments(
                &actor(&store, &headers).await?,
                task,
                id,
                input,
                key.0.as_deref().ok_or(Error::Denied)?,
            )
            .await?,
    ))
}

async fn decide(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
    Extension(key): Extension<CredentialKey>,
    Json(input): Json<evidence::Select>,
) -> Result<Json<evidence::Decision>, ApiError> {
    Ok(Json(
        store
            .accept_meeting_decision(
                &actor(&store, &headers).await?,
                task,
                id,
                input,
                key.0.as_deref().ok_or(Error::Denied)?,
            )
            .await?,
    ))
}

async fn authorize(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(task): Path<Uuid>,
    Extension(key): Extension<CredentialKey>,
    Extension(site): Extension<Site>,
    Json(input): Json<Authorize>,
) -> Result<Json<Visit>, ApiError> {
    let who = actor(&store, &headers).await?;
    if !valid_origin(&input.origin) {
        return Err(Error::Invalid("meeting origin").into());
    }
    if site.0.as_deref() != Some(input.origin.as_str()) {
        return Err(Error::Conflict("review the configured meeting server").into());
    }
    if input.transcript_seconds > 0 && key.0.is_none() {
        return Err(Error::Conflict("configure private transcript storage first").into());
    }
    Ok(Json(store.authorize_meeting(&who, task, input).await?))
}
async fn approve_promise(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
    Extension(site): Extension<Site>,
    Json(input): Json<promise::Approval>,
) -> Result<Json<promise::Promise>, ApiError> {
    let who = actor(&store, &headers).await?;
    if site.0.as_deref() != Some(input.origin.as_str()) {
        return Err(Error::Conflict("review the configured meeting server").into());
    }
    Ok(Json(
        store.approve_meeting_promise(&who, task, id, input).await?,
    ))
}

async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_meeting(&actor(&store, &headers).await?, task, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn transcript(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((task, id)): Path<(Uuid, Uuid)>,
    Extension(key): Extension<CredentialKey>,
) -> Result<Json<Vec<Segment>>, ApiError> {
    Ok(Json(
        store
            .meeting_text(
                &actor(&store, &headers).await?,
                task,
                id,
                key.0.as_deref().ok_or(Error::Denied)?,
            )
            .await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    origin: String,
    api_key: String,
    api_secret: String,
    media: PathBuf,
    recognize: Option<PathBuf>,
    synthesize: Option<PathBuf>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.api_secret.zeroize();
    }
}

impl Host {
    fn load(path: PathBuf) -> anyhow::Result<Self> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= 16384 && meta.permissions().mode() & 0o077 == 0,
            "expected a small private meeting configuration"
        );
        let config: Self = serde_json::from_reader(file.take(16385))
            .map_err(|_| anyhow::anyhow!("invalid meeting configuration"))?;
        ensure!(
            config.media.is_absolute()
                && (1..=256).contains(&config.api_key.len())
                && (32..=4096).contains(&config.api_secret.len())
                && config
                    .recognize
                    .iter()
                    .chain(config.synthesize.iter())
                    .all(|p| p.is_absolute()),
            "invalid meeting host"
        );
        Ok(config)
    }
    fn packet(&self, visit: &Visit, has_key: bool) -> anyhow::Result<Zeroizing<Vec<u8>>> {
        ensure!(
            self.origin == visit.origin
                && (!visit.speak || self.synthesize.is_some())
                && (visit.transcript_seconds == 0 || (self.recognize.is_some() && has_key)),
            "approved speech processors unavailable"
        );
        let now = chrono::Utc::now().timestamp();
        let seconds = visit.expires_at.timestamp() - now;
        ensure!((1..=3600).contains(&seconds), "meeting expired");
        let claims = json!({
            "iss":self.api_key,"sub":format!("oe-{}",visit.principal_id),"name":"AI employee",
            "nbf":now,"exp":now+seconds.min(30),
            "video":{"roomJoin":true,"room":visit.room,"canPublish":visit.speak,
                "canSubscribe":visit.listen,"canPublishData":false,"canUpdateOwnMetadata":false,
                "canPublishSources":if visit.speak {vec!["microphone"]} else {vec![]}}
        });
        let token = Zeroizing::new(jsonwebtoken::encode(
            &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
            &claims,
            &jsonwebtoken::EncodingKey::from_secret(self.api_secret.as_bytes())?,
        )?);
        let mut admission = json!({
            "endpoint":self.origin,"principal":visit.principal_id,"room":visit.room,"seconds":seconds,
            "listen":visit.listen,"speak":visit.speak,"present":false,"token":token.as_str(),
            "recognize":self.recognize.as_ref().filter(|_|visit.transcript_seconds>0),
            "synthesize":self.synthesize.as_ref().filter(|_|visit.speak),
        });
        if let Some(speech) = &visit.speech {
            admission["promise"] = serde_json::to_value(speech)?;
        }
        let mut bytes = Zeroizing::new(serde_json::to_vec(&admission)?);
        ensure!(bytes.len() < 16384, "meeting admission too large");
        bytes.push(b'\n');
        Ok(bytes)
    }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Joined,
    Heard,
    Started,
    Interrupted,
    Finished,
    Reconnecting,
    Reconnected,
    PromiseReady {
        recipient: String,
        room_sid: String,
        participant_sid: String,
    },
    PromiseSubmitted,
    Transcript {
        text: String,
        #[serde(default)]
        participant_sid: Option<String>,
        #[serde(default)]
        overlap: bool,
    },
}

async fn supervise(
    store: &Store,
    visit: &Visit,
    host: &Host,
    key: Option<&Keyring>,
) -> anyhow::Result<()> {
    let packet = host.packet(visit, key.is_some())?;
    let mut child = Command::new(&host.media)
        .env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut control = child.stdin.take().context("missing media control")?;
    let mut media = BufReader::new(child.stdout.take().context("missing media events")?);
    store.check_meeting(visit.id).await?;
    control.write_all(&packet).await?;
    drop(packet);
    let (release, ready) = tokio::sync::mpsc::channel(1);
    let events = async {
        loop {
            let mut line = Zeroizing::new(Vec::new());
            let count = (&mut media)
                .take(16384)
                .read_until(b'\n', &mut line)
                .await?;
            if count == 0 {
                break;
            }
            ensure!(line.last() == Some(&b'\n'), "invalid media response");
            let event: Event = serde_json::from_slice(&line)
                .map_err(|_| anyhow::anyhow!("invalid media event"))?;
            match event {
                Event::Transcript {
                    text,
                    participant_sid,
                    overlap,
                } => {
                    store
                        .record_meeting_turn(
                            visit.id,
                            &text,
                            participant_sid.as_deref(),
                            overlap,
                            key.ok_or(Error::Denied)?,
                        )
                        .await?
                }
                Event::Heard => {
                    ensure!(visit.listen, "unexpected room input");
                    println!("Voice detected.");
                }
                Event::Started | Event::Finished | Event::Interrupted => {
                    ensure!(visit.speak, "unexpected room output");
                    println!(
                        "{}",
                        match event {
                            Event::Started => "Introduction started.",
                            Event::Finished => "Introduction sent.",
                            _ => "Introduction interrupted.",
                        }
                    );
                }
                Event::Joined => println!("Joined meeting."),
                Event::Reconnecting => println!("Audio suspended."),
                Event::Reconnected => println!("Room reconnected."),
                Event::PromiseReady {
                    recipient,
                    room_sid,
                    participant_sid,
                } => {
                    ensure!(visit.speech.is_some(), "unexpected promise request");
                    release
                        .try_send((recipient, room_sid, participant_sid))
                        .map_err(|_| anyhow::anyhow!("duplicate promise request"))?;
                }
                Event::PromiseSubmitted => {
                    store.meeting_promise_submitted(visit.id).await?;
                    println!("Follow-up audio submitted. Delivery unconfirmed.");
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    };
    async fn renew(
        store: &Store,
        visit: &Visit,
        control: &mut tokio::process::ChildStdin,
        mut ready: tokio::sync::mpsc::Receiver<(String, String, String)>,
    ) -> anyhow::Result<()> {
        let mut cadence = interval(Duration::from_millis(350));
        cadence.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _=cadence.tick()=>{
                    store.check_meeting(visit.id).await?;
                    control.write_all(b"+").await?;
                },
                Some((recipient,room_sid,participant_sid))=ready.recv()=>{
                    store.dispatch_meeting_promise(visit.id,&recipient,&room_sid,&participant_sid).await?;
                    control.write_all(b"!").await?;
                }
            }
        }
    }
    let outcome = tokio::select! {
        result=events=>result,
        result=renew(store,visit,&mut control,ready)=>result,
        stop=tokio::signal::ctrl_c()=>stop.map_err(Into::into),
    };
    // End authorization first. Give the transport a bounded chance to leave
    // the room explicitly; kill_on_drop still fences an unresponsive process.
    drop(control);
    let exit = timeout(Duration::from_secs(2), child.wait()).await;
    outcome?;
    ensure!(exit??.success(), "meeting transport unavailable");
    Ok(())
}

pub(crate) async fn run(
    store: &Store,
    id: Uuid,
    path: PathBuf,
    key: Option<&Keyring>,
) -> anyhow::Result<()> {
    let host = Host::load(path)?;
    let visit = store.start_meeting(id, &host.origin).await?;
    let result = supervise(store, &visit, &host, key).await;
    store.end_meeting(id).await?;
    result
}
