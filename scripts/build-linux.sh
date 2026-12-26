#!/usr/bin/env bash
# Linux x86_64 桌面端与 CLI release 构建 + 打包。
# 依赖：GTK3 / libayatana-appindicator（tray-icon 特性）。
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release -p lanzone-cli -p lanzone-desktop
bash scripts/package.sh
