#!/usr/bin/env python3
"""生成 LanZone 提示音（44.1kHz / 16-bit / 单声道 PCM WAV）。

纯数学合成，不依赖任何第三方音频素材；同时输出到桌面内嵌资源目录
与 Android res/raw，保证双端音色一致。

用法：python scripts/gen_sounds.py
"""
from __future__ import annotations

import math
import struct
import wave
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUST_ASSETS = ROOT / "crates" / "lanzone-platform" / "assets"
ANDROID_RAW = ROOT / "android" / "app" / "src" / "main" / "res" / "raw"

SAMPLE_RATE = 44100


def tone(freq: float, start: float, dur: float, amp: float = 1.0,
         attack: float = 0.006, decay: float = 5.0, harmonic: float = 0.16) -> list[float]:
    """带柔和起音与指数衰减的音符，少量二次谐波增加清脆感。"""
    n = int(dur * SAMPLE_RATE)
    s0 = int(start * SAMPLE_RATE)
    out = [0.0] * (s0 + n)
    for i in range(n):
        t = i / SAMPLE_RATE
        env = min(1.0, t / attack) * math.exp(-decay * t / max(dur, 0.05))
        # 尾端 8ms 淡出，避免截断爆音
        tail = min(1.0, (n - i) / (0.008 * SAMPLE_RATE))
        val = (math.sin(2 * math.pi * freq * t)
               + harmonic * math.sin(2 * math.pi * freq * 2 * t)) * env * tail * amp
        out[s0 + i] += val
    return out


def add(dst: list[float], src: list[float]) -> None:
    if len(src) > len(dst):
        dst.extend([0.0] * (len(src) - len(dst)))
    for i, v in enumerate(src):
        dst[i] += v


def normalize(buf: list[float], peak: float = 0.72) -> bytes:
    mx = max((abs(v) for v in buf), default=1.0) or 1.0
    scale = peak / mx
    return b"".join(struct.pack("<h", max(-32767, min(32767, int(v * scale * 32767)))) for v in buf)


def write_wav(path: Path, pcm: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(SAMPLE_RATE)
        wf.writeframes(pcm)


def make_message() -> bytes:
    """QQ 式短促双音「叮咚」：C6 → E6，约 0.30s。"""
    buf: list[float] = []
    add(buf, tone(1046.50, 0.00, 0.11, amp=0.9, decay=6.0))
    add(buf, tone(1318.51, 0.09, 0.21, amp=1.0, decay=5.0))
    return normalize(buf)


def make_call() -> bytes:
    """语音来电铃：经典双音颤振，两短一长，约 1.35s（循环播放）。"""
    buf: list[float] = []
    for start, dur in ((0.00, 0.34), (0.48, 0.34), (0.96, 0.34)):
        n = int(dur * SAMPLE_RATE)
        s0 = int(start * SAMPLE_RATE)
        if len(buf) < s0 + n:
            buf.extend([0.0] * (s0 + n - len(buf)))
        for i in range(n):
            t = i / SAMPLE_RATE
            env = min(1.0, t / 0.012) * min(1.0, (dur - t) / 0.025)
            trem = 0.82 + 0.18 * math.sin(2 * math.pi * 18 * t)
            v = (math.sin(2 * math.pi * 440 * t) + math.sin(2 * math.pi * 480 * t)) * 0.5
            buf[s0 + i] += v * env * trem
    return normalize(buf, peak=0.65)


def make_video() -> bytes:
    """视频来电铃：明亮上行三连音 D5 → G5 → C6，约 1.05s（循环播放）。"""
    buf: list[float] = []
    add(buf, tone(587.33, 0.00, 0.26, amp=0.85, decay=4.2))
    add(buf, tone(783.99, 0.22, 0.26, amp=0.92, decay=4.2))
    add(buf, tone(1046.50, 0.44, 0.42, amp=1.00, decay=3.8))
    add(buf, tone(1318.51, 0.44, 0.42, amp=0.35, decay=3.8, harmonic=0.05))
    return normalize(buf, peak=0.68)


def make_transfer() -> bytes:
    """传输/下载完成：C5-E5-G5-C6 上行琶音，约 0.55s。"""
    buf: list[float] = []
    for idx, freq in enumerate((523.25, 659.25, 783.99, 1046.50)):
        add(buf, tone(freq, idx * 0.095, 0.28, amp=0.7 + idx * 0.1, decay=4.5))
    return normalize(buf, peak=0.70)


def main() -> None:
    sounds = {
        "lz_message": make_message(),
        "lz_call": make_call(),
        "lz_video": make_video(),
        "lz_transfer": make_transfer(),
    }
    for name, pcm in sounds.items():
        wav_bytes = None
        for out_dir in (RUST_ASSETS, ANDROID_RAW):
            path = out_dir / f"{name}.wav"
            write_wav(path, pcm)
            if wav_bytes is None:
                wav_bytes = path.read_bytes()
        print(f"{name}.wav: {len(wav_bytes)} bytes ({len(wav_bytes) / 1024:.1f} KiB)")
    print("提示音生成完成")


if __name__ == "__main__":
    main()
