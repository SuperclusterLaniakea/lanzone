#!/usr/bin/env python3
"""LanZone Phase 1/2 端到端验收：发现、文本消息、文件夹传输与校验。"""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile

MODE = sys.argv[1] if len(sys.argv) > 1 else "quic"

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli.exe")
if not os.path.exists(EXE):
    EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli")

COMMON = [
    "--name", "e2e-zone",
    "--token", "e2e-secret-token",
    "--port", "45794",
]
SERVER_COMMON = COMMON + ["--transport-port", "45744"]
CLIENT_COMMON = COMMON + ["--transport-port", "45745"]

tmp = tempfile.mkdtemp(prefix="lanzone-e2e-")
profile_b = os.path.join(tmp, "profile-b")
recv_root = os.path.join(tmp, "recv")
payload = os.path.join(tmp, "payload")
os.makedirs(os.path.join(payload, "sub"), exist_ok=True)
files = {
    "a.txt": b"hello lanzone " * 400,
    "sub/中文文档.txt": "中文文件名与内容测试".encode("utf-8") * 100,
    "sub/big.bin": os.urandom(700 * 1024),
}
for rel, data in files.items():
    with open(os.path.join(payload, rel), "wb") as f:
        f.write(data)

server = subprocess.Popen(
    [EXE, "serve"] + SERVER_COMMON + [
        "--nickname", "Bob",
        "--profile", profile_b,
        "--save-root", recv_root,
        "--policy", "auto",
        "--mode", MODE,
        "--once", "35",
    ],
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
    text=True,
    bufsize=1,
)

try:
    banner = server.stdout.readline()
    print("接收端:", banner.strip())
    m = re.search(r"node_id=([0-9a-f]{32})", banner)
    assert m, f"未解析到 node_id: {banner}"
    bob_id = m.group(1)

    profile_a = os.path.join(tmp, "profile-a")
    common_a = [EXE, "send-text"] + CLIENT_COMMON + ["--nickname", "Alice", "--profile", profile_a, "--mode", MODE]

    r1 = subprocess.run(
        common_a + ["--peer", bob_id, "--text", "你好 LanZone", "--wait", "12"],
        capture_output=True, text=True, timeout=40,
    )
    print("send-text:", r1.stdout.strip(), r1.stderr.strip())
    if r1.returncode != 0:
        try:
            server.terminate()
            out_so_far, _ = server.communicate(timeout=5)
            print("--- 接收端输出(失败时) ---")
            print(out_so_far.strip())
        except Exception:
            pass
        raise AssertionError("文本发送失败")

    r2 = subprocess.run(
        [EXE, "send-path"] + CLIENT_COMMON + ["--nickname", "Alice", "--profile", profile_a, "--mode", MODE]
        + ["--peer", bob_id, "--path", payload, "--wait", "12"],
        capture_output=True, text=True, timeout=60,
    )
    print("send-path:", r2.stdout.strip(), r2.stderr.strip())
    if r2.returncode != 0:
        try:
            server.terminate()
            out_so_far, _ = server.communicate(timeout=5)
            print("--- 接收端输出(失败时) ---")
            print(out_so_far.strip())
        except Exception:
            pass
        raise AssertionError("文件夹发送失败")

    out, _ = server.communicate(timeout=40)
    print("--- 接收端输出 ---")
    print(out.strip())
    print("------------------")

    assert "你好 LanZone" in out, "接收端未收到文本"
    assert "传输完成" in out, "接收端未完成传输"

    saved = []
    for root, _, names in os.walk(recv_root):
        for name in names:
            saved.append(os.path.join(root, name))
    assert len(saved) == len(files), f"落地文件数不符: {len(saved)} vs {len(files)}"

    for rel, expected in files.items():
        candidates = [p for p in saved if p.replace("\\", "/").endswith(rel)]
        assert candidates, f"缺少文件: {rel}"
        actual = open(candidates[0], "rb").read()
        assert hashlib.sha256(actual).digest() == hashlib.sha256(expected).digest(), f"内容不符: {rel}"
    print(f"PASS [{MODE}]: 文本消息 + 文件夹传输 + SHA-256 校验全部通过")
finally:
    if server.poll() is None:
        server.terminate()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
    shutil.rmtree(tmp, ignore_errors=True)
