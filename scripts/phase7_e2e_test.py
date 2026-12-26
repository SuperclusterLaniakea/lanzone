#!/usr/bin/env python3
"""LanZone Phase 7 端到端验收：访客通道、媒体库、诊断、限速、升级包分发。"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli.exe")
if not os.path.exists(EXE):
    EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli")

tmp = tempfile.mkdtemp(prefix="lanzone-p7-")
save_root = os.path.join(tmp, "recv")
os.makedirs(save_root, exist_ok=True)
qr_path = os.path.join(tmp, "guest-qr.svg")

COMMON = ["--name", "p7-zone", "--token", "p7-secret-token"]
HOST_PROFILE = os.path.join(tmp, "profile-host")
guest_proc = None
server = None

try:
    # 1. 访客二维码通道 + HTTP 上传
    guest_proc = subprocess.Popen(
        [EXE, "guest"] + COMMON + [
            "--port", "45797", "--transport-port", "45746",
            "--nickname", "ZoneHost",
            "--profile", HOST_PROFILE,
            "--save-root", save_root,
            "--ttl", "25", "--max-mb", "5",
            "--qr-out", qr_path,
        ],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, bufsize=1,
    )
    url = None
    deadline = time.time() + 10
    while time.time() < deadline:
        line = guest_proc.stdout.readline()
        if not line:
            break
        print("[guest]", line.strip())
        m = re.search(r"\[访客通道\] URL: (\S+)", line)
        if m:
            url = m.group(1)
            break
    assert url, "未获取到访客通道 URL"
    deadline = time.time() + 5
    while time.time() < deadline and not os.path.isfile(qr_path):
        time.sleep(0.05)
    assert os.path.isfile(qr_path) and open(qr_path, encoding="utf-8").read().startswith("<svg"), "二维码 SVG 未生成"

    payload = b"\x89PNG\r\n\x1a\n" + os.urandom(1024)
    filename = "访客图片.png"
    req = urllib.request.Request(
        url,
        data=payload,
        headers={"X-File-Name": urllib.parse.quote(filename)},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=10) as resp:
        body = json.loads(resp.read().decode("utf-8"))
    assert body.get("ok"), body
    print("[guest] 上传响应:", body)

    upload_line = ""
    deadline = time.time() + 10
    while time.time() < deadline:
        line = guest_proc.stdout.readline()
        if not line:
            break
        print("[guest]", line.strip())
        if "[访客上传]" in line and filename in line:
            upload_line = line
            break
    assert upload_line, "访客通道未上报上传事件"

    guest_proc.terminate()
    guest_proc.wait(timeout=5)
    guest_proc = None

    # 2. 媒体库分类与索引
    r = subprocess.run(
        [EXE, "medialib"] + COMMON + [
            "--port", "45797", "--transport-port", "45746",
            "--profile", HOST_PROFILE,
            "--save-root", save_root, "--category", "image",
        ],
        capture_output=True, text=True, timeout=30,
    )
    print("[medialib]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr
    assert filename in r.stdout, "媒体库未索引访客上传的图片"
    assert "[图片]" in r.stdout

    # 3. 诊断报告、按天带宽与审计日志
    r = subprocess.run(
        [EXE, "diagnostics"] + COMMON + [
            "--port", "45797", "--transport-port", "45746",
            "--profile", HOST_PROFILE,
            "--save-root", save_root,
        ],
        capture_output=True, text=True, timeout=30,
    )
    assert r.returncode == 0, r.stderr
    report = json.loads(r.stdout)
    assert report["today_rx_bytes"] >= len(payload), report
    assert any(e["kind"] == "guest_upload" for e in report["recent_events"]), report
    print("[diagnostics] today_rx_bytes =", report["today_rx_bytes"])

    # 4. 限速设置
    r = subprocess.run(
        [EXE, "rate-limit"] + COMMON + [
            "--port", "45797", "--transport-port", "45746",
            "--profile", HOST_PROFILE,
            "--save-root", save_root, "--kbps", "512",
        ],
        capture_output=True, text=True, timeout=30,
    )
    assert r.returncode == 0 and "Some(524288) bytes/s" in r.stdout, r.stdout + r.stderr
    print("[rate-limit]", r.stdout.strip())

    # 5. Zone 内升级包分发（SHA-256 清单 + P2P 传输）
    pkg = os.path.join(tmp, "LanZone-0.2.0-setup.exe")
    pkg_data = os.urandom(80 * 1024)
    with open(pkg, "wb") as f:
        f.write(pkg_data)
    manifest = {
        "version": "0.2.0",
        "filename": os.path.basename(pkg),
        "sha256": hashlib.sha256(pkg_data).hexdigest(),
        "size": len(pkg_data),
        "notes": "Phase 7 升级验收",
        "published_at": int(time.time() * 1000),
    }
    manifest_path = os.path.join(tmp, "upgrade.json")
    with open(manifest_path, "w", encoding="utf-8") as f:
        json.dump(manifest, f)

    server = subprocess.Popen(
        [EXE, "serve"] + COMMON + [
            "--port", "45798", "--transport-port", "45747",
            "--nickname", "UpgradeTarget",
            "--profile", os.path.join(tmp, "profile-b"),
            "--save-root", save_root,
            "--policy", "auto", "--mode", "quic",
            "--once", "35",
        ],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, bufsize=1,
    )
    banner = server.stdout.readline()
    m = re.search(r"node_id=([0-9a-f]{32})", banner)
    assert m, banner
    bob_id = m.group(1)

    r = subprocess.run(
        [EXE, "publish-upgrade"] + COMMON + [
            "--port", "45798", "--transport-port", "45748",
            "--nickname", "UpgradePublisher",
            "--profile", os.path.join(tmp, "profile-a"),
            "--save-root", save_root,
            "--peer", bob_id,
            "--manifest", manifest_path,
            "--package", pkg,
            "--wait", "12",
        ],
        capture_output=True, text=True, timeout=45,
    )
    print("[publish-upgrade]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr

    saw_notice = False
    saw_done = False
    deadline = time.time() + 15
    while time.time() < deadline and not (saw_notice and saw_done):
        line = server.stdout.readline()
        if not line:
            break
        print("[serve]", line.strip())
        saw_notice |= "[升级通知]" in line and "0.2.0" in line
        saw_done |= "[传输完成]" in line
    assert saw_notice and saw_done, "接收端未完整收到升级通知与升级包"

    saved = []
    for dirpath, _, names in os.walk(save_root):
        for name in names:
            if name == os.path.basename(pkg):
                saved.append(os.path.join(dirpath, name))
    assert saved and any(hashlib.sha256(open(p, "rb").read()).hexdigest() == manifest["sha256"] for p in saved)
    print("Phase 7 E2E PASS")
finally:
    if guest_proc:
        guest_proc.terminate()
        try:
            guest_proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            guest_proc.kill()
    if server:
        try:
            server.terminate()
            server.wait(timeout=3)
        except Exception:
            pass
    shutil.rmtree(tmp, ignore_errors=True)
