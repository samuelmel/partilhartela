use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomMode {
    LiveKit,
    P2p,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Screen,
    Window,
}

#[derive(Debug, Clone)]
pub struct CaptureSourceItem {
    pub id: String,
    pub kind: SourceKind,
    pub title: String,
    pub thumbnail: Option<RgbaImageData>,
    pub pid: Option<u32>,
    pub minimized: bool,
}

#[derive(Debug, Clone)]
pub struct RgbaImageData {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioProcess {
    pub pid: u32,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityKey {
    P720Fps30,
    P1080Fps30,
    P1080Fps60,
}

#[derive(Debug, Clone, Copy)]
pub struct QualityPreset {
    pub key: QualityKey,
    pub label: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u64,
}

pub const QUALITIES: [QualityPreset; 3] = [
    QualityPreset {
        key: QualityKey::P720Fps30,
        label: "720p 30fps",
        width: 1280,
        height: 720,
        fps: 30,
        bitrate: 4_000_000,
    },
    QualityPreset {
        key: QualityKey::P1080Fps30,
        label: "1080p 30fps",
        width: 1920,
        height: 1080,
        fps: 30,
        bitrate: 8_000_000,
    },
    QualityPreset {
        key: QualityKey::P1080Fps60,
        label: "1080p 60fps",
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate: 12_000_000,
    },
];

impl QualityKey {
    pub fn preset(self) -> QualityPreset {
        QUALITIES
            .into_iter()
            .find(|q| q.key == self)
            .unwrap_or(QUALITIES[1])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioMode {
    None,
    System,
    Application,
    SystemExcluding,
}

impl AudioMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Sem som",
            Self::System => "Som do sistema",
            Self::Application => "Som de um aplicativo",
            Self::SystemExcluding => "Sistema, menos um aplicativo",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordUser {
    pub id: String,
    pub name: String,
    pub avatar_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordSession {
    pub session_token: String,
    pub user: DiscordUser,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum IceUrls {
    One(String),
    Many(Vec<String>),
}

impl IceUrls {
    pub fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(s) => vec![s],
            Self::Many(v) => v,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct P2pIceServer {
    pub urls: IceUrls,
    pub username: Option<String>,
    pub credential: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct P2pConfig {
    pub signal_url: String,
    pub ticket: String,
    #[serde(default)]
    pub ice_servers: Vec<P2pIceServer>,
    #[serde(default = "default_p2p_bitrate")]
    pub max_bitrate: u64,
    #[serde(default = "default_p2p_viewers")]
    pub max_viewers: usize,
}

fn default_p2p_bitrate() -> u64 {
    2_500_000
}

fn default_p2p_viewers() -> usize {
    8
}

#[derive(Debug, Clone)]
pub struct RoomGrant {
    pub code: String,
    pub room_name: String,
    pub identity: String,
    pub token: Option<String>,
    pub livekit_url: Option<String>,
    pub host_key: Option<String>,
    pub mode: RoomMode,
    pub p2p: Option<P2pConfig>,
}

#[derive(Debug, Clone)]
pub struct Member {
    pub identity: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub is_local: bool,
    pub sharing: bool,
}

#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub id: String,
    pub identity: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub own: bool,
}

#[derive(Debug, Clone)]
pub struct RoomSnapshot {
    pub members: Vec<Member>,
    pub streams: Vec<StreamInfo>,
    pub active_audio_identities: Vec<String>,
    pub issues: Vec<String>,
    pub rpg_version: Option<u64>,
    pub connection: ConnectionStatus,
    pub p2p_max_viewers: usize,
    pub is_p2p: bool,
}

impl Default for RoomSnapshot {
    fn default() -> Self {
        Self {
            members: Vec::new(),
            streams: Vec::new(),
            active_audio_identities: Vec::new(),
            issues: Vec::new(),
            rpg_version: None,
            connection: ConnectionStatus::Connecting,
            p2p_max_viewers: 8,
            is_p2p: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareStateKind {
    Idle,
    Starting,
    Live,
    Stopped,
    Error,
}

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    pub notes: String,
}

#[derive(Debug, Clone)]
pub struct ViewerSlotBuffer {
    pub frame: Option<RgbaImageData>,
    pub seq: u64,
}

/// Armazena o último quadro decodificado por `stream.id` para a UI enviar para textura `egui`.
#[derive(Default)]
pub struct VideoFrameStore {
    pub frames: Mutex<HashMap<String, ViewerSlotBuffer>>,
}

impl VideoFrameStore {
    pub fn push_frame(&self, stream_id: &str, frame: RgbaImageData) {
        let mut guard = self.frames.lock().unwrap();
        let entry = guard.entry(stream_id.to_owned()).or_insert(ViewerSlotBuffer {
            frame: None,
            seq: 0,
        });
        entry.frame = Some(frame);
        entry.seq = entry.seq.wrapping_add(1);
    }

    pub fn remove_stream(&self, stream_id: &str) {
        self.frames.lock().unwrap().remove(stream_id);
    }

    pub fn clear(&self) {
        self.frames.lock().unwrap().clear();
    }
}

/// Eventos assíncronos entregues à thread da UI (`eframe`).
#[derive(Debug)]
pub enum AppEvent {
    DeepLinkJoin(String),
    UpdateAvailable(UpdateInfo),
    UpdateProgress(Option<u8>),
    UpdateError(String),
    UpdateReadyToInstall(std::path::PathBuf),
    DiscordStartupDone(Option<DiscordSession>),
    DiscordLoginDone(Result<DiscordSession, String>),
    DiscordCallRoomDone(Result<String, String>),
    EnterRoomDone(Result<EnteredRoom, String>),
    SourcesLoaded(Result<Vec<CaptureSourceItem>, String>),
    AudioProcessesLoaded(Vec<AudioProcess>),
    ShareState {
        state: ShareStateKind,
        message: Option<String>,
    },
    RoomSnapshotUpdated,
    RoomDisconnected {
        code: String,
        message: String,
    },
    RoomMigratedToP2p {
        code: String,
        notice: String,
    },
    RpgImageLoaded {
        version: u64,
        result: Result<RgbaImageData, String>,
    },
    RpgActionDone(Result<Option<RgbaImageData>, String>),
    AvatarLoaded {
        url: String,
        result: Option<RgbaImageData>,
    },
}

#[derive(Debug)]
pub struct EnteredRoom {
    pub code: String,
    pub nickname: String,
    pub host_key: Option<String>,
    pub notice: Option<String>,
    pub mode: RoomMode,
}

#[derive(Clone, Default)]
pub struct EventBus {
    queue: Arc<Mutex<VecDeque<AppEvent>>>,
    ctx: Arc<Mutex<Option<eframe::egui::Context>>>,
}

impl EventBus {
    pub fn set_egui_ctx(&self, ctx: eframe::egui::Context) {
        *self.ctx.lock().unwrap() = Some(ctx);
    }

    pub fn send(&self, ev: AppEvent) {
        self.queue.lock().unwrap().push_back(ev);
        if let Some(ctx) = self.ctx.lock().unwrap().as_ref() {
            ctx.request_repaint();
        }
    }

    pub fn drain(&self) -> Vec<AppEvent> {
        let mut guard = self.queue.lock().unwrap();
        guard.drain(..).collect()
    }
}

pub fn sanitize_avatar_url(url: Option<&str>) -> Option<String> {
    let u = url?.trim();
    if u.starts_with("https://cdn.discordapp.com/") {
        Some(u.to_owned())
    } else {
        None
    }
}

pub fn normalize_room_code(input: &str) -> String {
    input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub fn is_valid_room_code(code: &str) -> bool {
    code.len() == 6 && code.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
