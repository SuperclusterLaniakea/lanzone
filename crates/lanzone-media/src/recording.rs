//! 本地会议录制：将 Opus 包封装为标准 Ogg Opus 文件。
//!
//! 无外部编码依赖：Ogg 分页 + CRC32 + OpusHead/OpusTags，可在 VLC / ffplay /
//! 浏览器 <audio> 中直接播放。默认 48kHz 单声道，每包 20ms（960 采样）。

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const OGG_CRC_POLY: u32 = 0x04C11DB7;
const OPUS_PRE_SKIP: u16 = 312;
const OPUS_SAMPLE_RATE: u32 = 48_000;
const FRAME_SAMPLES: u64 = 960;

fn ogg_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &b in data {
        crc ^= (b as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ OGG_CRC_POLY
            } else {
                crc << 1
            };
        }
    }
    crc
}

struct OggWriter {
    file: BufWriter<File>,
    serial: u32,
    page_seq: u32,
    granule: u64,
}

impl OggWriter {
    fn create(path: &PathBuf) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let file = File::create(path).map_err(|e| e.to_string())?;
        let serial = rand::random::<u32>();
        let mut w = Self {
            file: BufWriter::new(file),
            serial,
            page_seq: 0,
            granule: 0,
        };
        // OpusHead
        let mut head = Vec::with_capacity(19);
        head.extend_from_slice(b"OpusHead");
        head.extend_from_slice(&[1, 1]); // version, channels
        head.extend_from_slice(&OPUS_PRE_SKIP.to_le_bytes());
        head.extend_from_slice(&OPUS_SAMPLE_RATE.to_le_bytes());
        head.extend_from_slice(&0i16.to_le_bytes()); // output gain
        head.push(0); // channel mapping family 0 (mono)
        w.write_page(&head, 0, 0x02)?; // BOS
        // OpusTags
        let vendor = b"LanZone";
        let mut tags = Vec::new();
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor);
        tags.extend_from_slice(&0u32.to_le_bytes()); // 0 comments
        w.write_page(&tags, 0, 0x00)?;
        Ok(w)
    }

    fn write_page(&mut self, payload: &[u8], granule: u64, header_type: u8) -> Result<(), String> {
        // 将 payload 拆成 <=255 字节的 lacing values
        let mut segments = Vec::new();
        let mut remaining = payload.len();
        while remaining >= 255 {
            segments.push(255);
            remaining -= 255;
        }
        segments.push(remaining as u8);

        let mut page = Vec::with_capacity(27 + segments.len() + payload.len());
        page.extend_from_slice(b"OggS");
        page.push(0); // version
        page.push(header_type);
        page.extend_from_slice(&granule.to_le_bytes());
        page.extend_from_slice(&self.serial.to_le_bytes());
        page.extend_from_slice(&self.page_seq.to_le_bytes());
        page.extend_from_slice(&[0, 0, 0, 0]); // checksum placeholder
        page.push(segments.len() as u8);
        page.extend_from_slice(&segments);
        page.extend_from_slice(payload);
        let crc = ogg_crc(&page);
        page[22..26].copy_from_slice(&crc.to_le_bytes());
        self.file.write_all(&page).map_err(|e| e.to_string())?;
        self.page_seq += 1;
        Ok(())
    }

    fn push_packet(&mut self, packet: &[u8]) -> Result<(), String> {
        if packet.is_empty() {
            return Ok(());
        }
        self.granule += FRAME_SAMPLES;
        self.write_page(packet, self.granule, 0x00)
    }

    fn finish(&mut self) -> Result<(), String> {
        self.write_page(&[], self.granule, 0x04)?; // EOS
        self.file.flush().map_err(|e| e.to_string())
    }
}

/// 线程安全的录制汇，可跨所有 WebRTC 会话共享。
#[derive(Clone, Default)]
pub struct RecordingSink {
    inner: Arc<Mutex<Option<(PathBuf, OggWriter)>>>,
}

impl RecordingSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn start(&self, path: PathBuf) -> Result<(), String> {
        let mut slot = self.inner.lock().unwrap();
        if slot.is_some() {
            return Err("已有录制任务进行中".into());
        }
        let writer = OggWriter::create(&path)?;
        *slot = Some((path, writer));
        Ok(())
    }

    pub fn stop(&self) -> Option<PathBuf> {
        let mut slot = self.inner.lock().unwrap();
        let (path, mut writer) = slot.take()?;
        let _ = writer.finish();
        Some(path)
    }

    pub fn is_recording(&self) -> bool {
        self.inner.lock().unwrap().is_some()
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.inner.lock().unwrap().as_ref().map(|(p, _)| p.clone())
    }

    pub fn push_packet(&self, packet: &[u8]) {
        if let Ok(mut slot) = self.inner.lock() {
            if let Some((_, writer)) = slot.as_mut() {
                let _ = writer.push_packet(packet);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_valid_ogg_opus_headers() {
        let path = std::env::temp_dir().join(format!("lanzone-rec-{}.opus", std::process::id()));
        let sink = RecordingSink::new();
        sink.start(path.clone()).unwrap();
        for _ in 0..5 {
            sink.push_packet(&[0xF8, 0xFF, 0xFE]);
        }
        assert_eq!(sink.stop(), Some(path.clone()));
        let data = std::fs::read(&path).unwrap();
        assert_eq!(&data[..4], b"OggS");
        assert_eq!(data[28..36], *b"OpusHead");
        assert!(data.windows(4).any(|w| w == b"OggS"));
        // 校验第一页 CRC
        let seg_count = data[26] as usize;
        let payload_len: usize = data[27..27 + seg_count].iter().map(|&b| b as usize).sum();
        let mut first = data[..27 + seg_count + payload_len].to_vec();
        let expected = u32::from_le_bytes([first[22], first[23], first[24], first[25]]);
        first[22..26].copy_from_slice(&[0, 0, 0, 0]);
        assert_eq!(ogg_crc(&first), expected);
        std::fs::remove_file(&path).ok();
    }
}
