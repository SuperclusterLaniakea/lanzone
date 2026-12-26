//! 局域网语音通话：cpal 采集/播放 + Opus 20ms 编解码（48kHz 单声道）。
//!
//! 关键健壮性：
//! - 自动枚举麦克风/扬声器，并支持按设备名选择；
//! - 输入与输出独立启动：任一设备缺失（或整机无音频设备）不会导致通话失败，
//!   而是降级为「仅接收 / 仅发送 / 纯数据与白板」并给出明确状态说明；
//! - 采样率按设备能力协商，必要时线性重采样到 48kHz，避免 44.1kHz 设备建流失败。

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, SampleFormat, SampleRate, StreamConfig, SupportedStreamConfigRange};
use opus::{Application, Channels, Decoder, Encoder};
use tokio::sync::mpsc;

pub const SAMPLE_RATE: u32 = 48_000;
pub const FRAME_SAMPLES: usize = 960; // 20ms @ 48kHz
const MAX_OPUS_BYTES: usize = 4000;

// Windows WASAPI 的 cpal::Stream 含 PhantomData<*mut ()>，既不是 Send 也不能跨线程传递。
// 用线程局部存储保活当前线程创建的输入/输出流；调用方（tokio 运行时线程）长期存活。
//
// 用 ManuallyDrop 持有：Windows 上 WASAPI 流在 TLS 析构（工作线程/进程退出）阶段 drop
// 会访问已卸载的 COM 状态并 panic，表现为 "threads should not terminate unexpectedly"
// 进而 abort 整个进程。这里不主动 drop 流，由操作系统在进程退出时统一回收。
thread_local! {
    static AUDIO_STREAMS: RefCell<Vec<std::mem::ManuallyDrop<cpal::Stream>>> =
        const { RefCell::new(Vec::new()) };
}

/// 音频设备状态：用于 UI 显示明确提示，而不是让通话静默失败。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioStatus {
    Ready { input: String, output: String },
    Degraded(String),
}

impl AudioStatus {
    pub fn message(&self) -> String {
        match self {
            AudioStatus::Ready { input, output } => format!("麦克风: {input} · 扬声器: {output}"),
            AudioStatus::Degraded(msg) => msg.clone(),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, AudioStatus::Ready { .. })
    }
}

pub struct AudioDevices {
    pub status: AudioStatus,
}

