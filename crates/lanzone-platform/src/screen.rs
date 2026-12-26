//! 屏幕共享采集：Windows 优先 WGC，失败自动回退 GDI BitBlt（兼容 RDP / 虚拟机 / 无 WGC 权限环境）。
//!
//! 分辨率、帧率与 JPEG 质量由 `ScreenCaptureConfig` 控制，默认 1920x1080 / 30fps / 72。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// 屏幕共享采集参数（设置面板可切换常见分辨率与帧率）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenCaptureConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub quality: u8,
}

impl Default for ScreenCaptureConfig {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 30,
            quality: 72,
        }
    }
}

impl ScreenCaptureConfig {
    pub fn frame_interval_ms(&self) -> u64 {
        (1000 / self.fps.max(1).min(60)) as u64
    }

    pub fn label(&self) -> String {
        format!("{}x{} @ {}fps", self.width, self.height, self.fps)
    }
}

/// 常见分辨率/帧率预设（UI 直接枚举）。
pub const SCREEN_PRESETS: &[(&str, ScreenCaptureConfig)] = &[
    (
        "720P 15帧（低带宽）",
        ScreenCaptureConfig { width: 1280, height: 720, fps: 15, quality: 62 },
    ),
    (
        "720P 30帧",
        ScreenCaptureConfig { width: 1280, height: 720, fps: 30, quality: 68 },
    ),
    (
        "1080P 15帧",
        ScreenCaptureConfig { width: 1920, height: 1080, fps: 15, quality: 70 },
    ),
    (
        "1080P 30帧（默认）",
        ScreenCaptureConfig { width: 1920, height: 1080, fps: 30, quality: 72 },
    ),
    (
        "1440P 30帧",
        ScreenCaptureConfig { width: 2560, height: 1440, fps: 30, quality: 74 },
    ),
    (
        "2K 30帧",
        ScreenCaptureConfig { width: 2048, height: 1152, fps: 30, quality: 72 },
    ),
];

/// 启动屏幕采集，返回停止句柄；每产出一张 JPEG 帧调用一次 `sink`。
pub fn start_capture(
    sink: impl Fn(Vec<u8>) + Send + Sync + 'static,
) -> Result<ScreenCapture, String> {
    start_capture_with(sink, ScreenCaptureConfig::default())
}

pub fn start_capture_with(
    sink: impl Fn(Vec<u8>) + Send + Sync + 'static,
    config: ScreenCaptureConfig,
) -> Result<ScreenCapture, String> {
    start_capture_impl(Arc::new(sink), config)
}

pub struct ScreenCapture {
    stop: Arc<AtomicBool>,
    pub backend: &'static str,
    pub config: ScreenCaptureConfig,
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering;
        self.stop.store(true, Ordering::SeqCst);
    }
}

#[cfg(windows)]
fn start_capture_impl(
    sink: Arc<dyn Fn(Vec<u8>) + Send + Sync + 'static>,
    config: ScreenCaptureConfig,
) -> Result<ScreenCapture, String> {
    use std::sync::atomic::Ordering;
    use std::sync::mpsc;
    use std::time::Duration;

    // 1) 优先尝试 WGC；用同步通道确认真正启动成功，避免后台线程失败后 UI 仍显示“共享中”。
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    match start_wgc(sink.clone(), ready_tx, config) {
        Ok(stop) => {
            if let Ok(Ok(())) = ready_rx.recv_timeout(Duration::from_millis(1500)) {
                return Ok(ScreenCapture {
                    stop,
                    backend: "WGC",
                    config,
                });
            }
            stop.store(true, Ordering::SeqCst);
            tracing::warn!("WGC 屏幕采集未就绪，回退 GDI 兼容模式");
        }
        Err(e) => tracing::warn!("WGC 不可用，回退 GDI: {e}"),
    }

    // 2) GDI BitBlt 回退：绝大多数 Windows 桌面会话（含 RDP/虚拟机）可用。
    start_gdi(sink, config)
}

fn encode_resized(
    rgba: image::RgbaImage,
    config: ScreenCaptureConfig,
) -> Result<Vec<u8>, String> {
    let resized = image::DynamicImage::ImageRgba8(rgba)
        .resize_exact(config.width, config.height, image::imageops::FilterType::Triangle);
    let mut out = Vec::with_capacity((config.width * config.height / 6) as usize);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, config.quality)
        .encode_image(&resized)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(windows)]
