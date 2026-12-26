#!/usr/bin/env python3
"""0.5.0 全功能本机联调矩阵：
1) Zone 名称 + Token 双重严格匹配（任一项不同即不可见）
2) 图片内联发送（无扩展名 SAF URI 场景 + 超限大图自动压缩）
3) 文本消息与内联附件回执
4) 与既有 e2e / media_e2e / phase7_e2e / share_e2e 共同覆盖全部功能
"""

import json
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli.exe")
if not os.path.exists(EXE):
    EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli")

TMP = tempfile.mkdtemp(prefix="lanzone-matrix-")
ZONE = "matrix-zone-050"
TOKEN = "matrix-token-050"
BASE = ["--name", ZONE, "--token", TOKEN, "--port", "45798"]
SERVER_PROFILE = os.path.join(TMP, "server-profile")
RECV = os.path.join(TMP, "recv")
os.makedirs(RECV, exist_ok=True)


def png_bytes(width: int, height: int) -> bytes:
    """生成纯色 PNG（无第三方依赖）。"""
    raw = b"".join(b"\x00" + b"\x30\xa0\xf0" * width for _ in range(height))

    def chunk(tag: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 6))
        + chunk(b"IEND", b"")
    )


def big_bmp_bytes(width: int, height: int) -> bytes:
    """生成超过 3MB 的噪声 BMP，用于验证自动缩放压缩。"""
    row = width * 3
    pixel = os.urandom(row * height)
    header = struct.pack("<2sIHHI", b"BM", 54 + len(pixel), 0, 0, 54)
    dib = struct.pack("<IiiHHIIiiII", 40, width, height, 1, 24, 0, len(pixel), 2835, 2835, 0, 0)
    return header + dib + pixel


def run_json_event(args, expect_event, timeout=30):
    r = subprocess.run(args, capture_output=True, text=True, timeout=timeout)
    if r.returncode != 0:
        raise AssertionError(f"命令失败: {' '.join(args[-6:])}\n{r.stdout}\n{r.stderr}")
    for line in r.stdout.splitlines():
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("event") == expect_event:
            return obj
    raise AssertionError(f"未收到 {expect_event} 事件:\n{r.stdout}")