/// 枚举当前主机的麦克风输入设备名称。
pub fn input_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|list| {
            list.filter_map(|d| d.name().ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

/// 枚举当前主机的扬声器输出设备名称。
pub fn output_devices() -> Vec<String> {
    let host = cpal::default_host();
    host.output_devices()
        .map(|list| {
            list.filter_map(|d| d.name().ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

fn select_device(devices: impl Iterator<Item = Device>, preferred: Option<&str>) -> Option<Device> {
    let mut fallback = None;
    for dev in devices {
        let Ok(name) = dev.name() else { continue };
        if preferred.map(|p| p == name).unwrap_or(false) {
            return Some(dev);
        }
        if fallback.is_none() {
            fallback = Some((name, dev));
        }
    }
    if preferred.is_some() {
        // 用户显式指定了设备但已不存在：不要静默换到别的设备
        None
    } else {
        fallback.map(|(_, dev)| dev)
    }
}

fn pick_config(
    configs: impl Iterator<Item = SupportedStreamConfigRange>,
) -> Result<(StreamConfig, SampleFormat), String> {
    let mut best: Option<SupportedStreamConfigRange> = None;
    for c in configs {
        let rate = nearest_rate(&c, SAMPLE_RATE);
        let score = (
            if c.sample_format() == SampleFormat::F32 { 0 } else { 1 },
            (rate as i64 - SAMPLE_RATE as i64).abs(),
            (c.channels() as i32 - 1).abs(),
        );
        let better = best.as_ref().map(|b| {
            let b_rate = nearest_rate(b, SAMPLE_RATE);
            score < (
                if b.sample_format() == SampleFormat::F32 { 0 } else { 1 },
                (b_rate as i64 - SAMPLE_RATE as i64).abs(),
                (b.channels() as i32 - 1).abs(),
            )
        }).unwrap_or(true);
        if better {
            best = Some(c);
        }
    }
    let c = best.ok_or_else(|| "设备不支持任何音频流格式".to_string())?;
    let format = c.sample_format();
    let rate = nearest_rate(&c, SAMPLE_RATE);
    Ok((c.with_sample_rate(SampleRate(rate)).config(), format))
}

fn nearest_rate(c: &SupportedStreamConfigRange, target: u32) -> u32 {
    let min = c.min_sample_rate().0;
    let max = c.max_sample_rate().0;
    target.clamp(min, max)
}

fn resample_linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() || from == to {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = ((input.len() as f64 / ratio).round() as usize).max(1);
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = input.get(idx).copied().unwrap_or(0.0);
        let b = input.get(idx + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

/// 将任意 cpal 采样格式转换为 f32 单声道；同时完成设备采样率到 48kHz 的重采样。
fn samples_to_f32_mono(data: &[u8], format: SampleFormat, channels: u16, rate: u32) -> Vec<f32> {
    let mut mono = Vec::new();
    let ch = channels.max(1) as usize;
    match format {
        SampleFormat::F32 => {
            for chunk in data.chunks_exact(4 * ch) {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    sum += f32::from_le_bytes([chunk[4 * c], chunk[4 * c + 1], chunk[4 * c + 2], chunk[4 * c + 3]]);
                }
                mono.push(sum / ch as f32);
            }
        }
        SampleFormat::I16 => {
            for chunk in data.chunks_exact(2 * ch) {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let v = i16::from_le_bytes([chunk[2 * c], chunk[2 * c + 1]]);
                    sum += v as f32 / 32768.0;
                }
                mono.push(sum / ch as f32);
            }
        }
        SampleFormat::U16 => {
            for chunk in data.chunks_exact(2 * ch) {
                let mut sum = 0.0f32;
                for c in 0..ch {
                    let v = u16::from_le_bytes([chunk[2 * c], chunk[2 * c + 1]]);
                    sum += (v as f32 - 32768.0) / 32768.0;
                }
                mono.push(sum / ch as f32);
            }
        }
        _ => {}
    }
    resample_linear(&mono, rate, SAMPLE_RATE)
}

impl AudioDevices {
    /// 返回 (设备句柄、麦克风 Opus 输出、扬声器 Opus 输入、状态说明)。
    ///
    /// 即使整机没有音频设备也**不会返回 Err**，而是返回 `(None, None, None, AudioStatus::Degraded(_))`，
    /// 让 WebRTC 数据通道、白板、文字与屏幕共享照常工作。
    pub fn start_with(
        input_name: Option<&str>,
        output_name: Option<&str>,
    ) -> (
        Option<(
            Self,
            Option<mpsc::Receiver<Vec<u8>>>,
            Option<mpsc::Sender<Vec<u8>>>,
        )>,
        AudioStatus,
    ) {
        let host = cpal::default_host();
        let mut streams = Vec::new();
        let mut mic_rx = None;
        let mut speaker_tx = None;
        let mut issues = Vec::new();
        let mut input_label = None;
        let mut output_label = None;

        // 输入流
        let input_dev = select_device(host.input_devices().ok().into_iter().flatten(), input_name);
        match input_dev {
            Some(dev) => match start_input(&dev) {
                Ok((stream, rx, name)) => {
                    streams.push(stream);
                    mic_rx = Some(rx);
                    input_label = Some(name);
                }
                Err(e) => issues.push(format!("麦克风不可用: {e}")),
            },
            None => issues.push(
                if input_name.is_some() {
                    "所选麦克风不存在，已回退为静音".into()
                } else {
                    "未检测到麦克风设备".into()
                },
            ),
        }

        // 输出流
        let output_dev = select_device(host.output_devices().ok().into_iter().flatten(), output_name);
        match output_dev {
            Some(dev) => match start_output(&dev) {
                Ok((stream, tx, name)) => {
                    streams.push(stream);
                    speaker_tx = Some(tx);
                    output_label = Some(name);
                }
                Err(e) => issues.push(format!("扬声器不可用: {e}")),
            },
            None => issues.push(
                if output_name.is_some() {
                    "所选扬声器不存在，已回退为无声播放".into()
                } else {
                    "未检测到扬声器设备".into()
                },
            ),
        }

        if !streams.is_empty() {
            AUDIO_STREAMS.with(|cell| {
                let mut existing = cell.borrow_mut();
                existing.clear();
                existing.extend(streams.into_iter().map(std::mem::ManuallyDrop::new));
            });
        }

        let status = match (input_label, output_label) {
            (Some(input), Some(output)) => AudioStatus::Ready { input, output },
            _ => AudioStatus::Degraded(format!(
                "{}；通话仍可使用文字、白板、屏幕共享",
                issues.join("；")
            )),
        };

        let devices = if mic_rx.is_some() || speaker_tx.is_some() {
            Some((Self { status: status.clone() }, mic_rx, speaker_tx))
        } else {
            None
        };
        (devices, status)
    }
}

fn start_input(
    dev: &Device,
) -> Result<(cpal::Stream, mpsc::Receiver<Vec<u8>>, String), String> {
    let name = dev.name().unwrap_or_else(|_| "麦克风".into());
    let (cfg, format) = pick_config(dev.supported_input_configs().map_err(|e| e.to_string())?)?;
    let rate = cfg.sample_rate.0;
    let channels = cfg.channels;

    let mut encoder = Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Voip)
        .map_err(|e| e.to_string())?;
    encoder
        .set_bitrate(opus::Bitrate::Bits(24_000))
        .map_err(|e| e.to_string())?;

    let (encoded_tx, encoded_rx) = mpsc::channel::<Vec<u8>>(64);
    let capture_buf = Arc::new(Mutex::new(Vec::<f32>::new()));

    let stream = match format {
        SampleFormat::F32 => dev.build_input_stream(
            &cfg,
            move |data: &[f32], _| {
                push_pcm_samples(&capture_buf, data.to_vec(), channels, rate, &encoded_tx, &mut encoder);
            },
            |err| tracing::warn!("麦克风采集错误: {err}"),
            None,
        ),
        SampleFormat::I16 => dev.build_input_stream(
            &cfg,
            move |data: &[i16], _| {
                let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
                push_pcm_bytes(&capture_buf, &bytes, format, channels, rate, &encoded_tx, &mut encoder);
            },
            |err| tracing::warn!("麦克风采集错误: {err}"),
            None,
        ),
        SampleFormat::U16 => dev.build_input_stream(
            &cfg,
            move |data: &[u16], _| {
                let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
                push_pcm_bytes(&capture_buf, &bytes, format, channels, rate, &encoded_tx, &mut encoder);
            },
            |err| tracing::warn!("麦克风采集错误: {err}"),
            None,
        ),
        _ => return Err("不支持的麦克风采样格式".into()),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, encoded_rx, name))
}

fn push_pcm_samples(
    capture_buf: &Arc<Mutex<Vec<f32>>>,
    samples: Vec<f32>,
    channels: u16,
    rate: u32,
    encoded_tx: &mpsc::Sender<Vec<u8>>,
    encoder: &mut Encoder,
) {
    let mono = samples_to_f32_mono(
        &samples.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(),
        SampleFormat::F32,
        channels,
        rate,
    );
    push_frames(capture_buf, mono, encoded_tx, encoder);
}

fn push_pcm_bytes(
    capture_buf: &Arc<Mutex<Vec<f32>>>,
    bytes: &[u8],
    format: SampleFormat,
    channels: u16,
    rate: u32,
    encoded_tx: &mpsc::Sender<Vec<u8>>,
    encoder: &mut Encoder,
) {
    let mono = samples_to_f32_mono(bytes, format, channels, rate);
    push_frames(capture_buf, mono, encoded_tx, encoder);
}

fn push_frames(
    capture_buf: &Arc<Mutex<Vec<f32>>>,
    mono: Vec<f32>,
    encoded_tx: &mpsc::Sender<Vec<u8>>,
    encoder: &mut Encoder,
) {
    let mut pending = capture_buf.lock().unwrap();
    pending.extend_from_slice(&mono);
    let mut packets = Vec::new();
    while pending.len() >= FRAME_SAMPLES {
        let frame: Vec<f32> = pending.drain(..FRAME_SAMPLES).collect();
        let mut out = vec![0u8; MAX_OPUS_BYTES];
        if let Ok(n) = encoder.encode_float(&frame, &mut out) {
            out.truncate(n);
            packets.push(out);
        }
    }
    drop(pending);
    for p in packets {
        let _ = encoded_tx.try_send(p);
    }
}

fn start_output(
    dev: &Device,
) -> Result<(cpal::Stream, mpsc::Sender<Vec<u8>>, String), String> {
    let name = dev.name().unwrap_or_else(|_| "扬声器".into());
    let (cfg, format) = pick_config(dev.supported_output_configs().map_err(|e| e.to_string())?)?;
    let rate = cfg.sample_rate.0;

    let (opus_in_tx, mut opus_in_rx) = mpsc::channel::<Vec<u8>>(64);
    let pcm_queue = Arc::new(Mutex::new(VecDeque::<f32>::new()));
    let queue_for_out = pcm_queue.clone();
    let stream = match format {
        SampleFormat::F32 => {
            let mut decoder = Decoder::new(SAMPLE_RATE, Channels::Mono).map_err(|e| e.to_string())?;
            dev.build_output_stream(
                &cfg,
                move |data: &mut [f32], _| {
                    refill_pcm(&mut decoder, &mut opus_in_rx, &queue_for_out);
                    let mut q = queue_for_out.lock().unwrap();
                    for sample in data.iter_mut() {
                        *sample = q.pop_front().unwrap_or(0.0);
                    }
                },
                |err| tracing::warn!("扬声器播放错误: {err}"),
                None,
            )
        }
        SampleFormat::I16 => {
            let mut decoder = Decoder::new(SAMPLE_RATE, Channels::Mono).map_err(|e| e.to_string())?;
            dev.build_output_stream(
                &cfg,
                move |data: &mut [i16], _| {
                    refill_pcm(&mut decoder, &mut opus_in_rx, &queue_for_out);
                    let mut q = queue_for_out.lock().unwrap();
                    let resampled = resample_linear(&q.drain(..).collect::<Vec<_>>(), SAMPLE_RATE, rate);
                    for (i, slot) in data.iter_mut().enumerate() {
                        let v = resampled.get(i).copied().unwrap_or(0.0);
                        *slot = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
                    }
                },
                |err| tracing::warn!("扬声器播放错误: {err}"),
                None,
            )
        }
        SampleFormat::U16 => {
            let mut decoder = Decoder::new(SAMPLE_RATE, Channels::Mono).map_err(|e| e.to_string())?;
            dev.build_output_stream(
                &cfg,
                move |data: &mut [u16], _| {
                    refill_pcm(&mut decoder, &mut opus_in_rx, &queue_for_out);
                    let mut q = queue_for_out.lock().unwrap();
                    let resampled = resample_linear(&q.drain(..).collect::<Vec<_>>(), SAMPLE_RATE, rate);
                    for (i, slot) in data.iter_mut().enumerate() {
                        let v = resampled.get(i).copied().unwrap_or(0.0);
                        *slot = (v.clamp(-1.0, 1.0) * 32767.0 + 32768.0) as u16;
                    }
                },
                |err| tracing::warn!("扬声器播放错误: {err}"),
                None,
            )
        }
        _ => return Err("不支持的扬声器采样格式".into()),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok((stream, opus_in_tx, name))
}

fn refill_pcm(
    decoder: &mut Decoder,
    rx: &mut mpsc::Receiver<Vec<u8>>,
    queue: &Arc<Mutex<VecDeque<f32>>>,
) {
    while let Ok(packet) = rx.try_recv() {
        let mut pcm = vec![0f32; FRAME_SAMPLES];
        if decoder.decode_float(&packet, &mut pcm, false).is_ok() {
            let mut q = queue.lock().unwrap();
            q.extend(pcm);
            let excess = q.len().saturating_sub(SAMPLE_RATE as usize);
            if excess > 0 {
                q.drain(..excess);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resample_keeps_length_ratio() {
        let input = vec![0.0f32, 1.0, 0.0, -1.0];
        let out = resample_linear(&input, 48_000, 24_000);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[1], 0.0);
    }

    #[test]
    fn device_enumeration_does_not_panic() {
        let _ = input_devices();
        let _ = output_devices();
        // 两个方向都指定不存在的设备，避免测试进程启动真实 WASAPI 流后在退出阶段崩溃
        let (devices, status) = AudioDevices::start_with(
            Some("__nonexistent_device__"),
            Some("__nonexistent_device__"),
        );
        assert!(devices.is_none() || status.is_ready() == false);
    }
}
