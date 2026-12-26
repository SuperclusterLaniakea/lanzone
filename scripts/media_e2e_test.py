#!/usr/bin/env python3
"""Phase 4 端到端验收：无服务器 WebRTC 信令与通话建立。

启动两个独立 LanZone 实例（Bob 自动接听，Alice 发起通话），
验证 CallInvite/CallAccept/Offer/Answer 经加密 CONTROL 帧交换，
并确认双方 str0m WebRTC 连接与数据通道均已打开。
"""
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CLI = os.path.join(ROOT, "target", "debug", "lanzone-cli.exe" if os.name == "nt" else "lanzone-cli")

if not os.path.exists(CLI):
    print(f"未找到 {CLI}，请先执行 cargo build -p lanzone-cli")
    sys.exit(1)

WORK = tempfile.mkdtemp(prefix="lanzone-media-")
ZONE = "LanZoneMediaTest"
TOKEN = "media-e2e-token-2026"


def drain(proc, lines, tag):
    for raw in iter(proc.stdout.readline, ""):
        line = raw.rstrip("\r\n")
        with lock:
            lines.append(line)
        if len(line) > 240:
            line = line[:237] + "..."
        print(f"[{tag}] {line}", flush=True)


def wait_for(pattern, lines, timeout=25.0):
    end = time.time() + timeout
    while time.time() < end:
        with lock:
            if any(re.search(pattern, line) for line in lines):
                return True
        time.sleep(0.1)
    return False


lock = threading.Lock()
bob_lines, alice_lines = [], []
bob = None
alice = None

try:
    bob_cmd = [
        CLI, "serve", "--name", ZONE, "--token", TOKEN, "--nickname", "Bob",
        "--port", "45796", "--transport-port", "45744",
        "--profile", os.path.join(WORK, "bob"),
        "--save-root", os.path.join(WORK, "bob-recv"),
        "--once", "40",
    ]
    bob = subprocess.Popen(bob_cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
    threading.Thread(target=drain, args=(bob, bob_lines, "Bob"), daemon=True).start()

    if not wait_for(r"node_id=([0-9a-f]{32})", bob_lines, timeout=10.0):
        raise RuntimeError("Bob 未启动")
    with lock:
        bob_id = next(re.search(r"node_id=([0-9a-f]{32})", l).group(1) for l in bob_lines if re.search(r"node_id=([0-9a-f]{32})", l))
    print(f"Bob node_id={bob_id}", flush=True)

    alice_cmd = [
        CLI, "call", "--peer", bob_id, "--name", ZONE, "--token", TOKEN, "--nickname", "Alice",
        "--port", "45796", "--transport-port", "45745",
        "--profile", os.path.join(WORK, "alice"),
        "--save-root", os.path.join(WORK, "alice-recv"),
        "--wait", "12",
    ]
    alice = subprocess.Popen(alice_cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
    threading.Thread(target=drain, args=(alice, alice_lines, "Alice"), daemon=True).start()

    checks = [
        ("Alice 通话已连接", r"\[通话已连接\]", alice_lines),
        ("Alice 数据通道已打开", r"\[数据通道已打开\]", alice_lines),
        ("Bob 通话已连接", r"\[通话已连接\]", bob_lines),
        ("Bob 数据通道已打开", r"\[数据通道已打开\]", bob_lines),
    ]
    failed = []
    for label, pattern, lines in checks:
        if not wait_for(pattern, lines, timeout=25.0):
            failed.append(label)
    if failed:
        raise RuntimeError("未通过: " + ", ".join(failed))
    print("PASS: Phase 4 无服务器 WebRTC 信令与数据通道端到端验证通过", flush=True)
finally:
    for p in (alice, bob):
        if p and p.poll() is None:
            p.terminate()
            try:
                p.wait(timeout=3)
            except subprocess.TimeoutExpired:
                p.kill()
    shutil.rmtree(WORK, ignore_errors=True)
