#!/usr/bin/env bash
# 统一打包桌面端产物（含 CLI 与默认配置说明）。
# 用法：bash scripts/package.sh [target-triple]
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET="${1:-}"
if [ -n "$TARGET" ]; then
    OUT_DIR="target/$TARGET/release"
    TAG="$TARGET"
else
    OUT_DIR="target/release"
    TAG="$(rustc -vV | sed -n 's/^host: //p')"
fi

if [ ! -f "$OUT_DIR/lanzone-desktop${EXE:-}" ] && [ ! -f "$OUT_DIR/lanzone-desktop.exe" ]; then
    echo "未找到桌面端产物，请先执行对应 build 脚本" >&2
    exit 1
fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

for name in lanzone-desktop lanzone-cli; do
    for ext in .exe ""; do
        if [ -f "$OUT_DIR/$name$ext" ]; then
            cp "$OUT_DIR/$name$ext" "$STAGE/"
        fi
    done
done

# 随包附带品牌图标与 Linux 桌面启动项
mkdir -p "$STAGE/icons"
cp assets/icon/lanzone.svg assets/icon/lanzone-256.png assets/icon/lanzone.ico "$STAGE/icons/"
cat > "$STAGE/lanzone.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=LanZone
Comment=无服务器局域网 P2P 文件分享与协作
Exec=lanzone-desktop
Icon=lanzone
Terminal=false
Categories=Network;FileTransfer;
EOF

cat > "$STAGE/README.txt" <<'EOF'
LanZone v0.6.1 · 无服务器局域网 P2P 协作
========================================
1. 运行 lanzone-desktop（图形界面）或 lanzone-cli（命令行验收）。
2. 在设置中填入相同的 Zone 名称与 Zone Token，即可互相发现。
   Zone Token 永不明文传输，仅用于 HKDF 派生 zone_key。
3. 左侧为 QQ 式导航与最近会话/群聊列表；群聊（指定成员）与全员广播分离。
   小球视图可拖动小球定位、双击打开对话；拖文件或文件夹到小球即可发送。
4. 会议页勾选在线邻居发起多人音视频会议；会议中任意成员可共享屏幕给全体参会者。
5. 屏幕共享默认 1080P 30帧，可在设置中切换 720P/1080P/1440P/2K 与 15/30 帧预设。
6. 托盘右键可显示/隐藏窗口、切换在线状态、打开设置、查看版本说明、登出或退出；
   设置中可开启「开机启动后最小化到托盘」。
7. 聊天记录与接收内容加密保存在程序文件夹 LanZoneData（SQLite 默认密码 LanZone）；
   接收的文件按对方昵称归档到 received/<对方昵称>/。
8. 默认接收端口：UDP 45730（发现）、QUIC/TCP 45731（传输）。
9. 其他功能：媒体库共享、访客二维码上传、诊断与限速、矢量白板、远程协助、会议录制、
   程序内版本说明与 P2P 版次升级分发。
10. Linux 桌面图标：将 icons/lanzone.svg 复制到 ~/.local/share/icons/hicolor/scalable/apps/，
    lanzone.desktop 复制到 ~/.local/share/applications/。
EOF

mkdir -p dist
ARCHIVE="dist/lanzone-$TAG"
if command -v zip >/dev/null 2>&1 && { [ -f "$STAGE/lanzone-desktop.exe" ] || [ "${1:-}" = "package-zip" ]; }; then
    (cd "$STAGE" && zip -q -r "$OLDPWD/$ARCHIVE.zip" .)
    echo "已打包: $ARCHIVE.zip"
else
    tar -czf "$ARCHIVE.tar.gz" -C "$STAGE" .
    echo "已打包: $ARCHIVE.tar.gz"
fi
