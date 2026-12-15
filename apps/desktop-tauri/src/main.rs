#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod auth;
mod config;
mod livekit_room;
mod media;
mod p2p;
mod p2p_room;
mod room;
mod rpg;
mod share;
mod sources;
mod types;
mod ui;
mod updater;
mod win32;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, IconData, Margin, RichText, TextureOptions,
    ViewportCommand,
};
use tokio::runtime::Runtime;
use url::Url;

use crate::auth::{AuthState, VoiceRoomError};
use crate::config::AppPrefs;
use crate::room::{EnterRoomParams, RoomController};
use crate::share::ShareState;
use crate::types::{
    is_valid_room_code, normalize_room_code, sanitize_avatar_url, AppEvent, AudioMode,
    CaptureSourceItem, DiscordSession, EnteredRoom, EventBus, QualityKey, RgbaImageData, RoomMode,
    ShareStateKind, UpdateInfo, VideoFrameStore,
};
use crate::ui::home::{HomeAction, HomeState};
use crate::ui::room_screen::{RoomScreenAction, RoomScreenState};
use crate::ui::share_dock::ShareDockAction;
use crate::ui::source_picker::SourcePickerAction;
use crate::ui::stage::StageAction;
use crate::ui::theme::{self, BG_0, TEXT_1, TEXT_2};

#[derive(Clone)]
struct ShareParams {
    source: CaptureSourceItem,
    quality: QualityKey,
    motion: bool,
    audio: AudioMode,
    audio_pid: Option<u32>,
}

struct ActiveRoom {
    controller: Arc<Mutex<Option<RoomController>>>,
    screen: RoomScreenState,
    host_key: Option<String>,
    nickname: String,
    auth_token: Option<String>,
    code: String,
    mode: RoomMode,
    livekit_url: Option<String>,
    p2p_max_bitrate: u64,
    share_params: Option<ShareParams>,
}

struct PartilharTelaApp {
    rt: Arc<Runtime>,
    bus: EventBus,
    auth_state: Arc<AuthState>,
    share_state: Arc<ShareState>,
    prefs: AppPrefs,
    discord_session: Option<DiscordSession>,
    home: HomeState,
    room: Option<ActiveRoom>,
    pending_controller: Arc<Mutex<Option<RoomController>>>,
    update_info: Option<UpdateInfo>,
    update_ready: Option<PathBuf>,
    update_busy: bool,
    update_progress: Option<u8>,
    update_error: Option<String>,
    update_dismissed: bool,
    switch_code: Option<String>,
    switching: bool,
    auto_join: Option<String>,
    requested_avatars: HashSet<String>,
    avatar_identities: HashMap<String, String>,
    resume_share: Option<ShareParams>,
    preserve_rpg_active: bool,
}

fn main() {
    let rt = match Runtime::new() {
        Ok(rt) => Arc::new(rt),
        Err(err) => {
            eprintln!("[PartilharTela] Não foi possível iniciar o runtime: {err}");
            return;
        }
    };
    let _rt_guard = rt.enter();

    let bus = EventBus::default();
    let auth_state = Arc::new(AuthState::default());

    {
        let bus = bus.clone();
        let auth_state = auth_state.clone();
        if !win32::ensure_single_instance(move |link| auth_state.handle_deep_link(&link, &bus)) {
            return;
        }
    }
    win32::register_url_protocol();

    let initial_link = std::env::args()
        .skip(1)
        .find(|arg| arg.starts_with("partilhartela://"));
    if let Some(link) = initial_link.as_deref() {
        auth_state.handle_deep_link(link, &bus);
    }

    let icon = match load_icon() {
        Ok(icon) => icon,
        Err(err) => {
            eprintln!("[PartilharTela] {err}");
            return;
        }
    };

    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(config::APP_TITLE)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 600.0])
            .with_icon(Arc::new(icon)),
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        config::APP_TITLE,
        native_options,
        Box::new(move |cc| {
            ui::theme::apply_theme(&cc.egui_ctx);
            bus.set_egui_ctx(cc.egui_ctx.clone());
            Ok(Box::new(PartilharTelaApp::new(
                rt.clone(),
                bus.clone(),
                auth_state.clone(),
                initial_link.clone(),
            )))
        }),
    ) {
        eprintln!("[PartilharTela] Falha na interface: {err}");
    }
}

fn load_icon() -> Result<IconData, String> {
    use image::GenericImageView;

    let bytes = include_bytes!("../icons/icon.png");
    let image = image::load_from_memory(bytes)
        .map_err(|err| format!("Não foi possível ler o ícone do app ({err})."))?;
    let (width, height) = image.dimensions();
    Ok(IconData {
        rgba: image.into_rgba8().into_raw(),
        width,
        height,
    })
}

