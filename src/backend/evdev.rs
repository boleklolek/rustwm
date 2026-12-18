//! Lector de eventos `evdev` (`/dev/input/event*`) en Rust puro (sin crates externos).
//!
//! Decodifica `struct input_event` del kernel Linux para teclado, ratón (`EV_REL`)
//! y touchpad (`EV_ABS`) en modo TTY/DRM.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const O_NONBLOCK: i32 = 0o4000;

pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_REL: u16 = 0x02;
pub const EV_ABS: u16 = 0x03;

pub const REL_X: u16 = 0x00;
pub const REL_Y: u16 = 0x01;
pub const REL_HWHEEL: u16 = 0x06;
pub const REL_WHEEL: u16 = 0x08;

pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;

pub const BTN_LEFT: u16 = 0x110;
pub const BTN_TOUCH: u16 = 0x14a;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxInputEvent {
    pub tv_sec: i64,
    pub tv_usec: i64,
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    PointerMove { dx: i32, dy: i32 },
    PointerButton { button: u32, pressed: bool },
    PointerAxis { horizontal: bool, value: i32 },
    Key { keycode: u32, pressed: bool },
}

#[derive(Default)]
struct DeviceState {
    last_abs_x: Option<i32>,
    last_abs_y: Option<i32>,
}

/// Conjunto de dispositivos `/dev/input/event*` abiertos en modo no bloqueante.
pub struct EvdevManager {
    devices: Vec<File>,
    states: Vec<DeviceState>,
}