fn start_wgc(
    sink: Arc<dyn Fn(Vec<u8>) + Send + Sync + 'static>,
    ready_tx: std::sync::mpsc::Sender<Result<(), String>>,
    config: ScreenCaptureConfig,
) -> Result<Arc<AtomicBool>, String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
    use windows_capture::frame::Frame;
    use windows_capture::graphics_capture_api::InternalCaptureControl;
    use windows_capture::monitor::Monitor;
    use windows_capture::settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    };

    struct Handler {
        stop: Arc<AtomicBool>,
        sink: Arc<dyn Fn(Vec<u8>) + Send + Sync + 'static>,
        ready: Option<std::sync::mpsc::Sender<Result<(), String>>>,
        last: Instant,
        config: ScreenCaptureConfig,
        rgba_buf: Vec<u8>,
    }

    impl GraphicsCaptureApiHandler for Handler {
        type Flags = (
            Arc<AtomicBool>,
            Arc<dyn Fn(Vec<u8>) + Send + Sync + 'static>,
            std::sync::mpsc::Sender<Result<(), String>>,
            ScreenCaptureConfig,
        );
        type Error = Box<dyn std::error::Error + Send + Sync>;

        fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
            let (stop, sink, ready, config) = ctx.flags;
            Ok(Self {
                stop,
                sink,
                ready: Some(ready),
                last: Instant::now() - Duration::from_secs(1),
                config,
                rgba_buf: Vec::new(),
            })
        }

        fn on_frame_arrived(
            &mut self,
            frame: &mut Frame,
            control: InternalCaptureControl,
        ) -> Result<(), Self::Error> {
            if self.stop.load(Ordering::SeqCst) {
                control.stop();
                return Ok(());
            }
            if let Some(ready) = self.ready.take() {
                let _ = ready.send(Ok(()));
            }
            if self.last.elapsed() < Duration::from_millis(self.config.frame_interval_ms()) {
                return Ok(());
            }
            self.last = Instant::now();
            let w = frame.width();
            let h = frame.height();
            let mut buffer = frame.buffer()?;
            let raw = buffer.as_nopadding_buffer()?;
            // 复用缓冲区，避免 1080P 30fps 每帧 8MB 分配导致 GC 抖动与画面闪烁
            self.rgba_buf.clear();
            self.rgba_buf.reserve(raw.len());
            for chunk in raw.chunks_exact(4) {
                self.rgba_buf.extend_from_slice(&[chunk[2], chunk[1], chunk[0], chunk[3]]);
            }
            if let Some(img) = image::RgbaImage::from_raw(w, h, self.rgba_buf.clone()) {
                if let Ok(jpeg) = encode_resized(img, self.config) {
                    (self.sink)(jpeg);
                }
            }
            Ok(())
        }

        fn on_closed(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    let monitor = Monitor::primary().map_err(|e| e.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let flags = (stop.clone(), sink, ready_tx.clone(), config);
    let settings = Settings::new(
        monitor,
        CursorCaptureSettings::Default,
        DrawBorderSettings::Default,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        flags,
    );
    std::thread::Builder::new()
        .name("lanzone-screen-wgc".into())
        .spawn(move || {
            if let Err(e) = Handler::start(settings) {
                let _ = ready_tx.send(Err(e.to_string()));
                tracing::warn!("屏幕共享采集退出: {e}");
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(stop)
}

#[cfg(windows)]
fn start_gdi(
    sink: Arc<dyn Fn(Vec<u8>) + Send + Sync + 'static>,
    config: ScreenCaptureConfig,
) -> Result<ScreenCapture, String> {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    // 先验证一次抓帧能否成功，再启动后台线程，确保失败能同步上报给 UI。
    let first = grab_gdi_frame_with(config)?;
    sink(first);

    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    std::thread::Builder::new()
        .name("lanzone-screen-gdi".into())
        .spawn(move || {
            let interval = std::time::Duration::from_millis(config.frame_interval_ms());
            while !stop_thread.load(Ordering::SeqCst) {
                let t0 = Instant::now();
                if let Ok(jpeg) = grab_gdi_frame_with(config) {
                    sink(jpeg);
                }
                let spent = t0.elapsed();
                if spent < interval {
                    std::thread::sleep(interval - spent);
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(ScreenCapture {
        stop,
        backend: "GDI",
        config,
    })
}

#[cfg(windows)]
fn grab_gdi_frame_with(config: ScreenCaptureConfig) -> Result<Vec<u8>, String> {
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits,
        GetDC, ReleaseDC, SelectObject, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS, SRCCOPY, BITMAPINFO,
        BITMAPINFOHEADER, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        if w <= 0 || h <= 0 {
            return Err("无法获取屏幕尺寸".into());
        }
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return Err("无法获取屏幕设备上下文".into());
        }
        let memdc = CreateCompatibleDC(Some(hdc));
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old: HGDIOBJ = SelectObject(memdc, bmp.into());
        let ok = BitBlt(memdc, 0, 0, w, h, Some(hdc), 0, 0, SRCCOPY | CAPTUREBLT);
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // 顶向下 DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            memdc,
            bmp,
            0,
            h as u32,
            Some(buf.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        SelectObject(memdc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(memdc);
        let _ = ReleaseDC(None, hdc);
        ok.map_err(|e| format!("BitBlt 失败: {e}"))?;
        if lines <= 0 {
            return Err("无法读取屏幕像素".into());
        }
        for chunk in buf.chunks_exact_mut(4) {
            chunk.swap(0, 2);
        }
        let img = image::RgbaImage::from_raw(w as u32, h as u32, buf)
            .ok_or_else(|| "屏幕像素尺寸不匹配".to_string())?;
        encode_resized(img, config)
    }
}

#[cfg(not(windows))]
fn start_capture_impl(
    _sink: Arc<dyn Fn(Vec<u8>) + Send + Sync + 'static>,
    _config: ScreenCaptureConfig,
) -> Result<ScreenCapture, String> {
    Err("当前平台暂未实现屏幕采集（Linux PipeWire/X11 待补齐）".into())
}

/// 截取当前屏幕并保存为 JPEG 文件，用于聊天窗口「截图发送」（飞秋常用功能）。
pub fn capture_screenshot_file(dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    #[cfg(windows)]
    {
        let jpeg = grab_gdi_frame_with(ScreenCaptureConfig {
            width: 1280,
            height: 720,
            fps: 1,
            quality: 78,
        })?;
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let path = dir.join(format!(
            "screenshot-{}.jpg",
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        ));
        std::fs::write(&path, jpeg).map_err(|e| e.to_string())?;
        Ok(path)
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Err("当前平台暂未实现截图".into())
    }
}

pub fn encode_frame_jpeg_b64(jpeg: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(jpeg)
}
