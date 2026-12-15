use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use livekit::prelude::*;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use libwebrtc::video_frame::native::VideoFrameBufferExt;
use libwebrtc::video_frame::{BoxVideoFrame, VideoBuffer, VideoBufferType, VideoFormatType};

use crate::media::audio::{AudioPlaybackMixer, ChimeKind};
use crate::types::{sanitize_avatar_url, AppEvent, EventBus, RgbaImageData, RoomSnapshot, StreamInfo, VideoFrameStore};

const REPUBLISH_SUPPRESS_MS: u64 = 15_000;

#[derive(Debug, Clone, Default)]
struct ParticipantMeta {
    avatar_url: Option<String>,
    share_of: Option<String>,
}

fn parse_participant_meta(raw: &str) -> ParticipantMeta {
    let value: serde_json::Value = serde_json::from_str(raw).unwrap_or_default();
    let avatar_url = value
        .get("discord")
        .and_then(|d| d.get("avatarUrl"))
        .and_then(|v| v.as_str())
        .and_then(|s| sanitize_avatar_url(Some(s)));
    let share_of = value
        .get("shareOf")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    ParticipantMeta { avatar_url, share_of }
}

fn parse_rpg_version(room_metadata: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(room_metadata).ok()?;
    let rpg = value.get("rpg")?;
    if !rpg.is_object() {
        return None;
    }
    rpg.get("version").and_then(|v| v.as_u64())
}

fn participant_display_name(p: &RemoteParticipant) -> String {
    let name = p.name();
    if !name.trim().is_empty() {
        return name;
    }
    p.identity().as_str().to_owned()
}

