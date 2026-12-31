use super::{Admission, Event, FRAME, RATE, audio};
use anyhow::{Result, ensure};
use futures_util::StreamExt;
use livekit::{
    participant::ParticipantTrackPermission,
    prelude::*,
    webrtc::{
        audio_source::native::NativeAudioSource,
        audio_stream::native::NativeAudioStream,
        prelude::{AudioFrame, AudioSourceOptions, RtcAudioSource},
    },
};
use std::{collections::HashMap, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    task::{AbortHandle, Id, JoinSet},
    time::{Instant, MissedTickBehavior, interval, sleep_until, timeout},
};
use zeroize::Zeroize;

type Frame = (TrackSid, Id, Vec<i16>);

struct Input {
    readers: JoinSet<Result<TrackSid>>,
    tracks: HashMap<TrackSid, (AbortHandle, audio::Turn)>,
    tx: mpsc::Sender<Frame>,
    rx: mpsc::Receiver<Frame>,
}

impl Input {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel(32);
        Self {
            readers: JoinSet::new(),
            tracks: HashMap::new(),
            tx,
            rx,
        }
    }

    fn resume(&mut self, room: &Room) -> Result<()> {
        for peer in room.remote_participants().values() {
            for publication in peer.track_publications().values() {
                self.subscribe(publication)?;
            }
        }
        Ok(())
    }

    fn subscribe(&mut self, publication: &RemoteTrackPublication) -> Result<()> {
        if publication.kind() != TrackKind::Audio || publication.source() != TrackSource::Microphone
        {
            return Ok(());
        }
        let sid = publication.sid();
        if self.tracks.contains_key(&sid) {
            return Ok(());
        }
        // Resuming a room can retain a track without a second subscription event.
        let Some(RemoteTrack::Audio(track)) = publication.track() else {
            publication.set_subscribed(true);
            return Ok(());
        };
        ensure!(self.tracks.len() < 8, "too many speakers");
        let mut stream = NativeAudioStream::new(track.rtc_track(), RATE as i32, 1);
        let output = self.tx.clone();
        let key = sid.clone();
        let reader = self.readers.spawn(async move {
            let generation = tokio::task::id();
            while let Some(frame) = stream.next().await {
                ensure!(frame.data.len() == FRAME, "unexpected microphone frame");
                ensure!(
                    output
                        .try_send((key.clone(), generation, frame.data.to_vec()))
                        .is_ok(),
                    "microphone queue full"
                );
            }
            Ok(key)
        });
        self.tracks.insert(sid, (reader, audio::Turn::default()));
        Ok(())
    }
}

pub fn microphone() -> (NativeAudioSource, LocalTrack, TrackPublishOptions) {
    let source = NativeAudioSource::new(AudioSourceOptions::default(), RATE, 1, 20);
    let track =
        LocalAudioTrack::create_audio_track("voice", RtcAudioSource::Native(source.clone()));
    let options = TrackPublishOptions {
        source: TrackSource::Microphone,
        ..Default::default()
    };
    (source, LocalTrack::Audio(track), options)
}

pub async fn send(source: &NativeAudioSource, samples: &[i16]) -> Result<()> {
    ensure!(samples.len() == FRAME, "wrong frame length");
    source
        .capture_frame(&AudioFrame {
            data: samples.into(),
            sample_rate: RATE,
            num_channels: 1,
            samples_per_channel: FRAME as u32,
        })
        .await?;
    Ok(())
}

pub async fn visit(
    mut grant: Admission,
    emit: impl FnMut(Event) -> Result<()>,
    stop: impl Future<Output = ()>,
    release: oneshot::Receiver<()>,
) -> Result<()> {
    grant.validate()?;
    let deadline = Instant::now() + Duration::from_secs(grant.seconds);
    tokio::pin!(stop);
    let (room, events) = tokio::select! {
        biased;
        _=&mut stop=>return Ok(()),
        _=sleep_until(deadline)=>return Ok(()),
        result=connect(&mut grant)=>result?,
    };
    let result = tokio::select! {
        biased;
        _=&mut stop=>Ok(()),
        _=sleep_until(deadline)=>Ok(()),
        result=connected(&room, events, grant, release, emit)=>result,
    };
    // Drop all media work before signaling departure, even on revocation.
    timeout(Duration::from_secs(1), room.close()).await??;
    result
}

pub(super) async fn connect(
    grant: &mut Admission,
) -> Result<(Room, mpsc::UnboundedReceiver<RoomEvent>)> {
    let mut options = RoomOptions::default();
    options.auto_subscribe = false;
    options.join_retries = 0;
    let connection = Room::connect(&grant.endpoint, &grant.token, options).await;
    grant.token.zeroize();
    Ok(connection?)
}

fn validate_room(room: &Room, grant: &Admission) -> Result<()> {
    let local = room.local_participant();
    ensure!(
        room.name() == grant.room
            && local.identity().to_string() == format!("oe-{}", grant.principal),
        "room identity mismatch"
    );
    validate_permissions(local.permission().as_ref(), grant)
}

