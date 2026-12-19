//! Implementación de `zwp_linux_dmabuf_v1` y `zwp_linux_buffer_params_v1` (v3)
//! para buffers DMA-BUF zero-copy importables por GPU vía `EGLImageKHR`.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use crate::wire::{WaylandMessage, send_msg};

pub const ZWP_LINUX_DMABUF_V1_DESTROY_OPCODE: u16 = 0;
pub const ZWP_LINUX_DMABUF_V1_CREATE_PARAMS_OPCODE: u16 = 1;

pub const ZWP_LINUX_DMABUF_V1_FORMAT_EVENT: u16 = 0;
pub const ZWP_LINUX_DMABUF_V1_MODIFIER_EVENT: u16 = 1;

pub const ZWP_LINUX_BUFFER_PARAMS_V1_DESTROY_OPCODE: u16 = 0;
pub const ZWP_LINUX_BUFFER_PARAMS_V1_ADD_OPCODE: u16 = 1;
pub const ZWP_LINUX_BUFFER_PARAMS_V1_CREATE_OPCODE: u16 = 2;
pub const ZWP_LINUX_BUFFER_PARAMS_V1_CREATE_IMMED_OPCODE: u16 = 3;

pub const ZWP_LINUX_BUFFER_PARAMS_V1_CREATED_EVENT: u16 = 0;
pub const ZWP_LINUX_BUFFER_PARAMS_V1_FAILED_EVENT: u16 = 1;

const DRM_FORMAT_ARGB8888: u32 = 0x3432_5241;
const DRM_FORMAT_XRGB8888: u32 = 0x3432_5258;

#[derive(Debug)]
pub struct DmabufPlane {
    pub plane_idx: u32,
    pub fd: OwnedFd,
    pub offset: i32,
    pub stride: i32,
}

#[derive(Debug, Default)]
pub struct DmabufParams {
    pub planes: Vec<DmabufPlane>,
    pub modifier: Option<u64>,
}

#[derive(Debug)]
pub struct DmabufBuffer {
    pub planes: Vec<DmabufPlane>,
    pub width: i32,
    pub height: i32,
    pub format: u32,
    pub modifier: u64,
}

/// Anuncia los formatos (y modificadores si `version >= 3`) DMA-BUF soportados al enlazar `zwp_linux_dmabuf_v1`.
pub fn send_dmabuf_formats(stream: &UnixStream, dmabuf_id: u32, version: u32) -> io::Result<()> {
    for fourcc in [DRM_FORMAT_XRGB8888, DRM_FORMAT_ARGB8888] {
        let fmt_ev = WaylandMessage::serialize(
            dmabuf_id,
            ZWP_LINUX_DMABUF_V1_FORMAT_EVENT,
            &fourcc.to_ne_bytes(),
        );
        send_msg(stream, &fmt_ev, &[])?;

        if version >= 3 {
            for (mod_hi, mod_lo) in [(0u32, 0u32), (0x00FF_FFFFu32, 0xFFFF_FFFFu32)] {
                let mut payload = Vec::with_capacity(12);
                payload.extend_from_slice(&fourcc.to_ne_bytes());
                payload.extend_from_slice(&mod_hi.to_ne_bytes());
                payload.extend_from_slice(&mod_lo.to_ne_bytes());
                let mod_ev = WaylandMessage::serialize(
                    dmabuf_id,
                    ZWP_LINUX_DMABUF_V1_MODIFIER_EVENT,
                    &payload,
                );
                send_msg(stream, &mod_ev, &[])?;
            }
        }
    }
    Ok(())
}

/// Envía `zwp_linux_buffer_params_v1::created(buffer_id)` tras crear un `wl_buffer` DMA-BUF.
pub fn send_dmabuf_params_created(
    stream: &UnixStream,
    params_id: u32,
    buffer_id: u32,
) -> io::Result<()> {
    let ev = WaylandMessage::serialize(
        params_id,
        ZWP_LINUX_BUFFER_PARAMS_V1_CREATED_EVENT,
        &buffer_id.to_ne_bytes(),
    );
    send_msg(stream, &ev, &[])?;
    Ok(())
}

/// Envía `zwp_linux_buffer_params_v1::failed()` si faltó el FD o los parámetros son inválidos.
pub fn send_dmabuf_params_failed(stream: &UnixStream, params_id: u32) -> io::Result<()> {
    let ev = WaylandMessage::serialize(params_id, ZWP_LINUX_BUFFER_PARAMS_V1_FAILED_EVENT, &[]);
    send_msg(stream, &ev, &[])?;
    Ok(())
}
