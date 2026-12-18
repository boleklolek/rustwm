//! Implementación de `wl_data_device_manager`, `wl_data_source`, `wl_data_device` y `wl_data_offer`
//! para portapapeles entre clientes Wayland (con transferencia de FDs vía `SCM_RIGHTS`).

use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;

use crate::wire::{WaylandMessage, encode_wl_string, send_msg};

pub const WL_DATA_DEVICE_MANAGER_CREATE_DATA_SOURCE_OPCODE: u16 = 0;
pub const WL_DATA_DEVICE_MANAGER_GET_DATA_DEVICE_OPCODE: u16 = 1;

pub const WL_DATA_SOURCE_OFFER_OPCODE: u16 = 0;
pub const WL_DATA_SOURCE_DESTROY_OPCODE: u16 = 1;

pub const WL_DATA_SOURCE_SEND_EVENT: u16 = 1;
pub const WL_DATA_SOURCE_CANCELLED_EVENT: u16 = 2;

pub const WL_DATA_DEVICE_SET_SELECTION_OPCODE: u16 = 1;
pub const WL_DATA_DEVICE_RELEASE_OPCODE: u16 = 2;

pub const WL_DATA_DEVICE_DATA_OFFER_EVENT: u16 = 0;
pub const WL_DATA_DEVICE_SELECTION_EVENT: u16 = 5;

pub const WL_DATA_OFFER_RECEIVE_OPCODE: u16 = 1;
pub const WL_DATA_OFFER_DESTROY_OPCODE: u16 = 2;

pub const WL_DATA_OFFER_OFFER_EVENT: u16 = 0;

/// Estado global del portapapeles del compositor.
#[derive(Debug, Default)]
pub struct ClipboardState {
    pub owner_client_id: Option<u64>,
    pub source_id: Option<u32>,
    pub mime_types: Vec<String>,
}

/// Acciones diferidas emitidas por un cliente hacia el coordinador de portapapeles.
#[derive(Debug)]
pub enum DataDeviceAction {
    SetSelection {
        source_id: u32,
        mime_types: Vec<String>,
    },
    ClearSelection,
    ForwardReceive {
        target_client_id: u64,
        source_id: u32,
        mime_type: String,
        fd: OwnedFd,
    },
}

/// Envía `wl_data_source::send(mime_type, fd)` al cliente dueño de la selección.
pub fn send_data_source_send(
    stream: &UnixStream,
    source_id: u32,
    mime_type: &str,
    fd: &OwnedFd,
) -> io::Result<()> {
    let payload = encode_wl_string(mime_type);
    let msg = WaylandMessage::serialize(source_id, WL_DATA_SOURCE_SEND_EVENT, &payload);
    send_msg(stream, &msg, &[fd.as_fd()])?;
    Ok(())
}

/// Envía `wl_data_source::cancelled` cuando otro cliente reemplaza la selección.
pub fn send_data_source_cancelled(stream: &UnixStream, source_id: u32) -> io::Result<()> {
    let msg = WaylandMessage::serialize(source_id, WL_DATA_SOURCE_CANCELLED_EVENT, &[]);
    send_msg(stream, &msg, &[])?;
    Ok(())
}

/// Anuncia un nuevo `wl_data_offer` con sus MIME types y lo establece como `selection`.
pub fn send_data_device_offer_and_selection(
    stream: &UnixStream,
    data_device_id: u32,
    offer_id: u32,
    mime_types: &[String],
) -> io::Result<()> {
    let offer_ev = WaylandMessage::serialize(
        data_device_id,
        WL_DATA_DEVICE_DATA_OFFER_EVENT,
        &offer_id.to_ne_bytes(),
    );
    send_msg(stream, &offer_ev, &[])?;

    for mime in mime_types {
        let mime_ev = WaylandMessage::serialize(
            offer_id,
            WL_DATA_OFFER_OFFER_EVENT,
            &encode_wl_string(mime),
        );
        send_msg(stream, &mime_ev, &[])?;
    }

    let sel_ev = WaylandMessage::serialize(
        data_device_id,
        WL_DATA_DEVICE_SELECTION_EVENT,
        &offer_id.to_ne_bytes(),
    );
    send_msg(stream, &sel_ev, &[])?;
    Ok(())
}

/// Limpia la selección en un `wl_data_device` enviando `selection(0)`.
pub fn send_data_device_clear_selection(
    stream: &UnixStream,
    data_device_id: u32,
) -> io::Result<()> {
    let sel_ev = WaylandMessage::serialize(
        data_device_id,
        WL_DATA_DEVICE_SELECTION_EVENT,
        &0u32.to_ne_bytes(),
    );
    send_msg(stream, &sel_ev, &[])?;
    Ok(())
}
