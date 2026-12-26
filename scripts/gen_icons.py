#!/usr/bin/env python3
"""生成 LanZone 品牌图标并适配所有应用入口。

设计母题：浮动小球（本地节点）+ Zone 边界环 + 三个对等卫星节点与直连链路，
表达「无中心服务器、同 zone 内 P2P 直连」的主题。

产出：
  assets/icon/lanzone.svg          矢量母版（Linux .desktop / 文档 / 网页）
  assets/icon/lanzone-{16..1024}.png
  assets/icon/lanzone.ico          Windows 多尺寸应用图标
  assets/icon/tray-32.png          高对比托盘图标（透明底）
  android/app/src/main/res/...     Android 启动器 / 自适应 / 通知图标
"""
from __future__ import annotations

import math
import struct
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets" / "icon"
RES = ROOT / "android" / "app" / "src" / "main" / "res"

MASTER = 1024
SS = 2  # 超采样倍率
N = MASTER * SS


def lerp_color(stops: list[tuple[float, tuple[float, float, float]]], t: np.ndarray) -> np.ndarray:
    out = np.zeros(t.shape + (3,), dtype=np.float32)
    for i, (pos, col) in enumerate(stops):
        c = np.array(col, dtype=np.float32)
        if i == 0:
            out[:] = c
        else:
            prev = stops[i - 1][0]
            w = np.clip((t - prev) / max(pos - prev, 1e-6), 0.0, 1.0)[..., None]
            out = out * (1.0 - w) + c * w
    return out


def smoothstep(a: float, b: float, x: np.ndarray) -> np.ndarray:
    t = np.clip((x - a) / (b - a), 0.0, 1.0)
    return t * t * (3.0 - 2.0 * t)


def grid(size: int) -> tuple[np.ndarray, np.ndarray]:
    axis = (np.arange(size, dtype=np.float32) + 0.5) / size
    return np.meshgrid(axis, axis)


def rounded_rect_mask(x: np.ndarray, y: np.ndarray, radius: float, pad: float = 0.0) -> np.ndarray:
    left, right, top, bottom = pad, 1.0 - pad, pad, 1.0 - pad
    cx = np.clip(x, left + radius, right - radius)
    cy = np.clip(y, top + radius, bottom - radius)
    dist = np.sqrt((x - cx) ** 2 + (y - cy) ** 2)
    inside = (x >= left) & (x <= right) & (y >= top) & (y <= bottom)
    corner = (x < left + radius) | (x > right - radius)
    corner &= (y < top + radius) | (y > bottom - radius)
    aa = 1.5 / MASTER
    return np.where(corner, 1.0 - smoothstep(radius - aa, radius + aa, dist), inside.astype(np.float32))


def circle_alpha(x: np.ndarray, y: np.ndarray, cx: float, cy: float, r: float) -> np.ndarray:
    d = np.sqrt((x - cx) ** 2 + (y - cy) ** 2)
    aa = 1.5 / MASTER
    return 1.0 - smoothstep(r - aa, r + aa, d)


def arc_mask(
    x: np.ndarray,
    y: np.ndarray,
    cx: float,
    cy: float,
    r: float,
    width: float,
    start_deg: float,
    end_deg: float,
) -> np.ndarray:
    dx, dy = x - cx, y - cy
    d = np.sqrt(dx * dx + dy * dy)
    aa = 1.5 / MASTER
    ring = (1.0 - smoothstep(r + width / 2 - aa, r + width / 2 + aa, d)) * smoothstep(
        r - width / 2 - aa, r - width / 2 + aa, d
    )
    ang = (np.degrees(np.arctan2(dy, dx)) + 360.0) % 360.0
    span = (end_deg - start_deg) % 360.0
    rel = (ang - start_deg) % 360.0
    in_arc = rel <= span
    # 圆头端帽
    cap = np.zeros_like(d)
    for deg in (start_deg, end_deg):
        rad = math.radians(deg)
        cap = np.maximum(
            cap,
            1.0 - smoothstep(width / 2 - aa, width / 2 + aa, np.sqrt((dx - r * math.cos(rad)) ** 2 + (dy - r * math.sin(rad)) ** 2)),
        )
    return np.where(in_arc, ring, cap)


