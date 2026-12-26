#!/usr/bin/env bash
# Phase 5：Android 客户端构建（Rust core via UniFFI + Compose 壳）。
# 用法：bash scripts/build-android.sh [aarch64-linux-android|armv7-linux-androideabi|x86_64-linux-android]
set -euo pipefail
cd "$(dirname "$0")/.."

TARGET="${1:-aarch64-linux-android}"
SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [ -z "$SDK" ] && [ -n "${LOCALAPPDATA:-}" ] && [ -d "$LOCALAPPDATA/Android/Sdk" ]; then
    SDK="$LOCALAPPDATA/Android/Sdk"
fi
if [ -z "$SDK" ] || [ ! -d "$SDK" ]; then
    echo "未找到 Android SDK，请设置 ANDROID_HOME 或 ANDROID_SDK_ROOT" >&2
    exit 1
fi
export ANDROID_HOME="$SDK"

# 1. 生成宿主侧 UniFFI Kotlin 绑定（与 ABI 无关）
cargo build -p lanzone-uniffi --features uniffi-cli --bin lanzone-uniffi-bindgen
cargo build -p lanzone-uniffi
HOST_LIB="target/debug/lanzone_uniffi.dll"
[ -f "$HOST_LIB" ] || HOST_LIB="target/debug/liblanzone_uniffi.so"
./target/debug/lanzone-uniffi-bindgen generate \
    --library "$HOST_LIB" \
    --language kotlin \
    --out-dir android/app/src/main/java

# 2. 交叉编译 Rust 动态库
NDK_HOME="${ANDROID_NDK_HOME:-}"
if [ -z "$NDK_HOME" ] && [ -d "$SDK/ndk" ]; then
    NDK_HOME="$(ls "$SDK/ndk" | sort -V | tail -1)"
    NDK_HOME="$SDK/ndk/$NDK_HOME"
fi
if [ -z "$NDK_HOME" ] || [ ! -d "$NDK_HOME" ]; then
    echo "未找到 Android NDK；Rust 绑定已生成。" >&2
    echo "请安装 NDK：\"$SDK/cmdline-tools/latest/bin/sdkmanager\" \"ndk;27.2.12479018\"" >&2
    echo "然后设置 ANDROID_NDK_HOME 并重跑本脚本。" >&2
    exit 1
fi
export ANDROID_NDK_HOME="$NDK_HOME"
export ANDROID_NDK="$NDK_HOME"
export ANDROID_NDK_ROOT="$NDK_HOME"

PREBUILT="$NDK_HOME/toolchains/llvm/prebuilt"
HOST_TAG="$(ls "$PREBUILT" | head -1)"
BIN="$PREBUILT/$HOST_TAG/bin"
EXT=""
WRAPPER=""
if [ "$HOST_TAG" = "windows-x86_64" ]; then
    EXT=".exe"
    WRAPPER=".cmd"
fi
export AR="$BIN/llvm-ar$EXT"
export RANLIB="$BIN/llvm-ranlib$EXT"
export STRIP="$BIN/llvm-strip$EXT"

# CMake 交叉编译（audiopus_sys 的 Opus 源码使用 CMake 构建）
export CMAKE_TOOLCHAIN_FILE="$NDK_HOME/build/cmake/android.toolchain.cmake"
export CMAKE_ANDROID_NDK="$NDK_HOME"
export CMAKE_ANDROID_NDK_TOOLCHAIN_VERSION=clang

case "$TARGET" in
    aarch64-linux-android)
        ABI="arm64-v8a"; API=24; CLANG_PREFIX="aarch64-linux-android$API-clang"
        ;;
    armv7-linux-androideabi)
        ABI="armeabi-v7a"; API=24; CLANG_PREFIX="armv7a-linux-androideabi$API-clang"
        ;;
    x86_64-linux-android)
        ABI="x86_64"; API=24; CLANG_PREFIX="x86_64-linux-android$API-clang"
        ;;
    *)
        echo "不支持的 Android 目标: $TARGET" >&2
        exit 1
        ;;
esac
export CC="$BIN/$CLANG_PREFIX$WRAPPER"
export CXX="$BIN/${CLANG_PREFIX}++$WRAPPER"
export CMAKE_ANDROID_ARCH_ABI="$ABI"
export CMAKE_ANDROID_API="$API"
LINKER_ENV="CARGO_TARGET_$(echo "$TARGET" | tr 'a-z-' 'A-Z_')_LINKER"
export "$LINKER_ENV=$CC"

rustup target list --installed | grep -qx "$TARGET" || rustup target add "$TARGET"

# 直接用 NDK clang 编译 Opus 静态库，避免 Windows CMake 误选 Visual Studio 生成器
bash scripts/build-opus-android.sh "$TARGET"
LIBOPUS_DIR="$(pwd)/.tools/opus-android/$ABI"
if command -v cygpath >/dev/null 2>&1; then
    LIBOPUS_DIR="$(cygpath -w "$LIBOPUS_DIR")"
fi
export LIBOPUS_LIB_DIR="$LIBOPUS_DIR"
export LIBOPUS_STATIC=1
export LIBOPUS_NO_PKG=1

cargo build -p lanzone-uniffi --release --target "$TARGET"

mkdir -p "android/app/src/main/jniLibs/$ABI"
cp "target/$TARGET/release/liblanzone_uniffi.so" "android/app/src/main/jniLibs/$ABI/"

# libc++_shared.so：Rust 动态库通过 libc++ 提供 C++ 异常/RTTI 符号，
# Android 系统 libc++ 不完整，必须随 APK 携带 NDK 对应 ABI 的运行时。
case "$TARGET" in
    aarch64-linux-android) RUST_ABI="aarch64-linux-android" ;;
    armv7-linux-androideabi) RUST_ABI="arm-linux-androideabi" ;;
    x86_64-linux-android) RUST_ABI="x86_64-linux-android" ;;
esac
LIBCXX_SHARED="$PREBUILT/$HOST_TAG/sysroot/usr/lib/$RUST_ABI/libc++_shared.so"
if [ -f "$LIBCXX_SHARED" ]; then
    cp "$LIBCXX_SHARED" "android/app/src/main/jniLibs/$ABI/"
else
    echo "未找到 NDK libc++_shared.so: $LIBCXX_SHARED" >&2
    exit 1
fi

# 3. 装配 APK
if [ -x android/gradlew ]; then
    (cd android && ./gradlew assembleDebug)
elif command -v gradle >/dev/null 2>&1; then
    (cd android && gradle assembleDebug)
elif [ -x .tools/gradle-8.9/bin/gradle ]; then
    (cd android && ../.tools/gradle-8.9/bin/gradle assembleDebug)
else
    echo "未找到 Gradle wrapper 或 gradle；请先下载 Gradle 8.9 到 .tools/。" >&2
    exit 1
fi

echo "Android APK 已产出: android/app/build/outputs/apk/debug/app-debug.apk"
