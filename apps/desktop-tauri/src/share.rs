// Transmissão da tela pelo Rust. Dois modos compartilham o mesmo loop de captura/encoder:
// - LiveKit (`start_share`): conecta como um segundo participante (`<identity>-share`) e publica.
// - P2P (`p2p_start_share`, ver `p2p.rs`): um PeerConnection por espectador, sem servidor de mídia.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use libwebrtc::audio_frame::AudioFrame;
use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use libwebrtc::video_frame::{EncodedFrameType, EncodedVideoCodec, EncodedVideoFrame, NV12Buffer, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::options::{TrackPublishOptions, VideoCodec, VideoEncoderBackend, VideoEncoding};
use livekit::prelude::*;

use crate::media::audio::{self, run_loopback, AudioSource};
use crate::media::capture::{bgra_to_nv12, parse_source, Capturer, SourceKind};
use crate::media::encoder::Encoder;
use crate::p2p::{P2pHub, StateCallback};
use crate::types::{AppEvent, AudioMode, EventBus, ShareStateKind, SourceKind as AppSourceKind};

#[derive(Clone, Copy)]
pub struct Quality {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u64,
}

fn emit_state(bus: &EventBus, state: ShareStateKind, message: Option<String>) {
    bus.send(AppEvent::ShareState { state, message });
}

/// Para onde vai o vídeo codificado: um destino só (LiveKit) ou um por espectador (P2P).
pub trait VideoSink: Send {
    /// Sem espectador não vale a pena capturar/codificar (só P2P).
    fn has_receivers(&self) -> bool {
        true
    }
    fn send_encoded(&self, frame: &EncodedVideoFrame<'_>);
    fn send_raw(&self, nv12: &[u8], width: u32, height: u32, timestamp_us: i64);
    /// Alguém pediu quadro-chave (PLI/FIR ou espectador novo).
    fn take_keyframe_request(&self) -> bool;
    /// Taxa-alvo (bps) pedida pelo controle de congestionamento; em P2P é o menor pedido entre os espectadores.
    fn take_rate_control_request(&self) -> Option<u64>;
}

/// Frame NV12 cru no formato do libwebrtc (usado quando o encoder do Windows não está disponível).
pub fn nv12_frame(nv12: &[u8], width: u32, height: u32, timestamp_us: i64) -> VideoFrame<NV12Buffer> {
    let mut buffer = NV12Buffer::new(width, height);
    {
        let (y, uv) = buffer.data_mut();
        let luma = (width * height) as usize;
        y[..luma].copy_from_slice(&nv12[..luma]);
        uv[..nv12.len() - luma].copy_from_slice(&nv12[luma..]);
    }
    VideoFrame { rotation: VideoRotation::VideoRotation0, timestamp_us, frame_metadata: None, buffer }
}

/// Modo LiveKit: uma fonte de vídeo só.
struct SingleSink(NativeVideoSource);

impl VideoSink for SingleSink {
    fn send_encoded(&self, frame: &EncodedVideoFrame<'_>) {
        self.0.capture_encoded_frame(frame);
    }
    fn send_raw(&self, nv12: &[u8], width: u32, height: u32, timestamp_us: i64) {
        self.0.capture_frame(&nv12_frame(nv12, width, height, timestamp_us));
    }
    fn take_keyframe_request(&self) -> bool {
        self.0.take_keyframe_request()
    }
    fn take_rate_control_request(&self) -> Option<u64> {
        self.0.take_rate_control_request().map(|request| request.target_bitrate_bps)
    }
}

enum SessionKind {
    LiveKit { room: Arc<Room>, video: LocalTrackPublication, audio: Option<LocalTrackPublication> },
    P2p { hub: Arc<P2pHub>, on_viewer_state: StateCallback },
}

pub struct ShareSession {
    id: u64,
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    kind: SessionKind,
    threads: Vec<JoinHandle<()>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

#[derive(Default)]
struct ShareStateInner {
    current: Mutex<Option<ShareSession>>,
    busy: AtomicBool,
    next_id: AtomicU64,
}

#[derive(Clone, Default)]
pub struct ShareState {
    inner: Arc<ShareStateInner>,
}

impl ShareState {
    /// Hub P2P da transmissão atual (erro se não há transmissão P2P).
    pub fn p2p_hub(&self) -> Result<Arc<P2pHub>, String> {
        match self.inner.current.lock().unwrap().as_ref().map(|session| &session.kind) {
            Some(SessionKind::P2p { hub, .. }) => Ok(hub.clone()),
            _ => Err("Não há transmissão P2P em andamento.".to_owned()),
        }
    }

    fn p2p_state_callback(&self) -> Result<StateCallback, String> {
        match self.inner.current.lock().unwrap().as_ref().map(|session| &session.kind) {
            Some(SessionKind::P2p { on_viewer_state, .. }) => Ok(on_viewer_state.clone()),
            _ => Err("Não há transmissão P2P em andamento.".to_owned()),
        }
    }
}

/// O que a thread de captura descobre antes de existir a fonte de vídeo.
pub struct CaptureInfo {
    pub size: (u32, u32),
    /// `true` = o encoder H.264 do Windows está ativo e a fonte é pré-codificada.
    pub encoded: bool,
}

/// Libera o `busy` mesmo se o comando falhar no meio.
struct BusyGuard<'a>(&'a AtomicBool);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn is_rpg(metadata: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(metadata)
        .ok()
        .and_then(|value| value.get("rpg").map(|rpg| rpg.is_object()))
        .unwrap_or(false)
}

/// Tamanho de envio: proporção da tela, limitado ao pedido (pares, para o NV12).
fn target_size(source: (u32, u32), quality: &Quality) -> (u32, u32) {
    let scale = (quality.width as f64 / source.0 as f64)
        .min(quality.height as f64 / source.1 as f64)
        .min(1.0);
    let width = ((source.0 as f64 * scale) as u32).max(2) & !1;
    let height = ((source.1 as f64 * scale) as u32).max(2) & !1;
    (width, height)
}

fn audio_source(mode: AudioMode, pid: Option<u32>) -> Result<Option<AudioSource>, String> {
    let need_pid = || pid.filter(|pid| *pid != 0).ok_or_else(|| "Escolha o aplicativo do som.".to_owned());
    match mode {
        AudioMode::None => Ok(None),
        AudioMode::System => Ok(Some(AudioSource::System)),
        AudioMode::Application => Ok(Some(AudioSource::Application(need_pid()?))),
        AudioMode::SystemExcluding => Ok(Some(AudioSource::SystemExcluding(need_pid()?))),
    }
}

fn validate(quality: &Quality) -> Result<(), String> {
    if !(2..=3840).contains(&quality.width) || !(2..=2160).contains(&quality.height) {
        return Err("Resolução de transmissão inválida.".to_owned());
    }
    if !(1..=60).contains(&quality.fps) {
        return Err("Taxa de quadros inválida (use de 1 a 60).".to_owned());
    }
    if !(100_000..=50_000_000).contains(&quality.bitrate) {
        return Err("Bitrate de transmissão inválido.".to_owned());
    }
    Ok(())
}

/// Passos comuns aos dois modos antes de conectar: valida, trava `busy` e restaura janela minimizada.
async fn begin(
    bus: &EventBus,
    quality: &Quality,
    audio: AudioMode,
    audio_pid: Option<u32>,
    source: Option<&str>,
) -> Result<(Option<AudioSource>, Option<(AppSourceKind, u64)>), String> {
    validate(quality)?;
    let audio_source = audio_source(audio, audio_pid)?;
    let source = source.map(parse_source).transpose()?.map(|(k, id)| {
        let app_kind = match k { SourceKind::Screen => AppSourceKind::Screen, SourceKind::Window => AppSourceKind::Window };
        (app_kind, id)
    });
    emit_state(bus, ShareStateKind::Starting, None);
    if let Some((kind, id)) = source {
        let kind = match kind {
            AppSourceKind::Screen => AppSourceKind::Screen,
            AppSourceKind::Window => AppSourceKind::Window,
        };
        let _ = tokio::task::spawn_blocking(move || crate::sources::restore_if_minimized(kind, &id.to_string())).await;
    }
    Ok((audio_source, source))
}

/// Uma sessão que sobrou (o webview perdeu a sala sem chamar `stop_share`) é encerrada antes da nova,
/// senão a captura, o encoder e o áudio antigos ficariam rodando sem dono.
async fn discard_previous(state: &ShareState) {
    let previous = state.inner.current.lock().unwrap().take();
    if let Some(previous) = previous {
        teardown(previous).await;
    }
}

fn finish_start(bus: &EventBus, state: &ShareState, result: Result<ShareSession, String>) -> Result<(), String> {
    match result {
        Ok(session) => {
            *state.inner.current.lock().unwrap() = Some(session);
            emit_state(bus, ShareStateKind::Live, None);
            Ok(())
        }
        Err(message) => {
            emit_state(bus, ShareStateKind::Error, Some(message.clone()));
            Err(message)
        }
    }
}

impl ShareState {
    pub async fn start_share(
        &self,
        bus: EventBus,
        url: String,
        token: String,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u64,
        audio: AudioMode,
        audio_pid: Option<u32>,
        source: String,
    ) -> Result<(), String> {
        let quality = Quality { width, height, fps, bitrate };
        if self.inner.busy.swap(true, Ordering::SeqCst) {
            return Err("Você já está transmitindo.".to_owned());
        }
        let _busy = BusyGuard(&self.inner.busy);
        discard_previous(self).await;
        let source = (!source.is_empty()).then_some(source.as_str());
        let (audio_source, source) = begin(&bus, &quality, audio, audio_pid, source).await?;
        let result = connect_and_publish(&bus, self, url, token, quality, audio_source, source).await;
        finish_start(&bus, self, result)
    }

    /// Inicia a transmissão P2P: captura e encoder sobem já, cada espectador entra depois (`p2p_add_viewer`).
    pub async fn p2p_start_share(
        &self,
        bus: EventBus,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u64,
        audio: AudioMode,
        audio_pid: Option<u32>,
        source: String,
        max_bitrate: u64,
        on_viewer_state: StateCallback,
    ) -> Result<(), String> {
        let quality = Quality { width, height, fps, bitrate };
        if !(100_000..=50_000_000).contains(&max_bitrate) {
            return Err("Limite de bitrate P2P inválido.".to_owned());
        }
        if self.inner.busy.swap(true, Ordering::SeqCst) {
            return Err("Você já está transmitindo.".to_owned());
        }
        let _busy = BusyGuard(&self.inner.busy);
        discard_previous(self).await;
        let source = (!source.is_empty()).then_some(source.as_str());
        let (audio_source, source) = begin(&bus, &quality, audio, audio_pid, source).await?;
        let quality = Quality { bitrate: quality.bitrate.min(max_bitrate), ..quality };
        let result = start_p2p(&bus, self, quality, audio_source, source, on_viewer_state).await;
        finish_start(&bus, self, result)
    }
}

/// Cria a thread de captura e espera ela informar o tamanho da tela e se há encoder do Windows.
/// Devolve o canal para entregar o destino do vídeo (a captura só começa a enviar depois disso).
async fn spawn_capture(
    quality: Quality,
    source: Option<(AppSourceKind, u64)>,
    stop: &Arc<AtomicBool>,
    rpg: &Arc<AtomicBool>,
    error_tx: &tokio::sync::mpsc::UnboundedSender<String>,
) -> Result<(CaptureInfo, mpsc::Sender<Box<dyn VideoSink>>, Vec<JoinHandle<()>>), String> {
    let (size_tx, size_rx) = mpsc::channel::<Result<CaptureInfo, String>>();
    let (sink_tx, sink_rx) = mpsc::channel::<Box<dyn VideoSink>>();
    let mut threads = Vec::new();
    let source = source.map(|(kind, id)| {
        let kind = match kind {
            AppSourceKind::Screen => SourceKind::Screen,
            AppSourceKind::Window => SourceKind::Window,
        };
        (kind, id)
    });
    {
        let (stop, rpg, error_tx) = (stop.clone(), rpg.clone(), error_tx.clone());
        threads.push(std::thread::spawn(move || {
            capture_loop(quality, source, stop, rpg, size_tx, sink_rx, error_tx);
        }));
    }
    let size = tokio::task::spawn_blocking(move || size_rx.recv())
        .await
        .map_err(|_| "A captura da tela não iniciou.".to_owned())?
        .map_err(|_| "A captura da tela não iniciou.".to_owned())
        .and_then(|result| result);
    match size {
        Ok(info) => Ok((info, sink_tx, threads)),
        Err(message) => {
            stop.store(true, Ordering::SeqCst);
            join_threads(threads).await;
            Err(message)
        }
    }
}

/// Áudio do sistema: thread WASAPI -> canal -> `capture_frame` da fonte de áudio.
fn spawn_audio(
    mode: AudioSource,
    source: NativeAudioSource,
    stop: &Arc<AtomicBool>,
    muted: &Arc<AtomicBool>,
    error_tx: &tokio::sync::mpsc::UnboundedSender<String>,
    threads: &mut Vec<JoinHandle<()>>,
    tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<i16>>(32);
    let (stop, muted, error_tx) = (stop.clone(), muted.clone(), error_tx.clone());
    threads.push(std::thread::spawn(move || {
        if let Err(message) = run_loopback(mode, stop, muted, tx) {
            let _ = error_tx.send(message);
        }
    }));
    tasks.push(tokio::spawn(async move {
        while let Some(samples) = rx.recv().await {
            let frame = AudioFrame {
                data: Cow::Owned(samples),
                sample_rate: audio::SAMPLE_RATE,
                num_channels: audio::CHANNELS,
                samples_per_channel: 480,
            };
            if source.capture_frame(&frame).await.is_err() {
                break;
            }
        }
    }));
}

fn new_audio_source() -> NativeAudioSource {
    NativeAudioSource::new(
        AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false },
        audio::SAMPLE_RATE,
        audio::CHANNELS,
        100,
    )
}

/// Erros em andamento (captura, conexão): encerra a sessão e avisa a webview.
fn spawn_error_watcher(
    bus: &EventBus,
    state: &ShareState,
    id: u64,
    mut error_rx: tokio::sync::mpsc::UnboundedReceiver<String>,
) -> tokio::task::JoinHandle<()> {
    let (bus, state) = (bus.clone(), state.clone());
    tokio::spawn(async move {
        if let Some(message) = error_rx.recv().await {
            let session = {
                let mut current = state.inner.current.lock().unwrap();
                if current.as_ref().map(|s| s.id) == Some(id) { current.take() } else { None }
            };
            if let Some(session) = session {
                teardown(session).await;
                emit_state(&bus, ShareStateKind::Error, Some(message));
            }
        }
    })
}

async fn start_p2p(
    bus: &EventBus,
    state: &ShareState,
    quality: Quality,
    audio_mode: Option<AudioSource>,
    source: Option<(AppSourceKind, u64)>,
    on_viewer_state: StateCallback,
) -> Result<ShareSession, String> {
    let id = state.inner.next_id.fetch_add(1, Ordering::SeqCst);
    let stop = Arc::new(AtomicBool::new(false));
    let muted = Arc::new(AtomicBool::new(false));
    let rpg = Arc::new(AtomicBool::new(false));
    let (error_tx, error_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let (info, sink_tx, mut threads) = spawn_capture(quality, source, &stop, &rpg, &error_tx).await?;
    let (width, height) = info.size;
    let audio_source = audio_mode.is_some().then(new_audio_source);
    let hub = Arc::new(P2pHub::new(
        VideoResolution { width, height },
        info.encoded,
        quality.fps,
        quality.bitrate,
        audio_source.clone(),
        rpg.clone(),
    ));

    let mut tasks = Vec::new();
    if let (Some(mode), Some(source)) = (audio_mode, audio_source) {
        spawn_audio(mode, source, &stop, &muted, &error_tx, &mut threads, &mut tasks);
    }
    if sink_tx.send(hub.sink()).is_err() {
        stop.store(true, Ordering::SeqCst);
        join_threads(threads).await;
        return Err("A captura da tela terminou antes de começar.".to_owned());
    }
    tasks.push(spawn_error_watcher(bus, state, id, error_rx));
    Ok(ShareSession { id, stop, muted, kind: SessionKind::P2p { hub, on_viewer_state }, threads, tasks })
}

async fn connect_and_publish(
    bus: &EventBus,
    state: &ShareState,
    url: String,
    token: String,
    quality: Quality,
    audio_mode: Option<AudioSource>,
    source: Option<(AppSourceKind, u64)>,
) -> Result<ShareSession, String> {
    let id = state.inner.next_id.fetch_add(1, Ordering::SeqCst);
    let stop = Arc::new(AtomicBool::new(false));
    let muted = Arc::new(AtomicBool::new(false));
    let rpg = Arc::new(AtomicBool::new(false));
    let (error_tx, error_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let (info, sink_tx, mut threads) = spawn_capture(quality, source, &stop, &rpg, &error_tx).await?;
    let (width, height) = info.size;
    let resolution = VideoResolution { width, height };
    let source = if info.encoded {
        NativeVideoSource::new_encoded(resolution)
    } else {
        NativeVideoSource::new(resolution, true)
    };

    let mut room_options = RoomOptions::default();
    room_options.auto_subscribe = false;
    let connected = Room::connect(&url, &token, room_options).await;
    let (room, mut events) = match connected {
        Ok(pair) => pair,
        Err(error) => {
            stop.store(true, Ordering::SeqCst);
            join_threads(threads).await;
            return Err(format!("Não foi possível conectar ao servidor de mídia ({error})."));
        }
    };
    let room = Arc::new(room);

    let published = publish_tracks(&room, &source, info.encoded, &quality, audio_mode.is_some()).await;
    let (video, audio_pub, audio_source) = match published {
        Ok(tracks) => tracks,
        Err(message) => {
            stop.store(true, Ordering::SeqCst);
            join_threads(threads).await;
            let _ = room.close().await;
            return Err(message);
        }
    };

    rpg.store(is_rpg(&room.metadata()), Ordering::SeqCst);
    let mut tasks = Vec::new();

    {
        let (rpg, error_tx) = (rpg.clone(), error_tx.clone());
        tasks.push(tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                match event {
                    RoomEvent::RoomMetadataChanged { metadata, .. } => {
                        rpg.store(is_rpg(&metadata), Ordering::SeqCst);
                    }
                    RoomEvent::Disconnected { .. } => {
                        let _ = error_tx.send("A conexão com a sala foi encerrada.".to_owned());
                        break;
                    }
                    _ => {}
                }
            }
        }));
    }

    if let Some(source) = audio_source {
        spawn_audio(audio_mode.unwrap_or(AudioSource::System), source, &stop, &muted, &error_tx, &mut threads, &mut tasks);
    }

    if sink_tx.send(Box::new(SingleSink(source))).is_err() {
        stop.store(true, Ordering::SeqCst);
        join_threads(threads).await;
        let _ = room.close().await;
        return Err("A captura da tela terminou antes de começar.".to_owned());
    }

    tasks.push(spawn_error_watcher(bus, state, id, error_rx));

    Ok(ShareSession { id, stop, muted, kind: SessionKind::LiveKit { room, video, audio: audio_pub }, threads, tasks })
}

