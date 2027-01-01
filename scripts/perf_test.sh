#!/usr/bin/env bash
# Phase 7.5 空载内存基线测量（Windows PowerShell / Linux /proc）。
set -euo pipefail
cd "$(dirname "$0")/.."

EXE="target/release/lanzone-cli.exe"
[ -f "$EXE" ] || EXE="target/debug/lanzone-cli.exe"
[ -f "$EXE" ] || EXE="target/debug/lanzone-cli"

DESKTOP="target/release/lanzone-desktop.exe"
[ -f "$DESKTOP" ] || DESKTOP="target/debug/lanzone-desktop.exe"

measure() {
    local name="$1"
    local pid="$2"
    if command -v powershell.exe >/dev/null 2>&1; then
        powershell.exe -NoProfile -Command \
            "\$p = Get-Process -Name '$name' -ErrorAction SilentlyContinue | Sort-Object StartTime -Descending | Select-Object -First 1; if (\$p) { '{0:N2}' -f (\$p.WorkingSet64 / 1MB) } else { 'N/A' }" | tr -d '\r'
    elif [ -r "/proc/$pid/status" ]; then
        awk '/VmRSS:/ { printf "%.2f", $2 / 1024 }' "/proc/$pid/status"
    else
        echo "N/A"
    fi
}

echo "=== LanZone 空载内存基线 ==="
"$EXE" serve --name perf-zone --token perf-token --port 50292 --transport-port 50252 \
    --profile .tools/perf-profile --once 12 >/dev/null 2>&1 &
PID=$!
sleep 4
RSS="$(measure "lanzone-cli" "$PID")"
echo "lanzone-cli serve    : ${RSS} MB"
wait "$PID" || true

if [ -f "$DESKTOP" ]; then
    "$DESKTOP" >/dev/null 2>&1 &
    DPID=$!
    sleep 5
    DRSS="$(measure "lanzone-desktop" "$DPID")"
    echo "lanzone-desktop      : ${DRSS} MB"
    kill "$DPID" 2>/dev/null || true
    wait "$DPID" 2>/dev/null || true
else
    echo "lanzone-desktop      : 未构建，跳过"
fi
