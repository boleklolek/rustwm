#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUSTRIX_SO="${RUSTRIX_SO:-$ROOT_DIR/../rustix/target/release/librustrix.so}"

echo "Instalando RustWM en el sistema (requiere sudo)..."
sudo install -Dm755 "$ROOT_DIR/target/release/rustwm_wayland_rs" /usr/local/bin/rustwm_wayland_rs
sudo install -Dm755 "$ROOT_DIR/packaging/rustwm-session" /usr/local/bin/rustwm-session
sudo install -Dm644 "$ROOT_DIR/scripts/wm.js" /usr/local/share/rustwm/wm.js
if [ -f "$RUSTRIX_SO" ]; then
    sudo install -Dm755 "$RUSTRIX_SO" /usr/local/lib/librustrix.so
fi
sudo install -Dm644 "$ROOT_DIR/packaging/rustwm.desktop" /usr/share/wayland-sessions/rustwm.desktop
sudo install -Dm644 "$ROOT_DIR/packaging/rustwm-gpu.desktop" /usr/share/wayland-sessions/rustwm-gpu.desktop
sudo install -Dm644 "$ROOT_DIR/packaging/rustwm-cpu.desktop" /usr/share/wayland-sessions/rustwm-cpu.desktop

if ! id -nG "$USER" | grep -qw input || ! id -nG "$USER" | grep -qw video; then
    echo "Agregando usuario '$USER' a los grupos 'input' y 'video' para acceso a teclado/ratón/DRM..."
    sudo usermod -aG input,video "$USER"
    echo "IMPORTANTE: Reinicia tu sesión (o el equipo) antes de entrar a RustWM para que se apliquen los grupos."
fi

echo "Listo. Selecciona 'RustWM (Wayland)' en SDDM."
