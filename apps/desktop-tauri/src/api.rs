use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;

use crate::config::token_server_url;
use crate::types::{normalize_room_code, P2pConfig, P2pIceServer, RgbaImageData, RoomGrant, RoomMode};

#[derive(Debug)]
pub enum ApiError {
    SessionExpired(String),
    RoomGone(String),
    RateLimited(String),
    Other(String),
}

impl ApiError {
    pub fn message(&self) -> &str {
        match self {
            Self::SessionExpired(msg) | Self::RoomGone(msg) | Self::RateLimited(msg) | Self::Other(msg) => msg,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ErrorResponse {
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RoomGrantResponse {
    code: String,
    room_name: String,
    identity: String,
    token: Option<String>,
    livekit_url: Option<String>,
    host_key: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    p2p: Option<P2pConfigWire>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct P2pConfigWire {
    signal_url: String,
    ticket: String,
    #[serde(default)]
    ice_servers: Vec<P2pIceServer>,
    #[serde(default = "default_p2p_bitrate")]
    max_bitrate: u64,
    #[serde(default = "default_p2p_viewers")]
    max_viewers: usize,
}

fn default_p2p_bitrate() -> u64 { 2_500_000 }
fn default_p2p_viewers() -> usize { 8 }

fn parse_mode(mode: Option<&str>) -> RoomMode {
    match mode.unwrap_or("livekit").trim().to_ascii_lowercase().as_str() {
        "p2p" => RoomMode::P2p,
        _ => RoomMode::LiveKit,
    }
}

fn grant_from_wire(w: RoomGrantResponse) -> RoomGrant {
    RoomGrant {
        code: w.code,
        room_name: w.room_name,
        identity: w.identity,
        token: w.token,
        livekit_url: w.livekit_url,
        host_key: w.host_key,
        mode: parse_mode(w.mode.as_deref()),
        p2p: w.p2p.map(|p| P2pConfig {
            signal_url: p.signal_url,
            ticket: p.ticket,
            ice_servers: p.ice_servers,
            max_bitrate: p.max_bitrate,
            max_viewers: p.max_viewers,
        }),
    }
}

fn body_error_message(status: StatusCode, body: &str, fallback: &str) -> String {
    serde_json::from_str::<ErrorResponse>(body)
        .ok()
        .and_then(|e| e.error)
        .filter(|e| !e.trim().is_empty())
        .unwrap_or_else(|| format!("{fallback} ({status})"))
}

fn classify_api_error(status: StatusCode, body: &str, fallback: &str) -> ApiError {
    let msg = body_error_message(status, body, fallback);
    match status {
        StatusCode::UNAUTHORIZED => ApiError::SessionExpired(msg),
        StatusCode::NOT_FOUND => ApiError::RoomGone(msg),
        StatusCode::TOO_MANY_REQUESTS => ApiError::RateLimited(
            "Muitas tentativas em pouco tempo. Aguarde um momento e tente de novo.".to_owned(),
        ),
        _ => ApiError::Other(msg),
    }
}

fn auth_header(builder: reqwest::RequestBuilder, auth_token: Option<&str>) -> reqwest::RequestBuilder {
    if let Some(token) = auth_token.filter(|t| !t.trim().is_empty()) {
        builder.bearer_auth(token)
    } else {
        builder
    }
}

async fn read_json_or_error<T: for<'de> Deserialize<'de>>(resp: reqwest::Response, fallback: &str) -> Result<T, ApiError> {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(classify_api_error(status, &body, fallback));
    }
    serde_json::from_str::<T>(&body).map_err(|e| ApiError::Other(format!("{fallback}: resposta inválida ({e}).")))
}

pub async fn create_room(nickname: &str, auth_token: Option<&str>) -> Result<RoomGrant, ApiError> {
    let client = reqwest::Client::new();
    let url = format!("{}/rooms", token_server_url());
    let resp = auth_header(client.post(url).json(&serde_json::json!({ "nickname": nickname })), auth_token)
        .send()
        .await
        .map_err(|e| ApiError::Other(format!("Não foi possível criar a sala ({e}).")))?;
    let wire: RoomGrantResponse = read_json_or_error(resp, "Não foi possível criar a sala").await?;
    Ok(grant_from_wire(wire))
}

pub async fn join_room(code: &str, nickname: &str, auth_token: Option<&str>, livekit_failed: bool) -> Result<RoomGrant, ApiError> {
    let normalized = normalize_room_code(code);
    if !crate::types::is_valid_room_code(&normalized) {
        return Err(ApiError::Other("Código de sala inválido. Use 6 caracteres alfanuméricos (ex: ABC123).".to_owned()));
    }
    let client = reqwest::Client::new();
    let url = format!("{}/rooms/{}/token", token_server_url(), normalized);
    let body = serde_json::json!({
        "nickname": nickname,
        "livekitFailed": livekit_failed
    });
    let resp = auth_header(client.post(url).json(&body), auth_token)
        .send()
        .await
        .map_err(|e| ApiError::Other(format!("Não foi possível entrar na sala ({e}).")))?;
    let wire: RoomGrantResponse = read_json_or_error(resp, "Não foi possível entrar na sala").await?;
    Ok(grant_from_wire(wire))
}

pub async fn request_share_grant(code: &str, nickname: &str, share_of: &str, auth_token: Option<&str>) -> Result<(String, String), ApiError> {
    let normalized = normalize_room_code(code);
    if !crate::types::is_valid_room_code(&normalized) {
        return Err(ApiError::Other("Código de sala inválido. Use 6 caracteres alfanuméricos (ex: ABC123).".to_owned()));
    }
    let client = reqwest::Client::new();
    let url = format!("{}/rooms/{}/token", token_server_url(), normalized);
    let body = serde_json::json!({
        "nickname": nickname,
        "share": true,
        "shareOf": share_of
    });
    let resp = auth_header(client.post(url).json(&body), auth_token)
        .send()
        .await
        .map_err(|e| ApiError::Other(format!("Não foi possível preparar a transmissão ({e}).")))?;

    #[derive(Debug, Deserialize)]
    struct ShareGrantResponse { token: Option<String> }
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(classify_api_error(status, &text, "Não foi possível preparar a transmissão"));
    }
    let wire: ShareGrantResponse = serde_json::from_str(&text)
        .map_err(|e| ApiError::Other(format!("Não foi possível preparar a transmissão: resposta inválida ({e}).")))?;
    let token = wire.token.ok_or_else(|| ApiError::Other("O servidor não devolveu o token de transmissão.".to_owned()))?;
    Ok((token, normalized))
}

pub async fn fetch_room_mode(code: &str) -> Option<RoomMode> {
    let normalized = normalize_room_code(code);
    if !crate::types::is_valid_room_code(&normalized) {
        return None;
    }
    let client = reqwest::Client::new();
    let url = format!("{}/rooms/{}/mode", token_server_url(), normalized);
    let resp = client.get(url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    #[derive(Debug, Deserialize)]
    struct ModeResponse { mode: Option<String> }
    let body: ModeResponse = resp.json().await.ok()?;
    Some(parse_mode(body.mode.as_deref()))
}

pub async fn diagnose_livekit_failure(livekit_url: &str, token: &str) -> (String, bool) {
    let base = livekit_url
        .trim()
        .replace("wss://", "https://")
        .replace("ws://", "http://")
        .trim_end_matches('/')
        .to_owned();
    if base.is_empty() {
        return ("Não foi possível confirmar a conexão com o servidor de mídia.".to_owned(), false);
    }
    let encoded: String = url::form_urlencoded::byte_serialize(token.as_bytes()).collect();
    let url = format!("{base}/rtc/v1/validate?access_token={encoded}");
    let client = match reqwest::Client::builder().timeout(Duration::from_secs(5)).build() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("[PartilharTela] Falha ao montar cliente HTTP para validar LiveKit: {err}");
            return ("Não foi possível confirmar a conexão com o servidor de mídia.".to_owned(), false);
        }
    };

    match client.get(url).send().await {
        Ok(resp) if resp.status() == StatusCode::TOO_MANY_REQUESTS => (
            "O servidor de mídia está no limite de conexões no momento. Tente de novo em instantes.".to_owned(),
            true,
        ),
        Ok(resp) if resp.status().is_success() => (
            "Não foi possível conectar ao servidor de mídia.".to_owned(),
            false,
        ),
        Ok(resp) => (
            format!("Não foi possível conectar ao servidor de mídia ({}).", resp.status()),
            false,
        ),
        Err(err) => {
            eprintln!("[PartilharTela] Falha ao validar LiveKit: {err}");
            ("Não foi possível confirmar a conexão com o servidor de mídia.".to_owned(), false)
        }
    }
}

pub async fn upload_rpg_image(code: &str, host_key: &str, mime: &str, bytes: Vec<u8>) -> Result<(), String> {
    let normalized = normalize_room_code(code);
    let client = reqwest::Client::new();
    let url = format!("{}/rooms/{}/rpg", token_server_url(), normalized);
    let resp = client
        .put(url)
        .header("X-Host-Key", host_key)
        .header("Content-Type", mime)
        .body(bytes)
        .send()
        .await
        .map_err(|e| format!("Não foi possível enviar a imagem do RPG ({e})."))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(body_error_message(status, &body, "Não foi possível enviar a imagem do RPG"));
    }
    Ok(())
}

pub async fn delete_rpg_image(code: &str, host_key: &str) -> Result<(), String> {
    let normalized = normalize_room_code(code);
    let client = reqwest::Client::new();
    let url = format!("{}/rooms/{}/rpg", token_server_url(), normalized);
    let resp = client
        .delete(url)
        .header("X-Host-Key", host_key)
        .send()
        .await
        .map_err(|e| format!("Não foi possível remover a imagem do RPG ({e})."))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(body_error_message(status, &body, "Não foi possível remover a imagem do RPG"));
    }
    Ok(())
}

pub async fn fetch_rpg_image(code: &str, version: u64) -> Result<Vec<u8>, String> {
    let normalized = normalize_room_code(code);
    let client = reqwest::Client::new();
    let url = format!("{}/rooms/{}/rpg/image?v={version}", token_server_url(), normalized);
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Não foi possível carregar a imagem do RPG ({e})."))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(body_error_message(status, &body, "Não foi possível carregar a imagem do RPG"));
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| format!("Não foi possível carregar a imagem do RPG ({e})."))
}

pub async fn fetch_avatar_rgba(url: &str) -> Option<RgbaImageData> {
    let safe = crate::types::sanitize_avatar_url(Some(url))?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(10)).build().ok()?;
    let resp = client.get(safe).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    crate::rpg::decode_image_rgba(&bytes).ok()
}
