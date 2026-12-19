# RustWM (`rustwm_wayland_rs`)

Compositor Wayland y gestor de ventanas apiladas (*stacking window manager*) escrito **100% en Rust puro**, con **cero dependencias externas** (`std` + llamadas al sistema Linux y enlaces FFI directos a `libc`, DRM/GBM/EGL/GLES2).

Incluye decoraciones server-side (SSD) de estilo clásico, barra de tareas inferior con menú Inicio, selector de workspaces, reloj, monitor de CPU/RAM y puente de scripting JavaScript mediante `rustrix`.

---

## Características principales

- **Cero crates externos:** Todo el protocolo wire Wayland, sockets Unix, paso de descriptores `SCM_RIGHTS`, `mmap`, `evdev`, `DRM/KMS` y composición `GBM/EGL/GLES2` está implementado directamente sobre `std` y `libc`.
- **Backends de salida:**
  - **GPU (`--gpu`):** Composición por ventana con OpenGL ES 2.0, damage tracking incremental con `glScissor`, importación `DMA-BUF` (`EGL_EXT_image_dma_buf_import`), poda automática de texturas VRAM, escalado HiDPI y scanout DRM/KMS (incluyendo `DRM_MODE_PAGE_FLIP_ASYNC`).
  - **CPU (`--cpu`):** Renderizado por software sobre framebuffer con tracking incremental de daño (`DirtyRect`), reescalado HiDPI y soporte de volcado headless `.ppm` para pruebas.
- **Multi-monitor y XWayland:** Detección de múltiples conectores/CRTC en DRM, múltiples `wl_output` / `zxdg_output_v1` y soporte XWayland bajo demanda (`-rootless -wm`).
- **Gestor de ventanas y panel:**
  - Ventanas apiladas con bordes de redimensionamiento, barra de título con minimizar/maximizar/cerrar, snapping lateral y pantalla completa sin bordes.
  - Barra de tareas inferior con botón Inicio (menú categorizado `.desktop`, iconos PNG/SVG indexados, paginación y buscador interactivo), ventana de configuración, lista de ventanas del workspace activo, selector de 4 workspaces, monitor CPU/RAM/conectividad y reloj.
- **Scripting (`rustrix`):** Carga automática de `scripts/wm.js` para reglas de ventanas, tema visual y hooks de eventos del WM.

---

## Protocolos Wayland soportados

| Interfaz | Versión | Notas |
| --- | :---: | --- |
| `wl_compositor` | 4 | Superficies, doble buffer `pending -> committed`, frame callbacks, regiones |
| `wl_shm` | 1 | Pools `SCM_RIGHTS`, formatos `ARGB8888` y `XRGB8888` (con soporte de `stride` alineado) |
| `xdg_wm_base` | 2 | `xdg_surface`, `xdg_toplevel` (move, resize, min/max size, maximize, fullscreen, minimize), `xdg_popup` (incl. submenús anidados y foco de puntero), `xdg_positioner` |
| `wl_seat` | 5 | Puntero (`set_cursor`, scroll axis) y teclado (`xkbcommon` keymap / modifiers) |
| `wl_output` | 4 | Geometría, modo actual, escala y soporte multi-monitor |
| `wl_data_device_manager` | 3 | Portapapeles (`wl_data_source`, `wl_data_offer`, `wl_data_device`) |
| `zxdg_decoration_manager_v1` | 1 | Negociación server-side (`SERVER_SIDE`) |
| `wl_subcompositor` | 1 | Subsuperficies |
| `zwp_linux_dmabuf_v1` | 3 | Parámetros `DMA-BUF` (`create`, `create_immed`) y formatos/modificadores |
| `wp_viewporter` | 1 | Origen (`set_source`) y destino (`set_destination`) por superficie |
| `wp_fractional_scale_manager_v1` | 1 | Escala fraccional preferida (`preferred_scale`) |
| `ext_idle_notifier_v1` | 1 | Notificaciones `idled` / `resumed` basadas en actividad `evdev` |
| `zwp_idle_inhibit_manager_v1` | 1 | Inhibición de inactividad por superficie |
| `wp_cursor_shape_manager_v1` | 1 | Formas de cursor estándar (`wp_cursor_shape_device_v1::set_shape`) |
| `ext_session_lock_manager_v1` | 1 | Bloqueo de sesión y superficie de lock (`ext_session_lock_v1`) |
| `zwlr_screencopy_manager_v1` | 3 | Captura de pantalla y regiones a `wl_shm` (`grim`, `wf-recorder`) |
| `zxdg_output_manager_v1` | 3 | Geometría lógica por salida (`logical_position`, `logical_size`) |
| `zwp_text_input_manager_v3` | 1 | Métodos de entrada IME (`enable`, `disable`, `set_cursor_rectangle`, `commit`) |
| `wp_tearing_control_manager_v1` | 1 | Sugerencia de presentación asíncrona (`DRM_MODE_PAGE_FLIP_ASYNC`) |

