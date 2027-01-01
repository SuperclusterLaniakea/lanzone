#!/usr/bin/env python3
"""LanZone 共享文件夹浏览与拉取式下载端到端验收。

覆盖：
1. 邻居共享目录浏览（含子目录与文件分类）
2. 主动请求下载单个文件（即使本机接收策略为 reject，也应自动接收）
3. 主动请求下载整个子文件夹（含嵌套目录）
4. 越权路径请求被共享范围校验拒绝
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

COMMON = ["--name", "share-e2e-zone", "--token", "share-e2e-secret", "--port", "50311"]
HOST_COMMON = COMMON + ["--transport-port", "50312"]
CLIENT_COMMON = COMMON + ["--transport-port", "50313"]

tmp = tempfile.mkdtemp(prefix="lanzone-share-")
shared = os.path.join(tmp, "共享资料")
os.makedirs(os.path.join(shared, "子目录", "深层"), exist_ok=True)
files = {
    "说明.txt": "LanZone 共享下载测试\n".encode("utf-8") * 20,
    "子目录/b.txt": b"folder-download-test-" * 100,
    "子目录/深层/c.txt": b"nested-download-test-" * 100,
}
for rel, data in files.items():
    with open(os.path.join(shared, rel), "wb") as f:
        f.write(data)

host_proc = None
try:
    host_proc = subprocess.Popen(
        [EXE, "serve"] + HOST_COMMON + [
            "--nickname", "ShareHost",
            "--profile", os.path.join(tmp, "profile-host"),
            "--save-root", os.path.join(tmp, "host-recv"),
            "--policy", "auto",
            "--share", shared,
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

    client_base = [
        "--nickname", "ShareClient",
        "--profile", os.path.join(tmp, "profile-client"),
        "--save-root", os.path.join(tmp, "client-recv"),
        "--policy", "reject",  # 主动下载应绕过默认拒收策略
    ] + CLIENT_COMMON

    # 1. 浏览根目录
    r = subprocess.run(
        [EXE, "share-browse"] + CLIENT_COMMON + [
            "--nickname", "ShareClient",
            "--profile", os.path.join(tmp, "profile-client"),
            "--save-root", os.path.join(tmp, "client-recv"),
            "--policy", "auto",
            "--peer", host_id, "--path", shared, "--wait", "12",
        ],
        capture_output=True, text=True, timeout=40,
    )
    print("[browse]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr or r.stdout
    assert "说明.txt" in r.stdout and "子目录" in r.stdout and "[文件夹]" in r.stdout, r.stdout

    # 2. 浏览子目录
    r = subprocess.run(
        [EXE, "share-browse"] + CLIENT_COMMON + [
            "--nickname", "ShareClient",
            "--profile", os.path.join(tmp, "profile-client"),
            "--save-root", os.path.join(tmp, "client-recv"),
            "--policy", "auto",
            "--peer", host_id, "--path", os.path.join(shared, "子目录"), "--wait", "12",
        ],
        capture_output=True, text=True, timeout=40,
    )
    print("[browse-sub]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr or r.stdout
    assert "b.txt" in r.stdout and "深层" in r.stdout, r.stdout

    # 3. 拉取单个文件（接收策略为 reject 时也应自动接收）
    r = subprocess.run(
        [EXE, "share-request"] + client_base + ["--peer", host_id,
                       "--path", os.path.join(shared, "子目录", "b.txt"), "--wait", "20"],
        capture_output=True, text=True, timeout=50,
    )
    print("[request-file]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr or r.stdout
    assert "[下载完成]" in r.stdout, r.stdout
    saved_b = os.path.join(tmp, "client-recv", "ShareHost", "b.txt")
    assert os.path.isfile(saved_b), f"未落盘: {saved_b}"
    assert open(saved_b, "rb").read() == files["子目录/b.txt"], "文件内容不一致"

    # 4. 拉取整个子文件夹（含嵌套目录）
    r = subprocess.run(
        [EXE, "share-request"] + client_base + ["--peer", host_id,
                       "--path", os.path.join(shared, "子目录"), "--wait", "20"],
        capture_output=True, text=True, timeout=50,
    )
    print("[request-dir]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr or r.stdout
    saved_c = os.path.join(tmp, "client-recv", "ShareHost", "深层", "c.txt")
    assert os.path.isfile(saved_c), f"嵌套文件未落盘: {saved_c}"
    assert open(saved_c, "rb").read() == files["子目录/深层/c.txt"], "嵌套文件内容不一致"

    # 5. 越权路径请求必须被拒绝
    outside = os.path.join(tmp, "secret.txt")
    with open(outside, "wb") as f:
        f.write(b"should not be downloaded")
    r = subprocess.run(
        [EXE, "share-request"] + client_base + ["--peer", host_id, "--path", outside, "--wait", "12"],
        capture_output=True, text=True, timeout=35,
    )
    print("[request-outside]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode != 0 and "共享范围" in (r.stdout + r.stderr), r.stdout + r.stderr

    print("SHARE E2E PASS")
finally:
    if host_proc:
        host_proc.terminate()
        try:
            host_proc.wait(timeout=5)
        except Exception:
            host_proc.kill()
    shutil.rmtree(tmp, ignore_errors=True)