fn join_code_from_link(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != config::DEEP_LINK_SCHEME {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(host) = url.host_str() {
        parts.push(host.to_owned());
    }
    parts.extend(
        url.path()
            .split('/')
            .filter(|part| !part.is_empty())
            .map(str::to_owned),
    );
    if parts.first().map(String::as_str) != Some("join") {
        return None;
    }
    let code = normalize_room_code(parts.get(1).map(String::as_str).unwrap_or(""));
    is_valid_room_code(&code).then_some(code)
}

fn rgba_texture(ctx: &egui::Context, name: String, image: &RgbaImageData) -> egui::TextureHandle {
    let color = egui::ColorImage::from_rgba_unmultiplied(
        [image.width as usize, image.height as usize],
        &image.rgba,
    );
    ctx.load_texture(name, color, TextureOptions::LINEAR)
}

fn p2p_state_callback(bus: EventBus) -> p2p::StateCallback {
    Arc::new(move |_, _| bus.send(AppEvent::RoomSnapshotUpdated))
}

impl PartilharTelaApp {
    fn new(
        rt: Arc<Runtime>,
        bus: EventBus,
        auth_state: Arc<AuthState>,
        initial_link: Option<String>,
    ) -> Self {
        let prefs = AppPrefs::load();
        let pending_join = auth_state.consume_pending_join();
        let initial_code = initial_link
            .as_deref()
            .and_then(join_code_from_link)
            .or(pending_join);

        let mut home = HomeState::new(initial_code.is_some(), initial_code.clone().unwrap_or_default());
        home.nickname = prefs.nickname.clone();
        home.discord_loading = true;

        let app = Self {
            rt,
            bus: bus.clone(),
            auth_state,
            share_state: Arc::new(ShareState::default()),
            prefs,
            discord_session: None,
            home,
            room: None,
            pending_controller: Arc::new(Mutex::new(None)),
            update_info: None,
            update_ready: None,
            update_busy: false,
            update_progress: None,
            update_error: None,
            update_dismissed: false,
            switch_code: None,
            switching: false,
            auto_join: initial_code,
            requested_avatars: HashSet::new(),
            avatar_identities: HashMap::new(),
            resume_share: None,
            preserve_rpg_active: false,
        };

        updater::spawn_update_check(bus.clone());
        let startup_bus = app.bus.clone();
        app.rt.spawn(async move {
            let session = auth::startup_load_session().await;
            startup_bus.send(AppEvent::DiscordStartupDone(session));
        });

        app
    }

    fn handle_event(&mut self, ctx: &egui::Context, event: AppEvent) {
        match event {
            AppEvent::DeepLinkJoin(code) => {
                if self.room.as_ref().map(|room| room.code.as_str()) == Some(code.as_str()) {
                    return;
                }
                if self.room.is_some() {
                    self.switch_code = Some(code);
                } else {
                    self.apply_invite_code(&code);
                }
            }
            AppEvent::UpdateAvailable(info) => {
                self.update_info = Some(info);
                self.update_dismissed = false;
                self.update_error = None;
            }
            AppEvent::UpdateProgress(progress) => self.update_progress = progress,
            AppEvent::UpdateError(message) => {
                self.update_busy = false;
                self.update_error = Some(message);
            }
            AppEvent::UpdateReadyToInstall(path) => {
                self.update_busy = false;
                self.update_progress = None;
                self.update_ready = Some(path);
            }
            AppEvent::DiscordStartupDone(session) => {
                self.home.discord_loading = false;
                self.discord_session = session.clone();
                let user = session.as_ref().map(|value| value.user.clone());
                self.home.set_discord_user(user);
                if let Some(session) = session {
                    self.ensure_avatar(&session.user.avatar_url, "__discord__");
                }
            }
            AppEvent::DiscordLoginDone(result) => {
                self.home.busy = false;
                self.home.awaiting_discord = false;
                match result {
                    Ok(session) => {
                        self.home.nickname = session.user.name.clone();
                        self.prefs.nickname = session.user.name.clone();
                        self.prefs.save();
                        self.home.set_discord_user(Some(session.user.clone()));
                        self.ensure_avatar(&session.user.avatar_url, "__discord__");
                        self.discord_session = Some(session);
                    }
                    Err(message) => self.home.error = message,
                }
            }
            AppEvent::DiscordCallRoomDone(result) => {
                self.home.busy = false;
                match result {
                    Ok(code) => {
                        if self.room.is_some() {
                            self.switch_code = Some(code);
                        } else {
                            self.apply_invite_code(&code);
                        }
                    }
                    Err(message) => {
                        if message.contains("expirou") {
                            self.discord_session = None;
                            self.home.set_discord_user(None);
                        }
                        self.home.error = message;
                    }
                }
            }
            AppEvent::EnterRoomDone(result) => {
                self.home.busy = false;
                self.switching = false;
                match result {
                    Ok(entered) => self.install_room(entered),
                    Err(message) => {
                        self.pending_controller.lock().unwrap().take();
                        self.home.error = message;
                        self.auto_join = None;
                    }
                }
            }
            AppEvent::SourcesLoaded(result) => {
                if let Some(room) = self.room.as_mut() {
                    room.screen.picker.loading = false;
                    match result {
                        Ok(sources) => room.screen.picker.set_sources(sources),
                        Err(message) => room.screen.picker.error = message,
                    }
                }
            }
            AppEvent::AudioProcessesLoaded(processes) => {
                if let Some(room) = self.room.as_mut() {
                    room.screen.dock.set_audio_processes(processes);
                }
            }
            AppEvent::ShareState { state, message } => {
                if let Some(room) = self.room.as_mut() {
                    let had_audio = room
                        .share_params
                        .as_ref()
                        .map(|params| params.audio != AudioMode::None)
                        .unwrap_or(room.screen.dock.had_audio);
                    let muted = room.screen.dock.muted;
                    room.screen.dock.share_state = state;
                    room.screen.dock.had_audio = had_audio;
                    if matches!(state, ShareStateKind::Live | ShareStateKind::Idle | ShareStateKind::Error | ShareStateKind::Stopped) {
                        room.screen.dock.applying = false;
                    }
                    if let Some(message) = message {
                        room.screen.dock.error = message;
                    }
                    let is_p2p = room.mode == RoomMode::P2p;
                    let guard = room.controller.lock().unwrap();
                    if is_p2p {
                        if let Some(controller) = guard.as_ref() {
                            controller.set_p2p_sharing_state(
                                state == ShareStateKind::Live,
                                had_audio,
                                muted,
                            );
                        }
                    }
                }
            }
            AppEvent::RoomSnapshotUpdated => {
                let snapshot = self.room.as_ref().and_then(|room| {
                    let guard = room.controller.lock().unwrap();
                    guard
                        .as_ref()
                        .map(|controller| controller.snapshot().lock().unwrap().clone())
                });
                if let Some(snapshot) = snapshot {
                    let avatars: Vec<(String, String)> = snapshot
                        .members
                        .iter()
                        .filter_map(|member| {
                            sanitize_avatar_url(member.avatar_url.as_deref())
                                .map(|url| (url, member.identity.clone()))
                        })
                        .collect();
                    for (url, identity) in avatars {
                        self.ensure_avatar(&url, &identity);
                    }
                    if let Some(room) = self.room.as_mut() {
                        room.screen.update_snapshot(snapshot);
                    }
                }
            }
            AppEvent::RoomDisconnected { code, message } => {
                if self.room.as_ref().map(|room| room.code.as_str()) == Some(code.as_str()) {
                    self.room = None;
                    self.home.busy = false;
                    self.home.error = message;
                    self.auto_join = None;
                }
            }
            AppEvent::RoomMigratedToP2p { code, notice } => self.start_migration(&code, notice),
            AppEvent::RpgImageLoaded { version, result } => {
                if let Some(room) = self.room.as_mut() {
                    match result {
                        Ok(image) => {
                            let texture = rgba_texture(
                                ctx,
                                format!("partilhartela-rpg-thumb-{version}"),
                                &image,
                            );
                            room.screen.set_rpg_image(version, Some(image));
                            room.screen.sidebar.rpg_thumb = Some(texture);
                        }
                        Err(message) => room.screen.dock.error = message,
                    }
                }
            }
            AppEvent::RpgActionDone(result) => match result {
                Ok(image) => {
                    let mut p2p_active = false;
                    if let Some(room) = self.room.as_mut() {
                        let active = image.is_some();
                        room.screen.rpg_active = active;
                        room.screen.sidebar.rpg_active = active;
                        if let Some(image) = image {
                            let version = room.screen.rpg_version.unwrap_or(0) + 1;
                            let texture = rgba_texture(
                                ctx,
                                format!("partilhartela-rpg-thumb-{version}"),
                                &image,
                            );
                            room.screen.set_rpg_image(version, Some(image));
                            room.screen.sidebar.rpg_thumb = Some(texture);
                        } else {
                            room.screen.rpg_version = None;
                            room.screen.rpg_image = None;
                            room.screen.sidebar.rpg_thumb = None;
                        }
                        p2p_active = active && room.mode == RoomMode::P2p;
                    }
                    let _ = self.share_state.p2p_set_rpg(p2p_active);
                }
                Err(message) => {
                    if let Some(room) = self.room.as_mut() {
                        room.screen.dock.error = message;
                    } else {
                        self.home.error = message;
                    }
                }
            },
            AppEvent::AvatarLoaded { url, result } => {
                let identity = self.avatar_identities.get(&url).cloned();
                let texture = result.map(|image| rgba_texture(ctx, format!("avatar-{url}"), &image));
                if identity.as_deref() == Some("__discord__") {
                    self.home.discord_avatar = texture.clone();
                }
                if let (Some(identity), Some(texture)) = (identity, texture) {
                    if let Some(room) = self.room.as_mut() {
                        room.screen.sidebar.set_avatar(identity, texture);
                    }
                }
            }
        }
    }

    fn apply_invite_code(&mut self, code: &str) {
        let code = normalize_room_code(code);
        if !is_valid_room_code(&code) {
            return;
        }
        self.auto_join = Some(code.clone());
        if self.room.is_none() {
            self.home.invited = true;
            self.home.code = code;
            self.home.error.clear();
            self.home.busy = false;
        }
    }

    fn handle_auto_join(&mut self) {
        if self.home.discord_loading {
            return;
        }
        let Some(code) = self.auto_join.take() else {
            return;
        };
        let nickname = self
            .discord_session
            .as_ref()
            .map(|session| session.user.name.clone())
            .unwrap_or_else(|| {
                let typed = self.home.nickname.trim();
                if typed.is_empty() {
                    self.prefs.nickname.trim().to_owned()
                } else {
                    typed.to_owned()
                }
            });
        if nickname.is_empty() {
            self.home.invited = true;
            self.home.code = code;
            self.home.busy = false;
            return;
        }
        self.start_enter_room(&code, &nickname, false);
    }

    fn start_enter_room(&mut self, code: &str, nickname: &str, create: bool) {
        let code = normalize_room_code(code);
        let nickname = nickname.trim().to_owned();
        if nickname.is_empty() {
            self.home.error = "Escolha um apelido para aparecer na sala.".to_owned();
            return;
        }
        self.home.busy = true;
        self.home.error.clear();
        self.leave_current_room();
        self.pending_controller.lock().unwrap().take();

        let bus = self.bus.clone();
        let share_state = self.share_state.clone();
        let pending = self.pending_controller.clone();
        let auth_token = self
            .discord_session
            .as_ref()
            .map(|session| session.session_token.clone());
        let params = EnterRoomParams {
            code,
            nickname,
            auth_token,
            create,
            bus: bus.clone(),
            share_state,
        };
        self.rt.spawn(async move {
            match room::enter_room(params).await {
                Ok((controller, entered)) => {
                    *pending.lock().unwrap() = Some(controller);
                    bus.send(AppEvent::EnterRoomDone(Ok(entered)));
                }
                Err(message) => bus.send(AppEvent::EnterRoomDone(Err(message))),
            }
        });
    }

    fn install_room(&mut self, entered: EnteredRoom) {
        let controller = match self.pending_controller.lock().unwrap().take() {
            Some(controller) => controller,
            None => {
                self.home.error = "Não foi possível abrir a sala.".to_owned();
                return;
            }
        };

        let snapshot = controller.snapshot().lock().unwrap().clone();
        let livekit_url = controller.livekit_url();
        let p2p_config = controller.p2p_config();
        let auth_token = controller.auth_token();
        let p2p_max_bitrate = p2p_config
            .as_ref()
            .map(|config| config.max_bitrate)
            .unwrap_or(2_500_000);

        let mut screen = RoomScreenState::new(&entered.code, entered.notice.clone());
        screen.update_snapshot(snapshot);
        screen.sidebar.is_host = entered.host_key.is_some();
        screen.sidebar.rpg_has_last = config::rpg_last_image_path().exists();
        screen.sidebar.rpg_active = self.preserve_rpg_active;
        screen.rpg_active = self.preserve_rpg_active;
        screen.p2p_max_bitrate = p2p_max_bitrate;
        self.preserve_rpg_active = false;

        let room = ActiveRoom {
            controller: Arc::new(Mutex::new(Some(controller))),
            screen,
            host_key: entered.host_key,
            nickname: entered.nickname,
            auth_token,
            code: entered.code,
            mode: entered.mode,
            livekit_url,
            p2p_max_bitrate,
            share_params: self.resume_share.take(),
        };

        let resume_share = room.share_params.clone();
        self.room = Some(room);
        self.home.busy = false;
        self.home.invited = false;
        self.switching = false;
        if let Some(params) = resume_share {
            self.start_share_with_params(params);
        }
    }

    fn leave_current_room(&mut self) {
        let Some(room) = self.room.take() else {
            return;
        };
        let controller = room.controller.lock().unwrap().take();
        let share_state = self.share_state.clone();
        self.rt.spawn(async move {
            share_state.stop_share().await;
            if let Some(controller) = controller {
                controller.leave().await;
            }
        });
        self.switching = false;
        self.resume_share = None;
    }

    fn start_migration(&mut self, code: &str, notice: String) {
        let snapshot = match self.room.as_ref() {
            Some(room)
                if !self.switching
                    && room.mode == RoomMode::LiveKit
                    && room.code == code =>
            {
                (
                    room.code.clone(),
                    room.nickname.clone(),
                    room.auth_token.clone(),
                    room.share_params.clone(),
                    room.screen.rpg_active,
                    room.controller.lock().unwrap().take(),
                )
            }
            _ => return,
        };

        let (code, nickname, auth_token, share_params, rpg_active, old_controller) = snapshot;
        self.switching = true;
        self.resume_share = share_params;
        self.preserve_rpg_active = rpg_active;
        self.room = None;

        let bus = self.bus.clone();
        let share_state = self.share_state.clone();
        let pending = self.pending_controller.clone();
        let notice = format!("{notice} Reabrindo a sala em conexão direta…");
        self.rt.spawn(async move {
            if let Some(controller) = old_controller {
                controller.leave().await;
            }
            let result = match api::join_room(&code, &nickname, auth_token.as_deref(), true).await {
                Ok(grant) if grant.mode == RoomMode::P2p => {
                    room::connect_with_grant(
                        bus.clone(),
                        share_state,
                        nickname,
                        auth_token,
                        grant,
                        Some(notice),
                    )
                    .await
                }
                Ok(_) => Err("A sala ainda não passou para a conexão direta.".to_owned()),
                Err(err) => Err(err.message().to_owned()),
            };
            match result {
                Ok((controller, entered)) => {
                    *pending.lock().unwrap() = Some(controller);
                    bus.send(AppEvent::EnterRoomDone(Ok(entered)));
                }
                Err(message) => bus.send(AppEvent::EnterRoomDone(Err(message))),
            }
        });
    }

    fn share_params_from_dock(&self, source: CaptureSourceItem) -> Option<ShareParams> {
        let room = self.room.as_ref()?;
        Some(ShareParams {
            source,
            quality: room.screen.dock.quality,
            motion: room.screen.dock.motion,
            audio: room.screen.dock.audio_mode,
            audio_pid: room.screen.dock.audio_pid,
        })
    }

    fn start_share_with_params(&mut self, params: ShareParams) {
        let context = match self.room.as_ref() {
            Some(room) => (
                room.code.clone(),
                room.nickname.clone(),
                room.auth_token.clone(),
                room.mode,
                room.livekit_url.clone(),
                room.p2p_max_bitrate,
                room.screen
                    .snapshot
                    .members
                    .iter()
                    .find(|member| member.is_local)
                    .map(|member| member.identity.clone())
                    .unwrap_or_else(|| room.nickname.clone()),
            ),
            None => return,
        };
        let (code, nickname, auth_token, mode, livekit_url, p2p_max_bitrate, share_of) = context;

        if let Some(room) = self.room.as_mut() {
            room.share_params = Some(params.clone());
            room.screen.dock.last_source = Some(params.source.clone());
            room.screen.picker.starting = true;
            room.screen.dock.applying = true;
        }

        let preset = params.quality.preset();
        let fps = if params.motion {
            preset.fps
        } else {
            preset.fps.min(15)
        };
        let width = preset.width;
        let height = preset.height;
        let bitrate = preset.bitrate;
        let audio = params.audio;
        let audio_pid = params.audio_pid;
        let source = params.source.id;
        let bus = self.bus.clone();
        let share_state = self.share_state.clone();

        self.rt.spawn(async move {
            let result = match mode {
                RoomMode::P2p => {
                    share_state
                        .p2p_start_share(
                            bus.clone(),
                            width,
                            height,
                            fps,
                            bitrate,
                            audio,
                            audio_pid,
                            source,
                            p2p_max_bitrate,
                            p2p_state_callback(bus.clone()),
                        )
                        .await
                }
                RoomMode::LiveKit => {
                    let Some(url) = livekit_url else {
                        bus.send(AppEvent::ShareState {
                            state: ShareStateKind::Error,
                            message: Some("O servidor de mídia não foi informado.".to_owned()),
                        });
                        return;
                    };
                    match api::request_share_grant(&code, &nickname, &share_of, auth_token.as_deref())
                        .await
                    {
                        Ok((token, _)) => {
                            share_state
                                .start_share(
                                    bus.clone(),
                                    url,
                                    token,
                                    width,
                                    height,
                                    fps,
                                    bitrate,
                                    audio,
                                    audio_pid,
                                    source,
                                )
                                .await
                        }
                        Err(err) => Err(err.message().to_owned()),
                    }
                }
            };
            if let Err(message) = result {
                bus.send(AppEvent::ShareState {
                    state: ShareStateKind::Error,
                    message: Some(message),
                });
            }
        });
    }

    fn stop_share(&mut self) {
        let share_state = self.share_state.clone();
        self.rt.spawn(async move {
            share_state.stop_share().await;
        });
        if let Some(room) = self.room.as_mut() {
            room.share_params = None;
            room.screen.dock.share_state = ShareStateKind::Idle;
            room.screen.dock.applying = false;
            room.screen.picker.starting = false;
            let guard = room.controller.lock().unwrap();
            if let Some(controller) = guard.as_ref() {
                controller.set_p2p_sharing_state(false, false, false);
            }
        }
    }

    fn set_share_muted(&mut self, muted: bool) {
        let (had_audio, is_p2p) = {
            let Some(room) = self.room.as_ref() else {
                return;
            };
            (
                room.share_params
                    .as_ref()
                    .map(|params| params.audio != AudioMode::None)
                    .unwrap_or(room.screen.dock.had_audio),
                room.mode == RoomMode::P2p,
            )
        };
        match self.share_state.set_share_audio_muted(muted) {
            Ok(()) => {
                if is_p2p {
                    if let Some(room) = self.room.as_ref() {
                        let guard = room.controller.lock().unwrap();
                        if let Some(controller) = guard.as_ref() {
                            controller.set_p2p_sharing_state(true, had_audio, muted);
                        }
                    }
                }
            }
            Err(message) => {
                if let Some(room) = self.room.as_mut() {
                    room.screen.dock.muted = !muted;
                    room.screen.dock.error = message;
                }
            }
        }
    }

    fn load_sources(&mut self) {
        if let Some(room) = self.room.as_mut() {
            room.screen.picker.loading = true;
            room.screen.picker.error.clear();
            room.screen.picker.open();
        }
        let bus = self.bus.clone();
        self.rt.spawn(async move {
            match sources::list_sources().await {
                Ok(sources) => bus.send(AppEvent::SourcesLoaded(Ok(sources))),
                Err(message) => bus.send(AppEvent::SourcesLoaded(Err(message))),
            }
        });
    }

    fn load_audio_processes(&mut self) {
        let bus = self.bus.clone();
        self.rt.spawn(async move {
            match sources::list_audio_processes().await {
                Ok(processes) => bus.send(AppEvent::AudioProcessesLoaded(processes)),
                Err(message) => {
                    eprintln!("[PartilharTela] {message}");
                    bus.send(AppEvent::AudioProcessesLoaded(Vec::new()));
                }
            }
        });
    }

    fn upload_rpg(
        &self,
        code: String,
        host_key: String,
        mime: String,
        bytes: Vec<u8>,
        rgba: RgbaImageData,
    ) {
        let bus = self.bus.clone();
        self.rt.spawn(async move {
            let result = api::upload_rpg_image(&code, &host_key, &mime, bytes)
                .await
                .map(|_| Some(rgba));
            bus.send(AppEvent::RpgActionDone(result));
        });
    }

    fn disable_rpg(&self, code: String, host_key: String) {
        let bus = self.bus.clone();
        self.rt.spawn(async move {
            let result = api::delete_rpg_image(&code, &host_key).await.map(|_| None);
            bus.send(AppEvent::RpgActionDone(result));
        });
    }

    fn ensure_avatar(&mut self, url: &str, identity: &str) {
        let Some(safe) = sanitize_avatar_url(Some(url)) else {
            return;
        };
        if self.requested_avatars.contains(&safe) {
            return;
        }
        self.requested_avatars.insert(safe.clone());
        self.avatar_identities.insert(safe.clone(), identity.to_owned());
        let bus = self.bus.clone();
        self.rt.spawn(async move {
            let result = api::fetch_avatar_rgba(&safe).await;
            bus.send(AppEvent::AvatarLoaded { url: safe, result });
        });
    }

    fn dispatch_home_action(&mut self, action: HomeAction) {
        match action {
            HomeAction::None => {}
            HomeAction::LoginDiscord => {
                self.home.busy = true;
                self.home.awaiting_discord = true;
                self.home.error.clear();
                let auth_state = self.auth_state.clone();
                let bus = self.bus.clone();
                self.rt.spawn(async move {
                    let result = auth::login_with_discord(auth_state).await;
                    bus.send(AppEvent::DiscordLoginDone(result));
                });
            }
            HomeAction::LogoutDiscord => {
                let session = self.discord_session.take();
                self.home.set_discord_user(None);
                self.home.discord_avatar = None;
                self.rt.spawn(async move {
                    auth::logout_discord(session.as_ref()).await;
                });
            }
            HomeAction::EnterVoiceCall => {
                let Some(session) = self.discord_session.clone() else {
                    self.home.error = "Entre com o Discord para usar a call atual.".to_owned();
                    return;
                };
                self.home.busy = true;
                self.home.error.clear();
                let bus = self.bus.clone();
                self.rt.spawn(async move {
                    match auth::fetch_voice_room(&session.session_token).await {
                        Ok(code) => bus.send(AppEvent::DiscordCallRoomDone(Ok(code))),
                        Err(VoiceRoomError::Expired(message))
                        | Err(VoiceRoomError::Message(message)) => {
                            bus.send(AppEvent::DiscordCallRoomDone(Err(message)))
                        }
                    }
                });
            }
            HomeAction::CreateRoom { nickname } => {
                let nickname = self
                    .discord_session
                    .as_ref()
                    .map(|session| session.user.name.clone())
                    .unwrap_or(nickname);
                self.prefs.nickname = nickname.clone();
                self.prefs.save();
                self.start_enter_room("", &nickname, true);
            }
            HomeAction::JoinRoom { code, nickname } => {
                let nickname = self
                    .discord_session
                    .as_ref()
                    .map(|session| session.user.name.clone())
                    .unwrap_or(nickname);
                if self.discord_session.is_none() {
                    self.prefs.nickname = nickname.clone();
                    self.prefs.save();
                }
                self.start_enter_room(&code, &nickname, false);
            }
        }
    }

    fn dispatch_room_action(&mut self, ctx: &egui::Context, action: RoomScreenAction) {
        match action {
            RoomScreenAction::None => {}
            RoomScreenAction::Leave => self.leave_current_room(),
            RoomScreenAction::Sidebar(action) => self.dispatch_sidebar_action(action),
            RoomScreenAction::Stage(action) => self.dispatch_stage_action(ctx, action),
            RoomScreenAction::Dock(action) => self.dispatch_dock_action(action),
            RoomScreenAction::Picker(action) => self.dispatch_picker_action(action),
        }
    }

    fn dispatch_sidebar_action(&mut self, action: crate::ui::sidebar::SidebarAction) {
        use crate::ui::sidebar::SidebarAction;

        let context = self.room.as_ref().map(|room| {
            (
                room.code.clone(),
                room.host_key.clone(),
                room.screen.sidebar.rpg_active,
            )
        });
        let Some((code, host_key, rpg_active)) = context else {
            return;
        };

        match action {
            SidebarAction::None => {}
            SidebarAction::CopyInvite => {
                let text = config::invite_text(&code);
                if let Some(room) = self.room.as_mut() {
                    match win32::copy_to_clipboard(&text) {
                        Ok(()) => room.screen.sidebar.mark_copied(),
                        Err(message) => room.screen.sidebar.set_copy_error(message),
                    }
                }
            }
            SidebarAction::Leave => {
                if let Some(room) = self.room.as_mut() {
                    room.screen.leave_confirm_open = true;
                }
            }
            SidebarAction::UploadRpgNew => {
                let Some(path) = win32::pick_image_file() else {
                    return;
                };
                match rpg::prepare_rpg_image(&path) {
                    Ok((mime, bytes, rgba)) => {
                        if let Some(host_key) = host_key {
                            self.upload_rpg(code, host_key, mime, bytes, rgba);
                        }
                    }
                    Err(message) => {
                        if let Some(room) = self.room.as_mut() {
                            room.screen.dock.error = message;
                        }
                    }
                }
            }
            SidebarAction::UseLastRpg => {
                let Some((mime, bytes, rgba)) = rpg::load_last_rpg_image() else {
                    if let Some(room) = self.room.as_mut() {
                        room.screen.dock.error = "Não há uma imagem RPG anterior.".to_owned();
                    }
                    return;
                };
                if let Some(host_key) = host_key {
                    self.upload_rpg(code, host_key, mime, bytes, rgba);
                }
            }
            SidebarAction::DisableRpg => {
                let Some(host_key) = host_key else {
                    return;
                };
                if rpg_active {
                    self.disable_rpg(code, host_key);
                }
            }
        }
    }

    fn dispatch_stage_action(&mut self, ctx: &egui::Context, action: StageAction) {
        match action {
            StageAction::None => {}
            StageAction::VolumeChanged {
                identity,
                volume,
                muted,
            } => {
                let mixer = self.room.as_ref().and_then(|room| {
                    let guard = room.controller.lock().unwrap();
                    guard.as_ref().map(|controller| controller.mixer())
                });
                if let Some(mixer) = mixer {
                    mixer.set_participant_volume(&identity, volume, muted);
                }
                if !muted {
                    self.prefs.listener_volume = volume;
                    self.prefs.save();
                }
            }
            StageAction::DefaultVolumeChanged(volume) => {
                self.prefs.listener_volume = volume;
                self.prefs.save();
            }
            StageAction::ToggleFullscreen => {
                let fullscreen = match self.room.as_mut() {
                    Some(room) => {
                        room.screen.stage.fullscreen = !room.screen.stage.fullscreen;
                        room.screen.stage.fullscreen
                    }
                    None => return,
                };
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(fullscreen));
            }
        }
    }

    fn dispatch_dock_action(&mut self, action: ShareDockAction) {
        match action {
            ShareDockAction::None => {}
            ShareDockAction::OpenPicker => self.load_sources(),
            ShareDockAction::RefreshAudioProcesses => self.load_audio_processes(),
            ShareDockAction::StopShare => self.stop_share(),
            ShareDockAction::ToggleMute(muted) => self.set_share_muted(muted),
            ShareDockAction::ChangeLiveQuality { source, .. } => {
                if let Some(params) = self.share_params_from_dock(source) {
                    self.start_share_with_params(params);
                }
            }
        }
    }

    fn dispatch_picker_action(&mut self, action: SourcePickerAction) {
        match action {
            SourcePickerAction::None => {}
            SourcePickerAction::Refresh => self.load_sources(),
            SourcePickerAction::Select(source) => {
                let Some(params) = self.share_params_from_dock(source) else {
                    return;
                };
                if let Some(room) = self.room.as_mut() {
                    room.screen.picker.close();
                    room.screen.picker.starting = true;
                    room.screen.dock.applying = true;
                }
                self.start_share_with_params(params);
            }
            SourcePickerAction::Close => {
                if let Some(room) = self.room.as_mut() {
                    room.screen.picker.close();
                }
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let toggle = ctx.input(|input| input.key_pressed(egui::Key::F));
        let exit = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        let Some(room) = self.room.as_mut() else {
            return;
        };
        let current = room.screen.stage.fullscreen;
        let next = if toggle {
            !current
        } else if exit && current {
            false
        } else {
            return;
        };
        room.screen.stage.fullscreen = next;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(next));
    }

    fn show_update_banner(&mut self, ctx: &egui::Context) {
        if self.update_info.is_none() && self.update_ready.is_none() && self.update_error.is_none() {
            return;
        }
        if self.update_dismissed && self.update_ready.is_none() && self.update_error.is_none() {
            return;
        }

        let mut download = false;
        let mut install = false;
        let mut dismiss = false;
        let info = self.update_info.clone();
        let progress = self.update_progress;
        let busy = self.update_busy;
        let error = self.update_error.clone();
        let ready = self.update_ready.is_some();

        egui::Window::new("Atualização disponível")
            .anchor(Align2::RIGHT_TOP, [-16.0, 16.0])
            .collapsible(false)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(crate::ui::theme::BG_2)
                    .stroke(egui::Stroke::new(1.0, crate::ui::theme::LINE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(14)),
            )
            .show(ctx, |ui| {
                ui.set_width(300.0);
                if let Some(info) = info.as_ref() {
                    ui.label(
                        RichText::new(format!("Versão {} disponível", info.version))
                            .size(15.0)
                            .strong()
                            .color(TEXT_1),
                    );
                    if !info.notes.trim().is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new(&info.notes).size(12.0).color(TEXT_2));
                    }
                }
                if let Some(error) = error.as_ref() {
                    ui.add_space(6.0);
                    ui.label(RichText::new(error).size(12.0).color(crate::ui::theme::DANGER_TEXT));
                }
                if busy {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        let label = progress
                            .map(|value| format!("Baixando atualização… {value}%"))
                            .unwrap_or_else(|| "Baixando atualização…".to_owned());
                        ui.label(RichText::new(label).size(12.0).color(TEXT_2));
                    });
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ready {
                        if ui
                            .add(theme::primary_button(
                                RichText::new("Instalar agora").color(Color32::WHITE),
                            ))
                            .clicked()
                        {
                            install = true;
                        }
                    } else if !busy && ui
                        .add(theme::primary_button(
                            RichText::new("Baixar atualização").color(Color32::WHITE),
                        ))
                        .clicked()
                    {
                        download = true;
                    }
                    if ui
                        .add(theme::quiet_button(RichText::new("Fechar").color(TEXT_2)))
                        .clicked()
                    {
                        dismiss = true;
                    }
                });
            });

        if download {
            if let Some(info) = self.update_info.clone() {
                self.update_busy = true;
                self.update_error = None;
                updater::spawn_download_and_install(info, self.bus.clone());
            }
        }
        if install {
            if let Some(path) = self.update_ready.clone() {
                let _ = win32::launch_installer_and_exit(&path);
            }
        }
        if dismiss {
            self.update_dismissed = true;
        }
    }

    fn show_switch_dialog(&mut self, ctx: &egui::Context) {
        let Some(code) = self.switch_code.clone() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("pt_switch_room"))
            .frame(
                egui::Frame::new()
                    .fill(crate::ui::theme::BG_2)
                    .stroke(egui::Stroke::new(1.0, crate::ui::theme::LINE))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(18)),
            )
            .show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(RichText::new("Trocar de sala?").size(18.0).strong().color(TEXT_1));
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "Você vai sair da sala atual e entrar na sala {code}."
                    ))
                    .size(14.0)
                    .color(TEXT_2),
                );
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    confirm = ui
                        .add(theme::danger_button(
                            RichText::new("Trocar de sala").color(Color32::WHITE),
                        ))
                        .clicked();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        cancel = ui
                            .add(theme::quiet_button(RichText::new("Cancelar").color(TEXT_2)))
                            .clicked();
                    });
                });
            });

        if modal.should_close() {
            cancel = true;
        }
        if confirm {
            self.switch_code = None;
            self.apply_invite_code(&code);
        } else if cancel {
            self.switch_code = None;
        }
    }
}

