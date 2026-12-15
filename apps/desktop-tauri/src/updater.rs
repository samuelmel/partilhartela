use std::path::PathBuf;
use std::time::Duration;

use futures_util::StreamExt;
use semver::Version;
use serde::Deserialize;

use crate::config::{APP_VERSION, UPDATER_ENDPOINT};
use crate::types::{AppEvent, EventBus, UpdateInfo};

#[derive(Debug, Deserialize)]
struct LatestJson {
    version: String,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    platforms: Platforms,
}

#[derive(Debug, Default, Deserialize)]
struct Platforms {
    #[serde(rename = "windows-x86_64", default)]
    windows_x86_64: Option<PlatformInfo>,
}

#[derive(Debug, Deserialize)]
struct PlatformInfo {
    url: String,
}

pub fn spawn_update_check(bus: EventBus) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        match check_for_update().await {
            Ok(Some(info)) => {
                eprintln!("[PartilharTela] Atualização disponível: {}", info.version);
                bus.send(AppEvent::UpdateAvailable(info));
            }
            Ok(None) => {
                eprintln!("[PartilharTela] Nenhuma atualização disponível.");
            }
            Err(err) => {
                eprintln!("[PartilharTela] Falha ao verificar atualização: {err}");
            }
        }
    });
}

async fn check_for_update() -> Result<Option<UpdateInfo>, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("PartilharTela/{APP_VERSION}"))
        .build()
        .map_err(|e| format!("cliente HTTP: {e}"))?;

    let latest: LatestJson = client
        .get(UPDATER_ENDPOINT)
        .send()
        .await
        .map_err(|e| format!("requisição: {e}"))?
        .error_for_status()
        .map_err(|e| format!("resposta: {e}"))?
        .json()
        .await
        .map_err(|e| format!("json inválido: {e}"))?;

    let latest_version = latest.version.trim().trim_start_matches('v').to_owned();
    let current = Version::parse(APP_VERSION.trim_start_matches('v'))
        .map_err(|e| format!("versão atual inválida: {e}"))?;
    let remote = Version::parse(&latest_version).map_err(|e| format!("versão remota inválida: {e}"))?;

    if remote <= current {
        return Ok(None);
    }

    let Some(platform) = latest.platforms.windows_x86_64 else {
        return Err("manifesto sem plataforma windows-x86_64".to_owned());
    };
    if platform.url.trim().is_empty() {
        return Err("manifesto sem URL do instalador".to_owned());
    }

    Ok(Some(UpdateInfo {
        version: latest_version,
        url: platform.url,
        notes: latest.notes.unwrap_or_default(),
    }))
}

pub fn spawn_download_and_install(info: UpdateInfo, bus: EventBus) {
    tokio::spawn(async move {
        match download_installer(&info, &bus).await {
            Ok(path) => {
                eprintln!("[PartilharTela] Instalador baixado em {}. Pronto para instalar.", path.display());
                bus.send(AppEvent::UpdateReadyToInstall(path));
            }
            Err(err) => {
                eprintln!("[PartilharTela] Falha ao baixar atualização: {err}");
                bus.send(AppEvent::UpdateError(
                    "Não foi possível instalar a atualização. Tente de novo em instantes.".into(),
                ));
            }
        }
    });
}

async fn download_installer(info: &UpdateInfo, bus: &EventBus) -> Result<PathBuf, String> {
    let client = reqwest::Client::builder()
        .user_agent(format!("PartilharTela/{APP_VERSION}"))
        .build()
        .map_err(|e| format!("cliente HTTP: {e}"))?;

    let response = client
        .get(&info.url)
        .send()
        .await
        .map_err(|e| format!("download: {e}"))?
        .error_for_status()
        .map_err(|e| format!("resposta do download: {e}"))?;

    let total = response.content_length();
    let mut downloaded: u64 = 0;
    let mut bytes: Vec<u8> = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut stream = response.bytes_stream();
    let mut last_pct: Option<u8> = None;

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("leitura do download: {e}"))?;
        downloaded += chunk.len() as u64;
        bytes.extend_from_slice(&chunk);

        let pct = total
            .filter(|t| *t > 0)
            .map(|t| ((downloaded.saturating_mul(100)) / t).min(100) as u8);
        if pct != last_pct {
            last_pct = pct;
            bus.send(AppEvent::UpdateProgress(pct));
        }
    }

    // Verifica cabeçalho MZ (executável Windows).
    if bytes.len() < 2 || &bytes[0..2] != b"MZ" {
        return Err("arquivo baixado não parece um instalador Windows válido (cabeçalho MZ ausente)".to_owned());
    }

    let temp = std::env::temp_dir();
    let safe_version: String = info
        .version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    let path = temp.join(format!("PartilharTela-setup-{safe_version}.exe"));

    tokio::fs::write(&path, &bytes)
        .await
        .map_err(|e| format!("salvar instalador: {e}"))?;

    Ok(path)
}
