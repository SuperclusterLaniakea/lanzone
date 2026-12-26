#!/usr/bin/env bash
# 使用 Android NDK clang 直接编译 audiopus_sys 内置的 Opus C 源码为静态库，
# 绕过 Windows 上 CMake 默认 Visual Studio 生成器的问题。
# 用法：bash scripts/build-opus-android.sh <aarch64-linux-android|armv7-linux-androideabi|x86_64-linux-android>
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET="${1:-aarch64-linux-android}"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [ -z "$SDK" ] && [ -n "${LOCALAPPDATA:-}" ] && [ -d "$LOCALAPPDATA/Android/Sdk" ]; then
    SDK="$LOCALAPPDATA/Android/Sdk"
fi
NDK_HOME="${ANDROID_NDK_HOME:-$(ls -d "$SDK"/ndk/* | sort -V | tail -1)}"
PREBUILT="$NDK_HOME/toolchains/llvm/prebuilt"
HOST_TAG="$(ls "$PREBUILT" | head -1)"
BIN="$PREBUILT/$HOST_TAG/bin"

case "$TARGET" in
    aarch64-linux-android) ABI="arm64-v8a"; CLANG_TARGET="aarch64-linux-android24" ;;
    armv7-linux-androideabi) ABI="armeabi-v7a"; CLANG_TARGET="armv7a-linux-androideabi24" ;;
    x86_64-linux-android) ABI="x86_64"; CLANG_TARGET="x86_64-linux-android24" ;;
    *) echo "不支持的目标: $TARGET" >&2; exit 1 ;;
esac

EXE=""
if [ "$HOST_TAG" = "windows-x86_64" ]; then
    EXE=".exe"
fi
CLANG="$BIN/clang$EXE"
AR="$BIN/llvm-ar$EXE"

OPUS_SRC="$(ls -d "$HOME"/.cargo/registry/src/*/audiopus_sys-0.2.2/opus | head -1)"
if [ -z "$OPUS_SRC" ]; then
    echo "未找到 audiopus_sys 内置 Opus 源码" >&2
    exit 1
fi

OUT_DIR="$(pwd)/.tools/opus-android/$ABI"
OBJ_DIR="$OUT_DIR/obj"
LIB_DIR="$OUT_DIR/lib"
if [ -f "$LIB_DIR/libopus.a" ]; then
    echo "已存在 $LIB_DIR/libopus.a"
    exit 0
fi
mkdir -p "$OBJ_DIR" "$LIB_DIR"

to_native() {
    if [ "$HOST_TAG" = "windows-x86_64" ] && command -v cygpath >/dev/null 2>&1; then
        cygpath -w "$1"
    else
        echo "$1"
    fi
}

OPUS_N="$(to_native "$OPUS_SRC")"
OBJ_N="$(to_native "$OBJ_DIR")"
COMMON_FLAGS=(
    "--target=$CLANG_TARGET"
    "-DANDROID" "-DVAR_ARRAYS" "-DOPUS_BUILD" "-fPIC" "-O2" "-std=c99"
    "-I$OPUS_N/include" "-I$OPUS_N/celt" "-I$OPUS_N/silk"
    "-I$OPUS_N/silk/float" "-I$OPUS_N/silk/fixed" "-I$OPUS_N/src"
)

SOURCES=(
    "$OPUS_SRC"/celt/*.c
    "$OPUS_SRC"/silk/*.c
    "$OPUS_SRC"/silk/float/*.c
    "$OPUS_SRC"/src/*.c
)
OBJECTS=()
for src in "${SOURCES[@]}"; do
    base="$(basename "$src" .c)"
    parent="$(basename "$(dirname "$src")")"
    obj="$OBJ_DIR/${parent}_${base}.o"
    "$CLANG" "${COMMON_FLAGS[@]}" -c "$(to_native "$src")" -o "$(to_native "$obj")"
    OBJECTS+=("$obj")
done

(cd "$OBJ_DIR" && "$AR" rcs "$(to_native "$LIB_DIR/libopus.a")" *.o)
echo "已产出 $LIB_DIR/libopus.a (${#OBJECTS[@]} 个目标文件)"
