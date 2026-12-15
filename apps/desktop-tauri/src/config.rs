use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub const APP_TITLE: &str = "PartilharTela";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEEP_LINK_SCHEME: &str = "partilhartela";
pub const UPDATER_ENDPOINT: &str =
    "https://github.com/samuelmel/partilhartela/releases/latest/download/latest.json";

pub fn token_server_url() -> &'static str {
    option_env!("PARTILHARTELA_TOKEN_SERVER_URL")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http://localhost:8787")
        .trim_end_matches('/')
}

pub fn web_app_url() -> &'static str {
    option_env!("PARTILHARTELA_WEB_APP_URL")
        .map(str::trim)
        .unwrap_or("")
        .trim_end_matches('/')
}

pub fn invite_text(code: &str) -> String {
    let base = web_app_url();
    if base.is_empty() {
        code.to_owned()
    } else {
        format!("{base}/?room={code}")
    }
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("PartilharTela");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn discord_session_path() -> PathBuf {
    app_data_dir().join("discord-session.bin")
}

pub fn rpg_last_image_path() -> PathBuf {
    app_data_dir().join("rpg-last-image.bin")
}

pub fn prefs_path() -> PathBuf {
    app_data_dir().join("prefs.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppPrefs {
    pub nickname: String,
    pub listener_volume: f32,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            nickname: String::new(),
            listener_volume: 1.0,
        }
    }
}

impl AppPrefs {
    pub fn load() -> Self {
        let Ok(raw) = fs::read_to_string(prefs_path()) else {
            return Self::default();
        };
        let mut prefs: Self = serde_json::from_str(&raw).unwrap_or_default();
        prefs.listener_volume = prefs.listener_volume.clamp(0.0, 1.0);
        prefs
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(prefs_path(), json);
        }
    }
}
