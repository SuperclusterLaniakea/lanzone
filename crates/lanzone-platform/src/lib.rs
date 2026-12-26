//! 平台能力：原生文件对话框、屏幕共享采集、托盘与开机自启（Phase 6 补齐托盘/自启）。

pub mod camera;
pub mod input;
pub mod screen;
pub mod sound;
pub mod system;

use std::path::PathBuf;

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn pick_impl(_title: &str, _folder: bool) -> Option<PathBuf> {
    // Android 由 Kotlin SAF 提供文件选择，Rust 侧不调用原生对话框。
    None
}

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
fn pick_impl(title: &str, folder: bool) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().set_title(title);
    if folder {
        dialog.pick_folder()
    } else {
        dialog.pick_file()
    }
}

/// 选择一个文件（用于向对端发送）。
pub fn pick_file() -> Option<PathBuf> {
    pick_impl("选择要发送的文件", false)
}

/// 选择一个文件夹（用于向对端发送整个目录树）。
pub fn pick_folder() -> Option<PathBuf> {
    pick_impl("选择要发送的文件夹", true)
}

/// 选择另存为目录（用于 `SaveAsDialog` 接收策略）。
pub fn pick_save_dir() -> Option<PathBuf> {
    pick_impl("选择接收目录", true)
}

/// 选择头像图片（PNG/JPG/WebP）。
pub fn pick_avatar_image() -> Option<PathBuf> {
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
    {
        rfd::FileDialog::new()
            .set_title("选择头像图片")
            .add_filter("图片", &["png", "jpg", "jpeg", "webp", "bmp"])
            .pick_file()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

/// 魔数识别图片格式，不依赖文件扩展名（Android 相册/SAF 返回的 URI 常无扩展名）。
pub fn detect_image_format(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        Some("bmp")
    } else {
        None
    }
}

/// 为聊天内联图片准备字节：按魔数识别真实格式；超过 `max_bytes` 时逐级缩放为 JPEG。
/// 返回 `(图片字节, MIME)`，便于直接 base64 内联发送。
pub fn prepare_chat_image(input: &[u8], max_bytes: usize) -> Result<(Vec<u8>, String), String> {
    let format = detect_image_format(input)
        .ok_or_else(|| "不是受支持的图片格式".to_string())?;
    if input.len() <= max_bytes {
        let mime = format!("image/{format}");
        return Ok((input.to_vec(), mime));
    }
    let img = image::load_from_memory(input)
        .map_err(|e| format!("解码图片失败: {e}"))?;
    for max_side in [1600u32, 1280, 960, 720, 480] {
        let resized = if img.width().max(img.height()) > max_side {
            img.resize(max_side, max_side, image::imageops::FilterType::Lanczos3)
        } else {
            img.clone()
        };
        let mut out = std::io::Cursor::new(Vec::new());
        resized
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .map_err(|e| format!("压缩图片失败: {e}"))?;
        let bytes = out.into_inner();
        if bytes.len() <= max_bytes {
            return Ok((bytes, "image/jpeg".into()));
        }
    }
    Err("图片过大，压缩后仍超出内联上限".into())
}

/// 将任意图片裁剪为中心正方形并缩放到 `size x size` PNG，返回 PNG 字节。
pub fn normalize_avatar_png(input: &std::path::Path, size: u32) -> Result<Vec<u8>, String> {
    use image::{imageops::FilterType, ImageEncoder};
    let img = image::open(input).map_err(|e| format!("读取头像失败: {e}"))?.to_rgba8();
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("头像图片为空".into());
    }
    let side = w.min(h);
    let left = (w - side) / 2;
    let top = (h - side) / 2;
    let cropped = image::imageops::crop_imm(&img, left, top, side, side).to_image();
    let resized = image::DynamicImage::ImageRgba8(cropped)
        .resize_exact(size, size, FilterType::Lanczos3);
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            resized.as_bytes(),
            size,
            size,
            image::ColorType::Rgba8.into(),
        )
        .map_err(|e| format!("生成头像失败: {e}"))?;
    Ok(out)
}
