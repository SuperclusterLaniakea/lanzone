#!/usr/bin/env bash
# ARM64 Linux 交叉编译 + 打包。
# 用法：bash scripts/build-arm.sh [target-triple]
# 需预先安装 gcc-aarch64-linux-gnu / libgtk-3-dev:arm64 等交叉依赖。
set -euo pipefail
cd "$(dirname "$0")/.."
TARGET="${1:-aarch64-unknown-linux-gnu}"
if ! rustup target list --installed | grep -qx "$TARGET"; then
    rustup target add "$TARGET"
fi
if [ -z "${CC:-}" ] && [ "$TARGET" = "aarch64-unknown-linux-gnu" ] && command -v aarch64-linux-gnu-gcc >/dev/null 2>&1; then
    export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
    export CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++
    export PKG_CONFIG_ALLOW_CROSS=1
fi
cargo build --release --target "$TARGET" -p lanzone-cli -p lanzone-desktop
bash scripts/package.sh "$TARGET"