fn frame_to_rgba(frame: &BoxVideoFrame) -> Option<RgbaImageData> {
    let w = frame.buffer.width() as i32;
    let h = frame.buffer.height() as i32;
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    let stride = (w as u32) * 4;
    let converted = match frame.buffer.buffer_type() {
        VideoBufferType::Native => frame
            .buffer
            .as_native()
            .map(|b| b.to_argb(VideoFormatType::ABGR, &mut rgba, stride, w, h)),
        VideoBufferType::I420 => frame
            .buffer
            .as_i420()
            .map(|b| b.to_argb(VideoFormatType::ABGR, &mut rgba, stride, w, h)),
        VideoBufferType::NV12 => frame
            .buffer
            .as_nv12()
            .map(|b| b.to_argb(VideoFormatType::ABGR, &mut rgba, stride, w, h)),
        VideoBufferType::I420A => frame
            .buffer
            .as_i420a()
            .map(|b| b.to_argb(VideoFormatType::ABGR, &mut rgba, stride, w, h)),
        VideoBufferType::I422 => frame
            .buffer
            .as_i422()
            .map(|b| b.to_argb(VideoFormatType::ABGR, &mut rgba, stride, w, h)),
        VideoBufferType::I444 => frame
            .buffer
            .as_i444()
            .map(|b| b.to_argb(VideoFormatType::ABGR, &mut rgba, stride, w, h)),
        VideoBufferType::I010 => frame
            .buffer
            .as_i010()
            .map(|b| b.to_argb(VideoFormatType::ABGR, &mut rgba, stride, w, h)),
        _ => None,
    };
    if converted.is_none() {
        let i420 = frame.buffer.to_i420();
        i420.to_argb(VideoFormatType::ABGR, &mut rgba, stride, w, h);
    }
    Some(RgbaImageData {
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

fn disconnect_message(reason: livekit::DisconnectReason) -> String {
    match reason {
        livekit::DisconnectReason::RoomDeleted => "A sala foi encerrada.".to_owned(),
        livekit::DisconnectReason::DuplicateIdentity => {
            "Sua conta entrou nesta sala em outro aparelho.".to_owned()
        }
        livekit::DisconnectReason::ParticipantRemoved => "Voce foi removido da sala.".to_owned(),
        _ => "A conexao com a sala caiu.".to_owned(),
    }
}

fn is_definitive_disconnect(reason: livekit::DisconnectReason) -> bool {
    matches!(
        reason,
        livekit::DisconnectReason::RoomDeleted
            | livekit::DisconnectReason::DuplicateIdentity
            | livekit::DisconnectReason::ParticipantRemoved
    )
}

#[derive(Clone)]
pub struct LiveKitRoomHandle {
    room: Arc<Room>,
    event_task: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
}

impl LiveKitRoomHandle {
    pub async fn disconnect(&self) {
        let _ = self.room.close().await;
        if let Some(task) = self.event_task.lock().unwrap().take() {
            task.abort();
        }
    }

    pub async fn announce_republish(&self) {
        let payload = b"1".to_vec();
        let _ = self
            .room
            .local_participant()
            .publish_data(DataPacket {
                payload,
                reliable: true,
                topic: Some("partilhartela.republicando".to_owned()),
                ..Default::default()
            })
            .await;
    }
}

pub struct LiveKitRoomConfig {
    pub url: String,
    pub token: String,
    pub code: String,
    pub local_identity: String,
    pub bus: EventBus,
    pub snapshot: Arc<Mutex<RoomSnapshot>>,
    pub frame_store: Arc<VideoFrameStore>,
    pub mixer: Arc<AudioPlaybackMixer>,
    pub on_migrate_to_p2p: Arc<dyn Fn(String) + Send + Sync>,
}

pub async fn connect_livekit(cfg: LiveKitRoomConfig) -> Result<LiveKitRoomHandle, String> {
    livekit::webrtc::enable_zero_playout_delay();

    let mut options = RoomOptions::default();
    options.auto_subscribe = true;
    let (room, mut events) = Room::connect(&cfg.url, &cfg.token, options)
        .await
        .map_err(|e| format!("Nao foi possivel conectar ao servidor de midia ({e})."))?;
    let room = Arc::new(room);

    {
        let mut snap = cfg.snapshot.lock().unwrap();
        snap.is_p2p = false;
        snap.connection = crate::types::ConnectionStatus::Connected;
        snap.rpg_version = parse_rpg_version(&room.metadata());
    }
    cfg.bus.send(AppEvent::RoomSnapshotUpdated);

    let state = Arc::new(LiveState {
        code: cfg.code.clone(),
        local_identity: cfg.local_identity.clone(),
        bus: cfg.bus.clone(),
        snapshot: cfg.snapshot.clone(),
        frame_store: cfg.frame_store.clone(),
        mixer: cfg.mixer.clone(),
        room: room.clone(),
        video_tasks: Mutex::new(HashMap::new()),
        audio_tasks: Mutex::new(HashMap::new()),
        audio_owners: Mutex::new(HashMap::new()),
        sharing_identities: Mutex::new(HashSet::new()),
        saw_initial_shares: AtomicBool::new(false),
        suppress_chimes_until: AtomicU64::new(0),
        on_migrate_to_p2p: cfg.on_migrate_to_p2p.clone(),
    });

    state.rebuild_snapshot().await;
    state.seed_existing_participants().await;

    let event_state = state.clone();
    let task = tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            event_state.handle_event(event).await;
        }
    });

    Ok(LiveKitRoomHandle {
        room,
        event_task: Arc::new(Mutex::new(Some(task))),
    })
}

struct LiveState {
    code: String,
    local_identity: String,
    bus: EventBus,
    snapshot: Arc<Mutex<RoomSnapshot>>,
    frame_store: Arc<VideoFrameStore>,
    mixer: Arc<AudioPlaybackMixer>,
    room: Arc<Room>,
    video_tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    audio_tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    audio_owners: Mutex<HashMap<String, String>>, // track_sid -> owner identity
    sharing_identities: Mutex<HashSet<String>>,
    saw_initial_shares: AtomicBool,
    suppress_chimes_until: AtomicU64,
    on_migrate_to_p2p: Arc<dyn Fn(String) + Send + Sync>,
}

impl LiveState {
    fn suppress_chimes_for(&self, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        // Store as epoch-like millis from a fixed base isn't needed; use a monotonic tick id.
        // Simpler: keep ms since process start in atomic by leaking Instant base via elapsed.
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let base = START.get_or_init(Instant::now);
        let now_ms = base.elapsed().as_millis() as u64;
        let until_ms = now_ms.saturating_add(ms);
        self.suppress_chimes_until.store(until_ms, Ordering::SeqCst);
        let _ = until;
    }

