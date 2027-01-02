#!/usr/bin/env bash
# 产出 Windows 安装器：暂存 release 产物到 packaging/stage，调用 Inno Setup 编译。
# 用法：bash scripts/package-installer.sh [版本号]（默认取 ui-api 版本）
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION="${1:-}"
if [ -z "$VERSION" ]; then
    VERSION=$(grep -m1 '^version = ' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')
fi

OUT_DIR="target/release"
for name in lanzone-desktop lanzone-cli; do
    if [ ! -f "$OUT_DIR/$name.exe" ]; then
        echo "未找到 $OUT_DIR/$name.exe，请先运行 scripts/build-win.sh" >&2
        exit 1
    fi
done

STAGE="packaging/stage"
rm -rf "$STAGE"
mkdir -p "$STAGE/icons"
cp "$OUT_DIR/lanzone-desktop.exe" "$OUT_DIR/lanzone-cli.exe" "$STAGE/"
cp assets/icon/lanzone.svg assets/icon/lanzone-256.png assets/icon/lanzone.ico "$STAGE/icons/"
sed "s/^LanZone v.*/LanZone v$VERSION · 无服务器局域网 P2P 协作/" dist/README.txt > "$STAGE/README.txt" 2>/dev/null \
    || cp dist/README.txt "$STAGE/README.txt"

ISCC=""
for c in "iscc" "/c/Program Files (x86)/Inno Setup 6/ISCC.exe" "/c/Program Files/Inno Setup 6/ISCC.exe"; do
    if command -v "$c" >/dev/null 2>&1 || [ -f "$c" ]; then
        ISCC="$c"
        break
    fi
done

if [ -z "$ISCC" ]; then
    echo "已暂存产物到 $STAGE，但未找到 Inno Setup（ISCC.exe）。" >&2
    echo "安装 Inno Setup 6 后执行：" >&2
    echo "  iscc /DAppVersion=$VERSION packaging/lanzone.iss" >&2
    exit 2
fi

"$ISCC" "/DAppVersion=$VERSION" packaging/lanzone.iss
echo "安装器已生成: dist/lanzone-setup-$VERSION.exe"
