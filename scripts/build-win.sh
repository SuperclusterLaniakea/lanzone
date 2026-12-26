#!/usr/bin/env bash
# Windows x64 桌面端与 CLI release 构建 + 打包。
set -euo pipefail
cd "$(dirname "$0")/.."
TARGET="${1:-x86_64-pc-windows-msvc}"
cargo build --release --target "$TARGET" -p lanzone-cli -p lanzone-desktop
bash scripts/package.sh "$TARGET"
