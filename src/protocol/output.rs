//! Implementación de `wl_output` (v4), 100% original.

use std::io;
use std::os::unix::net::UnixStream;

use crate::wire::{WaylandMessage, encode_wl_string, send_msg};

pub const WL_OUTPUT_RELEASE_OPCODE: u16 = 0;

pub const WL_OUTPUT_GEOMETRY_EVENT: u16 = 0;
pub const WL_OUTPUT_MODE_EVENT: u16 = 1;
pub const WL_OUTPUT_DONE_EVENT: u16 = 2;
pub const WL_OUTPUT_SCALE_EVENT: u16 = 3;
pub const WL_OUTPUT_NAME_EVENT: u16 = 4;
pub const WL_OUTPUT_DESCRIPTION_EVENT: u16 = 5;

const WL_OUTPUT_MODE_CURRENT: u32 = 1;
const WL_OUTPUT_MODE_PREFERRED: u32 = 2;

/// Envía la configuración de salida (`geometry`, `mode`, `scale`, `name`, `description`, `done`).
pub fn send_output_info(
    stream: &UnixStream,
    output_id: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    refresh_mhz: i32,
    name: &str,
    scale: i32,
    version: u32,
) -> io::Result<()> {
    let mut geom = Vec::new();
    geom.extend_from_slice(&x.to_ne_bytes()); // x
    geom.extend_from_slice(&y.to_ne_bytes()); // y
    geom.extend_from_slice(&340i32.to_ne_bytes()); // physical_width (mm)
    geom.extend_from_slice(&255i32.to_ne_bytes()); // physical_height (mm)
    geom.extend_from_slice(&0i32.to_ne_bytes()); // subpixel: unknown
    geom.extend_from_slice(&encode_wl_string("PureRust"));
    geom.extend_from_slice(&encode_wl_string("Virtual-1"));
    geom.extend_from_slice(&0i32.to_ne_bytes()); // transform: normal
    send_msg(
        stream,
        &WaylandMessage::serialize(output_id, WL_OUTPUT_GEOMETRY_EVENT, &geom),
        &[],
    )?;

    let mut mode = Vec::new();
    let flags = WL_OUTPUT_MODE_CURRENT | WL_OUTPUT_MODE_PREFERRED;
    mode.extend_from_slice(&flags.to_ne_bytes());
    mode.extend_from_slice(&width.to_ne_bytes());
    mode.extend_from_slice(&height.to_ne_bytes());
    mode.extend_from_slice(&refresh_mhz.to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(output_id, WL_OUTPUT_MODE_EVENT, &mode),
        &[],
    )?;

    if version >= 2 {
        send_msg(
            stream,
            &WaylandMessage::serialize(
                output_id,
                WL_OUTPUT_SCALE_EVENT,
                &scale.max(1).to_ne_bytes(),
            ),
            &[],
        )?;
    }
    if version >= 4 {
        send_msg(
            stream,
            &WaylandMessage::serialize(output_id, WL_OUTPUT_NAME_EVENT, &encode_wl_string(name)),
            &[],
        )?;
        send_msg(
            stream,
            &WaylandMessage::serialize(
                output_id,
                WL_OUTPUT_DESCRIPTION_EVENT,
                &encode_wl_string("Pure Rust Virtual Output"),
            ),
            &[],
        )?;
    }
    if version >= 2 {
        send_msg(
            stream,
            &WaylandMessage::serialize(output_id, WL_OUTPUT_DONE_EVENT, &[]),
            &[],
        )?;
    }
    Ok(())
}