async fn publish_tracks(
    room: &Arc<Room>,
    source: &NativeVideoSource,
    encoded: bool,
    quality: &Quality,
    with_audio: bool,
) -> Result<(LocalTrackPublication, Option<LocalTrackPublication>, Option<NativeAudioSource>), String> {
    let video_track = LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source.clone()));
    let video = room
        .local_participant()
        .publish_track(
            LocalTrack::Video(video_track),
            TrackPublishOptions {
                source: TrackSource::Screenshare,
                video_codec: VideoCodec::H264,
                simulcast: false,
                // Frames já codificados pelo Windows: o libwebrtc só empacota (pass-through).
                video_encoder: if encoded { VideoEncoderBackend::PreEncoded } else { VideoEncoderBackend::Auto },
                video_encoding: Some(VideoEncoding {
                    max_bitrate: quality.bitrate,
                    max_framerate: quality.fps as f64,
                }),
                ..Default::default()
            },
        )
        .await
        .map_err(|error| format!("Não foi possível publicar a tela ({error})."))?;

    if !with_audio {
        return Ok((video, None, None));
    }
    let audio_source = new_audio_source();
    let audio_track = LocalAudioTrack::create_audio_track("screen-audio", RtcAudioSource::Native(audio_source.clone()));
    let audio = room
        .local_participant()
        .publish_track(
            LocalTrack::Audio(audio_track),
            TrackPublishOptions { source: TrackSource::ScreenshareAudio, ..Default::default() },
        )
        .await
        .map_err(|error| format!("Não foi possível publicar o som da tela ({error})."))?;
    Ok((video, Some(audio), Some(audio_source)))
}

