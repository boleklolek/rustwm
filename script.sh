#!/usr/bin/env bash
set -euo pipefail

PROJECT_NAME="rustwm_wayland_rs"

if [ -d "$PROJECT_NAME" ]; then
    echo "Error: El directorio '$PROJECT_NAME' ya existe."
    exit 1
fi

echo "[1/5] Inicializando proyecto Cargo y repositorio Git..."
cargo new "$PROJECT_NAME" --bin --vcs git
cd "$PROJECT_NAME"

echo "[2/5] Configurando Cargo.toml con política estricta de cero crates..."
cat << 'EOF' > Cargo.toml
[package]
name = "rustwm_wayland_rs"
version = "0.1.0"
edition = "2024"

[dependencies]
# STRICT POLICY: Zero external crates. Only Rust std and Linux syscalls.
EOF

echo "[3/5] Generando reglas de arquitectura (GEMINI.md y .antigravity/rules.md)..."
mkdir -p .antigravity

cat << 'EOF' > GEMINI.md
# Project Rules: Pure Rust RustWM Wayland Compositor

## Architectural Constraints
1. **Zero External Crates:** Do NOT add any dependencies to `Cargo.toml`. All functionality (Wayland wire protocol, Unix domain sockets, `SCM_RIGHTS` file descriptor passing, `mmap`, DRM/KMS ioctls, and rendering) must be implemented using only `std` and raw Linux syscalls (`extern "C"` linked against system `libc`).
2. **Style & UI Target:** Replicate the classic RustWM experience (stacking window manager, server-side titlebars with minimize/maximize/close buttons, bottom taskbar with Start menu, workspace switcher, and system monitors).
3. **Verification:** Every code change must pass `cargo check` and `cargo test` without warnings. Use `WAYLAND_DISPLAY=wayland-9 wayland-info` or headless clients to verify wire protocol compliance.

## Module Layout
- `src/wire.rs`: Little-endian serialization/deserialization, string padding, and `sendmsg`/`recvmsg` with `SCM_RIGHTS` ancillary data.
- `src/protocol/`: Implementations of `wl_display`, `wl_registry`, `wl_compositor`, `wl_shm`, `wl_surface`, `wl_seat`, and `xdg_wm_base`.
- `src/wm/`: Stacking window state, focus management, and RustWM server-side decorations (SSD).
- `src/panel/`: Bottom taskbar rendering, clock, and window list.
- `src/backend/`: Output backend (headless/shm `.ppm` buffer dumper for testing, and `/dev/dri/card0` DRM/KMS for bare-metal TTY).
EOF

cp GEMINI.md .antigravity/rules.md

echo "[4/5] Escribiendo código base del compositor en src/main.rs..."
cat << 'EOF' > src/main.rs
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

const WL_DISPLAY_ID: u32 = 1;
const WL_DISPLAY_GET_REGISTRY_OPCODE: u16 = 1;

#[derive(Debug)]
struct WaylandMessage {
    object_id: u32,
    opcode: u16,
    size: usize,
    payload: Vec<u8>,
}

impl WaylandMessage {
    fn parse(buffer: &[u8]) -> Option<Self> {
        if buffer.len() < 8 {
            return None;
        }

        let object_id = u32::from_ne_bytes(buffer[0..4].try_into().ok()?);
        let opcode = u16::from_ne_bytes(buffer[4..6].try_into().ok()?);
        let size = u16::from_ne_bytes(buffer[6..8].try_into().ok()?) as usize;

        if buffer.len() < size || size < 8 {
            return None;
        }

        let payload = buffer[8..size].to_vec();

        Some(Self {
            object_id,
            opcode,
            size,
            payload,
        })
    }

    fn serialize(object_id: u32, opcode: u16, payload: &[u8]) -> Vec<u8> {
        let size = (8 + payload.len()) as u16;
        let mut msg = Vec::with_capacity(size as usize);

        msg.extend_from_slice(&object_id.to_ne_bytes());
        msg.extend_from_slice(&opcode.to_ne_bytes());
        msg.extend_from_slice(&size.to_ne_bytes());
        msg.extend_from_slice(payload);

        msg
    }
}

fn encode_wl_string(s: &str) -> Vec<u8> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);

    let length = bytes.len() as u32;
    let mut encoded = length.to_ne_bytes().to_vec();
    encoded.extend_from_slice(&bytes);

    while encoded.len() % 4 != 0 {
        encoded.push(0);
    }

    encoded
}

