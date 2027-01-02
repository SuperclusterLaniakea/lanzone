#!/usr/bin/env python3
"""手动添加邻居（单播 HELLO 兜底发现）端到端验收。

覆盖：
1. 相同 Zone Token：向指定地址单播 HELLO 后完成挑战认证，PeerJoined 返回对端身份；
2. 不同 Zone Token：认证被拒，等待超时报错。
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

DISC_PORT = 50320
HOST = ["--name", "manual-e2e-zone", "--token", "manual-secret", "--port", str(DISC_PORT),
        "--transport-port", "50321"]
CLIENT = ["--name", "manual-e2e-zone", "--token", "manual-secret", "--port", "50325",
          "--transport-port", "50323"]
tmp = tempfile.mkdtemp(prefix="lanzone-manual-")

host_proc = None
ok = False
try:
    host_proc = subprocess.Popen(
        [EXE, "serve"] + HOST + [
            "--nickname", "ManualHost",
            "--profile", os.path.join(tmp, "profile-host"),
            "--save-root", os.path.join(tmp, "host-recv"),
            "--policy", "auto",
            "--once", "60",
        ],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        text=True, bufsize=1,
    )
    banner = host_proc.stdout.readline()
    print("[host]", banner.strip())
    assert "node_id" in banner, banner

    # 1. 正确 Token：单播 HELLO → 认证成功
    r = subprocess.run(
        [EXE, "add-peer"] + CLIENT + [
            "--nickname", "ManualClient",
            "--profile", os.path.join(tmp, "profile-client"),
            "--addr", f"127.0.0.1:{DISC_PORT}",
            "--wait", "10",
        ],
        capture_output=True, text=True, timeout=30,
    )
    print("[add-peer]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode == 0, r.stderr or r.stdout
    assert "[认证成功]" in r.stdout and "node_id=" in r.stdout, r.stdout
    peer_id = re.search(r"node_id=([0-9a-f]{32})", r.stdout).group(1)
    print(f"[manual-pass] 单播发现认证成功: {peer_id}")

    # 2. 错误 Token：认证必须失败（超时）
    r = subprocess.run(
        [EXE, "add-peer", "--name", "manual-e2e-zone", "--token", "wrong-token",
         "--port", str(DISC_PORT + 5), "--transport-port", "50322",
         "--nickname", "WrongToken",
         "--profile", os.path.join(tmp, "profile-wrong"),
         "--addr", f"127.0.0.1:{DISC_PORT}",
         "--wait", "6"],
        capture_output=True, text=True, timeout=30,
    )
    print("[wrong-token]", r.stdout.strip(), r.stderr.strip())
    assert r.returncode != 0 and "等待超时" in (r.stderr + r.stdout), "错误 Token 不应认证成功"
    print("[wrong-token-pass] 错误 Token 被拒绝")

    ok = True
    print("MANUAL PEER E2E PASS")
finally:
    if host_proc is not None:
        host_proc.terminate()
    if not ok:
        print("MANUAL PEER E2E FAIL", file=sys.stderr)
    shutil.rmtree(tmp, ignore_errors=True)
sys.exit(0 if ok else 1)