    fn chimes_suppressed(&self) -> bool {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let base = START.get_or_init(Instant::now);
        let now_ms = base.elapsed().as_millis() as u64;
        now_ms < self.suppress_chimes_until.load(Ordering::SeqCst)
    }

    fn maybe_chime_for_share_changes(&self, old: HashSet<String>, new: HashSet<String>) {
        if !self.saw_initial_shares.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.chimes_suppressed() {
            return;
        }
        let started = new.difference(&old).next().is_some();
        let stopped = old.difference(&new).next().is_some();
        if started {
            self.mixer.play_chime(ChimeKind::Start);
        } else if stopped {
            self.mixer.play_chime(ChimeKind::Stop);
        }
    }

    async fn seed_existing_participants(&self) {
        let mut to_unsub_audio: Vec<RemoteTrackPublication> = Vec::new();
        let mut to_unsub_video: Vec<RemoteTrackPublication> = Vec::new();
        let mut initial_shares = HashSet::new();
        for participant in self.room.remote_participants().values() {
            let meta = parse_participant_meta(&participant.metadata());
            for (sid, remote_pub) in participant.track_publications() {
                if remote_pub.source() == TrackSource::Screenshare {
                    let is_own = meta.share_of.as_deref() == Some(self.local_identity.as_str());
                    if is_own {
                        let _ = sid;
                    } else {
                        initial_shares.insert(participant.identity().as_str().to_owned());
                        if self.snapshot.lock().unwrap().rpg_version.is_some() {
                            to_unsub_video.push(remote_pub.clone());
                        }
                    }
                }
                if remote_pub.source() == TrackSource::ScreenshareAudio
                    && meta.share_of.as_deref() == Some(self.local_identity.as_str())
                {
                    to_unsub_audio.push(remote_pub.clone());
                }
                if remote_pub.is_subscribed() {
                    if let Some(track) = remote_pub.track() {
                        self.attach_track(participant.identity().as_str(), &meta, remote_pub.clone(), track);
                    }
                }
            }
        }
        for pub_ in to_unsub_audio {
            pub_.set_subscribed(false);
        }
        for pub_ in to_unsub_video {
            pub_.set_subscribed(false);
        }
        {
            let mut shares = self.sharing_identities.lock().unwrap();
            *shares = initial_shares;
        }
        // mark initial seen so first real change can chime
        self.saw_initial_shares.store(true, Ordering::SeqCst);
        self.rebuild_snapshot().await;
    }

    fn attach_track(&self, participant_identity: &str, meta: &ParticipantMeta, publication: RemoteTrackPublication, track: RemoteTrack) {
        let is_own_share = meta.share_of.as_deref() == Some(self.local_identity.as_str());
        match track {
            RemoteTrack::Video(video) => {
                if is_own_share {
                    // Own share: never subscribe/show.
                    publication.set_subscribed(false);
                    return;
                }
                let stream_id = format!("{participant_identity}:screen");
                let frame_store = self.frame_store.clone();
                let bus = self.bus.clone();
                let snapshot = self.snapshot.clone();
                let stream_id_for_task = stream_id.clone();
                let mut video_stream = NativeVideoStream::new(video.rtc_track());
                let task = tokio::spawn(async move {
                    while let Some(frame) = video_stream.next().await {
                        if let Some(rgba) = frame_to_rgba(&frame) {
                            frame_store.push_frame(&stream_id_for_task, rgba);
                            bus.send(AppEvent::RoomSnapshotUpdated);
                        }
                    }
                    frame_store.remove_stream(&stream_id_for_task);
                    let _ = snapshot;
                    bus.send(AppEvent::RoomSnapshotUpdated);
                });
                if let Some(old) = self.video_tasks.lock().unwrap().insert(stream_id, task) {
                    old.abort();
                }
            }
            RemoteTrack::Audio(audio) => {
                if is_own_share {
                    publication.set_subscribed(false);
                    return;
                }
                let owner = participant_identity.to_owned();
                let sid = publication.sid().as_str().to_owned();
                let handle = self.mixer.add_stream(&owner);
                let mut audio_stream = NativeAudioStream::new(audio.rtc_track(), 48_000, 2);
                let task = tokio::spawn(async move {
                    while let Some(frame) = audio_stream.next().await {
                        handle.push_pcm_i16(&frame.data);
                    }
                });
                self.audio_owners.lock().unwrap().insert(sid.clone(), owner);
                if let Some(old) = self.audio_tasks.lock().unwrap().insert(sid, task) {
                    old.abort();
                }
            }
            _ => {}
        }
    }

