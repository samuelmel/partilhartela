use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener as StdTcpListener;
use std::sync::Mutex;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use url::Url;

use crate::config::{discord_session_path, token_server_url};
use crate::types::{AppEvent, DiscordSession, EventBus};
use crate::win32::{focus_current_process_window, open_url};

const LOOPBACK_PORT: u16 = 53134;
const LOOPBACK_REDIRECT: &str = "http://127.0.0.1:53134/callback";
const PROTOCOL_REDIRECT: &str = "partilhartela://auth/callback";
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

struct Pending {
    state: String,
    tx: oneshot::Sender<Result<String, String>>,
}

#[derive(Default)]
pub struct AuthState {
    pending: Mutex<Option<Pending>>,
    pending_join: Mutex<Option<String>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthorizeResult {
    code: String,
    code_verifier: String,
    redirect_uri: String,
}

#[derive(Debug)]
pub enum VoiceRoomError {
    Expired(String),
    Message(String),
}

fn random_token(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buffer);
    URL_SAFE_NO_PAD.encode(buffer)
}

fn valid_code(code: &str) -> bool {
    (10..=200).contains(&code.len()) && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Resposta do Discord (loopback ou protocolo). Ignora o que não bate com o `state` pendente.
/// Devolve `true` quando era o login concluído com sucesso.
fn handle_callback(state: &AuthState, query: &[(String, String)]) -> bool {
    let get = |name: &str| query.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
    let mut guard = state.pending.lock().unwrap();
    if guard.as_ref().map(|p| Some(&p.state) == get("state").as_ref()) != Some(true) {
        return false;
    }
    let pending = guard.take().unwrap();
    drop(guard);
    let result = if let Some(error) = get("error") {
        Err(if error == "access_denied" {
            "Login com Discord cancelado.".to_owned()
        } else {
            format!("O Discord recusou o login ({error}).")
        })
    } else if let Some(code) = get("code").filter(|code| valid_code(code)) {
        Ok(code)
    } else {
        Err("O Discord não devolveu um código de login válido.".to_owned())
    };
    let ok = result.is_ok();
    let _ = pending.tx.send(result);
    ok
}

fn done_page(ok: bool) -> String {
    let text = if ok {
        "Login concluído. Pode voltar ao PartilharTela."
    } else {
        "Login não concluído. Volte ao PartilharTela e tente de novo."
    };
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>PartilharTela</title>\
         <body style=\"font-family:system-ui;background:#1b1c20;color:#ececf1;display:grid;place-items:center;min-height:100vh;margin:0\">\
         <p>{text}</p></body>"
    )
}

async fn serve_loopback(listener: TcpListener, state: std::sync::Arc<AuthState>) {
    loop {
        let Ok((mut stream, _)) = listener.accept().await else { return };
        let mut buffer = vec![0u8; 8192];
        let read = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buffer)).await {
            Ok(Ok(read)) => read,
            _ => continue,
        };
        let request = String::from_utf8_lossy(&buffer[..read]);
        let target = request.lines().next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or("/");
        let parsed = Url::parse(&format!("http://127.0.0.1{target}"));
        let (status, body) = match parsed {
            Ok(url) if url.path() == "/callback" => {
                let query: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
                let ok = handle_callback(&state, &query) && query.iter().any(|(key, _)| key == "code");
                ("200 OK", done_page(ok))
            }
            _ => ("404 Not Found", String::new()),
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
    }
}

async fn authorize_discord(client_id: &str, state: std::sync::Arc<AuthState>) -> Result<AuthorizeResult, String> {
    if !(15..=22).contains(&client_id.len()) || !client_id.chars().all(|c| c.is_ascii_digit()) {
        return Err("O servidor não informou um Client ID do Discord válido.".to_owned());
    }

    let code_verifier = random_token(48);
    let code_challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()));
    let oauth_state = random_token(24);
    let (tx, rx) = oneshot::channel();
    {
        let mut pending = state.pending.lock().unwrap();
        if let Some(old) = pending.take() {
            let _ = old.tx.send(Err("Login substituído por uma nova tentativa.".to_owned()));
        }
        *pending = Some(Pending { state: oauth_state.clone(), tx });
    }

    let listener = TcpListener::bind(("127.0.0.1", LOOPBACK_PORT)).await.ok();
    let redirect_uri = if listener.is_some() { LOOPBACK_REDIRECT } else { PROTOCOL_REDIRECT };
    let server = listener.map(|listener| tokio::spawn(serve_loopback(listener, state.clone())));

    let mut authorize = Url::parse("https://discord.com/oauth2/authorize").map_err(|e| e.to_string())?;
    authorize
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("scope", "identify")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("state", &oauth_state)
        .append_pair("code_challenge", &code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("prompt", "none");

    let outcome = if open_url(authorize.as_str()).is_err() {
        Err("Não foi possível abrir o navegador para o login.".to_owned())
    } else {
        match tokio::time::timeout(TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err("Login substituído por uma nova tentativa.".to_owned()),
            Err(_) => Err("O login com Discord não foi concluído a tempo.".to_owned()),
        }
    };

    {
        let mut pending = state.pending.lock().unwrap();
        if pending.as_ref().map(|p| p.state == oauth_state) == Some(true) {
            *pending = None;
        }
    }
    if let Some(server) = server {
        server.abort();
    }

    outcome.map(|code| AuthorizeResult { code, code_verifier, redirect_uri: redirect_uri.to_owned() })
}