fn validate_permissions(
    permissions: Option<&livekit_protocol::ParticipantPermission>,
    grant: &Admission,
) -> Result<()> {
    let permissions = permissions.ok_or_else(|| anyhow::anyhow!("missing room permissions"))?;
    ensure!(
        permissions.can_publish == grant.speak
            && permissions.can_subscribe == grant.listen
            && !permissions.can_publish_data
            && !permissions.can_update_metadata
            && !permissions.can_subscribe_metrics
            && !permissions.can_manage_agent_session
            && !permissions.hidden
            && (!grant.speak
                || permissions.can_publish_sources
                    == [livekit_protocol::TrackSource::Microphone as i32]),
        "unexpected room permissions"
    );
    Ok(())
}

struct Audience {
    recipient: ParticipantIdentity,
    sid: ParticipantSid,
    room: RoomSid,
}

impl Audience {
    async fn pin(room: &Room, identity: &str) -> Result<Self> {
        let peers = room.remote_participants();
        ensure!(peers.len() == 1, "expected one participant");
        let peer = peers.values().next().unwrap();
        ensure!(peer.identity().as_str() == identity, "wrong participant");
        let audience = Self {
            recipient: peer.identity(),
            sid: peer.sid(),
            room: room.sid().await,
        };
        room.local_participant()
            .set_track_subscription_permissions(
                false,
                vec![ParticipantTrackPermission {
                    participant_identity: audience.recipient.clone(),
                    allow_all: true,
                    allowed_track_sids: vec![],
                }],
            )
            .await?;
        Ok(audience)
    }

    async fn verify(&self, room: &Room, grant: &Admission) -> Result<()> {
        validate_room(room, grant)?;
        let peers = room.remote_participants();
        ensure!(
            room.connection_state() == ConnectionState::Connected
                && room.sid().await == self.room
                && peers.len() == 1
                && peers
                    .get(&self.recipient)
                    .is_some_and(|p| p.sid() == self.sid),
            "meeting audience changed"
        );
        Ok(())
    }
}