    fn detach_track(&self, participant_identity: &str, publication: &RemoteTrackPublication, track: Option<RemoteTrack>) {
        match publication.source() {
            TrackSource::Screenshare => {
                let stream_id = format!("{participant_identity}:screen");
                if let Some(task) = self.video_tasks.lock().unwrap().remove(&stream_id) {
                    task.abort();
                }
                self.frame_store.remove_stream(&stream_id);
            }
            TrackSource::ScreenshareAudio => {
                let sid = publication.sid().as_str().to_owned();
                if let Some(task) = self.audio_tasks.lock().unwrap().remove(&sid) {
                    task.abort();
                }
                if let Some(owner) = self.audio_owners.lock().unwrap().remove(&sid) {
                    // Only remove if no other audio tasks remain for owner.
                    let still_has = self.audio_owners.lock().unwrap().values().any(|o| o == &owner);
                    if !still_has {
                        self.mixer.remove_stream(&owner);
                    }
                }
            }
            _ => {
                let _ = track;
            }
        }
    }

    async fn rebuild_snapshot(&self) {
        let mut members = Vec::new();
        let mut streams = Vec::new();
        let mut sharing_now = HashSet::new();

        let local = self.room.local_participant();
        members.push(crate::types::Member {
            identity: self.local_identity.clone(),
            name: {
                let n = local.name();
                if n.trim().is_empty() { self.local_identity.clone() } else { n }
            },
            avatar_url: parse_participant_meta(&local.metadata()).avatar_url,
            is_local: true,
            sharing: false, // local sharing is represented by native share state; keep false here
        });

        for participant in self.room.remote_participants().values() {
            let meta = parse_participant_meta(&participant.metadata());
            let identity = participant.identity().as_str().to_owned();
            let is_own_share = meta.share_of.as_deref() == Some(self.local_identity.as_str());
            let mut sharing = false;
            for (_sid, remote_pub) in participant.track_publications() {
                if remote_pub.source() == TrackSource::Screenshare {
                    if is_own_share {
                        remote_pub.set_subscribed(false);
                    } else {
                        sharing = true;
                    }
                }
                if remote_pub.source() == TrackSource::ScreenshareAudio && is_own_share {
                    remote_pub.set_subscribed(false);
                }
            }
            if sharing { sharing_now.insert(identity.clone()); }
            if let Some(url) = meta.avatar_url.clone() {
                let bus = self.bus.clone();
                let url2 = url.clone();
                tokio::spawn(async move {
                    let result = crate::api::fetch_avatar_rgba(&url2).await;
                    bus.send(AppEvent::AvatarLoaded { url: url2, result });
                });
            }
            members.push(crate::types::Member {
                identity: identity.clone(),
                name: participant_display_name(participant),
                avatar_url: meta.avatar_url.clone(),
                is_local: false,
                sharing,
            });
            if sharing {
                streams.push(StreamInfo { id: format!("{identity}:screen"), identity: identity.clone(), name: participant_display_name(participant), avatar_url: meta.avatar_url, own: false });
            }
        }

        let old_shares = self.sharing_identities.lock().unwrap().clone();
        self.maybe_chime_for_share_changes(old_shares, sharing_now.clone());
        *self.sharing_identities.lock().unwrap() = sharing_now;

        let rpg_version = parse_rpg_version(&self.room.metadata());
        let mut snap = self.snapshot.lock().unwrap();
        snap.members = members;
        snap.streams = streams;
        snap.rpg_version = rpg_version;
        snap.connection = crate::types::ConnectionStatus::Connected;
        snap.is_p2p = false;
        self.bus.send(AppEvent::RoomSnapshotUpdated);
    }

