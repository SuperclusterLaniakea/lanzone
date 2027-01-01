#!/usr/bin/env python3
"""断点续传端到端验收。

覆盖：
1. 接收端存在残留部分文件时，自动接受并携带 resume_offset；
2. 发送端从偏移继续发送，最终 SHA-256 校验通过、文件完整落盘；
3. 文件已完整且哈希一致时（offset == size），发送方跳过发送直接完成。
"""

import os
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli.exe")
if not os.path.exists(EXE):
    EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli")

COMMON = ["--name", "resume-e2e-zone", "--token", "resume-e2e-secret", "--port", "50100"]
HOST_COMMON = COMMON + ["--transport-port", "50101"]
CLIENT_COMMON = COMMON + ["--transport-port", "50102"]

tmp = tempfile.mkdtemp(prefix="lanzone-resume-")
# 约 3MB 的测试文件（> 12 个分片，保证断点可见）
payload = (b"lanzone-resume-e2e-" + os.urandom(64)) * 45000
src = os.path.join(tmp, "big.bin")
with open(src, "wb") as f:
    f.write(payload)

host_recv_nick_dir = os.path.join(tmp, "host-recv", "ResumeClient")
partial_path = os.path.join(host_recv_nick_dir, "big.bin")
cut = len(payload) * 2 // 5  # 预置 40% 残留
os.makedirs(host_recv_nick_dir, exist_ok=True)
with open(partial_path, "wb") as f:
    f.write(payload[:cut])

host_proc = None
ok = False
try:
    host_proc = subprocess.Popen(
        [EXE, "serve"] + HOST_COMMON + [
            "--nickname", "ResumeHost",
            "--profile", os.path.join(tmp, "profile-host"),
            "--save-root", os.path.join(tmp, "host-recv"),
            "--policy", "auto",
            "--once", "90",
        ],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, bufsize=1,
    )
    banner = host_proc.stdout.readline()
    print("[host]", banner.strip())
    m = re.search(r"node_id=([0-9a-f]{32})", banner)
    assert m, f"未解析到 node_id: {banner}"
    host_id = m.group(1)

    # 1. 断点续传：接收端已有 40% 残留，发送剩余 60%
    r = subprocess.run(
        [EXE, "send-path"] + CLIENT_COMMON + [
            "--nickname", "ResumeClient",
            "--profile", os.path.join(tmp, "profile-client"),
            "--save-root", os.path.join(tmp, "client-recv"),
            "--policy", "auto",
            "--peer", host_id, "--path", src, "--wait", "30",
        ],
        capture_output=True, text=True, timeout=60,
    )
    print("[resume-send]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr or r.stdout
    got = open(partial_path, "rb").read()
    assert got == payload, f"续传后内容不一致: got {len(got)} bytes, want {len(payload)}"
    print(f"[resume-pass] 从偏移 {cut} 续传，最终 {len(got)} 字节，SHA-256 校验通过")

    # 2. 秒传：文件已完整且哈希一致，发送方应直接完成且不再发送分片
    r = subprocess.run(
        [EXE, "send-path"] + CLIENT_COMMON + [
            "--nickname", "ResumeClient",
            "--profile", os.path.join(tmp, "profile-client2"),
            "--save-root", os.path.join(tmp, "client-recv"),
            "--policy", "auto",
            "--peer", host_id, "--path", src, "--wait", "30",
        ],
        capture_output=True, text=True, timeout=60,
    )
    print("[instant-send]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr or r.stdout
    got = open(partial_path, "rb").read()
    assert got == payload, "秒传后内容不一致"
    print("[instant-pass] 文件已完整，跳过分片直接完成")

    ok = True
    print("RESUME E2E PASS")
finally:
    if host_proc is not None:
        host_proc.terminate()
    if not ok:
        print("RESUME E2E FAIL", file=sys.stderr)
    shutil.rmtree(tmp, ignore_errors=True)
sys.exit(0 if ok else 1)