def segment_mask(
    x: np.ndarray,
    y: np.ndarray,
    x0: float,
    y0: float,
    x1: float,
    y1: float,
    width: float,
) -> np.ndarray:
    vx, vy = x1 - x0, y1 - y0
    seg_len2 = vx * vx + vy * vy
    t = np.clip(((x - x0) * vx + (y - y0) * vy) / seg_len2, 0.0, 1.0)
    px, py = x0 + t * vx, y0 + t * vy
    d = np.sqrt((x - px) ** 2 + (y - py) ** 2)
    aa = 1.5 / MASTER
    return 1.0 - smoothstep(width / 2 - aa, width / 2 + aa, d)


def composite(base: np.ndarray, color: np.ndarray, alpha: np.ndarray) -> None:
    """将 RGB 颜色与 alpha 预乘合成到 base (H, W, 4) float32 上。"""
    a = np.clip(alpha, 0.0, 1.0)[..., None]
    src_a = a + base[..., 3:4] * (1.0 - a)
    safe = np.maximum(src_a, 1e-6)
    base[..., :3] = (color * a + base[..., :3] * base[..., 3:4] * (1.0 - a)) / safe
    base[..., 3:4] = src_a


def render_icon(background: bool = True, safe_scale: float = 1.0) -> Image.Image:
    """渲染 1024x1024 图标。background=False 用于 Android 自适应前景与托盘。"""
    x, y = grid(N)
    cx, cy = 0.5, 0.5
    # 自适应图标前景需收缩到 66dp 安全区内
    k = safe_scale
    r_orb = 0.180 * k
    r_ring = 0.330 * k
    w_ring = 0.021 * k
    r_sat = 0.035 * k
    w_line = 0.011 * k
    angles = [-90.0, 30.0, 150.0]

    canvas = np.zeros((N, N, 4), dtype=np.float32)

    if background:
        # 清新明亮底板：冰蓝 → 薄荷青渐变 + 柔白光晕，表达轻盈局域网直连
        t = np.clip((x * 0.55 + y * 0.45), 0.0, 1.0)
        bg = lerp_color(
            [(0.0, (240, 252, 255)), (0.5, (214, 246, 250)), (1.0, (176, 230, 255))], t
        )
        glow = np.exp(-(((x - cx) ** 2 + (y - cy) ** 2) / (2 * (0.38 * k) ** 2)))
        bg = bg * (1.0 - 0.55 * glow[..., None]) + np.array([255, 255, 255], dtype=np.float32) * (0.55 * glow[..., None])
        radial = np.sqrt((x - cx) ** 2 + (y - cy) ** 2)
        rim = smoothstep(0.455 * k, 0.475 * k, radial) * (1.0 - smoothstep(0.49 * k, 0.505 * k, radial))
        bg = bg + np.array([56, 189, 248], dtype=np.float32) * (0.12 * rim[..., None])
        composite(canvas, bg, rounded_rect_mask(x, y, 0.225))
    else:
        # 透明底，仅加柔和外发光
        outer = np.exp(-(((x - cx) ** 2 + (y - cy) ** 2) / (2 * (0.38 * k) ** 2)))
        composite(canvas, np.array([56, 189, 248], dtype=np.float32), 0.16 * outer)

    # 中心球体光晕
    halo = np.exp(-(((x - cx) ** 2 + (y - cy) ** 2) / (2 * (r_orb * 1.55) ** 2)))
    composite(canvas, np.array([56, 205, 224], dtype=np.float32), 0.30 * halo)

    # P2P 直连细线（中心小球 ↔ 卫星节点）
    for deg in angles:
        rad = math.radians(deg)
        x0 = cx + math.cos(rad) * (r_orb * 0.96)
        y0 = cy + math.sin(rad) * (r_orb * 0.96)
        x1 = cx + math.cos(rad) * r_ring
        y1 = cy + math.sin(rad) * r_ring
        composite(canvas, np.array([24, 168, 214], dtype=np.float32), 0.60 * segment_mask(x, y, x0, y0, x1, y1, w_line * 1.15))

    # Zone 边界断开圆环（三段 78° 弧，42° 缺口）——薄荷青到清亮蓝
    for i, deg in enumerate(angles):
        start = deg - 39.0
        end = deg + 39.0
        t_arc = ((np.degrees(np.arctan2(y - cy, x - cx)) + 360.0) % 360.0) / 360.0
        color = lerp_color([(0.0, (46, 213, 184)), (1.0, (26, 152, 232))], t_arc)
        m = arc_mask(x, y, cx, cy, r_ring, w_ring * 1.15, start, end)
        composite(canvas, color, 0.95 * m)

    # 卫星对等节点：纯白圆点 + 青蓝描边
    for deg in angles:
        rad = math.radians(deg)
        sx, sy = cx + math.cos(rad) * r_ring, cy + math.sin(rad) * r_ring
        composite(canvas, np.array([38, 190, 214], dtype=np.float32),
                  circle_alpha(x, y, sx, sy, r_sat * 1.32) - circle_alpha(x, y, sx, sy, r_sat))
        composite(canvas, np.array([255, 255, 255], dtype=np.float32), circle_alpha(x, y, sx, sy, r_sat))

    # 中央浮动小球：通透天蓝到青绿的玻璃球
    ox, oy = cx - 0.052 * k, cy - 0.055 * k
    dist = np.sqrt((x - ox) ** 2 + (y - oy) ** 2) / (r_orb * 1.42)
    orb = lerp_color(
        [
            (0.00, (245, 255, 255)),
            (0.18, (168, 241, 255)),
            (0.42, (76, 207, 240)),
            (0.72, (28, 165, 228)),
            (1.00, (16, 132, 212)),
        ],
        np.clip(dist, 0.0, 1.0),
    )
    orb_mask = circle_alpha(x, y, cx, cy, r_orb)
    composite(canvas, orb, orb_mask)

    # 边缘高光与底部柔和阴影，增强轻盈立体感
    d_center = np.sqrt((x - cx) ** 2 + (y - cy) ** 2)
    edge = smoothstep(r_orb * 0.82, r_orb * 0.99, d_center) * orb_mask
    shade = np.clip((y - cy) / r_orb, 0.0, 1.0)
    composite(canvas, np.array([12, 96, 160], dtype=np.float32), 0.20 * edge * (0.35 + 0.65 * shade))
    spec = circle_alpha(x, y, cx - 0.060 * k, cy - 0.068 * k, r_orb * 0.30)
    composite(canvas, np.array([255, 255, 255], dtype=np.float32), 0.58 * spec * orb_mask)

    rgba = np.empty_like(canvas, dtype=np.uint8)
    rgba[..., :3] = np.clip(canvas[..., :3] + 0.5, 0, 255).astype(np.uint8)
    rgba[..., 3] = np.clip(canvas[..., 3] * 255.0 + 0.5, 0, 255).astype(np.uint8)
    return Image.fromarray(rgba, "RGBA").resize((MASTER, MASTER), Image.Resampling.LANCZOS)


