//! H264 视频编解码（OpenH264 软编软解）。
//!
//! 发送管线：摄像头/共享画面 JPEG → RGBA → YUV420 → H264 帧（str0m RTP 轨道）。
//! 接收管线：H264 帧 → YUV420 → RGBA → JPEG（复用现有 `CameraFrameReceived` UI 显示路径）。
//!
//! 选软编的原因：OpenH264 纯 C 源码随 cargo 构建，Windows/Linux/macOS 无需系统依赖；
//! 640x360@30fps 的会议画质下 CPU 占用可接受。硬件编码（MF/VAAPI）留待后续。

use openh264::decoder::Decoder;
use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod};
use openh264::formats::{RgbaSliceU8, YUVBuffer, YUVSource};
use openh264::OpenH264API;

/// 会议视频的默认编码参数：带宽优先，640x360 量级下 800kbps 足够清晰。
const TARGET_BITRATE_BPS: u32 = 800_000;
const MAX_FPS: f32 = 30.0;
/// 关键帧间隔：60 帧（约 2 秒）一个 IDR，新成员入会可快速出画。
const IDR_INTERVAL_FRAMES: usize = 60;

pub struct VideoEncoder {
    enc: Encoder,
}

impl VideoEncoder {
    pub fn new() -> Result<Self, String> {
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(TARGET_BITRATE_BPS))
            .max_frame_rate(FrameRate::from_hz(MAX_FPS))
            .intra_frame_period(IntraFramePeriod::from_num_frames(
                IDR_INTERVAL_FRAMES as _,
            ));
        let enc = Encoder::with_api_config(OpenH264API::from_source(), config)
            .map_err(|e| format!("初始化 H264 编码器失败: {e}"))?;
        Ok(Self { enc })
    }

    /// 编码一帧 RGBA 为 H264（Annex-B NAL 码流）。分辨率变化时编码器自动重初始化。
    pub fn encode_rgba(&mut self, rgba: &[u8], width: usize, height: usize) -> Result<Vec<u8>, String> {
        if rgba.len() < width * height * 4 {
            return Err("RGBA 数据不足".into());
        }
        let yuv = YUVBuffer::from_rgba8_source(RgbaSliceU8::new(rgba, (width, height)));
        let bitstream = self
            .enc
            .encode(&yuv)
            .map_err(|e| format!("H264 编码失败: {e}"))?;
        Ok(bitstream.to_vec())
    }

    /// 便捷入口：JPEG 直接编码为 H264。
    pub fn encode_jpeg(&mut self, jpeg: &[u8]) -> Result<Vec<u8>, String> {
        let img = image::load_from_memory(jpeg).map_err(|e| format!("JPEG 解码失败: {e}"))?;
        let rgba = img.to_rgba8();
        let (w, h) = (rgba.width() as usize, rgba.height() as usize);
        self.encode_rgba(&rgba, w, h)
    }
}

pub struct VideoDecoder {
    dec: Decoder,
}

/// YUV420 planar → RGBA（BT.601 limited range，openh264 解码输出即此色彩范围）。
/// 处理 y/u/v 各自的行 stride（解码器输出宽度可能带对齐填充）。
fn yuv420_to_rgba(
    y_plane: &[u8],
    u_plane: &[u8],
    v_plane: &[u8],
    dim: (usize, usize),
    strides: (usize, usize, usize),
    target: &mut [u8],
) {
    let (w, h) = dim;
    let (sy, su, sv) = strides;
    for row in 0..h {
        let y_row = &y_plane[row * sy..row * sy + w];
        let uv_row = row / 2;
        let u_row = &u_plane[uv_row * su..uv_row * su + w / 2];
        let v_row = &v_plane[uv_row * sv..uv_row * sv + w / 2];
        let out = &mut target[row * w * 4..(row + 1) * w * 4];
        for x in 0..w {
            let (u, v) = (u_row[x / 2] as f32, v_row[x / 2] as f32);
            let y = y_row[x] as f32;
            // BT.601 limited: Y [16..235], UV [16..240]
            let y = 1.164 * (y - 16.0);
            let r = y + 1.596 * (v - 128.0);
            let g = y - 0.391 * (u - 128.0) - 0.813 * (v - 128.0);
            let b = y + 2.018 * (u - 128.0);
            let o = x * 4;
            out[o] = r.clamp(0.0, 255.0) as u8;
            out[o + 1] = g.clamp(0.0, 255.0) as u8;
            out[o + 2] = b.clamp(0.0, 255.0) as u8;
            out[o + 3] = 255;
        }
    }
}

