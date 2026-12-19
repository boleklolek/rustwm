//! Implementación de `wl_seat`, `wl_pointer` y `wl_keyboard` (100% original).

use std::io::{self, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

use crate::wire::{WaylandMessage, encode_wl_string, send_msg};

pub const WL_SEAT_GET_POINTER_OPCODE: u16 = 0;
pub const WL_SEAT_GET_KEYBOARD_OPCODE: u16 = 1;
pub const WL_SEAT_RELEASE_OPCODE: u16 = 3;

pub const WL_SEAT_CAPABILITIES_EVENT: u16 = 0;
pub const WL_SEAT_NAME_EVENT: u16 = 1;

pub const WL_SEAT_CAPABILITY_POINTER: u32 = 1;
pub const WL_SEAT_CAPABILITY_KEYBOARD: u32 = 2;

pub const WL_POINTER_SET_CURSOR_OPCODE: u16 = 0;
pub const WL_POINTER_RELEASE_OPCODE: u16 = 1;
pub const WL_KEYBOARD_RELEASE_OPCODE: u16 = 0;

pub const WL_POINTER_ENTER_EVENT: u16 = 0;
pub const WL_POINTER_LEAVE_EVENT: u16 = 1;
pub const WL_POINTER_MOTION_EVENT: u16 = 2;
pub const WL_POINTER_BUTTON_EVENT: u16 = 3;
pub const WL_POINTER_AXIS_EVENT: u16 = 4;
pub const WL_POINTER_FRAME_EVENT: u16 = 5;

pub const WL_KEYBOARD_KEYMAP_EVENT: u16 = 0;
pub const WL_KEYBOARD_ENTER_EVENT: u16 = 1;
pub const WL_KEYBOARD_LEAVE_EVENT: u16 = 2;
pub const WL_KEYBOARD_KEY_EVENT: u16 = 3;
pub const WL_KEYBOARD_MODIFIERS_EVENT: u16 = 4;
pub const WL_KEYBOARD_REPEAT_INFO_EVENT: u16 = 5;

const WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1: u32 = 1;
const MFD_CLOEXEC: u32 = 1;

unsafe extern "C" {
    fn memfd_create(name: *const u8, flags: u32) -> i32;
}

/// Envía `wl_keyboard::keymap` (XKB_V1) y (si `seat_version >= 4`) `wl_keyboard::repeat_info` al cliente.
pub fn send_keyboard_init(
    stream: &UnixStream,
    keyboard_id: u32,
    seat_version: u32,
) -> io::Result<()> {
    const MINIMAL_XKB: &[u8] = b"xkb_keymap {\n\txkb_keycodes { include \"evdev+aliases(qwerty)\" };\n\txkb_types { include \"complete\" };\n\txkb_compat { include \"complete\" };\n\txkb_symbols { include \"pc+us+inet(evdev)\" };\n};\n\0";

    // SAFETY: cadena terminada en NUL válida para `memfd_create`.
    let raw_fd = unsafe { memfd_create(b"rswaywm-xkb\0".as_ptr(), MFD_CLOEXEC) };
    if raw_fd >= 0 {
        // SAFETY: `raw_fd` es un FD recién creado y válido.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        let mut file = std::fs::File::from(fd);
        file.write_all(MINIMAL_XKB)?;
        let owned = OwnedFd::from(file);

        let mut payload = Vec::with_capacity(8);
        payload.extend_from_slice(&WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1.to_ne_bytes());
        payload.extend_from_slice(&(MINIMAL_XKB.len() as u32).to_ne_bytes());
        send_msg(
            stream,
            &WaylandMessage::serialize(keyboard_id, WL_KEYBOARD_KEYMAP_EVENT, &payload),
            &[owned.as_fd()],
        )?;
    }

    if seat_version >= 4 {
        let mut repeat = Vec::with_capacity(8);
        repeat.extend_from_slice(&25i32.to_ne_bytes()); // rate: 25 chars/sec
        repeat.extend_from_slice(&600i32.to_ne_bytes()); // delay: 600 ms
        send_msg(
            stream,
            &WaylandMessage::serialize(keyboard_id, WL_KEYBOARD_REPEAT_INFO_EVENT, &repeat),
            &[],
        )?;
    }
    Ok(())
}

/// Envía `wl_seat::capabilities` y (si `version >= 2`) `wl_seat::name` al hacer bind.
pub fn send_seat_info(
    stream: &UnixStream,
    seat_id: u32,
    name: &str,
    version: u32,
) -> io::Result<()> {
    let caps = WL_SEAT_CAPABILITY_POINTER | WL_SEAT_CAPABILITY_KEYBOARD;
    let caps_ev = WaylandMessage::serialize(seat_id, WL_SEAT_CAPABILITIES_EVENT, &caps.to_ne_bytes());
    send_msg(stream, &caps_ev, &[])?;

    if version >= 2 {
        let name_ev = WaylandMessage::serialize(seat_id, WL_SEAT_NAME_EVENT, &encode_wl_string(name));
        send_msg(stream, &name_ev, &[])?;
    }
    Ok(())
}

/// Convierte un entero a formato `wl_fixed_t` (24.8 fixed-point).
pub fn to_wl_fixed(val: i32) -> i32 {
    val << 8
}

pub fn send_pointer_enter(
    stream: &UnixStream,
    pointer_id: u32,
    serial: u32,
    surface_id: u32,
    x: i32,
    y: i32,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&serial.to_ne_bytes());
    payload.extend_from_slice(&surface_id.to_ne_bytes());
    payload.extend_from_slice(&to_wl_fixed(x).to_ne_bytes());
    payload.extend_from_slice(&to_wl_fixed(y).to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_ENTER_EVENT, &payload),
        &[],
    )?;
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_FRAME_EVENT, &[]),
        &[],
    )?;
    Ok(())
}