    async fn handle_event(&self, event: RoomEvent) {
        match event {
            RoomEvent::TrackSubscribed { track, publication, participant } => {
                let meta = parse_participant_meta(&participant.metadata());
                self.attach_track(participant.identity().as_str(), &meta, publication, track);
                self.rebuild_snapshot().await;
            }
            RoomEvent::TrackUnsubscribed { track, publication, participant } => {
                self.detach_track(participant.identity().as_str(), &publication, Some(track));
                self.rebuild_snapshot().await;
            }
            RoomEvent::TrackPublished { publication, participant } => {
                let meta = parse_participant_meta(&participant.metadata());
                let is_own = meta.share_of.as_deref() == Some(self.local_identity.as_str());
                if is_own && publication.source() == TrackSource::ScreenshareAudio {
                    publication.set_subscribed(false);
                }
                if is_own && publication.source() == TrackSource::Screenshare {
                    // own screen should not be shown; no-op
                }
                if !is_own && publication.source() == TrackSource::Screenshare {
                    let rpg_on = self.snapshot.lock().unwrap().rpg_version.is_some();
                    if rpg_on {
                        publication.set_subscribed(false);
                    }
                }
                self.rebuild_snapshot().await;
            }
            RoomEvent::ParticipantDisconnected(participant) => {
                let identity = participant.identity().as_str().to_owned();
                // cleanup any lingering tasks for identity
                let stream_id = format!("{identity}:screen");
                if let Some(task) = self.video_tasks.lock().unwrap().remove(&stream_id) {
                    task.abort();
                }
                self.frame_store.remove_stream(&stream_id);
                // remove audio tasks owned by identity
                let sids: Vec<String> = self
                    .audio_owners
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, owner)| *owner == &identity)
                    .map(|(sid, _)| sid.clone())
                    .collect();
                for sid in sids {
                    if let Some(task) = self.audio_tasks.lock().unwrap().remove(&sid) {
                        task.abort();
                    }
                    self.audio_owners.lock().unwrap().remove(&sid);
                }
                self.mixer.remove_stream(&identity);
                self.rebuild_snapshot().await;
            }
            RoomEvent::DataReceived { payload, topic, .. } => {
                if topic.as_deref() == Some("partilhartela.republicando") {
                    let _ = payload;
                    self.suppress_chimes_for(REPUBLISH_SUPPRESS_MS);
                }
            }
            RoomEvent::RoomMetadataChanged { old_metadata: _, metadata } => {
                let rpg_now = parse_rpg_version(&metadata).is_some();
                // toggle subscriptions for remote screenshare tracks
                for participant in self.room.remote_participants().values() {
                    let meta = parse_participant_meta(&participant.metadata());
                    if meta.share_of.as_deref() == Some(self.local_identity.as_str()) {
                        continue;
                    }
                    for (_sid, remote_pub) in participant.track_publications() {
                        if remote_pub.source() == TrackSource::Screenshare {
                            remote_pub.set_subscribed(!rpg_now);
                            if rpg_now {
                                let stream_id = format!("{}:screen", participant.identity().as_str());
                                if let Some(task) = self.video_tasks.lock().unwrap().remove(&stream_id) {
                                    task.abort();
                                }
                                self.frame_store.remove_stream(&stream_id);
                            }
                        }
                    }
                }
                self.rebuild_snapshot().await;
            }
            RoomEvent::Disconnected { reason } => {
                let msg = disconnect_message(reason);
                {
                    let mut snap = self.snapshot.lock().unwrap();
                    snap.connection = crate::types::ConnectionStatus::Disconnected;
                }
                self.bus.send(AppEvent::RoomDisconnected {
                    code: self.code.clone(),
                    message: msg,
                });
                if !is_definitive_disconnect(reason) {
                    (self.on_migrate_to_p2p)(self.code.clone());
                }
            }
            RoomEvent::ConnectionStateChanged(state) => {
                let mut snap = self.snapshot.lock().unwrap();
                snap.connection = match state {
                    ConnectionState::Connected => crate::types::ConnectionStatus::Connected,
                    ConnectionState::Reconnecting => crate::types::ConnectionStatus::Reconnecting,
                    ConnectionState::Disconnected => crate::types::ConnectionStatus::Disconnected,
                    _ => crate::types::ConnectionStatus::Connecting,
                };
                drop(snap);
                self.bus.send(AppEvent::RoomSnapshotUpdated);
            }
            _ => {
                // keep snapshot reasonably fresh
                self.rebuild_snapshot().await;
            }
        }
    }
}

