#!/usr/bin/env python3
"""mDNS 兜底发现 E2E：两个 serve 实例不开广播路径依赖（不同端口无法互相广播），
仅靠 mDNS 解析后单播 HELLO 完成认证。"""

import os
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli.exe")
if not os.path.exists(EXE):
    EXE = os.path.join(ROOT, "target", "debug", "lanzone-cli")

HOST_PORT, HOST_TRANSPORT = 50350, 50351
CLIENT_PORT, CLIENT_TRANSPORT = 50360, 50361
tmp = tempfile.mkdtemp(prefix="lanzone-mdns-")

env = dict(os.environ, RUST_LOG="lanzone_discovery=debug")

host = subprocess.Popen(
    [EXE, "serve",
     "--name", "mdns-e2e-zone", "--token", "mdns-secret", "--interface", "192.168.3.88",
     "--port", str(HOST_PORT), "--transport-port", str(HOST_TRANSPORT),
     "--nickname", "MdnsHost", "--profile", os.path.join(tmp, "prof-host"),
     "--policy", "auto", "--once", "40"],
    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env,
)

client = subprocess.Popen(
    [EXE, "serve",
     "--name", "mdns-e2e-zone", "--token", "mdns-secret", "--interface", "192.168.3.88",
     "--port", str(CLIENT_PORT), "--transport-port", str(CLIENT_TRANSPORT),
     "--nickname", "MdnsClient", "--profile", os.path.join(tmp, "prof-client"),
     "--policy", "auto", "--once", "35"],
    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env,
)

host_out, client_out = "", ""
deadline = time.time() + 30
host_joined = client_joined = False
while time.time() < deadline and not (host_joined and client_joined):
    if not host_joined and host.poll() is None:
        line = host.stdout.readline()
        if line:
            host_out += line
            if "加入" in line:
                host_joined = True
    if not client_joined and client.poll() is None:
        line = client.stdout.readline()
        if line:
            client_out += line
            if "加入" in line:
                client_joined = True
    time.sleep(0.2)

for p in (host, client):
    p.kill()

if host_joined and client_joined:
    print("MDNS E2E PASS")
    sys.exit(0)

print(f"[mdns-fail] host_joined={host_joined} client_joined={client_joined}")
print("--- host output tail ---")
print("\n".join(host_out.splitlines()[-15:]))
print("--- client output tail ---")
print("\n".join(client_out.splitlines()[-15:]))
sys.exit(1)