impl eframe::App for PartilharTelaApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        for event in self.bus.drain() {
            self.handle_event(ctx, event);
        }
        self.handle_auto_join();
        self.handle_shortcuts(ctx);

        let mut home_action = HomeAction::None;
        let mut room_action = RoomScreenAction::None;
        if let Some(room) = self.room.as_mut() {
            let frames = {
                let guard = room.controller.lock().unwrap();
                guard
                    .as_ref()
                    .map(|controller| controller.frame_store())
                    .unwrap_or_else(|| Arc::new(VideoFrameStore::default()))
            };
            room_action = room.screen.show(ctx, &frames);
        } else {
            home_action = egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(BG_0))
                .show(ctx, |ui| self.home.show(ui))
                .inner;
        }

        self.show_update_banner(ctx);
        self.show_switch_dialog(ctx);

        match home_action {
            HomeAction::None => {}
            action => self.dispatch_home_action(action),
        }
        match room_action {
            RoomScreenAction::None => {}
            action => self.dispatch_room_action(ctx, action),
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.share_state.shutdown();
        self.prefs.save();
        if let Some(room) = self.room.take() {
            let controller = room.controller.lock().unwrap().take();
            if let Some(controller) = controller {
                let rt = self.rt.clone();
                std::thread::spawn(move || {
                    rt.block_on(controller.leave());
                });
            }
        }
    }
}