pub(super) async fn connected(
    room: &Room,
    mut events: mpsc::UnboundedReceiver<RoomEvent>,
    grant: Admission,
    mut release: oneshot::Receiver<()>,
    mut emit: impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    validate_room(room, &grant)?;
    let audience = if let Some(promise) = &grant.promise {
        Some(Audience::pin(room, &promise.recipient).await?)
    } else {
        None
    };
    emit(Event::Joined)?;
    let mut follow_up = None;
    let outgoing = if let Some(path) = &grant.synthesize {
        let speech = audio::synthesize(path, false).await?;
        if let Some(target) = &audience {
            follow_up = Some(audio::synthesize(path, true).await?);
            target.verify(room, &grant).await?;
        }
        let (source, track, options) = microphone();
        room.local_participant()
            .publish_track(track, options)
            .await?;
        Some((source, speech))
    } else {
        None
    };
    let mut input = Input::new();
    if grant.listen {
        input.resume(room)?;
    }
    let mut processors = JoinSet::new();
    let mut clock = interval(Duration::from_millis(10));
    clock.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut quiet_since = Instant::now();
    let mut subscribed = false;
    let mut connected = true;
    let mut cursor = 0;
    let mut spent = false;
    let mut heard = false;
    let mut introduced = false;
    let mut requested = false;
    let mut released = false;
    loop {
        tokio::select! {
            // Process queued room changes before microphone frames, transcripts
            // or a speech deadline that became ready at the same time.
            biased;
            event=events.recv()=>match event {
                Some(RoomEvent::TrackPublished{publication,..} | RoomEvent::TrackSubscribed{publication,..})
                    if grant.listen && connected => input.subscribe(&publication)?,
                Some(RoomEvent::TrackUnsubscribed{publication,..})=>{
                    if let Some((reader,_))=input.tracks.remove(&publication.sid()){reader.abort();}
                }
                Some(RoomEvent::ParticipantPermissionChanged{participant: Participant::Local(_),permission})=>{
                    // A later update may have restored the original rights before the
                    // SDK delivered the withdrawal. Both snapshots must match.
                    validate_permissions(permission.as_ref(),&grant)?;
                    validate_room(room,&grant)?;
                }
                Some(RoomEvent::LocalTrackSubscribed{..})=>subscribed=true,
                Some(RoomEvent::ParticipantConnected(peer)) if audience.is_some()=>{
                    if audience.as_ref().is_some_and(|a|peer.sid()!=a.sid){break;}
                }
                Some(RoomEvent::ParticipantDisconnected(_) | RoomEvent::LocalTrackUnpublished{..}
                    | RoomEvent::ParticipantPermissionChanged {participant: Participant::Remote(_),..})
                    if audience.is_some()=>break,
                Some(RoomEvent::Reconnecting)=>{
                    connected=false;
                    spent=true;
                    if let Some((source,_))=&outgoing{source.clear_buffer();}
                    if audience.is_some(){break;}
                    // Drop queued audio, unfinished turns, results and the reader tasks.
                    input=Input::new();
                    processors=JoinSet::new();
                    emit(Event::Reconnecting)?;
                }
                Some(RoomEvent::Reconnected)=>{
                    validate_room(room,&grant)?;
                    connected=true;
                    if grant.listen { input.resume(room)?; }
                    emit(Event::Reconnected)?;
                }
                Some(RoomEvent::Disconnected{..})|None=>break,
                _=>{}
            },
            Some((sid,generation,data))=input.rx.recv(),if connected=>{
                let Some((reader,turn))=input.tracks.get_mut(&sid) else {continue};
                if reader.id()!=generation {continue}
                let (voice,clip)=turn.hear(&data,grant.recognize.is_some());
                if voice && grant.recognize.is_some() {
                    // Keep uncertainty on both clips, even after one microphone
                    // stops first or its recognizer finishes out of order.
                    let mut overlap=false;
                    for (other,(_,speaking)) in &mut input.tracks {
                        if *other!=sid && speaking.recording() {
                            speaking.mark_overlap();
                            overlap=true;
                        }
                    }
                    if overlap && let Some((_,turn))=input.tracks.get_mut(&sid) {
                        turn.mark_overlap();
                    }
                }
                if voice {
                    quiet_since=Instant::now();
                    if !heard {emit(Event::Heard)?;heard=true;}
                    if requested && !spent {
                        if let Some((source,_))=&outgoing{source.clear_buffer();}
                        break;
                    }
                    if cursor>0 && !spent {
                        spent=true;
                        if let Some((source,_))=&outgoing{source.clear_buffer();}
                        emit(Event::Interrupted)?;
                        if audience.is_some(){break;}
                    }
                }
                if let (Some(clip),Some(path))=(clip,grant.recognize.clone()){
                    if room.connection_state()!=ConnectionState::Connected {continue;}
                    validate_room(room,&grant)?;
                    ensure!(processors.len()<4,"speech processor busy");
                    let overlap=input.tracks.get_mut(&sid).is_none_or(|(_,turn)|turn.take_overlap());
                    let peers=room.remote_participants();
                    let mut sources=peers.values().filter(|peer|peer.track_publications().contains_key(&sid));
                    let participant_sid=sources.next().map(|peer|peer.sid().to_string())
                        .filter(|_|!overlap && sources.next().is_none());
                    processors.spawn(async move {
                        audio::recognize(&path,clip).await.map(|text|Event::Transcript{text,participant_sid,overlap})
                    });
                }
            },
            Some(result)=processors.join_next(),if !processors.is_empty()=>{
                if !connected || room.connection_state()!=ConnectionState::Connected {continue;}
                validate_room(room,&grant)?;
                emit(result??)?;
            },
            Some(result)=input.readers.join_next_with_id(),if !input.readers.is_empty()=>{
                match result {
                    Ok((generation,result))=>{
                        let sid=result?;
                        if input.tracks.get(&sid).is_some_and(|(reader,_)|reader.id()==generation){
                            input.tracks.remove(&sid);
                        }
                    }
                    Err(error) if error.is_cancelled()=>{},
                    Err(error)=>return Err(error.into()),
                }
            },
            result=&mut release,if requested && !released=>{
                result?;
                released=true;
            },
            _=clock.tick(),if connected && !spent && subscribed && grant.speak=>{
                if quiet_since.elapsed()<Duration::from_millis(500){continue}
                if room.connection_state()!=ConnectionState::Connected {continue;}
                if let Some(target)=&audience {
                    target.verify(room,&grant).await?;
                    if introduced && !requested {
                        requested=true;
                        emit(Event::PromiseReady{recipient:target.recipient.to_string(),
                            room_sid:target.room.to_string(),participant_sid:target.sid.to_string()})?;
                    }
                    if requested && !released {continue;}
                } else {
                    validate_room(room,&grant)?;
                }
                if let Some((source,intro))=&outgoing{
                    let speech=if introduced {
                        follow_up.as_ref().ok_or_else(||anyhow::anyhow!("missing promise audio"))?
                    } else {intro};
                    if cursor==0 && !introduced {emit(Event::Started)?;}
                    send(source,&speech[cursor..cursor+FRAME]).await?;
                    cursor+=FRAME;
                    if cursor==speech.len(){
                        if introduced {
                            spent=true;
                            emit(Event::PromiseSubmitted)?;
                        } else {
                            emit(Event::Finished)?;
                            spent=audience.is_none();
                            introduced=true;
                            cursor=0;
                            quiet_since=Instant::now();
                        }
                    }
                }
            },
        }
    }
    Ok(())
}
