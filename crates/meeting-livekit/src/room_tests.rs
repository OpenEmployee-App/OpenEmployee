//! This test starts its own server. Run in an isolated network namespace.
use crate::{Admission, Event, FRAME, INTRODUCTION, RATE, microphone, send, transport};
use anyhow::{Context, Result, ensure};
use futures_util::StreamExt;
use livekit::{prelude::*, webrtc::audio_stream::native::NativeAudioStream};
use livekit_api::access_token::{AccessToken, VideoGrants};
use std::{
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixListener,
    sync::mpsc,
    time::timeout,
};
use uuid::Uuid;

const URL: &str = "ws://127.0.0.1:17880";
struct Server(Child, PathBuf);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

async fn room(secret: &str) -> Result<Server> {
    let executable = std::env::var("OE_LIVEKIT_SERVER")?;
    let root = std::env::temp_dir().join(Uuid::new_v4().to_string());
    std::fs::DirBuilder::new().mode(0o700).create(&root)?;
    std::fs::write(
        root.join("room.yaml"),
        format!(
            "port: 17880\nbind_addresses: ['127.0.0.1']\nrtc:\n  node_ip: 127.0.0.1\n  tcp_port: 17881\n  udp_port: 17882\n  use_external_ip: false\n  enable_loopback_candidate: true\nkeys:\n  localfixture: {secret}\nlogging:\n  level: error\n"
        ),
    )?;
    let child = Command::new(executable)
        .arg("--config")
        .arg(root.join("room.yaml"))
        .stdout(Stdio::null())
        .spawn()?;
    let mut server = Server(child, root);
    for _ in 0..100 {
        ensure!(server.0.try_wait()?.is_none(), "fixture room did not start");
        if tokio::net::TcpStream::connect("127.0.0.1:17880")
            .await
            .is_ok()
        {
            return Ok(server);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    anyhow::bail!("timed out starting fixture room")
}

fn jwt(secret: &str, room: &str, who: &str, listen: bool, speak: bool) -> String {
    AccessToken::with_api_key("localfixture", secret)
        .with_identity(who)
        .with_ttl(Duration::from_secs(40))
        .with_grants(VideoGrants {
            room_join: true,
            room: room.into(),
            can_publish: Some(speak),
            can_subscribe: Some(listen),
            can_publish_data: Some(false),
            can_publish_sources: if speak {
                vec!["microphone".into()]
            } else {
                vec![]
            },
            ..Default::default()
        })
        .to_jwt()
        .unwrap()
}

fn tone(index: usize) -> [i16; FRAME] {
    std::array::from_fn(|n| {
        (12000.0
            * (std::f64::consts::TAU * 730.0 * ((index * FRAME + n) as f64) / RATE as f64).sin())
            as i16
    })
}

fn processors(
    server: &Server,
    turns: &'static [&'static str],
) -> Result<(tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>)> {
    let tts = UnixListener::bind(server.1.join("tts"))?;
    let stt = UnixListener::bind(server.1.join("stt"))?;
    let synth = tokio::spawn(async move {
        let (mut socket, _) = tts.accept().await.unwrap();
        let mut text = vec![0; socket.read_u32().await.unwrap() as usize];
        socket.read_exact(&mut text).await.unwrap();
        assert_eq!(text, INTRODUCTION.as_bytes());
        let pcm: Vec<u8> = (0..480).flat_map(tone).flat_map(i16::to_le_bytes).collect();
        socket.write_u32(pcm.len() as u32).await.unwrap();
        socket.write_all(&pcm).await.unwrap();
    });
    let recognition = tokio::spawn(async move {
        for text in turns {
            let (mut socket, _) = stt.accept().await.unwrap();
            let mut data = vec![0; socket.read_u32().await.unwrap() as usize];
            socket.read_exact(&mut data).await.unwrap();
            assert!(data.len() > FRAME * 2 * 20);
            socket.write_u32(text.len() as u32).await.unwrap();
            socket.write_all(text.as_bytes()).await.unwrap();
        }
    });
    Ok((synth, recognition))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires OE_LIVEKIT_SERVER and isolated loopback"]
async fn synthetic_room() -> Result<()> {
    let secret = Uuid::new_v4().simple().to_string();
    let server = room(&secret).await?;
    let room_name = Uuid::new_v4().to_string();
    let peer_token = jwt(&secret, &room_name, "colleague", true, true);
    let (peer, mut events) = Room::connect(URL, &peer_token, RoomOptions::default()).await?;
    let (source, track, opts) = microphone();
    peer.local_participant().publish_track(track, opts).await?;
    let (synth, recognition) = processors(&server, &["Test turn", "Next turn", "Final turn"])?;
    let principal = Uuid::new_v4();
    let identity = format!("oe-{principal}");
    let mut grant = Admission {
        endpoint: URL.into(),
        room: room_name.clone(),
        principal,
        seconds: 70,
        listen: true,
        speak: true,
        present: false,
        recognize: Some(server.1.join("stt")),
        synthesize: Some(server.1.join("tts")),
        promise: None,
        token: jwt(&secret, &room_name, &identity, true, true),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (worker, media) = transport::connect(&mut grant).await?;
    let worker = Arc::new(worker);
    let handle = worker.clone();
    let session = tokio::spawn(async move {
        transport::connected(
            &handle,
            media,
            grant,
            tokio::sync::oneshot::channel().1,
            move |event| {
                tx.send(event)?;
                Ok(())
            },
        )
        .await
    });
    let result = timeout(Duration::from_secs(65), async {
        ensure!(
            matches!(rx.recv().await, Some(Event::Joined)),
            "worker did not join"
        );
        let mut audio = loop {
            if let Some(RoomEvent::TrackSubscribed {
                track: RemoteTrack::Audio(track),
                participant,
                ..
            }) = events.recv().await
            {
                ensure!(
                    participant.identity().to_string() == identity,
                    "unexpected publisher"
                );
                break NativeAudioStream::new(track.rtc_track(), RATE as i32, 1);
            }
        };
        ensure!(
            matches!(rx.recv().await, Some(Event::Started)),
            "no speech after quiet gap"
        );
        let mut voiced = 0;
        while voiced < 15 {
            let frame = audio.next().await.context("speech ended unexpectedly")?;
            if frame.data.iter().any(|v| v.unsigned_abs() > 750) {
                voiced += 1;
            }
        }
        for i in 0..130 {
            send(&source, &if i < 65 { tone(i) } else { [0; FRAME] }).await?;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        ensure!(
            matches!(rx.recv().await, Some(Event::Heard)),
            "no incoming voice"
        );
        ensure!(
            matches!(rx.recv().await, Some(Event::Interrupted)),
            "speech was not interrupted"
        );
        ensure!(
            matches!(rx.recv().await,Some(Event::Transcript{text,participant_sid:Some(sid),overlap:false}) if text=="Test turn" && sid.starts_with("PA_")),
            "no recognition"
        );
        worker
            .simulate_scenario(livekit::SimulateScenario::SignalReconnect)
            .await
            .map_err(|_| anyhow::anyhow!("signal interruption failed"))?;
        ensure!(
            matches!(rx.recv().await, Some(Event::Reconnecting)),
            "worker did not suspend audio"
        );
        ensure!(
            matches!(rx.recv().await, Some(Event::Reconnected)),
            "worker did not reconnect"
        );
        ensure!(
            timeout(Duration::from_millis(650), rx.recv())
                .await
                .is_err(),
            "replayed speech"
        );
        for i in 0..130 {
            send(&source, &if i < 65 { tone(i) } else { [0; FRAME] }).await?;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        ensure!(
            matches!(rx.recv().await,Some(Event::Transcript{text,..}) if text=="Next turn"),
            "did not resume listening after reconnect"
        );
        println!("PASS: introduction interrupted, reconnect and second turn without replay");
        // Keep sending actual silent frames past the 40-second join token.
        // The visit is still authorized; neither silence nor token expiry
        // should produce a transcript, reintroduce the worker or end the room.
        let mut pace = tokio::time::interval(Duration::from_millis(10));
        pace.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        for _ in 0..4000 {
            pace.tick().await;
            send(&source, &[0; FRAME]).await?;
            ensure!(
                rx.is_empty() && !rx.is_closed(),
                "unexpected activity during silence"
            );
        }
        for i in 0..130 {
            pace.tick().await;
            send(&source, &if i < 65 { tone(i) } else { [0; FRAME] }).await?;
        }
        ensure!(
            matches!(rx.recv().await,Some(Event::Transcript{text,..}) if text=="Final turn"),
            "worker did not hear the final turn"
        );
        println!("PASS: 40 seconds of silence, then a third turn in the same room");
        Ok::<(), anyhow::Error>(())
    })
    .await;
    if session.is_finished() {
        session.await??;
        anyhow::bail!("worker left early");
    }
    worker.close().await?;
    timeout(Duration::from_secs(3), session).await???;
    peer.close().await?;
    result??;
    synth.await?;
    recognition.await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires OE_LIVEKIT_SERVER and isolated loopback"]
async fn withdrawn_permission() -> Result<()> {
    let secret = Uuid::new_v4().simple().to_string();
    let _server = room(&secret).await?;
    let name = Uuid::new_v4().to_string();
    let principal = Uuid::new_v4();
    let identity = format!("oe-{principal}");
    let mut grant = Admission {
        endpoint: URL.into(),
        room: name.clone(),
        principal,
        seconds: 30,
        listen: true,
        speak: false,
        present: false,
        recognize: None,
        synthesize: None,
        promise: None,
        token: jwt(&secret, &name, &identity, true, false),
    };
    let (worker, events) = transport::connect(&mut grant).await?;
    let manager = AccessToken::with_api_key("localfixture", &secret)
        .with_ttl(Duration::from_secs(20))
        .with_grants(VideoGrants {
            room_admin: true,
            room: name.clone(),
            ..Default::default()
        })
        .to_jwt()?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()?;
    // Delay polling the SDK queue until the server has changed the current
    // state twice. Looking only at the latest participant misses the loss.
    for listen in [false, true] {
        client
            .post("http://127.0.0.1:17880/twirp/livekit.RoomService/UpdateParticipant")
            .bearer_auth(&manager)
            .json(&serde_json::json!({
                "room":name,"identity":identity,
                "permission":{"canSubscribe":listen,"canPublish":false,"canPublishData":false}
            }))
            .send()
            .await?
            .error_for_status()?;
        timeout(Duration::from_secs(3), async {
            while !worker
                .local_participant()
                .permission()
                .is_some_and(|p| p.can_subscribe == listen)
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .context("room permission did not change")?;
    }
    let mut joined = false;
    let visit = transport::connected(
        &worker,
        events,
        grant,
        tokio::sync::oneshot::channel().1,
        |event| {
            ensure!(matches!(event, Event::Joined), "unexpected media activity");
            joined = true;
            Ok(())
        },
    );
    let result = timeout(Duration::from_secs(3), visit).await;
    worker.close().await?;
    let error = result.context("ignored a queued withdrawal")?.unwrap_err();
    ensure!(
        joined && error.to_string() == "unexpected room permissions",
        "visit did not stop on the queued permission change"
    );
    println!("PASS: a transient server withdrawal cannot be erased by restoring access");
    Ok(())
}

fn controller(server: &Server, secret: &str, scenario: Option<&str>) -> Result<Child> {
    let script = std::env::var("OE_MEETING_FIXTURE_SCRIPT")?;
    let media = std::env::var("OE_MEETING_MEDIA")?;
    let file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(server.1.join("host.json"))?;
    serde_json::to_writer(
        file,
        &serde_json::json!({
            "origin":URL, "media":media, "api_key":"localfixture","api_secret":secret,
            "recognize":server.1.join("stt"),"synthesize":server.1.join("tts")
        }),
    )?;
    Ok(Command::new("python3")
        .args(["-B", "-u", &script])
        .arg(&server.1)
        .args(scenario)
        .stdin(Stdio::null())
        .spawn()?)
}

// The second participant witnesses media and departure independently of
// the control process. Only the actual host can mint the worker's admission.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an isolated fixture database, Core, LiveKit and the media binary"]
async fn supervised_room() -> Result<()> {
    let secret = Uuid::new_v4().simple().to_string();
    let server = room(&secret).await?;
    let peer_token = jwt(&secret, "planning", "colleague", true, true);
    let (peer, mut events) = Room::connect(URL, &peer_token, RoomOptions::default()).await?;
    let (source, track, opts) = microphone();
    peer.local_participant().publish_track(track, opts).await?;
    let (synth, recognition) = processors(&server, &["Test turn"])?;
    let mut controller = controller(&server, &secret, None)?;
    let result=timeout(Duration::from_secs(60), async {
        let (identity,mut audio)=loop {
            tokio::select! {
                event=events.recv()=>match event.context("peer left")? {
                    RoomEvent::TrackSubscribed{track:RemoteTrack::Audio(track),participant,..}=>{
                        let identity=std::fs::read_to_string(server.1.join("participant"))?;
                        ensure!(participant.identity().to_string()==identity,"wrong worker in room");
                        break (identity,NativeAudioStream::new(track.rtc_track(),RATE as i32,1));
                    }
                    RoomEvent::ParticipantDisconnected(_)=>anyhow::bail!("worker left before audio"),
                    _=>{}
                },
                _=tokio::time::sleep(Duration::from_millis(100))=>{
                    ensure!(controller.try_wait()?.is_none(),"controller failed before publication");
                }
            }
        };
        let mut voiced=0;
        while voiced<15 {
            let frame = audio.next().await.context("speech ended unexpectedly")?;
            if frame.data.iter().any(|v| v.unsigned_abs() > 750) { voiced+=1; }
        }
        println!("PASS: peer received the approved worker's microphone track");
        for i in 0..130 {
            send(&source, &if i < 65 { tone(i) } else { [0; FRAME] }).await?;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        synth.await?;
        recognition.await?;
        let withdrawn=server.1.join("withdrawn");
        timeout(Duration::from_secs(6),async {
            loop {
                match events.recv().await.context("peer left before withdrawal")? {
                    RoomEvent::ParticipantDisconnected(p) if p.identity().to_string()==identity=>{
                        ensure!(withdrawn.exists(),"worker disconnected before revocation");
                        ensure!(peer.remote_participants().is_empty(),"worker still in room");
                        break;
                    }
                    RoomEvent::Disconnected{..}=>anyhow::bail!("peer lost the room"),
                    _=>{}
                }
            }
            Ok::<_,anyhow::Error>(())
        }).await.context("no participant departure after owner revocation")??;
        println!("PASS: peer observed the same worker disconnect after owner revocation");
        loop {
            if let Some(status)=controller.try_wait()?{
                ensure!(status.success(),"controller checks did not finish");
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<_,anyhow::Error>(())
    }).await;
    let _ = controller.kill();
    let _ = controller.wait();
    peer.close().await?;
    result?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a fresh isolated company, LiveKit, media binary and OE_MEETING_CASE"]
async fn promise_room() -> Result<()> {
    let scenario = std::env::var("OE_MEETING_CASE")?;
    ensure!(
        matches!(
            scenario.as_str(),
            "submitted" | "interrupted" | "changed" | "wrong"
        ),
        "unknown fixture"
    );
    let secret = Uuid::new_v4().simple().to_string();
    let server = room(&secret).await?;
    let (peer, mut events) = Room::connect(
        URL,
        &jwt(&secret, "planning", "colleague", true, true),
        RoomOptions::default(),
    )
    .await?;
    let tts = UnixListener::bind(server.1.join("tts"))?;
    let synth = tokio::spawn(async move {
        for (phrase, frames) in [(INTRODUCTION, 70), (crate::FOLLOW_UP, 350)] {
            let (mut socket, _) = tts.accept().await?;
            let size = socket.read_u32().await? as usize;
            ensure!(size == phrase.len(), "unexpected synthesis request");
            let mut text = vec![0; size];
            socket.read_exact(&mut text).await?;
            ensure!(text == phrase.as_bytes(), "wrong reviewed phrase");
            let pcm: Vec<u8> = (0..frames)
                .flat_map(tone)
                .flat_map(i16::to_le_bytes)
                .collect();
            socket.write_u32(pcm.len() as u32).await?;
            socket.write_all(&pcm).await?;
        }
        Ok::<_, anyhow::Error>(())
    });
    let mut child = controller(&server, &secret, Some(&scenario))?;
    let result = timeout(
        Duration::from_secs(65),
        witness(&mut child, &server, &peer, &mut events, &secret, &scenario),
    )
    .await;
    let _ = child.kill();
    let _ = child.wait();
    let _ = peer.close().await;
    result??;
    if scenario == "wrong" {
        ensure!(
            !synth.is_finished(),
            "wrong audience reached speech processor"
        );
        synth.abort();
    } else {
        synth.await??;
    }
    Ok(())
}

async fn witness(
    child: &mut Child,
    server: &Server,
    peer: &Room,
    events: &mut mpsc::UnboundedReceiver<RoomEvent>,
    secret: &str,
    scenario: &str,
) -> Result<()> {
    let mut audio = loop {
        tokio::select! {
            event=events.recv()=> if let RoomEvent::TrackSubscribed {
                track:RemoteTrack::Audio(track),participant,..
            } = event.context("lost witness")? {
                    ensure!(scenario!="wrong","unapproved peer received audio");
                    ensure!(participant.identity().to_string()==std::fs::read_to_string(server.1.join("participant"))?,"wrong worker");
                    break NativeAudioStream::new(track.rtc_track(),RATE as i32,1);
            },
            _=tokio::time::sleep(Duration::from_millis(100))=>{
                if let Some(status)=child.try_wait()? {
                    ensure!(scenario=="wrong" && status.success(),"visit ended before publication");
                    return Ok(());
                }
            }
        }
    };
    let mut voice = 0;
    let mut quiet = 0;
    let mut following = false;
    // Observe the gap and a second utterance, not merely an introduction.
    while !following || voice < 15 {
        let frame = audio.next().await.context("no follow-up audio")?;
        if frame.data.iter().any(|v| v.unsigned_abs() > 750) {
            voice += 1;
            quiet = 0;
        } else if !following && voice > 20 {
            quiet += 1;
            if quiet >= 20 {
                following = true;
                voice = 0;
            }
        }
    }
    println!("PASS: intended peer heard the introduction, quiet gap and follow-up frames");
    let mut late = None;
    if scenario == "interrupted" {
        peer.close().await?;
    } else if scenario == "changed" {
        late = Some(
            Room::connect(
                URL,
                &jwt(secret, "planning", "late-attendee", true, false),
                RoomOptions::default(),
            )
            .await?,
        );
    }
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "controller checks failed");
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if let Some((room, mut late_events)) = late {
        room.close().await?;
        while let Ok(event) = late_events.try_recv() {
            ensure!(
                !matches!(event, RoomEvent::TrackSubscribed { .. }),
                "late attendee gained a subscription"
            );
        }
        println!("PASS: changed audience stopped playback; late attendee received no track");
    }
    Ok(())
}