pub fn send_pointer_leave(
    stream: &UnixStream,
    pointer_id: u32,
    serial: u32,
    surface_id: u32,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(8);
    payload.extend_from_slice(&serial.to_ne_bytes());
    payload.extend_from_slice(&surface_id.to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_LEAVE_EVENT, &payload),
        &[],
    )?;
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_FRAME_EVENT, &[]),
        &[],
    )?;
    Ok(())
}
pub fn send_pointer_motion(
    stream: &UnixStream,
    pointer_id: u32,
    time_ms: u32,
    x: i32,
    y: i32,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&time_ms.to_ne_bytes());
    payload.extend_from_slice(&to_wl_fixed(x).to_ne_bytes());
    payload.extend_from_slice(&to_wl_fixed(y).to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_MOTION_EVENT, &payload),
        &[],
    )?;
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_FRAME_EVENT, &[]),
        &[],
    )?;
    Ok(())
}

pub fn send_pointer_button(
    stream: &UnixStream,
    pointer_id: u32,
    serial: u32,
    time_ms: u32,
    button: u32,
    pressed: bool,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&serial.to_ne_bytes());
    payload.extend_from_slice(&time_ms.to_ne_bytes());
    payload.extend_from_slice(&button.to_ne_bytes());
    payload.extend_from_slice(&(if pressed { 1u32 } else { 0u32 }).to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_BUTTON_EVENT, &payload),
        &[],
    )?;
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_FRAME_EVENT, &[]),
        &[],
    )?;
    Ok(())
}

pub fn send_pointer_axis(
    stream: &UnixStream,
    pointer_id: u32,
    time_ms: u32,
    axis: u32,
    value: i32,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&time_ms.to_ne_bytes());
    payload.extend_from_slice(&axis.to_ne_bytes());
    payload.extend_from_slice(&to_wl_fixed(value).to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_AXIS_EVENT, &payload),
        &[],
    )?;
    send_msg(
        stream,
        &WaylandMessage::serialize(pointer_id, WL_POINTER_FRAME_EVENT, &[]),
        &[],
    )?;
    Ok(())
}

pub fn send_keyboard_enter(
    stream: &UnixStream,
    keyboard_id: u32,
    serial: u32,
    surface_id: u32,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&serial.to_ne_bytes());
    payload.extend_from_slice(&surface_id.to_ne_bytes());
    payload.extend_from_slice(&0u32.to_ne_bytes()); // keys array vacío
    send_msg(
        stream,
        &WaylandMessage::serialize(keyboard_id, WL_KEYBOARD_ENTER_EVENT, &payload),
        &[],
    )?;
    Ok(())
}

pub fn send_keyboard_leave(
    stream: &UnixStream,
    keyboard_id: u32,
    serial: u32,
    surface_id: u32,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(8);
    payload.extend_from_slice(&serial.to_ne_bytes());
    payload.extend_from_slice(&surface_id.to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(keyboard_id, WL_KEYBOARD_LEAVE_EVENT, &payload),
        &[],
    )?;
    Ok(())
}

pub fn send_keyboard_modifiers(
    stream: &UnixStream,
    keyboard_id: u32,
    serial: u32,
    mods_depressed: u32,
    mods_latched: u32,
    mods_locked: u32,
    group: u32,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(20);
    payload.extend_from_slice(&serial.to_ne_bytes());
    payload.extend_from_slice(&mods_depressed.to_ne_bytes());
    payload.extend_from_slice(&mods_latched.to_ne_bytes());
    payload.extend_from_slice(&mods_locked.to_ne_bytes());
    payload.extend_from_slice(&group.to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(keyboard_id, WL_KEYBOARD_MODIFIERS_EVENT, &payload),
        &[],
    )?;
    Ok(())
}

pub fn send_keyboard_key(
    stream: &UnixStream,
    keyboard_id: u32,
    serial: u32,
    time_ms: u32,
    key: u32,
    pressed: bool,
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&serial.to_ne_bytes());
    payload.extend_from_slice(&time_ms.to_ne_bytes());
    payload.extend_from_slice(&key.to_ne_bytes());
    payload.extend_from_slice(&(if pressed { 1u32 } else { 0u32 }).to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(keyboard_id, WL_KEYBOARD_KEY_EVENT, &payload),
        &[],
    )?;
    Ok(())
}
