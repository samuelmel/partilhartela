use std::sync::{Arc, Mutex};

use tokio::sync::mpsc;

use crate::api;
use crate::livekit_room::{self, LiveKitRoomConfig, LiveKitRoomHandle};
use crate::media::audio::{AudioPlaybackMixer, ChimeKind};
use crate::p2p_room::{self, P2pRoomConfig, P2pRoomHandle};
use crate::share::ShareState;
use crate::types::{
    AppEvent, ConnectionStatus, EnteredRoom, EventBus, P2pConfig, RoomGrant, RoomMode, RoomSnapshot, VideoFrameStore,
};

enum RoomInner {
    LiveKit(LiveKitRoomHandle),
    P2p(P2pRoomHandle),
}

pub struct RoomController {
    code: String,
    livekit_url: Option<String>,
    p2p_config: Option<P2pConfig>,
    auth_token: Option<String>,
    inner: RoomInner,
    snapshot: Arc<Mutex<RoomSnapshot>>,
    frame_store: Arc<VideoFrameStore>,
    mixer: Arc<AudioPlaybackMixer>,
    share_state: Arc<ShareState>,
    migrate_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl RoomController {
    pub fn snapshot(&self) -> Arc<Mutex<RoomSnapshot>> { self.snapshot.clone() }
    pub fn frame_store(&self) -> Arc<VideoFrameStore> { self.frame_store.clone() }
    pub fn mixer(&self) -> Arc<AudioPlaybackMixer> { self.mixer.clone() }
    pub fn share_state(&self) -> Arc<ShareState> { self.share_state.clone() }
    pub fn code(&self) -> &str { &self.code }
    pub fn livekit_url(&self) -> Option<String> { self.livekit_url.clone() }
    pub fn p2p_config(&self) -> Option<P2pConfig> { self.p2p_config.clone() }
    pub fn auth_token(&self) -> Option<String> { self.auth_token.clone() }


    pub async fn leave(&self) {
        if let Some(task) = self.migrate_task.lock().unwrap().take() { task.abort(); }
        match &self.inner {
            RoomInner::LiveKit(h) => h.disconnect().await,
            RoomInner::P2p(h) => h.disconnect().await,
        }
        self.frame_store.clear();
        self.mixer.clear_streams();
    }

    pub async fn announce_republish(&self) {
        match &self.inner {
            RoomInner::LiveKit(h) => h.announce_republish().await,
            RoomInner::P2p(h) => h.announce_republish(),
        }
    }

    pub fn set_p2p_sharing_state(&self, sharing: bool, has_audio: bool, muted: bool) {
        if let RoomInner::P2p(h) = &self.inner {
            h.set_sharing_state(sharing, has_audio, muted);
        }
    }
}

pub struct EnterRoomParams {
    pub code: String,
    pub nickname: String,
    pub auth_token: Option<String>,
    pub create: bool,
    pub bus: EventBus,
    pub share_state: Arc<ShareState>,
}

pub async fn enter_room(params: EnterRoomParams) -> Result<(RoomController, EnteredRoom), String> {
    let grant = if params.create {
        api::create_room(&params.nickname, params.auth_token.as_deref()).await.map_err(|e| e.message().to_owned())?
    } else {
        api::join_room(&params.code, &params.nickname, params.auth_token.as_deref(), false).await.map_err(|e| e.message().to_owned())?
    };
    connect_with_grant(params.bus, params.share_state, params.nickname, params.auth_token, grant, None).await
}

pub(crate) async fn connect_with_grant(
    bus: EventBus,
    share_state: Arc<ShareState>,
    nickname: String,
    auth_token: Option<String>,
    grant: RoomGrant,
    notice: Option<String>,
) -> Result<(RoomController, EnteredRoom), String> {
    let livekit_url = grant.livekit_url.clone();
    let p2p_config = grant.p2p.clone();
    let controller_auth = auth_token.clone();
    let snapshot = Arc::new(Mutex::new(RoomSnapshot::default()));

    let frame_store = Arc::new(VideoFrameStore::default());
    let mixer = AudioPlaybackMixer::new();
    let (migrate_tx, mut migrate_rx) = mpsc::unbounded_channel::<String>();

    let inner = match grant.mode {
        RoomMode::LiveKit => {
            let livekit_url = grant.livekit_url.clone().ok_or_else(|| "Servidor de midia nao informado.".to_owned())?;
            let token = grant.token.clone().ok_or_else(|| "Token da sala nao informado.".to_owned())?;
            let on_migrate = Arc::new(move |code: String| { let _ = migrate_tx.send(code); });
            let cfg = LiveKitRoomConfig {
                url: livekit_url.clone(),
                token: token.clone(),
                code: grant.code.clone(),
                local_identity: grant.identity.clone(),
                bus: bus.clone(),
                snapshot: snapshot.clone(),
                frame_store: frame_store.clone(),
                mixer: mixer.clone(),
                on_migrate_to_p2p: on_migrate,
            };
            match livekit_room::connect_livekit(cfg).await {
                Ok(handle) => RoomInner::LiveKit(handle),
                Err(err) => {
                    // automatic fallback on 429/quota
                    let (diag, quota) = api::diagnose_livekit_failure(&livekit_url, &token).await;
                    if quota {
                        let fallback = api::join_room(&grant.code, &nickname, auth_token.as_deref(), true).await.map_err(|e| e.message().to_owned())?;
                        if fallback.mode == RoomMode::P2p {
                            let p2p = fallback.p2p.clone().ok_or_else(|| "Configuracao P2P ausente.".to_owned())?;
                            let handle = p2p_room::connect_p2p(P2pRoomConfig {
                                code: fallback.code.clone(), nickname: nickname.clone(), identity: fallback.identity.clone(),
                                auth_token: auth_token.clone(), config: p2p, bus: bus.clone(), snapshot: snapshot.clone(), frame_store: frame_store.clone(), mixer: mixer.clone(), share_state: share_state.clone(),
                            }).await?;
                            let entered = EnteredRoom { code: fallback.code.clone(), nickname: nickname.clone(), host_key: fallback.host_key.clone(), notice: Some(format!("{diag} A sala passou para conexao direta.")), mode: RoomMode::P2p };
                            let controller = RoomController {
                                code: fallback.code,
                                livekit_url: None,
                                p2p_config: fallback.p2p.clone(),
                                auth_token: controller_auth,
                                inner: RoomInner::P2p(handle),
                                snapshot,
                                frame_store,
                                mixer,
                                share_state,
                                migrate_task: Mutex::new(None),
                            };
                            return Ok((controller, entered));

                        }
                    }
                    return Err(err);
                }
            }
        }
        RoomMode::P2p => {
            let p2p = grant.p2p.clone().ok_or_else(|| "Configuracao P2P ausente.".to_owned())?;
            let handle = p2p_room::connect_p2p(P2pRoomConfig {
                code: grant.code.clone(), nickname: nickname.clone(), identity: grant.identity.clone(), auth_token: auth_token.clone(),
                config: p2p, bus: bus.clone(), snapshot: snapshot.clone(), frame_store: frame_store.clone(), mixer: mixer.clone(), share_state: share_state.clone(),
            }).await?;
            RoomInner::P2p(handle)
        }
    };

    let entered = EnteredRoom { code: grant.code.clone(), nickname: nickname.clone(), host_key: grant.host_key.clone(), notice, mode: grant.mode };
    let controller = RoomController {
        code: grant.code.clone(),
        livekit_url,
        p2p_config,
        auth_token: controller_auth,
        inner,
        snapshot: snapshot.clone(),
        frame_store: frame_store.clone(),
        mixer: mixer.clone(),
        share_state: share_state.clone(),
        migrate_task: Mutex::new(None),
    };


    // Background poll for LiveKit -> P2P migration and RPG image fetch
    if entered.mode == RoomMode::LiveKit {
        let code = grant.code.clone();
        let bus2 = bus.clone();
        let snapshot2 = snapshot.clone();
        let auth2 = auth_token.clone();
        let nick2 = entered.nickname.clone();
        let task = tokio::spawn(async move {
            let mut last_rpg: Option<u64> = None;
            loop {
                tokio::select! {
                    Some(_code) = migrate_rx.recv() => {
                        // Ask server for P2P grant
                        if let Ok(fallback) = api::join_room(&code, &nick2, auth2.as_deref(), true).await {
                            if fallback.mode == RoomMode::P2p {
                                bus2.send(AppEvent::RoomMigratedToP2p { code: code.clone(), notice: "O servidor de midia atingiu o limite; a sala passou para conexao direta.".to_owned() });
                                let _ = fallback;
                            }
                        }
                        // migration wiring is handled by UI/controller owner; we emit event.
                    }
                    _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {
                        // poll room mode
                        if let Some(mode) = api::fetch_room_mode(&code).await {
                            if mode == RoomMode::P2p {
                                bus2.send(AppEvent::RoomMigratedToP2p { code: code.clone(), notice: "O servidor de midia atingiu o limite; a sala passou para conexao direta.".to_owned() });
                            }
                        }
                        // fetch RPG image if version changed
                        let ver = snapshot2.lock().unwrap().rpg_version;
                        if ver != last_rpg {
                            if let Some(v) = ver {
                                last_rpg = Some(v);
                                match crate::api::fetch_rpg_image(&code, v).await {
                                    Ok(bytes) => match crate::rpg::decode_image_rgba(&bytes) { Ok(img) => bus2.send(AppEvent::RpgImageLoaded { version: v, result: Ok(img) }), Err(e) => bus2.send(AppEvent::RpgImageLoaded { version: v, result: Err(e) }) },
                                    Err(e) => bus2.send(AppEvent::RpgImageLoaded { version: v, result: Err(e) }),
                                }
                            } else { last_rpg = None; }
                        }
                    }
                }
            }
        });
        *controller.migrate_task.lock().unwrap() = Some(task);
    }

    // initial RPG fetch for P2P/LiveKit current state
    let ver = controller.snapshot.lock().unwrap().rpg_version;
    if let Some(v) = ver {
        let code = controller.code.clone(); let bus3 = bus.clone();
        tokio::spawn(async move {
            match crate::api::fetch_rpg_image(&code, v).await {
                Ok(bytes) => match crate::rpg::decode_image_rgba(&bytes) { Ok(img) => bus3.send(AppEvent::RpgImageLoaded { version: v, result: Ok(img) }), Err(e) => bus3.send(AppEvent::RpgImageLoaded { version: v, result: Err(e) }) },
                Err(e) => bus3.send(AppEvent::RpgImageLoaded { version: v, result: Err(e) }),
            }
        });
    }

    Ok((controller, entered))
}