def render_notify() -> Image.Image:
    """Android 前台服务通知小图标：纯白剪影，透明底。"""
    size = 192
    ss = 4
    n = size * ss
    x, y = grid(n)
    cx, cy = 0.5, 0.5
    canvas = np.zeros((n, n, 4), dtype=np.float32)

    def c_alpha(x0: float, y0: float, r: float) -> np.ndarray:
        aa = 1.5 / size
        return 1.0 - smoothstep(r - aa, r + aa, np.sqrt((x - x0) ** 2 + (y - y0) ** 2))

    def arc(start: float, end: float) -> np.ndarray:
        dx, dy = x - cx, y - cy
        d = np.sqrt(dx * dx + dy * dy)
        aa = 1.5 / size
        w = 0.055
        ring = (1.0 - smoothstep(0.345 + w / 2 - aa, 0.345 + w / 2 + aa, d)) * smoothstep(
            0.345 - w / 2 - aa, 0.345 - w / 2 + aa, d
        )
        ang = (np.degrees(np.arctan2(dy, dx)) + 360.0) % 360.0
        rel = (ang - start) % 360.0
        span = (end - start) % 360.0
        return np.where(rel <= span, ring, 0.0)

    white = np.array([255, 255, 255], dtype=np.float32)
    for deg in (-90.0, 30.0, 150.0):
        rad = math.radians(deg)
        composite(canvas, white, arc(deg - 36.0, deg + 36.0))
        composite(canvas, white, c_alpha(cx + math.cos(rad) * 0.345, cy + math.sin(rad) * 0.345, 0.055))
    composite(canvas, white, c_alpha(cx, cy, 0.175))
    out = np.empty_like(canvas, dtype=np.uint8)
    out[..., :3] = np.clip(canvas[..., :3] + 0.5, 0, 255).astype(np.uint8)
    out[..., 3] = np.clip(canvas[..., 3] * 255.0 + 0.5, 0, 255).astype(np.uint8)
    return Image.fromarray(out, "RGBA").resize((size, size), Image.Resampling.LANCZOS)


