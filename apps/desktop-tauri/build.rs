use std::fs;
use std::path::Path;

fn load_env_file(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
    let Ok(contents) = fs::read_to_string(path) else {
        return;
    };
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"').trim_matches('\'');
        if key == "VITE_TOKEN_SERVER_URL" && std::env::var_os("PARTILHARTELA_TOKEN_SERVER_URL").is_none() {
            println!("cargo:rustc-env=PARTILHARTELA_TOKEN_SERVER_URL={value}");
        }
        if key == "VITE_WEB_APP_URL" && std::env::var_os("PARTILHARTELA_WEB_APP_URL").is_none() {
            println!("cargo:rustc-env=PARTILHARTELA_WEB_APP_URL={value}");
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=PARTILHARTELA_TOKEN_SERVER_URL");
    println!("cargo:rerun-if-env-changed=PARTILHARTELA_WEB_APP_URL");

    if let Ok(val) = std::env::var("PARTILHARTELA_TOKEN_SERVER_URL") {
        println!("cargo:rustc-env=PARTILHARTELA_TOKEN_SERVER_URL={val}");
    }
    if let Ok(val) = std::env::var("PARTILHARTELA_WEB_APP_URL") {
        println!("cargo:rustc-env=PARTILHARTELA_WEB_APP_URL={val}");
    }

    // Mantém compatibilidade com os .env em apps/desktop/.env(.production)
    load_env_file(Path::new("../desktop/.env"));
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        load_env_file(Path::new("../desktop/.env.production"));
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icons/icon.ico");
        let _ = res.compile();
    }
}
