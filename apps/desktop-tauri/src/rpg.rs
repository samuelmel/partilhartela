use std::fs;
use std::io::Cursor;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, ImageFormat};

use crate::config::rpg_last_image_path;
use crate::types::RgbaImageData;

const RPG_MAX_BYTES: usize = 4 * 1024 * 1024;
const RPG_MAX_DIM: u32 = 1920;

fn mime_from_extension(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg") | Some("jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        _ => None,
    }
}

fn mime_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}

fn rgba_from_dynamic(img: DynamicImage) -> RgbaImageData {
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    RgbaImageData {
        width,
        height,
        rgba: rgba.into_raw(),
    }
}

pub fn decode_image_rgba(bytes: &[u8]) -> Result<RgbaImageData, String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("Não foi possível ler a imagem ({e})."))?;
    Ok(rgba_from_dynamic(img))
}

fn encode_jpeg(img: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let mut out = Cursor::new(Vec::new());
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
    encoder
        .encode_image(img)
        .map_err(|e| format!("Não foi possível converter a imagem para JPEG ({e})."))?;
    Ok(out.into_inner())
}

pub fn prepare_rpg_image(path: &Path) -> Result<(String, Vec<u8>, RgbaImageData), String> {
    let bytes = fs::read(path).map_err(|e| format!("Não foi possível ler o arquivo da imagem ({e})."))?;
    let ext_mime = mime_from_extension(path);
    let bytes_mime = mime_from_bytes(&bytes);
    let mime = ext_mime.or(bytes_mime);

    if let Some(mime) = mime {
        let is_supported = matches!(mime, "image/png" | "image/jpeg" | "image/webp" | "image/gif");
        if is_supported && bytes.len() <= RPG_MAX_BYTES {
            let rgba = decode_image_rgba(&bytes)?;
            return Ok((mime.to_owned(), bytes, rgba));
        }
    }

    let mut img = image::load_from_memory(&bytes)
        .map_err(|e| format!("Não foi possível processar a imagem ({e})."))?;
    let (width, height) = img.dimensions();
    let max_side = width.max(height);
    if max_side > RPG_MAX_DIM {
        let scale = RPG_MAX_DIM as f32 / max_side as f32;
        let new_w = ((width as f32) * scale).round().max(1.0) as u32;
        let new_h = ((height as f32) * scale).round().max(1.0) as u32;
        img = img.resize(new_w, new_h, image::imageops::FilterType::Lanczos3);
    }

    // Remove alpha para JPEG usando fundo escuro neutro.
    let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
    let jpeg = encode_jpeg(&rgb, 88)?;
    let rgba = rgba_from_dynamic(rgb);
    Ok(("image/jpeg".to_owned(), jpeg, rgba))
}

pub fn save_last_rpg_image(bytes: &[u8]) {
    let path = rpg_last_image_path();
    if let Some(dir) = path.parent() {
        if let Err(err) = fs::create_dir_all(dir) {
            eprintln!("[PartilharTela] Não foi possível criar a pasta para salvar a imagem do RPG: {err}");
            return;
        }
    }
    if let Err(err) = fs::write(&path, bytes) {
        eprintln!("[PartilharTela] Não foi possível salvar a última imagem do RPG: {err}");
    }
}

pub fn load_last_rpg_image() -> Option<(String, Vec<u8>, RgbaImageData)> {
    let path = rpg_last_image_path();
    let bytes = match fs::read(&path) {
        Ok(b) if !b.is_empty() => b,
        Ok(_) => return None,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            eprintln!("[PartilharTela] Não foi possível ler a última imagem do RPG salva: {err}");
            return None;
        }
    };

    let mime = mime_from_bytes(&bytes).unwrap_or("image/jpeg").to_owned();
    match decode_image_rgba(&bytes) {
        Ok(rgba) => Some((mime, bytes, rgba)),
        Err(err) => {
            eprintln!("[PartilharTela] A última imagem do RPG salva está inválida: {err}");
            None
        }
    }
}