def save_png(img: Image.Image, path: Path, size: int) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    img.resize((size, size), Image.Resampling.LANCZOS).save(path, "PNG", optimize=True)


def write_ico(src: Image.Image, path: Path, sizes: list[int]) -> None:
    """手写 ICO 容器，包含 PNG 压缩条目（Windows Vista+ 支持 256px）。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    images = [src.resize((s, s), Image.Resampling.LANCZOS) for s in sizes]
    buf = bytearray(struct.pack("<HHH", 0, 1, len(images)))
    offset = 6 + 16 * len(images)
    for size, img in zip(sizes, images):
        import io

        stream = io.BytesIO()
        img.save(stream, "PNG", optimize=True)
        data = stream.getvalue()
        w = 0 if size == 256 else size
        buf += struct.pack("<BBBBHHII", w, w, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    for img in images:
        import io

        stream = io.BytesIO()
        img.save(stream, "PNG", optimize=True)
        buf += stream.getvalue()
    path.write_bytes(bytes(buf))


SVG_MASTER = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" role="img" aria-label="LanZone">
  <defs>
    <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="#f0fcff"/>
      <stop offset=".5" stop-color="#d6f6fa"/>
      <stop offset="1" stop-color="#b0e6ff"/>
    </linearGradient>
    <radialGradient id="halo" cx="50%" cy="50%" r="50%">
      <stop offset="0" stop-color="#ffffff" stop-opacity=".72"/>
      <stop offset="1" stop-color="#0ea5e9" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="orb" cx="38%" cy="34%" r="72%">
      <stop offset="0" stop-color="#f5ffff"/>
      <stop offset=".18" stop-color="#a8f1ff"/>
      <stop offset=".42" stop-color="#4ccff0"/>
      <stop offset=".72" stop-color="#1ca5e4"/>
      <stop offset="1" stop-color="#1084d4"/>
    </radialGradient>
    <linearGradient id="ring" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0" stop-color="#2ed5b8"/>
      <stop offset="1" stop-color="#1a98e8"/>
    </linearGradient>
    <clipPath id="tile"><rect x="8" y="8" width="496" height="496" rx="112"/></clipPath>
  </defs>
  <g clip-path="url(#tile)">
    <rect x="8" y="8" width="496" height="496" rx="112" fill="url(#bg)"/>
    <circle cx="256" cy="256" r="210" fill="url(#halo)"/>
    <g stroke="#18a8d6" stroke-opacity=".58" stroke-width="6.4" stroke-linecap="round">
      <line x1="256" y1="164" x2="256" y2="87"/>
      <line x1="336" y1="302" x2="402" y2="341"/>
      <line x1="176" y1="302" x2="110" y2="341"/>
    </g>
    <g fill="none" stroke="url(#ring)" stroke-width="12.6" stroke-linecap="round">
      <path d="M 150 125 A 169 169 0 0 1 362 125"/>
      <path d="M 423 230 A 169 169 0 0 1 317 414"/>
      <path d="M 195 414 A 169 169 0 0 1 89 230"/>
    </g>
    <g fill="#ffffff" stroke="#26bed6" stroke-width="5">
      <circle cx="256" cy="87" r="18"/>
      <circle cx="402" cy="341" r="18"/>
      <circle cx="110" cy="341" r="18"/>
    </g>
    <circle cx="256" cy="256" r="92" fill="#4cd5d0" opacity=".24" filter="blur(18px)"/>
    <circle cx="256" cy="256" r="92" fill="url(#orb)"/>
    <ellipse cx="225" cy="221" rx="27" ry="22" fill="#ffffff" opacity=".58"/>
  </g>
</svg>
"""