async fn join_threads(threads: Vec<JoinHandle<()>>) {
    let _ = tokio::task::spawn_blocking(move || {
        for thread in threads {
            let _ = thread.join();
        }
    })
    .await;
}

async fn teardown(session: ShareSession) {
    session.stop.store(true, Ordering::SeqCst);
    for task in &session.tasks {
        task.abort();
    }
        match &session.kind {
            SessionKind::LiveKit { room, video, audio } => {
                let participant = room.local_participant();
                let _ = participant.unpublish_track(&video.sid()).await;
                if let Some(audio) = audio {
                    let _ = participant.unpublish_track(&audio.sid()).await;
                }
                let _ = room.close().await;
            }
            SessionKind::P2p { hub, .. } => hub.close_all(),
        }
    join_threads(session.threads).await;
}

impl ShareState {
    pub async fn stop_share(&self) {
        let session = self.inner.current.lock().unwrap().take();
        if let Some(session) = session {
            teardown(session).await;
        }
    }

    pub fn set_share_audio_muted(&self, muted: bool) -> Result<(), String> {
        let current = self.inner.current.lock().unwrap();
        let session = current.as_ref().ok_or("Você não está transmitindo.")?;
        match &session.kind {
            SessionKind::LiveKit { audio, .. } => {
                let audio = audio.as_ref().ok_or("Esta transmissão não tem áudio para mutar.")?;
                session.muted.store(muted, Ordering::SeqCst);
                if muted { audio.mute() } else { audio.unmute() }
            }
            SessionKind::P2p { hub, .. } => {
                if !hub.has_audio() {
                    return Err("Esta transmissão não tem áudio para mutar.".to_owned());
                }
                session.muted.store(muted, Ordering::SeqCst);
            }
        }
        Ok(())
    }

