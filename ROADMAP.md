# Hoja de Ruta — RustWM (`rustwm_wayland_rs`)

Este documento detalla los hitos completados, el trabajo en curso y las metas futuras para consolidar un compositor Wayland completo en Rust puro sin crates externos.

---

## Fase 1 — Núcleo Wayland y Compositor Base (Completada)

- [x] Serialización wire Wayland little-endian y paso de FDs vía `SCM_RIGHTS` (`src/wire.rs`).
- [x] Globales esenciales: `wl_display`, `wl_registry`, `wl_compositor`, `wl_shm`, `wl_seat`, `wl_output`, `wl_subcompositor`.
- [x] Gestión de ventanas `xdg_wm_base` (`xdg_surface`, `xdg_toplevel`, `xdg_popup`, `xdg_positioner`) y `zxdg_decoration_manager_v1` (SSD).
- [x] Soporte de portapapeles (`wl_data_device_manager`, `wl_data_source`, `wl_data_offer`).
- [x] Backends `DRM/KMS`, `evdev` y renderizado por software con `DirtyRect` incremental y dump `.ppm`.

## Fase 2 — Aceleración GPU, Scripting y Ergonomía WM (Completada)

- [x] Composición GPU por ventana vía `GBM / EGL / GLES2` con scanout DRM y poda de texturas VRAM.
- [x] Soporte `zwp_linux_dmabuf_v1` (v3) para clientes Vulkan/OpenGL/Wayland (`vkcube`, etc.).
- [x] Barra de tareas inferior con reloj, selector de 4 workspaces y monitor CPU/RAM.
- [x] Integración con `rustrix` (`scripts/wm.js`) para temas, reglas y atajos.
- [x] Empaquetado de sesión (`rustwm-gpu.desktop`, `rustwm-cpu.desktop`, `rustwm-session`).
- [x] `xdg_toplevel` completo: `fullscreen`, `move`/`resize` interactivo desde cliente, `set_min_size`/`set_max_size` y corrección de opcode `set_minimized`.
- [x] `wp_viewporter`, `wp_fractional_scale_manager_v1`, `ext_idle_notifier_v1` y `zwp_idle_inhibit_manager_v1`.
- [x] Snapping lateral (`Alt+Left` / `Alt+Right`) y atajos `Alt+Up` / `Alt+F11`.

---

## Fase 3 — Compatibilidad de Escritorio Real (Próximo)

- [x] **Captura de pantalla y grabación:** Implementar `zwlr_screencopy_manager_v1` o `ext_image_copy_capture_v1` para herramientas como `grim` / `wf-recorder`.
- [x] **Bloqueo de sesión:** Implementar `ext_session_lock_v1` para integrarse con `swaylock` / bloqueadores Wayland.
- [x] **Formas de cursor del sistema:** Implementar `wp_cursor_shape_manager_v1` para cursores nativos consistentes en GTK4/Qt6/Chromium.
- [x] **Menú de ventana (`xdg_toplevel::show_window_menu`):** Renderizar menú contextual SSD (minimizar, maximizar, mover a workspace, cerrar).
- [ ] **Validación con clientes pesados:** Suite de pruebas de humo con Foot, Alacritty, Firefox, Chromium, GTK4 y Qt6 en sesión DRM real.

## Fase 4 — Ecosistema y Multi-Monitor (Mediano Plazo)

- [ ] **XWayland bajo demanda:** Lanzamiento lazy de `Xwayland` y gestor básico de ventanas X11 para compatibilidad con apps legacy (Steam, Wine, etc.).
- [x] **Multi-monitor (`wl_output` múltiple):** Detección y gestión de múltiples conectores/CRTC en `src/backend/drm.rs`, workspaces por salida y arrastre entre monitores.
- [x] **Escalado HiDPI en renderizado:** Aplicar el factor `wp_fractional_scale_v1` y `wp_viewporter` en la proyección de texturas GPU/CPU y en la UI del panel.

## Fase 5 — Pulido y Rendimiento Avanzado (Largo Plazo)

- [ ] **Damage tracking en GPU:** Evitar re-componer toda la escena GLES2 cuando solo cambia una región o el cursor.
- [ ] **Soporte IME / Text Input:** Implementar `zwp_text_input_v3` para métodos de entrada complejos.
- [ ] **Control de tearing y VRR:** Soporte opcional de `wp_tearing_control_manager_v1` y `DRM_MODE_PAGE_FLIP_ASYNC` para juegos en pantalla completa.