ADAPTIVE_BACKGROUND = """<?xml version="1.0" encoding="utf-8"?>
<shape xmlns:android="http://schemas.android.com/apk/res/android" android:shape="rectangle">
  <gradient
      android:angle="315"
      android:startColor="#F0FCFF"
      android:centerColor="#D6F6FA"
      android:endColor="#B0E6FF"
      android:type="linear" />
</shape>
"""

ADAPTIVE_ICON = """<?xml version="1.0" encoding="utf-8"?>
<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">
  <background android:drawable="@drawable/ic_launcher_background" />
  <foreground android:drawable="@mipmap/ic_launcher_foreground" />
</adaptive-icon>
"""


def make_preview() -> None:
    """生成各入口适配效果总览图，便于直观验收。"""
    from PIL import ImageDraw

    from PIL import ImageFont

    font_path = next(
        (p for p in (r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\simhei.ttf", "/System/Library/Fonts/PingFang.ttc") if Path(p).exists()),
        None,
    )
    font = ImageFont.truetype(font_path, 15) if font_path else ImageFont.load_default()
    title_font = ImageFont.truetype(font_path, 18) if font_path else font

    canvas = Image.new("RGB", (960, 470), (238, 242, 248))
    d = ImageDraw.Draw(canvas)
    d.rectangle((0, 0, 960, 300), fill=(232, 246, 252))
    d.text((24, 14), "LanZone 图标适配预览", fill=(28, 58, 88), font=title_font)
    items = [
        ("lanzone-256.png", 216, 46),
        ("lanzone-128.png", 128, 96),
        ("lanzone-64.png", 64, 148),
        ("lanzone-48.png", 48, 166),
        ("lanzone-32.png", 32, 176),
        ("lanzone-16.png", 16, 184),
    ]
    x = 24
    for name, size, y in items:
        im = Image.open(ASSETS / name).resize((size, size), Image.Resampling.LANCZOS)
        canvas.paste(im, (x, y), im)
        label_y = max(270, y + size + 8)
        d.text((x, label_y), f"{size}px", fill=(86, 108, 132), font=font)
        x += size + 26

    d.rounded_rectangle((24, 320, 460, 450), radius=14, fill=(255, 255, 255))
    d.text((40, 332), "托盘 / 通知小图标（透明底）", fill=(30, 41, 59), font=font)
    tray = Image.open(ASSETS / "tray-32.png").resize((64, 64), Image.Resampling.LANCZOS)
    canvas.paste(tray, (60, 368), tray)
    d.text((136, 390), "tray-32.png", fill=(71, 85, 105), font=font)
    d.rounded_rectangle((280, 364, 344, 428), radius=8, fill=(37, 99, 235))
    notify = Image.open(ASSETS / "notify-96.png").resize((56, 56), Image.Resampling.LANCZOS)
    canvas.paste(notify, (282, 366), notify)
    d.text((356, 390), "ic_stat_notify", fill=(71, 85, 105), font=font)

    d.rounded_rectangle((490, 320, 936, 450), radius=14, fill=(255, 255, 255))
    d.text((506, 332), "Android 自适应前景（108dp 安全区）", fill=(30, 41, 59), font=font)
    fg_path = RES / "mipmap-xxxhdpi" / "ic_launcher_foreground.png"
    fg = Image.open(fg_path).resize((100, 100), Image.Resampling.LANCZOS)
    canvas.paste(fg, (520, 346), fg)
    d.text((640, 390), "ic_launcher_foreground.png", fill=(71, 85, 105), font=font)
    canvas.save(ASSETS / "preview.png")


def main() -> None:
    ASSETS.mkdir(parents=True, exist_ok=True)
    icon = render_icon(background=True)
    foreground = render_icon(background=False, safe_scale=0.82)
    tray = render_icon(background=True, safe_scale=0.96)
    notify = render_notify()

    (ASSETS / "lanzone.svg").write_text(SVG_MASTER, encoding="utf-8")
    for size in (16, 24, 32, 48, 64, 96, 128, 192, 256, 512, 1024):
        save_png(icon, ASSETS / f"lanzone-{size}.png", size)
    write_ico(icon, ASSETS / "lanzone.ico", [16, 24, 32, 48, 64, 128, 256])
    save_png(tray, ASSETS / "tray-32.png", 32)
    save_png(notify, ASSETS / "notify-96.png", 96)

    # Android 传统启动器图标 + 自适应前景
    densities = [("mdpi", 48, 108), ("hdpi", 72, 162), ("xhdpi", 96, 216), ("xxhdpi", 144, 324), ("xxxhdpi", 192, 432)]
    for density, lp, fg in densities:
        save_png(icon, RES / f"mipmap-{density}" / "ic_launcher.png", lp)
        save_png(icon, RES / f"mipmap-{density}" / "ic_launcher_round.png", lp)
        save_png(foreground, RES / f"mipmap-{density}" / "ic_launcher_foreground.png", fg)

    (RES / "drawable").mkdir(parents=True, exist_ok=True)
    (RES / "drawable" / "ic_launcher_background.xml").write_text(ADAPTIVE_BACKGROUND, encoding="utf-8")
    (RES / "drawable" / "ic_stat_notify.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
        '    android:width="24dp" android:height="24dp"\n'
        '    android:viewportWidth="192" android:viewportHeight="192">\n'
        '  <path android:fillColor="#FFFFFF"\n'
        '      android:fillType="evenOdd"\n'
        '      android:pathData="M96,63 a32,32 0 1,0 0.1,0 z M96,30 a12,12 0 1,0 0.1,0 z '
        'M162,66 a12,12 0 1,0 0.1,0 z M30,66 a12,12 0 1,0 0.1,0 z '
        'M84,34 A69,69 0 0,1 108,34 L106,46 A57,57 0 0,0 86,46 z '
        'M151,140 A69,69 0 0,1 127,166 L121,155 A57,57 0 0,0 140,132 z '
        'M41,140 A69,69 0 0,0 65,166 L71,155 A57,57 0 0,1 52,132 z" />\n'
        '</vector>\n',
        encoding="utf-8",
    )
    (RES / "mipmap-anydpi-v26").mkdir(parents=True, exist_ok=True)
    for name in ("ic_launcher.xml", "ic_launcher_round.xml"):
        (RES / "mipmap-anydpi-v26" / name).write_text(ADAPTIVE_ICON, encoding="utf-8")

    make_preview()
    print("已生成 LanZone 图标：")
    print(f"  {ASSETS / 'lanzone.svg'}")
    print(f"  {ASSETS / 'lanzone.ico'}  ({len([16,24,32,48,64,128,256])} 个尺寸)")
    print(f"  {ASSETS / 'tray-32.png'} / {ASSETS / 'notify-96.png'}")
    for density, lp, fg in densities:
        print(f"  Android {density:<7} launcher {lp}px, foreground {fg}px")


if __name__ == "__main__":
    main()