fn announce_global(stream: &mut UnixStream, registry_id: u32, name: u32, interface: &str, version: u32) {
    let mut payload = Vec::new();
    payload.extend_from_slice(&name.to_ne_bytes());
    payload.extend_from_slice(&encode_wl_string(interface));
    payload.extend_from_slice(&version.to_ne_bytes());

    let event = WaylandMessage::serialize(registry_id, 0, &payload);
    let _ = stream.write_all(&event);
}

fn handle_client(mut stream: UnixStream) {
    println!("[+] Cliente conectado");
    let mut buffer = [0u8; 4096];

    loop {
        match stream.read(&mut buffer) {
            Ok(0) => {
                println!("[-] Cliente desconectado");
                break;
            }
            Ok(bytes_read) => {
                let mut cursor = 0;
                while cursor < bytes_read {
                    if let Some(msg) = WaylandMessage::parse(&buffer[cursor..bytes_read]) {
                        println!(
                            " -> Solicitud: Objeto={}, Opcode={}, Longitud={}b",
                            msg.object_id, msg.opcode, msg.size
                        );

                        if msg.object_id == WL_DISPLAY_ID
                            && msg.opcode == WL_DISPLAY_GET_REGISTRY_OPCODE
                            && msg.payload.len() >= 4
                        {
                            let new_registry_id = u32::from_ne_bytes(msg.payload[0..4].try_into().unwrap());
                            println!("    [wl_display::get_registry] ID asignado: {}", new_registry_id);

                            announce_global(&mut stream, new_registry_id, 1, "wl_compositor", 4);
                            announce_global(&mut stream, new_registry_id, 2, "wl_shm", 1);
                            announce_global(&mut stream, new_registry_id, 3, "xdg_wm_base", 2);
                        }

                        cursor += msg.size;
                    } else {
                        break;
                    }
                }
            }
            Err(e) => {
                eprintln!("[!] Error en el socket: {}", e);
                break;
            }
        }
    }
}

fn main() -> std::io::Result<()> {
    let runtime_dir = env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let socket_name = "wayland-9";
    let socket_path = PathBuf::from(runtime_dir).join(socket_name);

    if socket_path.exists() {
        fs::remove_file(&socket_path)?;
    }

    let listener = UnixListener::bind(&socket_path)?;
    println!("=== RustWM Pure Rust Wayland Compositor ===");
    println!("Socket activo en: {:?}", socket_path);
    println!("Prueba con: WAYLAND_DISPLAY={} wayland-info", socket_name);

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => handle_client(stream),
            Err(err) => eprintln!("[!] Fallo al aceptar cliente: {}", err),
        }
    }

    Ok(())
}
EOF

echo "[5/5] Guardando el prompt inicial para Antigravity en ANTIGRAVITY_PROMPT.txt..."
cat << 'EOF' > ANTIGRAVITY_PROMPT.txt
Lee `GEMINI.md` y toma el código base de `src/main.rs` como punto de partida. Estructura este proyecto en módulos limpios (`wire`, `protocol`, `wm`, `panel`, `backend`) manteniendo la regla estricta de cero crates externos.

Genera un plan de implementación paso a paso para:
1. Implementar paso de descriptores de archivo (`SCM_RIGHTS`) mediante `recvmsg`/`sendmsg` en `src/wire.rs` usando `std::os::fd::OwnedFd` y declaraciones FFI directas a `libc` del sistema (sin agregar crates a Cargo.toml).
2. Implementar `wl_shm` y `wl_shm_pool` (`create_pool`, `create_buffer`, `mmap` en modo lectura) para recibir los buffers de píxeles de los clientes.
3. Implementar `xdg_wm_base` y `xdg_toplevel` para aceptar ventanas reales y registrar sus títulos y dimensiones.
4. Crear un backend de pruebas en `src/backend/ppm.rs` que exporte el frame compuesto (con una barra inferior estilo RustWM y las ventanas apiladas) a un archivo `.ppm` para validar visualmente el renderizado antes de conectar DRM/KMS.

Empieza creando la arquitectura de módulos y ejecutando el paso 1 con pruebas unitarias verificadas mediante `cargo test`.
EOF

git add .
git commit -m "chore: bootstrap pure-rust RustWM Wayland compositor skeleton and Antigravity rules"

echo ""
echo "=========================================================="
echo " Proyecto '$PROJECT_NAME' creado y compilable."
echo " 1. Abre '$PROJECT_NAME' en Google Antigravity."
echo " 2. Copia y pega el contenido de ANTIGRAVITY_PROMPT.txt."
echo "=========================================================="
