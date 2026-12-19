#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/tmp}"
SOCKET="${RUSTWM_SMOKE_SOCKET:-wayland-9}"
LOG_FILE="$(mktemp /tmp/rswaywm_smoke_comp.XXXXXX.log)"
GRIM_OUT="$(mktemp /tmp/rswaywm_smoke_grim.XXXXXX.ppm)"
FF_PROFILE="$(mktemp -d /tmp/rswaywm_smoke_ff.XXXXXX)"

WM_PID=""
cleanup() {
    if [[ -n "$WM_PID" ]] && kill -0 "$WM_PID" 2>/dev/null; then
        kill "$WM_PID" 2>/dev/null || true
        wait "$WM_PID" 2>/dev/null || true
    fi
    rm -f "$LOG_FILE" "$GRIM_OUT"
    rm -rf "$FF_PROFILE"
}
trap cleanup EXIT

echo "[1/4] Building rustwm_wayland_rs..."
cargo build --quiet

echo "[2/4] Starting headless compositor on $SOCKET..."
./target/debug/rustwm_wayland_rs --socket "$SOCKET" --cpu --quiet >"$LOG_FILE" 2>&1 &
WM_PID=$!

for _ in $(seq 1 30); do
    if [[ -S "$XDG_RUNTIME_DIR/$SOCKET" ]]; then
        break
    fi
    sleep 0.1
done

if [[ ! -S "$XDG_RUNTIME_DIR/$SOCKET" ]]; then
    echo "FAIL: compositor socket $XDG_RUNTIME_DIR/$SOCKET did not appear"
    cat "$LOG_FILE"
    exit 1
fi

export WAYLAND_DISPLAY="$SOCKET"

echo "[3/4] Running core protocol checks (wayland-info + grim)..."
if command -v wayland-info >/dev/null 2>&1; then
    INFO_OUT="$(wayland-info)"
    for iface in wl_compositor wl_shm xdg_wm_base wl_seat wl_output zwp_linux_dmabuf_v1; do
        if ! grep -q "'$iface'" <<<"$INFO_OUT"; then
            echo "FAIL: wayland-info missing interface $iface"
            exit 1
        fi
    done
    echo "  PASS: wayland-info"
else
    echo "  SKIP: wayland-info not installed"
fi

if command -v grim >/dev/null 2>&1; then
    grim -t ppm "$GRIM_OUT"
    HEADER="$(head -n 3 "$GRIM_OUT" | tr '\n' ' ')"
    if [[ "$HEADER" != "P6 1024 768 255 "* ]]; then
        echo "FAIL: grim produced unexpected PPM header: $HEADER"
        exit 1
    fi
    echo "  PASS: grim ($HEADER)"
else
    echo "  SKIP: grim not installed"
fi

echo "[4/4] Running heavy client smoke checks..."
run_client_smoke() {
    local name="$1"
    shift
    local out_file
    out_file="$(mktemp /tmp/rswaywm_smoke_client.XXXXXX.log)"
    local rc=0
    timeout 3s "$@" >"$out_file" 2>&1 || rc=$?
    # rc=124 (timeout) or rc=0 means the client stayed alive / exited cleanly
    if [[ "$rc" -ne 0 && "$rc" -ne 124 ]]; then
        echo "FAIL: $name exited with code $rc"
        cat "$out_file"
        rm -f "$out_file"
        exit 1
    fi
    if grep -qiE "Wayland protocol error|listener function for opcode .* is NULL" "$out_file"; then
        echo "FAIL: $name reported Wayland protocol error"
        cat "$out_file"
        rm -f "$out_file"
        exit 1
    fi
    rm -f "$out_file"
    echo "  PASS: $name (rc=$rc)"
}

if command -v alacritty >/dev/null 2>&1; then
    run_client_smoke "alacritty" alacritty --hold -e true
else
    echo "  SKIP: alacritty not installed"
fi

if command -v vkcube >/dev/null 2>&1; then
    run_client_smoke "vkcube" vkcube
else
    echo "  SKIP: vkcube not installed"
fi

if command -v firefox >/dev/null 2>&1; then
    run_client_smoke "firefox" env MOZ_ENABLE_WAYLAND=1 firefox --no-remote --profile "$FF_PROFILE" about:blank
else
    echo "  SKIP: firefox not installed"
fi

if command -v dolphin >/dev/null 2>&1; then
    run_client_smoke "dolphin" env QT_QPA_PLATFORM=wayland dolphin
else
    echo "  SKIP: dolphin not installed"
fi

echo "All smoke checks passed!"