    pub fn p2p_set_rpg(&self, active: bool) -> Result<(), String> {
        self.p2p_hub()?.set_rpg(active);
        Ok(())
    }

    pub async fn p2p_add_viewer(
        &self,
        peer_id: String,
        ice_servers: Vec<crate::types::P2pIceServer>,
    ) -> Result<String, String> {
        let hub = self.p2p_hub()?;
        let on_state = self.p2p_state_callback()?;
        hub.add_viewer(&peer_id, ice_servers, on_state).await
    }

    pub async fn p2p_accept_answer(&self, peer_id: String, sdp: String) -> Result<(), String> {
        self.p2p_hub()?.accept_answer(&peer_id, &sdp).await
    }

    pub fn p2p_remove_viewer(&self, peer_id: String) {
        if let Ok(hub) = self.p2p_hub() {
            hub.remove_viewer(&peer_id);
        }
    }

    pub fn shutdown(&self) {
        let session = self.inner.current.lock().unwrap().take();
        if let Some(session) = session {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    teardown(session).await;
                });
            } else {
                std::thread::spawn(move || {
                    if let Ok(runtime) = tokio::runtime::Runtime::new() {
                        runtime.block_on(teardown(session));
                    }
                });
            }
        }
    }
}

/// Thread de captura: cria o Capturer, informa o tamanho e envia frames até `stop`.
fn capture_loop(
    quality: Quality,
    source_spec: Option<(SourceKind, u64)>,
    stop: Arc<AtomicBool>,
    rpg: Arc<AtomicBool>,
    size_tx: mpsc::Sender<Result<CaptureInfo, String>>,
    sink_rx: mpsc::Receiver<Box<dyn VideoSink>>,
    error_tx: tokio::sync::mpsc::UnboundedSender<String>,
) {
    // Sem fonte escolhida, usa a primeira tela.
    let spec = match source_spec {
        Some(spec) => Ok(spec),
        None => crate::media::capture::list(SourceKind::Screen).and_then(|screens| {
            screens.first().map(|screen| (SourceKind::Screen, screen.id())).ok_or_else(|| "Nenhuma tela encontrada.".to_owned())
        }),
    };
    let mut capturer = match spec.and_then(|(kind, id)| Capturer::new(kind, id)) {
        Ok(capturer) => capturer,
        Err(message) => {
            let _ = size_tx.send(Err(message));
            return;
        }
    };
    let (dst_w, dst_h) = target_size(capturer.size(), &quality);
    let interval = Duration::from_micros(1_000_000 / quality.fps as u64);
    // H.264 do Windows primeiro; se nenhum encoder funcionar, o libwebrtc codifica os frames crus.
    let mut encoder = match Encoder::new(dst_w, dst_h, quality.fps, quality.bitrate.min(u32::MAX as u64) as u32) {
        Ok(encoder) => Some(encoder),
        Err(message) => {
            eprintln!("[PartilharTela] Sem encoder H.264 do Windows ({message}); usando o do libwebrtc.");
            None
        }
    };
    let _ = size_tx.send(Ok(CaptureInfo { size: (dst_w, dst_h), encoded: encoder.is_some() }));
    let Ok(sink) = sink_rx.recv() else { return };

    let idle_resend = Duration::from_millis(500);
    let started = Instant::now();
    let mut last_sent = Instant::now() - interval;
    let mut last_frame: Option<(Vec<u8>, u32, u32)> = None;
    let mut nv12 = vec![0u8; (dst_w * dst_h * 3 / 2) as usize];
    let mut was_rpg = false;
    let mut want_key = false;

    while !stop.load(Ordering::Relaxed) {
        if encoder.is_some() {
            if sink.take_keyframe_request() {
                want_key = true;
            }
            if let (Some(rate), Some(encoder)) = (sink.take_rate_control_request(), encoder.as_mut()) {
                encoder.set_bitrate(rate.min(u32::MAX as u64) as u32);
            }
        }
        let wait = if want_key { 1 } else { interval.saturating_sub(last_sent.elapsed()).as_millis().max(1) as u32 };
        let fresh = match capturer.acquire(wait) {
            Ok(frame) => frame,
            Err(message) => {
                let _ = error_tx.send(message);
                return;
            }
        };
        if let Some(bgra) = fresh {
            let (w, h) = capturer.size();
            last_frame = Some((bgra, w, h));
        } else if !want_key && last_sent.elapsed() < idle_resend {
            continue;
        }
        if rpg.load(Ordering::Relaxed) || !sink.has_receivers() {
            // Modo RPG (ou P2P sem espectador): o vídeo não é enviado (o áudio continua).
            was_rpg = true;
            want_key = false;
            last_sent = Instant::now();
            continue;
        }
        if was_rpg {
            was_rpg = false;
            want_key = true;
        }
        if !want_key && last_sent.elapsed() < interval {
            continue;
        }
        let Some((bgra, w, h)) = last_frame.as_ref() else { continue };

        bgra_to_nv12(bgra, *w, *h, &mut nv12, dst_w, dst_h);
        let timestamp_us = started.elapsed().as_micros() as i64 + 1;

        if let Some(encoder) = encoder.as_mut() {
            let force = std::mem::take(&mut want_key);
            if force && !encoder.can_force_keyframe() {
                if let Err(message) = encoder.restart() {
                    let _ = error_tx.send(message);
                    return;
                }
            }
            match encoder.encode(&nv12, timestamp_us, force) {
                Ok(frames) => {
                    for frame in frames {
                        sink.send_encoded(&EncodedVideoFrame {
                            codec: EncodedVideoCodec::H264,
                            payload: &frame.data,
                            timestamp_us,
                            frame_type: if frame.key { EncodedFrameType::Key } else { EncodedFrameType::Delta },
                            resolution: VideoResolution { width: dst_w, height: dst_h },
                            frame_metadata: None,
                        });
                    }
                }
                Err(message) => {
                    let _ = error_tx.send(message);
                    return;
                }
            }
        } else {
            want_key = false;
            sink.send_raw(&nv12, dst_w, dst_h, timestamp_us);
        }
        last_sent = Instant::now();
    }
}
