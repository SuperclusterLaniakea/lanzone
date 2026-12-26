//! 摄像头枚举与采集（Windows Media Foundation / Linux V4L2 / macOS AVFoundation）。
//!
//! 采集帧编码为 JPEG 后经加密控制帧发送，避免引入本机 H.264/VP8 编解码器依赖；
//! 摄像头不可用时返回明确错误，不影响语音、白板与文字功能。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct CameraCapture {
    stop: Arc<AtomicBool>,
}

impl Drop for CameraCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn list_cameras() -> Vec<String> {
    use nokhwa::utils::ApiBackend;
    nokhwa::query(ApiBackend::Auto)
        .map(|infos| {
            infos
                .into_iter()
                .map(|i| i.human_name())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn list_cameras() -> Vec<String> {
    Vec::new()
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn start_capture(
    preferred: Option<&str>,
    sink: impl Fn(Vec<u8>) + Send + Sync + 'static,
) -> Result<CameraCapture, String> {
    use nokhwa::pixel_format::RgbAFormat;
    use nokhwa::utils::{
        ApiBackend, CameraFormat, FrameFormat, RequestedFormat, RequestedFormatType,
    };

    let infos = nokhwa::query(ApiBackend::Auto).map_err(|e| format!("无法枚举摄像头: {e}"))?;
    if infos.is_empty() {
        return Err("未检测到摄像头设备".into());
    }
    let info = match preferred {
        Some(name) => infos
            .iter()
            .find(|i| i.human_name() == name)
            .ok_or_else(|| format!("所选摄像头「{name}」不存在"))?,
        None => &infos[0],
    };
    let index = info.index().clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let sink = Arc::new(sink);

    std::thread::Builder::new()
        .name("lanzone-camera".into())
        .spawn(move || {
            let desired = CameraFormat::new_from(640, 360, FrameFormat::MJPEG, 10);
            let format = RequestedFormat::new::<RgbAFormat>(RequestedFormatType::Closest(desired));
            let mut cam = match nokhwa::Camera::new(index, format) {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("摄像头打开失败: {e}");
                    return;
                }
            };
            if let Err(e) = cam.open_stream() {
                tracing::warn!("摄像头启动失败: {e}");
                return;
            }
            while !stop_thread.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(120));
                let Ok(buf) = cam.frame() else { continue };
                let Ok(rgba) = buf.decode_image::<RgbAFormat>() else { continue };
                let resized = image::DynamicImage::ImageRgba8(rgba)
                    .resize(480, 270, image::imageops::FilterType::Triangle);
                let mut out = Vec::new();
                if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 55)
                    .encode_image(&resized)
                    .is_ok()
                {
                    (sink)(out);
                }
            }
            let _ = cam.stop_stream();
        })
        .map_err(|e| e.to_string())?;

    Ok(CameraCapture { stop })
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub fn start_capture(
    _preferred: Option<&str>,
    _sink: impl Fn(Vec<u8>) + Send + Sync + 'static,
) -> Result<CameraCapture, String> {
    Err("当前平台暂不支持摄像头采集".into())
}