impl EvdevManager {
    /// Intenta abrir todos los nodos `/dev/input/event*` accesibles.
    pub fn open_all() -> Self {
        let mut devices = Vec::new();
        let mut states = Vec::new();
        if let Ok(entries) = fs::read_dir("/dev/input") {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("event"))
                    && let Ok(file) = Self::open_device(&path)
                {
                    devices.push(file);
                    states.push(DeviceState::default());
                }
            }
        }
        Self { devices, states }
    }

    pub fn open_device(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(O_NONBLOCK)
            .open(path)
    }

    pub fn fds(&self) -> Vec<i32> {
        self.devices.iter().map(|f| f.as_raw_fd()).collect()
    }

    /// Lee eventos pendientes de un dispositivo por índice sin bloquear.
    pub fn poll_device(&mut self, index: usize) -> Vec<InputAction> {
        let Some(file) = self.devices.get_mut(index) else {
            return Vec::new();
        };
        let state = &mut self.states[index];
        let mut out = Vec::new();
        let mut buf = [0u8; std::mem::size_of::<LinuxInputEvent>() * 16];

        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let ev_size = std::mem::size_of::<LinuxInputEvent>();
                    for chunk in buf[..n].chunks_exact(ev_size) {
                        if let Some(action) = decode_raw_event_with_state(chunk, state) {
                            out.push(action);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        out
    }
}

fn decode_raw_event_with_state(bytes: &[u8], state: &mut DeviceState) -> Option<InputAction> {
    if bytes.len() < std::mem::size_of::<LinuxInputEvent>() {
        return None;
    }
    let type_ = u16::from_ne_bytes(bytes[16..18].try_into().ok()?);
    let code = u16::from_ne_bytes(bytes[18..20].try_into().ok()?);
    let value = i32::from_ne_bytes(bytes[20..24].try_into().ok()?);

    match type_ {
        EV_SYN => None,
        EV_REL if code == REL_X => Some(InputAction::PointerMove { dx: value, dy: 0 }),
        EV_REL if code == REL_Y => Some(InputAction::PointerMove { dx: 0, dy: value }),
        EV_REL if code == REL_WHEEL && value != 0 => Some(InputAction::PointerAxis {
            horizontal: false,
            value: -value * 15,
        }),
        EV_REL if code == REL_HWHEEL && value != 0 => Some(InputAction::PointerAxis {
            horizontal: true,
            value: value * 15,
        }),
        EV_ABS if code == ABS_X || code == ABS_MT_POSITION_X => {
            let dx = state.last_abs_x.map_or(0, |prev| (value - prev) / 4);
            state.last_abs_x = Some(match state.last_abs_x {
                Some(prev) => prev + dx * 4,
                None => value,
            });
            if dx != 0 {
                Some(InputAction::PointerMove { dx, dy: 0 })
            } else {
                None
            }
        }
        EV_ABS if code == ABS_Y || code == ABS_MT_POSITION_Y => {
            let dy = state.last_abs_y.map_or(0, |prev| (value - prev) / 4);
            state.last_abs_y = Some(match state.last_abs_y {
                Some(prev) => prev + dy * 4,
                None => value,
            });
            if dy != 0 {
                Some(InputAction::PointerMove { dx: 0, dy })
            } else {
                None
            }
        }
        EV_KEY if code == BTN_TOUCH => {
            if value == 0 {
                state.last_abs_x = None;
                state.last_abs_y = None;
            }
            None
        }
        EV_KEY if (BTN_LEFT..BTN_LEFT + 8).contains(&code) => Some(InputAction::PointerButton {
            button: code as u32,
            pressed: value != 0,
        }),
        EV_KEY => Some(InputAction::Key {
            keycode: code as u32,
            pressed: value != 0,
        }),
        _ => None,
    }
}

#[allow(dead_code)]
pub fn decode_raw_event(bytes: &[u8]) -> Option<InputAction> {
    let mut state = DeviceState::default();
    decode_raw_event_with_state(bytes, &mut state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_linux_input_event_motion_and_button() {
        let mut raw = [0u8; 24];
        raw[16..18].copy_from_slice(&EV_REL.to_ne_bytes());
        raw[18..20].copy_from_slice(&REL_X.to_ne_bytes());
        raw[20..24].copy_from_slice(&12i32.to_ne_bytes());
        assert_eq!(
            decode_raw_event(&raw),
            Some(InputAction::PointerMove { dx: 12, dy: 0 })
        );

        raw[16..18].copy_from_slice(&EV_KEY.to_ne_bytes());
        raw[18..20].copy_from_slice(&BTN_LEFT.to_ne_bytes());
        raw[20..24].copy_from_slice(&1i32.to_ne_bytes());
        assert_eq!(
            decode_raw_event(&raw),
            Some(InputAction::PointerButton {
                button: BTN_LEFT as u32,
                pressed: true,
            })
        );
    }

    #[test]
    fn decode_touchpad_abs_deltas() {
        let mut state = DeviceState::default();
        let mut raw = [0u8; 24];
        raw[16..18].copy_from_slice(&EV_ABS.to_ne_bytes());
        raw[18..20].copy_from_slice(&ABS_MT_POSITION_X.to_ne_bytes());
        raw[20..24].copy_from_slice(&100i32.to_ne_bytes());
        assert_eq!(decode_raw_event_with_state(&raw, &mut state), None);

        raw[20..24].copy_from_slice(&140i32.to_ne_bytes());
        assert_eq!(
            decode_raw_event_with_state(&raw, &mut state),
            Some(InputAction::PointerMove { dx: 10, dy: 0 })
        );

        // Movimientos sub-umbral acumulan sin perderse
        raw[20..24].copy_from_slice(&142i32.to_ne_bytes());
        assert_eq!(decode_raw_event_with_state(&raw, &mut state), None);
        raw[20..24].copy_from_slice(&144i32.to_ne_bytes());
        assert_eq!(
            decode_raw_event_with_state(&raw, &mut state),
            Some(InputAction::PointerMove { dx: 1, dy: 0 })
        );
    }

    #[test]
    fn decode_mouse_wheel_axis() {
        let mut raw = [0u8; 24];
        raw[16..18].copy_from_slice(&EV_REL.to_ne_bytes());
        raw[18..20].copy_from_slice(&REL_WHEEL.to_ne_bytes());
        raw[20..24].copy_from_slice(&1i32.to_ne_bytes());
        assert_eq!(
            decode_raw_event(&raw),
            Some(InputAction::PointerAxis {
                horizontal: false,
                value: -15,
            })
        );

        raw[18..20].copy_from_slice(&REL_HWHEEL.to_ne_bytes());
        raw[20..24].copy_from_slice(&(-1i32).to_ne_bytes());
        assert_eq!(
            decode_raw_event(&raw),
            Some(InputAction::PointerAxis {
                horizontal: true,
                value: -15,
            })
        );
    }
}