---

## Atajos de teclado

| Atajo | Acción |
| --- | --- |
| `Alt + Tab` | Ciclar foco entre ventanas visibles del workspace activo |
| `Alt + Enter` | Abrir terminal |
| `Alt + Space` | Abrir / cerrar menú Inicio |
| `Alt + 1..4` | Cambiar al workspace 1..4 |
| `Alt + Shift + 1..4` | Mover la ventana enfocada al workspace 1..4 y cambiar a él |
| `Alt + Left` / `Alt + Right` | Ajustar ventana enfocada a la mitad izquierda / derecha |
| `Alt + Up` | Alternar maximizado en la ventana enfocada |
| `Alt + F11` | Alternar pantalla completa en la ventana enfocada |
| `Ctrl + Alt + Backspace` | Cerrar la sesión del compositor limpiamente |

---

## Compilación y ejecución

### Requisitos
- Toolchain de Rust (Edition `2024`).
- Linux con `libc` y, para modo DRM/GPU en TTY: drivers DRM/KMS (`libdrm`, `libgbm`, `libEGL`, `libGLESv2` cargados dinámicamente).

### Compilar y probar

```bash
cargo check
cargo test
cargo build --release
```

### Flags de línea de comandos

```bash
# Modo bare-metal DRM/KMS con composición GPU
./target/release/rustwm_wayland_rs --drm --gpu

# Modo DRM/KMS con renderizado por software (CPU)
./target/release/rustwm_wayland_rs --drm --cpu

# Opciones adicionales
# --render=cpu|gpu         Seleccionar backend de renderizado
# --socket <nombre>        Nombre del socket Wayland (ej. wayland-9)
# --scale <factor>         Factor HiDPI (1.0..4.0, también RUSTWM_SCALE)
# --outputs <spec>         Salidas virtuales (ej. 2 o 1280x720+0+0,1920x1080+1280+0)
# --xwayland               Iniciar Xwayland inmediatamente al arrancar
# --no-xwayland            Desactivar soporte XWayland bajo demanda
# --script <ruta>          Ruta al script JS del WM (por defecto scripts/wm.js)
# --rustrix <bin>          Ruta al binario/runtime rustrix
# --no-script              Desactivar integración con rustrix
# --quiet                  Reducir salida en consola
```

### Verificación rápida del protocolo y clientes

```bash
WAYLAND_DISPLAY=wayland-9 wayland-info
./scripts/smoke_clients.sh
```

### Instalación de sesión (Display Manager / TTY)

El directorio [`packaging/`](packaging/) incluye los archivos `.desktop` (`rustwm-gpu.desktop`, `rustwm-cpu.desktop`), el lanzador `rustwm-session` y el script de instalación:

```bash
./packaging/install-session.sh
```

---

## Estructura del proyecto

```text
src/
├── main.rs            # Loop principal poll, entrada evdev, popups y coordinación
├── compositor.rs      # Helpers de drag/resize, damage incremental y portapapeles
├── config.rs          # Configuración persistente y presets de tema
├── wire.rs            # Serialización little-endian y SCM_RIGHTS sendmsg/recvmsg
├── script_bridge.rs   # Puente IPC/JSON con rustrix (scripts/wm.js)
├── protocol/          # Implementación de interfaces Wayland y xdg-shell
├── xwayland.rs        # Gestor XWayland bajo demanda y cliente WM X11 puro
├── wm/                # Estado de ventanas apiladas, layout, menú Inicio y hit-testing SSD
├── panel/             # Barra de tareas, .desktop, iconos PNG/SVG, settings y monitores
└── backend/           # DRM/KMS, evdev, GPU (GBM/EGL/GLES2) y dump PPM
```

---

## Hoja de ruta

Consulta [`ROADMAP.md`](ROADMAP.md) para ver el estado actual y los próximos hitos del proyecto.
