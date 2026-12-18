# Project Rules: Pure Rust RustWM Wayland Compositor

## Architectural Constraints
1. **Zero External Crates:** Do NOT add any dependencies to `Cargo.toml`. All functionality (Wayland wire protocol, Unix domain sockets, `SCM_RIGHTS` file descriptor passing, `mmap`, DRM/KMS ioctls, and rendering) must be implemented using only `std` and raw Linux syscalls (`extern "C"` linked against system `libc`).
2. **Style & UI Target:** Replicate a classic RustWM stacking window manager experience (stacking window manager, server-side titlebars with minimize/maximize/close buttons, bottom taskbar with Start menu, workspace switcher, and system monitors).
3. **Verification:** Every code change must pass `cargo check` and `cargo test` without warnings. Use `WAYLAND_DISPLAY=wayland-9 wayland-info` or headless clients to verify wire protocol compliance.

## Module Layout
- `src/wire.rs`: Little-endian serialization/deserialization, string padding, and `sendmsg`/`recvmsg` with `SCM_RIGHTS` ancillary data.
- `src/protocol/`: Implementations of `wl_display`, `wl_registry`, `wl_compositor`, `wl_shm`, `wl_surface`, `wl_seat`, and `xdg_wm_base`.
- `src/wm/`: Stacking window state, focus management, and RustWM server-side decorations (SSD).
- `src/panel/`: Bottom taskbar rendering, clock, and window list.
- `src/backend/`: Output backend (headless/shm `.ppm` buffer dumper for testing, and `/dev/dri/card0` DRM/KMS for bare-metal TTY).
