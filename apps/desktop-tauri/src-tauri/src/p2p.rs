// Modo P2P (docs/p2p.md, seção 5): um `PeerConnection` do libwebrtc por espectador, todos alimentados
// pelo mesmo encoder H.264 do Windows (backend `PreEncoded`) e pela mesma fonte de áudio Opus.
// A webview faz o WebSocket de sinalização e repassa oferta/resposta por estes comandos.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::peer_connection::{IceGatheringState, OfferOptions, PeerConnection, PeerConnectionState};
use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
use libwebrtc::peer_connection_factory::{ContinualGatheringPolicy, IceServer, PeerConnectionFactory, RtcConfiguration};
use libwebrtc::rtp_parameters::RtpEncodingParameters;
use libwebrtc::rtp_sender::VideoEncoderBackend;
use libwebrtc::rtp_transceiver::{RtpTransceiverDirection, RtpTransceiverInit};
use libwebrtc::session_description::{SdpType, SessionDescription};
use libwebrtc::video_frame::EncodedVideoFrame;
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_source::VideoResolution;
use libwebrtc::MediaType;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};

use crate::share::{nv12_frame, ShareState, VideoSink};

/// Limite da coleta de candidatos ICE (sem trickle: a oferta só sai com tudo coletado).
const ICE_GATHER_LIMIT: Duration = Duration::from_secs(3);
/// Id de stream compartilhado por vídeo e áudio, para o navegador agrupá-los em um só `MediaStream`.
const STREAM_ID: &str = "partilhartela";