server = None
try:
    server = subprocess.Popen(
        [EXE, "serve"] + BASE + [
            "--transport-port", "45748",
            "--nickname", "MatrixHost",
            "--profile", SERVER_PROFILE,
            "--save-root", RECV,
            "--policy", "auto",
            "--json",
            "--once", "75",
        ],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, bufsize=1,
    )
    banner = server.stdout.readline()
    print("接收端:", banner.strip())
    m = re.search(r"node_id=([0-9a-f]{32})", banner)
    assert m, f"未解析到 node_id: {banner}"
    host_id = m.group(1)

    # 1) 图片：模拟 Android SAF 返回无扩展名文件
    no_ext = os.path.join(TMP, "photo_no_ext")
    with open(no_ext, "wb") as f:
        f.write(png_bytes(96, 64))
    sender = [EXE, "send-image"] + BASE + [
        "--transport-port", "45752",
        "--nickname", "MatrixPhone", "--profile", os.path.join(TMP, "sender-1"), "--peer", host_id,
    ]
    r = subprocess.run(sender + ["--path", no_ext], capture_output=True, text=True, timeout=30)
    assert r.returncode == 0, f"无扩展名图片发送失败: {r.stdout}\n{r.stderr}"
    att = None
    deadline = time.time() + 12
    while time.time() < deadline:
        line = server.stdout.readline()
        if not line:
            break
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("event") == "attachment" and obj.get("kind") == "image":
            att = obj
            break
    assert att is not None, "接收端未收到图片内联消息"
    assert att["inline_b64_len"] > 0, f"图片未内联: {att}"
    assert att["name"].endswith(".png"), f"无扩展名图片未补 .png: {att}"
    print(f"[图片无扩展名] PASS: {att['name']} inline_b64_len={att['inline_b64_len']}")

    # 2) 图片：超过 3MB 自动压缩为 JPEG
    big_bmp = os.path.join(TMP, "huge.bmp")
    with open(big_bmp, "wb") as f:
        f.write(big_bmp_bytes(1600, 1200))
    assert os.path.getsize(big_bmp) > 3 * 1024 * 1024
    r = subprocess.run(
        [EXE, "send-image"] + BASE + [
            "--transport-port", "45753",
            "--nickname", "MatrixPhone", "--profile", os.path.join(TMP, "sender-2"),
            "--peer", host_id, "--path", big_bmp,
        ], capture_output=True, text=True, timeout=45,
    )
    assert r.returncode == 0, f"大图发送失败: {r.stdout}\n{r.stderr}"
    att2 = None
    deadline = time.time() + 15
    while time.time() < deadline:
        line = server.stdout.readline()
        if not line:
            break
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("event") == "attachment" and obj.get("kind") == "image" and obj.get("name") != att["name"]:
            att2 = obj
            break
    assert att2 is not None, "接收端未收到压缩后的大图"
    assert 0 < att2["size"] <= 3 * 1024 * 1024, f"大图未压缩到 3MB 内: {att2}"
    assert att2["name"].endswith(".jpg"), f"压缩图未改名为 .jpg: {att2}"
    print(f"[图片超限压缩] PASS: {att2['name']} size={att2['size']}")

    # 3) 文本消息
    r = subprocess.run(
        [EXE, "send-text"] + BASE + [
            "--transport-port", "45754",
            "--nickname", "MatrixPhone", "--profile", os.path.join(TMP, "sender-3"),
            "--peer", host_id, "--text", "0.5.0 联调文本", "--wait", "12",
        ], capture_output=True, text=True, timeout=35,
    )
    assert r.returncode == 0, f"文本发送失败: {r.stdout}\n{r.stderr}"
    deadline = time.time() + 10
    got_text = False
    while time.time() < deadline:
        line = server.stdout.readline()
        if not line:
            break
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("event") == "text" and obj.get("text") == "0.5.0 联调文本":
            got_text = True
            break
    assert got_text, "接收端未收到文本消息"
    print("[文本消息] PASS")

    # 4) 拖放/发送文件入口的内联图片路径（与 UI SendPath 共用 prepare_chat_image）
    drag_png = os.path.join(TMP, "dragged_photo.png")
    with open(drag_png, "wb") as f:
        f.write(png_bytes(80, 60))
    r = subprocess.run(
        [EXE, "send-image"] + BASE + [
            "--transport-port", "45755",
            "--nickname", "MatrixPhone", "--profile", os.path.join(TMP, "sender-4"),
            "--peer", host_id, "--path", drag_png,
        ], capture_output=True, text=True, timeout=35,
    )
    assert r.returncode == 0, f"拖动图片发送失败: {r.stdout}\n{r.stderr}"
    att3 = None
    deadline = time.time() + 12
    while time.time() < deadline:
        line = server.stdout.readline()
        if not line:
            break
        try:
            obj = json.loads(line)
        except json.JSONDecodeError:
            continue
        if obj.get("event") == "attachment" and obj.get("name") == "dragged_photo.png":
            att3 = obj
            break
    assert att3 is not None, "拖动发送的图片未以内联消息到达"
    assert att3.get("kind") == "image" and att3.get("inline_b64_len", 0) > 0, f"拖动图片被降级为文件: {att3}"
    print("[拖动图片内联] PASS")

    def discover(name, token, port, tport, label, should_see):
        out = subprocess.run(
            [EXE, "discover", "--name", name, "--token", token,
             "--port", str(port), "--transport-port", str(tport),
             "--nickname", label, "--profile", os.path.join(TMP, f"disc-{label}"),
             "--json", "--once", "6"],
            capture_output=True, text=True, timeout=20,
        )
        assert out.returncode == 0, f"{label} 发现失败: {out.stdout}\n{out.stderr}"
        seen = False
        for line in out.stdout.splitlines():
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                continue
            if obj.get("event") == "joined" and obj.get("peer", {}).get("node_id") == host_id:
                seen = True
        assert seen == should_see, f"{label}: 期望看到主机={should_see}，实际={seen}\n{out.stdout}"
        print(f"[Zone 隔离 {label}] PASS (看到主机={seen})")

    # 4) Zone 名称 + Token 双重严格匹配
    discover(ZONE, "wrong-token-050", 45798, 45755, "wrong-token", False)
    discover("wrong-zone-050", TOKEN, 45798, 45756, "wrong-name", False)
    discover(ZONE, TOKEN, 45798, 45757, "matched", True)

    print("FULL MATRIX E2E PASS")
finally:
    if server is not None:
        server.terminate()
        try:
            server.wait(timeout=5)
        except Exception:
            server.kill()
    shutil.rmtree(TMP, ignore_errors=True)