impl AuthState {
    /// `partilhartela://join/CODIGO` entra na sala; `partilhartela://auth/callback` conclui o login.
    pub fn handle_deep_link(&self, link: &str, bus: &EventBus) {
        let Ok(url) = Url::parse(link) else { return };
        if url.scheme() != "partilhartela" {
            return;
        }
        let mut parts: Vec<String> = Vec::new();
        if let Some(host) = url.host_str() {
            parts.push(host.to_owned());
        }
        parts.extend(url.path().split('/').filter(|part| !part.is_empty()).map(str::to_owned));

        if parts.first().map(String::as_str) == Some("auth") && parts.get(1).map(String::as_str) == Some("callback") {
            let query: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
            handle_callback(self, &query);
            focus_current_process_window();
            return;
        }

        let code = (parts.first().map(String::as_str) == Some("join"))
            .then(|| parts.get(1).map(|code| code.to_uppercase()))
            .flatten()
            .filter(|code| code.len() == 6 && code.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
        let Some(code) = code else { return };
        *self.pending_join.lock().unwrap() = Some(code.clone());
        focus_current_process_window();
        bus.send(AppEvent::DeepLinkJoin(code));
    }

    pub fn consume_pending_join(&self) -> Option<String> {
        self.pending_join.lock().unwrap().take()
    }
}

// ---------- Sessão cifrada com o DPAPI ----------

fn session_file() -> Result<std::path::PathBuf, String> {
    let path = discord_session_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Não foi possível criar a pasta de dados ({e})."))?;
    }
    Ok(path)
}

mod dpapi {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};

    fn take_blob(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let data = unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec() };
        unsafe {
            let _ = LocalFree(Some(HLOCAL(blob.pbData as *mut core::ffi::c_void)));
        }
        data
    }

    pub fn protect(plain: &[u8]) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB { cbData: plain.len() as u32, pbData: plain.as_ptr() as *mut u8 };
        let mut output = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptProtectData(&input, None, None, None, None, 0, &mut output) }.ok()?;
        Some(take_blob(output))
    }

    pub fn unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB { cbData: cipher.len() as u32, pbData: cipher.as_ptr() as *mut u8 };
        let mut output = CRYPT_INTEGER_BLOB::default();
        unsafe { CryptUnprotectData(&input, None, None, None, None, 0, &mut output) }.ok()?;
        Some(take_blob(output))
    }
}

pub fn save_session(value: &DiscordSession) -> Result<(), String> {
    let json = serde_json::to_string(value).map_err(|_| "Sessão inválida.".to_owned())?;
    if json.is_empty() || json.len() > 8192 {
        return Err("Sessão inválida.".to_owned());
    }
    let cipher = dpapi::protect(json.as_bytes()).ok_or(
        "Este computador não permite guardar a sessão com segurança; você vai precisar entrar de novo ao reabrir o app.",
    )?;
    std::fs::write(session_file()?, cipher).map_err(|e| format!("Não foi possível salvar a sessão ({e})."))
}

pub fn load_session() -> Option<DiscordSession> {
    let cipher = std::fs::read(session_file().ok()?).ok()?;
    let plain = dpapi::unprotect(&cipher)?;
    serde_json::from_slice::<DiscordSession>(&plain).ok()
}

pub fn clear_session() -> Result<(), String> {
    let path = session_file()?;
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Não foi possível apagar a sessão ({error}).")),
    }
}

#[derive(Debug, Deserialize)]
struct DiscordConfigResponse {
    #[serde(default)]
    enabled: bool,
    #[serde(rename = "clientId")]
    client_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ErrorResponse {
    error: Option<String>,
}

fn api_error_message(status: reqwest::StatusCode, body: &str, fallback: &str) -> String {
    serde_json::from_str::<ErrorResponse>(body)
        .ok()
        .and_then(|e| e.error)
        .filter(|e| !e.trim().is_empty())
        .unwrap_or_else(|| format!("{fallback} ({status})"))
}

pub async fn startup_load_session() -> Option<DiscordSession> {
    let session = load_session()?;
    let client = reqwest::Client::new();
    let url = format!("{}/me", token_server_url());
    let response = match client
        .get(url)
        .bearer_auth(&session.session_token)
        .send()
        .await
    {
        Ok(r) => r,
        Err(err) => {
            eprintln!("[PartilharTela] Falha ao validar sessão do Discord na inicialização: {err}");
            return Some(session);
        }
    };

    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        let _ = clear_session();
        return None;
    }