impl VideoDecoder {
    pub fn new() -> Result<Self, String> {
        let dec = Decoder::new().map_err(|e| format!("初始化 H264 解码器失败: {e}"))?;
        Ok(Self { dec })
    }

    /// 解码一段 H264 码流；输出尚未可得（等 SPS/PPS 或参考帧）时返回 `None`。
    /// 成功时转成 JPEG（质量 `quality`），供现有 UI 显示路径直接消费。
    pub fn decode_h264_to_jpeg(&mut self, h264: &[u8], quality: u8) -> Result<Option<Vec<u8>>, String> {
        let Some(yuv) = self
            .dec
            .decode(h264)
            .map_err(|e| format!("H264 解码失败: {e}"))?
        else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        if w == 0 || h == 0 {
            return Ok(None);
        }
        let strides = yuv.strides();
        let mut rgba = vec![0u8; w * h * 4];
        yuv420_to_rgba(yuv.y(), yuv.u(), yuv.v(), (w, h), strides, &mut rgba);
        let img = image::RgbaImage::from_raw(w as u32, h as u32, rgba)
            .ok_or_else(|| "解码尺寸与数据不符".to_string())?;
        let mut jpeg = Vec::with_capacity((w * h / 4) as usize);
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)
            .encode_image(&image::DynamicImage::ImageRgba8(img))
            .map_err(|e| format!("JPEG 编码失败: {e}"))?;
        Ok(Some(jpeg))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 编码→解码往返：产生非空 H264 码流，解码出非空 JPEG，尺寸一致。
    #[test]
    fn encode_decode_roundtrip() {
        let mut enc = VideoEncoder::new().unwrap();
        let mut dec = VideoDecoder::new().unwrap();

        // 渐变测试图（避免纯色被编码器跳帧优化成空输出）
        let (w, h) = (160usize, 120usize);
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let i = (y * w + x) * 4;
                rgba[i] = (x * 255 / w) as u8;
                rgba[i + 1] = (y * 255 / h) as u8;
                rgba[i + 2] = 128;
                rgba[i + 3] = 255;
            }
        }
        let h264 = enc.encode_rgba(&rgba, w, h).unwrap();
        assert!(!h264.is_empty(), "首帧（IDR）必须产生码流");

        // 首帧是关键帧，解码应立即出图
        let jpeg = dec.decode_h264_to_jpeg(&h264, 70).unwrap();
        let jpeg = jpeg.expect("IDR 帧应能立即解码");
        let img = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((img.width(), img.height()), (w as u32, h as u32));

        // 第二帧（差分帧）依赖首帧，也应能解码
        for px in rgba.chunks_exact_mut(4).step_by(4 * w) {
            px[0] = 255;
        }
        let h264_2 = enc.encode_rgba(&rgba, w, h).unwrap();
        let jpeg2 = dec.decode_h264_to_jpeg(&h264_2, 70).unwrap();
        let img2 = image::load_from_memory(&jpeg2.unwrap()).unwrap();
        assert_eq!((img2.width(), img2.height()), (w as u32, h as u32));
    }

    /// JPEG 直入直出便捷管线。
    #[test]
    fn jpeg_pipeline_roundtrip() {
        let mut rgba = vec![0u8; 64 * 48 * 4];
        for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
            px[0] = (i % 64 * 4) as u8;
            px[1] = 100;
            px[2] = (i / 64 * 4) as u8;
            px[3] = 255;
        }
        let mut jpeg_src = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_src, 80)
            .encode_image(&image::DynamicImage::ImageRgba8(
                image::RgbaImage::from_raw(64, 48, rgba).unwrap(),
            ))
            .unwrap();

        let mut enc = VideoEncoder::new().unwrap();
        let h264 = enc.encode_jpeg(&jpeg_src).unwrap();
        assert!(!h264.is_empty());

        let mut dec = VideoDecoder::new().unwrap();
        let out = dec.decode_h264_to_jpeg(&h264, 70).unwrap();
        let img = image::load_from_memory(&out.unwrap()).unwrap();
        assert_eq!((img.width(), img.height()), (64, 48));
    }
}