/// Aceita `urls` como lista ou como texto único (as duas formas existem no WebRTC).
#[derive(Deserialize)]
#[serde(untagged)]
enum Urls {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
pub struct IceServerArg {
    urls: Urls,
    username: Option<String>,
    credential: Option<String>,
}

impl IceServerArg {
    #[cfg(test)]
    pub fn new(urls: Vec<String>) -> Self {
        Self { urls: Urls::Many(urls), username: None, credential: None }
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ViewerStatePayload {
    peer_id: String,
    state: &'static str,
}

/// Chamado com "connected" | "failed" | "closed" a cada mudança de estado de um espectador.
pub type StateCallback = Arc<dyn Fn(&str, &'static str) + Send + Sync>;

struct ViewerSlot {
    id: String,
    source: NativeVideoSource,
    /// Último bitrate-alvo pedido por este espectador (controle de congestionamento).
    last_rate: Option<u64>,
}

type Viewers = Arc<Mutex<Vec<ViewerSlot>>>;

pub struct P2pHub {
    factory: PeerConnectionFactory,
    resolution: VideoResolution,
    encoded: bool,
    fps: u32,
    /// min(qualidade escolhida, limite P2P por espectador).
    max_bitrate: u64,
    audio: Option<NativeAudioSource>,
    viewers: Viewers,
    peers: Mutex<HashMap<String, PeerConnection>>,
    /// Espectador novo (ou recém-conectado): a captura precisa mandar um quadro-chave.
    new_viewer: Arc<AtomicBool>,
    rpg: Arc<AtomicBool>,
}

impl P2pHub {
    pub fn new(
        resolution: VideoResolution,
        encoded: bool,
        fps: u32,
        max_bitrate: u64,
        audio: Option<NativeAudioSource>,
        rpg: Arc<AtomicBool>,
    ) -> Self {
        Self {
            factory: PeerConnectionFactory::default(),
            resolution,
            encoded,
            fps,
            max_bitrate,
            audio,
            viewers: Arc::new(Mutex::new(Vec::new())),
            peers: Mutex::new(HashMap::new()),
            new_viewer: Arc::new(AtomicBool::new(false)),
            rpg,
        }
    }

    pub fn has_audio(&self) -> bool {
        self.audio.is_some()
    }

    pub fn set_rpg(&self, active: bool) {
        self.rpg.store(active, Ordering::SeqCst);
    }

    /// Destino de vídeo para o loop de captura compartilhado com o modo LiveKit.
    pub fn sink(&self) -> Box<dyn VideoSink> {
        Box::new(P2pSink { viewers: self.viewers.clone(), new_viewer: self.new_viewer.clone(), cap: self.max_bitrate })
    }

    /// Cria o `PeerConnection` do espectador e devolve o SDP da oferta com o ICE já coletado.
    pub async fn add_viewer(
        &self,
        peer_id: &str,
        ice_servers: Vec<IceServerArg>,
        on_state: StateCallback,
    ) -> Result<String, String> {
        // Pedido repetido do mesmo espectador (nova tentativa): descarta a conexão antiga.
        self.remove_viewer(peer_id);

        let mut config = RtcConfiguration::default();
        config.continual_gathering_policy = ContinualGatheringPolicy::GatherOnce;
        config.ice_servers = ice_servers
            .into_iter()
            .filter(|server| !matches!(&server.urls, Urls::Many(urls) if urls.is_empty()))
            .map(|server| IceServer {
                urls: match server.urls {
                    Urls::One(url) => vec![url],
                    Urls::Many(urls) => urls,
                },
                username: server.username.unwrap_or_default(),
                password: server.credential.unwrap_or_default(),
            })
            .collect();
        let pc = self
            .factory
            .create_peer_connection(config)
            .map_err(|error| format!("Não foi possível criar a conexão direta ({error})."))?;

        let resolution = VideoResolution { width: self.resolution.width, height: self.resolution.height };
        let source = if self.encoded {
            NativeVideoSource::new_encoded(resolution)
        } else {
            NativeVideoSource::new(resolution, true)
        };
        let video_track = self.factory.create_video_track("screen", source.clone());
        let transceiver = pc
            .add_transceiver(
                MediaStreamTrack::Video(video_track),
                RtpTransceiverInit {
                    direction: RtpTransceiverDirection::SendOnly,
                    stream_ids: vec![STREAM_ID.to_owned()],
                    send_encodings: vec![RtpEncodingParameters {
                        max_bitrate: Some(self.max_bitrate),
                        max_framerate: Some(self.fps as f64),
                        ..Default::default()
                    }],
                },
            )
            .map_err(|error| format!("Não foi possível preparar o vídeo ({error})."))?;
        if self.encoded {
            // Frames já codificados pelo Windows: o libwebrtc só empacota (pass-through).
            transceiver.sender().set_video_encoder_backend(VideoEncoderBackend::PreEncoded);
        }
        transceiver
            .set_codec_preferences(h264_preferences(&self.factory)?)
            .map_err(|error| format!("Não foi possível escolher o H.264 ({error})."))?;

        if let Some(audio) = &self.audio {
            let audio_track = self.factory.create_audio_track("screen-audio", audio.clone());
            pc.add_transceiver(
                MediaStreamTrack::Audio(audio_track),
                RtpTransceiverInit {
                    direction: RtpTransceiverDirection::SendOnly,
                    stream_ids: vec![STREAM_ID.to_owned()],
                    send_encodings: vec![],
                },
            )
            .map_err(|error| format!("Não foi possível preparar o som ({error})."))?;
        }

        {
            let (on_state, new_viewer, id) = (on_state, self.new_viewer.clone(), peer_id.to_owned());
            pc.on_connection_state_change(Some(Box::new(move |state| match state {
                PeerConnectionState::Connected => {
                    // Conectou: o espectador precisa de um quadro-chave para começar a decodificar.
                    new_viewer.store(true, Ordering::SeqCst);
                    on_state(&id, "connected");
                }
                PeerConnectionState::Failed => on_state(&id, "failed"),
                PeerConnectionState::Closed => on_state(&id, "closed"),
                _ => {}
            })));
        }

        let gathered = Arc::new(tokio::sync::Notify::new());
        {
            let gathered = gathered.clone();
            pc.on_ice_gathering_state_change(Some(Box::new(move |_| gathered.notify_one())));
        }

        // Sem trickle: o libwebrtc 0.4 só expõe `current_local_description` (vazia até chegar a resposta),
        // então os candidatos coletados são injetados no SDP da oferta.
        let candidates = Arc::new(std::sync::Mutex::new(Vec::<(i32, String)>::new()));
        {
            let candidates = candidates.clone();
            pc.on_ice_candidate(Some(Box::new(move |candidate| {
                candidates.lock().unwrap().push((candidate.sdp_mline_index(), candidate.candidate()));
            })));
        }

        let result = async {
            let offer = pc
                .create_offer(OfferOptions::default())
                .await
                .map_err(|error| format!("Não foi possível criar a oferta ({error})."))?;
            let base_sdp = offer.to_string();
            pc.set_local_description(offer)
                .await
                .map_err(|error| format!("Não foi possível aplicar a oferta ({error})."))?;
            wait_ice_gathered(&pc, &gathered).await;
            let collected = candidates.lock().unwrap().clone();
            Ok::<String, String>(inject_candidates(&base_sdp, &collected))
        }
        .await;
        let sdp = match result {
            Ok(sdp) => sdp,
            Err(message) => {
                pc.close();
                return Err(message);
            }
        };

        self.viewers.lock().unwrap().push(ViewerSlot { id: peer_id.to_owned(), source, last_rate: None });
        self.peers.lock().unwrap().insert(peer_id.to_owned(), pc);
        self.new_viewer.store(true, Ordering::SeqCst);
        Ok(sdp)
    }

    pub async fn accept_answer(&self, peer_id: &str, sdp: &str) -> Result<(), String> {
        let pc = self
            .peers
            .lock()
            .unwrap()
            .get(peer_id)
            .cloned()
            .ok_or_else(|| "Espectador desconhecido.".to_owned())?;
        let answer = SessionDescription::parse(sdp, SdpType::Answer)
            .map_err(|error| format!("Resposta de conexão inválida ({error:?})."))?;
        pc.set_remote_description(answer)
            .await
            .map_err(|error| format!("Não foi possível aplicar a resposta ({error})."))?;
        self.new_viewer.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Fecha a conexão de um espectador (ignora ids desconhecidos).
    pub fn remove_viewer(&self, peer_id: &str) {
        self.viewers.lock().unwrap().retain(|slot| slot.id != peer_id);
        let pc = self.peers.lock().unwrap().remove(peer_id);
        if let Some(pc) = pc {
            // Remoção pedida pelo webview: sem evento "closed", que chegaria atrasado e derrubaria o
            // pedido novo do mesmo espectador.
            pc.on_connection_state_change(None);
            pc.close();
        }
    }

    pub fn close_all(&self) {
        self.viewers.lock().unwrap().clear();
        let peers: Vec<PeerConnection> = self.peers.lock().unwrap().drain().map(|(_, pc)| pc).collect();
        for pc in peers {
            pc.on_connection_state_change(None);
            pc.close();
        }
    }

    /// Conexão de um espectador (estatísticas e testes).
    #[cfg(test)]
    pub fn peer(&self, peer_id: &str) -> Option<PeerConnection> {
        self.peers.lock().unwrap().get(peer_id).cloned()
    }
}

/// H.264 com `profile-level-id=42e01f` primeiro (compatível com os navegadores), depois as demais variantes.
fn h264_preferences(factory: &PeerConnectionFactory) -> Result<Vec<libwebrtc::rtp_parameters::RtpCodecCapability>, String> {
    let mut preferred = Vec::new();
    let mut others = Vec::new();
    for codec in factory.get_rtp_sender_capabilities(MediaType::Video).codecs {
        if !codec.mime_type.eq_ignore_ascii_case("video/h264") {
            continue;
        }
        if codec.sdp_fmtp_line.as_deref().is_some_and(|line| line.contains("profile-level-id=42e01f")) {
            preferred.push(codec);
        } else {
            others.push(codec);
        }
    }
    preferred.append(&mut others);
    if preferred.is_empty() {
        return Err("Este Windows não tem H.264 disponível para a conexão direta.".to_owned());
    }
    Ok(preferred)
}

/// Acrescenta as linhas `a=candidate` (e `a=end-of-candidates`) ao fim de cada seção `m=` que recebeu candidatos.
fn inject_candidates(sdp: &str, candidates: &[(i32, String)]) -> String {
    let mut sections: Vec<Vec<&str>> = vec![Vec::new()];
    for line in sdp.split("
").filter(|line| !line.is_empty()) {
        if line.starts_with("m=") {
            sections.push(Vec::new());
        }
        sections.last_mut().unwrap().push(line);
    }
    let mut out = String::with_capacity(sdp.len() + candidates.len() * 128);
    for (index, lines) in sections.iter().enumerate() {
        for line in lines {
            out.push_str(line);
            out.push_str("
");
        }
        // Seção 0 é o cabeçalho da sessão; a seção `m=` de índice N é `sections[N + 1]`.
        let Some(mline) = index.checked_sub(1) else { continue };
        let mut any = false;
        for (_, candidate) in candidates.iter().filter(|(line_index, _)| *line_index as usize == mline) {
            out.push_str("a=");
            out.push_str(candidate.trim_start_matches("a="));
            out.push_str("
");
            any = true;
        }
        if any {
            out.push_str("a=end-of-candidates
");
        }
    }
    out
}

/// Espera `iceGatheringState == complete`, no máximo `ICE_GATHER_LIMIT`; depois disso usa o que foi coletado.
async fn wait_ice_gathered(pc: &PeerConnection, changed: &tokio::sync::Notify) {
    let deadline = Instant::now() + ICE_GATHER_LIMIT;
    loop {
        if pc.ice_gathering_state() == IceGatheringState::Complete {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || tokio::time::timeout(left, changed.notified()).await.is_err() {
            eprintln!("[PartilharTela] A coleta de candidatos ICE passou de 3 s; seguindo com o que existe.");
            return;
        }
    }
}

/// Fan-out do encoder único para todos os espectadores.
struct P2pSink {
    viewers: Viewers,
    new_viewer: Arc<AtomicBool>,
    cap: u64,
}

impl VideoSink for P2pSink {
    fn has_receivers(&self) -> bool {
        !self.viewers.lock().unwrap().is_empty()
    }

    fn send_encoded(&self, frame: &EncodedVideoFrame<'_>) {
        for slot in self.viewers.lock().unwrap().iter() {
            slot.source.capture_encoded_frame(frame);
        }
    }

    fn send_raw(&self, nv12: &[u8], width: u32, height: u32, timestamp_us: i64) {
        for slot in self.viewers.lock().unwrap().iter() {
            slot.source.capture_frame(&nv12_frame(nv12, width, height, timestamp_us));
        }
    }

    fn take_keyframe_request(&self) -> bool {
        // Consome o pedido de todos (sem curto-circuito), senão um PLI ficaria pendente.
        let mut wanted = self.new_viewer.swap(false, Ordering::SeqCst);
        for slot in self.viewers.lock().unwrap().iter() {
            wanted |= slot.source.take_keyframe_request();
        }
        wanted
    }

    fn take_rate_control_request(&self) -> Option<u64> {
        let mut viewers = self.viewers.lock().unwrap();
        let mut any_new = false;
        for slot in viewers.iter_mut() {
            if let Some(request) = slot.source.take_rate_control_request() {
                slot.last_rate = Some(request.target_bitrate_bps);
                any_new = true;
            }
        }
        // Um encoder só serve todos: vale o menor pedido entre os espectadores, nunca acima do limite.
        any_new.then(|| viewers.iter().filter_map(|slot| slot.last_rate).min().unwrap_or(self.cap).min(self.cap))
    }
}

#[tauri::command]
pub async fn p2p_add_viewer(
    app: AppHandle,
    state: State<'_, ShareState>,
    peer_id: String,
    ice_servers: Vec<IceServerArg>,
) -> Result<String, String> {
    let hub = state.p2p_hub()?;
    let on_state: StateCallback = Arc::new(move |peer_id, state| {
        let _ = app.emit("p2p-viewer-state", ViewerStatePayload { peer_id: peer_id.to_owned(), state });
    });
    hub.add_viewer(&peer_id, ice_servers, on_state).await
}

#[tauri::command]
pub async fn p2p_accept_answer(state: State<'_, ShareState>, peer_id: String, sdp: String) -> Result<(), String> {
    state.p2p_hub()?.accept_answer(&peer_id, &sdp).await
}

#[tauri::command]
pub async fn p2p_remove_viewer(state: State<'_, ShareState>, peer_id: String) -> Result<(), String> {
    // Sem transmissão P2P não há o que remover: não é erro (o espectador pode sair depois do fim).
    if let Ok(hub) = state.p2p_hub() {
        hub.remove_viewer(&peer_id);
    }
    Ok(())
}

// Teste de ponta a ponta no mesmo processo: encoder H.264 real do Windows com frames sintéticos ->
// `P2pHub::add_viewer` (a mesma função do comando) -> receptor local -> `get_stats`.
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use libwebrtc::peer_connection::{AnswerOptions, IceGatheringState};
    use libwebrtc::peer_connection_factory::RtcConfiguration;
    use libwebrtc::rtp_transceiver::{RtpTransceiverDirection, RtpTransceiverInit};
    use libwebrtc::session_description::{SdpType, SessionDescription};
    use libwebrtc::stats::RtcStats;
    use libwebrtc::video_frame::{EncodedFrameType, EncodedVideoCodec, EncodedVideoFrame};
    use libwebrtc::video_source::VideoResolution;
    use libwebrtc::MediaType;

    use super::*;
    use crate::media::encoder::Encoder;

    const W: u32 = 640;
    const H: u32 = 360;
    const FPS: u32 = 30;

    /// Gradiente que se move: dá trabalho de verdade ao encoder.
    fn synthetic_nv12(tick: u32, buffer: &mut [u8]) {
        let luma = (W * H) as usize;
        for y in 0..H as usize {
            for x in 0..W as usize {
                buffer[y * W as usize + x] = ((x as u32 + y as u32 + tick * 4) & 0xFF) as u8;
            }
        }
        for (index, value) in buffer[luma..].iter_mut().enumerate() {
            *value = if index % 2 == 0 { 100 + (tick & 0x1F) as u8 } else { 150 };
        }
    }

    #[test]
    fn oferta_resposta_e_h264_chega_ao_receptor() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let hub = Arc::new(P2pHub::new(
            VideoResolution { width: W, height: H },
            true,
            FPS,
            2_500_000,
            None,
            Arc::new(AtomicBool::new(false)),
        ));

        // Thread do encoder: mesma passagem dos frames do `capture_loop` (encode -> sink).
        let stop = Arc::new(AtomicBool::new(false));
        let pusher = {
            let (sink, stop) = (hub.sink(), stop.clone());
            std::thread::spawn(move || {
                let mut encoder = Encoder::new(W, H, FPS, 2_500_000).expect("encoder H.264 do Windows");
                let mut nv12 = vec![0u8; (W * H * 3 / 2) as usize];
                let mut tick = 0u32;
                let mut want_key = false;
                while !stop.load(Ordering::Relaxed) {
                    want_key |= sink.take_keyframe_request();
                    let _ = sink.take_rate_control_request();
                    synthetic_nv12(tick, &mut nv12);
                    let timestamp_us = tick as i64 * 1_000_000 / FPS as i64 + 1;
                    let force = std::mem::take(&mut want_key);
                    for frame in encoder.encode(&nv12, timestamp_us, force).expect("encode") {
                        sink.send_encoded(&EncodedVideoFrame {
                            codec: EncodedVideoCodec::H264,
                            payload: &frame.data,
                            timestamp_us,
                            frame_type: if frame.key { EncodedFrameType::Key } else { EncodedFrameType::Delta },
                            resolution: VideoResolution { width: W, height: H },
                            frame_metadata: None,
                        });
                    }
                    tick += 1;
                    std::thread::sleep(Duration::from_millis(1000 / FPS as u64));
                }
                // O encoder cai aqui: exercita o Drop corrigido (soltar o MFT antes do MFShutdown).
            })
        };

        let outcome = runtime.block_on(async {
            // Espectador: PeerConnection receptor no mesmo processo (sem servidores STUN: só candidatos locais).
            let factory = PeerConnectionFactory::default();
            let receiver = factory.create_peer_connection(RtcConfiguration::default()).unwrap();
            receiver
                .add_transceiver_for_media(
                    MediaType::Video,
                    RtpTransceiverInit {
                        direction: RtpTransceiverDirection::RecvOnly,
                        stream_ids: vec![],
                        send_encodings: vec![],
                    },
                )
                .unwrap();
            // A resposta do receptor também espera o ICE completo.
            let gathered = Arc::new(tokio::sync::Notify::new());
            {
                let gathered = gathered.clone();
                receiver.on_ice_gathering_state_change(Some(Box::new(move |_| gathered.notify_one())));
            }

            let states = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
            let on_state: StateCallback = {
                let states = states.clone();
                Arc::new(move |_, state| states.lock().unwrap().push(state))
            };
            let offer_sdp = hub.add_viewer("viewer-1", vec![IceServerArg::new(vec![])], on_state).await.expect("oferta");
            assert!(offer_sdp.contains("m=video"), "oferta sem vídeo:\n{offer_sdp}");
            assert!(offer_sdp.contains("H264"), "oferta sem H.264:\n{offer_sdp}");
            assert!(offer_sdp.contains("a=candidate"), "oferta sem candidatos ICE (coleta incompleta):\n{offer_sdp}");
            println!("[teste] oferta com {} bytes; fmtp: {:?}", offer_sdp.len(), offer_sdp.lines().filter(|l| l.contains("fmtp")).collect::<Vec<_>>());

            receiver.set_remote_description(SessionDescription::parse(&offer_sdp, SdpType::Offer).unwrap()).await.unwrap();
            let answer = receiver.create_answer(AnswerOptions::default()).await.unwrap();
            receiver.set_local_description(answer).await.unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                while receiver.ice_gathering_state() != IceGatheringState::Complete {
                    gathered.notified().await;
                }
            })
            .await;
            let answer_sdp = receiver.current_local_description().expect("resposta").to_string();
            hub.accept_answer("viewer-1", &answer_sdp).await.expect("aceitar resposta");

            // Dá tempo para conectar e fluir.
            let mut best = None;
            for _ in 0..30 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let mut codec_mime = String::new();
                let mut inbound = None;
                let stats = receiver.get_stats().await.unwrap();
                for stat in &stats {
                    match stat {
                        RtcStats::Codec(codec) if codec.codec.mime_type.to_lowercase().contains("h264") => {
                            codec_mime = codec.codec.mime_type.clone();
                        }
                        RtcStats::InboundRtp(rtp) if rtp.stream.kind == "video" => inbound = Some(rtp.clone()),
                        _ => {}
                    }
                }
                if let Some(rtp) = inbound {
                    if rtp.received.packets_received > 200 && !codec_mime.is_empty() {
                        best = Some((codec_mime, rtp));
                        break;
                    }
                }
            }
            let sent = hub.peer("viewer-1").unwrap().get_stats().await.unwrap();
            let outbound = sent.iter().find_map(|stat| match stat {
                RtcStats::OutboundRtp(rtp) if rtp.stream.kind == "video" => Some(rtp.clone()),
                _ => None,
            });
            hub.remove_viewer("viewer-1");
            receiver.close();
            let states = states.lock().unwrap().clone();
            (best, outbound, states)
        });

        stop.store(true, Ordering::SeqCst);
        pusher.join().expect("thread do encoder terminou sem falha");

        let (best, outbound, states) = outcome;
        let outbound = outbound.expect("estatística de envio");
        println!(
            "[teste] enviados: pacotes={} bytes={} quadros={} chaves={}",
            outbound.sent.packets_sent, outbound.sent.bytes_sent, outbound.outbound.frames_encoded, outbound.outbound.key_frames_encoded
        );
        let (mime, inbound) = best.expect("nenhum pacote H.264 chegou ao receptor em 15 s");
        println!(
            "[teste] recebidos: codec={} pacotes={} perdidos={} bytes={} quadros decodificados={} chaves={} {}x{}",
            mime,
            inbound.received.packets_received,
            inbound.received.packets_lost,
            inbound.inbound.bytes_received,
            inbound.inbound.frames_decoded,
            inbound.inbound.key_frames_decoded,
            inbound.inbound.frame_width,
            inbound.inbound.frame_height
        );
        println!("[teste] estados do espectador: {states:?}");
        assert!(mime.to_lowercase().contains("h264"));
        assert!(inbound.received.packets_received > 200);
        assert!(states.contains(&"connected"));
    }
}