    if !response.status().is_success() {
        eprintln!("[PartilharTela] /me retornou status inesperado na inicialização: {}", response.status());
        return Some(session);
    }

    #[derive(Debug, Deserialize)]
    struct MeResponse { user: crate::types::DiscordUser }
    match response.json::<MeResponse>().await {
        Ok(me) => {
            let refreshed = DiscordSession { session_token: session.session_token, user: me.user };
            let _ = save_session(&refreshed);
            Some(refreshed)
        }
        Err(err) => {
            eprintln!("[PartilharTela] Resposta inválida de /me na inicialização: {err}");
            Some(session)
        }
    }
}

pub async fn login_with_discord(auth_state: std::sync::Arc<AuthState>) -> Result<DiscordSession, String> {
    let client = reqwest::Client::new();
    let config_url = format!("{}/auth/discord/config", token_server_url());
    let config_resp = client
        .get(config_url)
        .send()
        .await
        .map_err(|e| format!("Não foi possível consultar a configuração do login com Discord ({e})."))?;
    let config_status = config_resp.status();
    let config_body = config_resp.text().await.unwrap_or_default();
    if !config_status.is_success() {
        return Err(api_error_message(config_status, &config_body, "Não foi possível consultar a configuração do login com Discord"));
    }
    let config: DiscordConfigResponse = serde_json::from_str(&config_body)
        .map_err(|e| format!("Resposta inválida da configuração do Discord ({e})."))?;
    if !config.enabled {
        return Err("O login com Discord não está disponível neste servidor.".to_owned());
    }
    let client_id = config
        .client_id
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| "O servidor não informou um Client ID do Discord válido.".to_owned())?;

    let auth = authorize_discord(&client_id, auth_state).await?;

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ExchangeBody<'a> {
        code: &'a str,
        code_verifier: &'a str,
        redirect_uri: &'a str,
    }

    let exchange_url = format!("{}/auth/discord/exchange", token_server_url());
    let exchange_resp = client
        .post(exchange_url)
        .json(&ExchangeBody {
            code: &auth.code,
            code_verifier: &auth.code_verifier,
            redirect_uri: &auth.redirect_uri,
        })
        .send()
        .await
        .map_err(|e| format!("Não foi possível concluir o login com Discord ({e})."))?;
    let exchange_status = exchange_resp.status();
    let exchange_body = exchange_resp.text().await.unwrap_or_default();
    if !exchange_status.is_success() {
        return Err(api_error_message(exchange_status, &exchange_body, "Não foi possível concluir o login com Discord"));
    }

    let session: DiscordSession = serde_json::from_str(&exchange_body)
        .map_err(|e| format!("Resposta inválida do login com Discord ({e})."))?;
    save_session(&session)?;
    Ok(session)
}

pub async fn logout_discord(session: Option<&DiscordSession>) {
    let _ = clear_session();
    let Some(session) = session else { return };
    let client = reqwest::Client::new();
    let url = format!("{}/auth/logout", token_server_url());
    match client.post(url).bearer_auth(&session.session_token).send().await {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => eprintln!("[PartilharTela] Falha ao encerrar sessão no servidor: {}", resp.status()),
        Err(err) => eprintln!("[PartilharTela] Falha ao encerrar sessão no servidor: {err}"),
    }
}

pub async fn fetch_voice_room(token: &str) -> Result<String, VoiceRoomError> {
    let client = reqwest::Client::new();
    let url = format!("{}/me/voice-room", token_server_url());
    let response = client
        .get(url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| VoiceRoomError::Message(format!("Não foi possível consultar seu canal de voz no Discord ({e}).")))?;

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        let msg = api_error_message(status, &body, "Sua sessão do Discord expirou. Entre com o Discord de novo.");
        return Err(VoiceRoomError::Expired(msg));
    }
    if !status.is_success() {
        return Err(VoiceRoomError::Message(api_error_message(status, &body, "Não foi possível consultar seu canal de voz no Discord")));
    }

    #[derive(Debug, Deserialize)]
    struct VoiceRoomResponse { code: String }
    let parsed: VoiceRoomResponse = serde_json::from_str(&body)
        .map_err(|e| VoiceRoomError::Message(format!("Resposta inválida do servidor ({e}).")))?;
    let code = crate::types::normalize_room_code(&parsed.code);
    if !crate::types::is_valid_room_code(&code) {
        return Err(VoiceRoomError::Message("O servidor retornou um código de sala inválido.".to_owned()));
    }
    Ok(code)
}
