//! 跨平台提示音：内嵌代码合成的 WAV，零外部素材与版权依赖。
//!
//! 资源由 `scripts/gen_sounds.py` 生成，与 Android `res/raw/lz_*.wav` 完全一致。
//! 来电铃声（Call/Video）会循环播放，直到 `stop_ringtone()`；
//! Android 端 Rust 侧不直接播放，由 Kotlin `SoundPlayer` 使用同一批 WAV 资源播放。

use std::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundKind {
    /// 收到文本/图片/文件聊天消息
    Message,
    /// 语音来电铃
    Call,
    /// 视频/会议来电铃
    Video,
    /// 文件传输或共享下载完成
    Transfer,
}

impl SoundKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Call => "call",
            Self::Video => "video",
            Self::Transfer => "transfer",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "message" => Some(Self::Message),
            "call" => Some(Self::Call),
            "video" => Some(Self::Video),
            "transfer" => Some(Self::Transfer),
            _ => None,
        }
    }

    /// 来电铃声需要循环直到接听或挂断。
    pub fn is_ringtone(self) -> bool {
        matches!(self, Self::Call | Self::Video)
    }

    pub fn wav_bytes(self) -> &'static [u8] {
        match self {
            Self::Message => include_bytes!("../assets/lz_message.wav"),
            Self::Call => include_bytes!("../assets/lz_call.wav"),
            Self::Video => include_bytes!("../assets/lz_video.wav"),
            Self::Transfer => include_bytes!("../assets/lz_transfer.wav"),
        }
    }
}

/// 按音量缩放 16-bit PCM WAV 的 `data` 块，返回新的 WAV 字节；
/// 非标准或损坏的 WAV 原样返回。
pub fn scale_wav_volume(wav: &[u8], volume: f32) -> Vec<u8> {
    let vol = volume.clamp(0.0, 1.0);
    if vol >= 0.999 || wav.len() < 44 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return wav.to_vec();
    }
    let mut out = wav.to_vec();
    let mut off = 12usize;
    while off + 8 <= wav.len() {
        let id = &wav[off..off + 4];
        let size = u32::from_le_bytes([
            wav[off + 4], wav[off + 5], wav[off + 6], wav[off + 7],
        ]) as usize;
        let data_start = off + 8;
        let data_end = data_start.saturating_add(size).min(wav.len());
        if id == b"fmt " && data_start + 16 <= data_end {
            let bits = u16::from_le_bytes([wav[data_start + 14], wav[data_start + 15]]);
            if bits != 16 {
                return wav.to_vec();
            }
        }
        if id == b"data" {
            let mut i = data_start;
            while i + 1 < data_end {
                let sample = i16::from_le_bytes([out[i], out[i + 1]]);
                let scaled = (sample as f32 * vol).round().clamp(-32767.0, 32767.0) as i16;
                let bytes = scaled.to_le_bytes();
                out[i] = bytes[0];
                out[i + 1] = bytes[1];
                i += 2;
            }
            break;
        }
        off = data_end + (size % 2);
    }
    out
}

/// 播放提示音；`volume` 范围 0.0..=1.0，0 表示静音。
/// 来电/视频铃声会自动循环，调用 `stop_ringtone()` 结束。
pub fn play(kind: SoundKind, volume: f32) {
    if volume <= 0.001 {
        return;
    }
    let wav = scale_wav_volume(kind.wav_bytes(), volume);
    #[cfg(target_os = "windows")]
    play_windows(&wav, kind.is_ringtone());
    #[cfg(target_os = "linux")]
    play_unix(&wav, kind, "aplay", &["-q", "-t", "wav"], &["-q", "-l", "0", "-t", "wav"]);
    #[cfg(target_os = "macos")]
    play_unix(&wav, kind, "afplay", &[], &["-l", "0"]);
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    let _ = (wav, kind);
}

/// 停止正在循环的来电铃声（无铃声时无副作用）。
pub fn stop_ringtone() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FLAGS};
        // SND_ASYNC|SND_PURGE：强制停止 SND_MEMORY|SND_LOOP 的异步循环铃声；
        // 只传 SND_FLAGS(0) 在部分 WinMM 实现下无法终止循环铃。
        let _ = PlaySoundW(
            windows::core::PCWSTR::null(),
            None,
            SND_FLAGS(SND_ASYNC.0 | 0x40),
        );
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        if let Some(mut child) = RING_PROC.lock().ok().and_then(|mut g| g.take()) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {}
}

#[cfg(target_os = "windows")]
fn play_windows(wav: &[u8], loop_sound: bool) {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FLAGS, SND_LOOP, SND_MEMORY};

    let mut flags = SND_MEMORY | SND_ASYNC;
    if loop_sound {
        flags |= SND_LOOP;
    }
    // SND_MEMORY 时 pszsound 直接指向 WAV 字节块（不是 UTF-16 字符串）。
    // WinMM 异步播放期间必须保持内存有效，因此先停旧音再替换静态缓冲。
    static LAST_WAV: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    if let Ok(mut slot) = LAST_WAV.lock() {
        unsafe {
            let _ = PlaySoundW(PCWSTR::null(), None, SND_FLAGS(SND_ASYNC.0 | 0x40));
        }
        *slot = wav.to_vec();
        unsafe {
            let _ = PlaySoundW(PCWSTR(slot.as_ptr() as *const u16), None, flags);
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
static RING_PROC: Mutex<Option<std::process::Child>> = Mutex::new(None);

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn play_unix(
    wav: &[u8],
    kind: SoundKind,
    player: &str,
    once_args: &[&str],
    loop_args: &[&str],
) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let loop_sound = kind.is_ringtone();
    let path = std::env::temp_dir().join(format!(
        "lanzone-{}{}.wav",
        kind.as_str(),
        if loop_sound { "-ring" } else { "" }
    ));
    if std::fs::write(&path, wav).is_err() {
        return;
    }
    if loop_sound {
        if let Ok(mut slot) = RING_PROC.lock() {
            if let Some(mut old) = slot.take() {
                let _ = old.kill();
                let _ = old.wait();
            }
            *slot = Command::new(player)
                .args(loop_args)
                .arg(&path)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
        }
    } else {
        if let Ok(mut child) = Command::new(player)
            .args(once_args)
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_wavs_are_valid_pcm() {
        for kind in [SoundKind::Message, SoundKind::Call, SoundKind::Video, SoundKind::Transfer] {
            let wav = kind.wav_bytes();
            assert_eq!(&wav[..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[12..16], b"fmt ");
            assert_eq!(&wav[36..40], b"data");
            assert!(wav.len() > 44);
            assert_eq!(SoundKind::from_str(kind.as_str()), Some(kind));
        }
        assert!(SoundKind::Message.is_ringtone() == false);
        assert!(SoundKind::Call.is_ringtone());
        assert!(SoundKind::Video.is_ringtone());
    }

    #[test]
    fn volume_scaling_keeps_header_and_reduces_amplitude() {
        let src = SoundKind::Message.wav_bytes();
        let quiet = scale_wav_volume(src, 0.25);
        assert_eq!(quiet.len(), src.len());
        assert_eq!(&quiet[..44], &src[..44]);
        let peak = |buf: &[u8]| {
            (44..buf.len())
                .step_by(2)
                .map(|i| i16::from_le_bytes([buf[i], buf[i + 1]]).unsigned_abs())
                .max()
                .unwrap_or(0)
        };
        assert!(peak(&quiet) < peak(src));
        assert!(peak(&quiet) > 0);
    }
}
