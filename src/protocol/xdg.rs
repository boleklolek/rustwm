//! Implementación de `xdg_wm_base`, `xdg_surface` y `xdg_toplevel`.

use std::collections::HashMap;
use std::io;
use std::os::unix::net::UnixStream;

use crate::wire::{WaylandMessage, send_msg};

pub const XDG_WM_BASE_DESTROY_OPCODE: u16 = 0;
pub const XDG_WM_BASE_CREATE_POSITIONER_OPCODE: u16 = 1;
pub const XDG_WM_BASE_GET_XDG_SURFACE_OPCODE: u16 = 2;
pub const XDG_WM_BASE_PONG_OPCODE: u16 = 3;

pub const XDG_SURFACE_DESTROY_OPCODE: u16 = 0;
pub const XDG_SURFACE_GET_TOPLEVEL_OPCODE: u16 = 1;
pub const XDG_SURFACE_GET_POPUP_OPCODE: u16 = 2;
pub const XDG_SURFACE_SET_WINDOW_GEOMETRY_OPCODE: u16 = 3;
pub const XDG_SURFACE_ACK_CONFIGURE_OPCODE: u16 = 4;
pub const XDG_SURFACE_CONFIGURE_EVENT: u16 = 0;

pub const XDG_POSITIONER_DESTROY_OPCODE: u16 = 0;
pub const XDG_POSITIONER_SET_SIZE_OPCODE: u16 = 1;
pub const XDG_POSITIONER_SET_ANCHOR_RECT_OPCODE: u16 = 2;
pub const XDG_POSITIONER_SET_OFFSET_OPCODE: u16 = 6;

pub const XDG_POPUP_DESTROY_OPCODE: u16 = 0;
pub const XDG_POPUP_CONFIGURE_EVENT: u16 = 0;
pub const XDG_POPUP_POPUP_DONE_EVENT: u16 = 1;

pub const ZXDG_DECORATION_MANAGER_DESTROY_OPCODE: u16 = 0;
pub const ZXDG_DECORATION_MANAGER_GET_TOPLEVEL_DECORATION_OPCODE: u16 = 1;
pub const ZXDG_TOPLEVEL_DECORATION_DESTROY_OPCODE: u16 = 0;
pub const ZXDG_TOPLEVEL_DECORATION_SET_MODE_OPCODE: u16 = 1;
pub const ZXDG_TOPLEVEL_DECORATION_UNSET_MODE_OPCODE: u16 = 2;
pub const ZXDG_TOPLEVEL_DECORATION_CONFIGURE_EVENT: u16 = 0;
pub const ZXDG_TOPLEVEL_DECORATION_MODE_CLIENT_SIDE: u32 = 1;
pub const ZXDG_TOPLEVEL_DECORATION_MODE_SERVER_SIDE: u32 = 2;

pub const XDG_TOPLEVEL_DESTROY_OPCODE: u16 = 0;
pub const XDG_TOPLEVEL_SET_TITLE_OPCODE: u16 = 2;
pub const XDG_TOPLEVEL_SET_APP_ID_OPCODE: u16 = 3;
pub const XDG_TOPLEVEL_SHOW_WINDOW_MENU_OPCODE: u16 = 4;
pub const XDG_TOPLEVEL_MOVE_OPCODE: u16 = 5;
pub const XDG_TOPLEVEL_RESIZE_OPCODE: u16 = 6;
pub const XDG_TOPLEVEL_SET_MAX_SIZE_OPCODE: u16 = 7;
pub const XDG_TOPLEVEL_SET_MIN_SIZE_OPCODE: u16 = 8;
pub const XDG_TOPLEVEL_SET_MAXIMIZED_OPCODE: u16 = 9;
pub const XDG_TOPLEVEL_UNSET_MAXIMIZED_OPCODE: u16 = 10;
pub const XDG_TOPLEVEL_SET_FULLSCREEN_OPCODE: u16 = 11;
pub const XDG_TOPLEVEL_UNSET_FULLSCREEN_OPCODE: u16 = 12;
pub const XDG_TOPLEVEL_SET_MINIMIZED_OPCODE: u16 = 13;

pub const XDG_TOPLEVEL_CONFIGURE_EVENT: u16 = 0;
pub const XDG_TOPLEVEL_CLOSE_EVENT: u16 = 1;
pub const XDG_TOPLEVEL_STATE_MAXIMIZED: u32 = 1;
pub const XDG_TOPLEVEL_STATE_FULLSCREEN: u32 = 2;
pub const XDG_TOPLEVEL_STATE_ACTIVATED: u32 = 4;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct XdgSurfaceInfo {
    pub wl_surface_id: u32,
    pub toplevel_id: Option<u32>,
    pub geometry: Option<(i32, i32, i32, i32)>,
    pub acked_serial: Option<u32>,
}

#[derive(Debug, Clone, Copy)]
pub struct XdgPositionerInfo {
    pub size: (i32, i32),
    pub anchor_rect: (i32, i32, i32, i32),
    pub offset: (i32, i32),
}

impl Default for XdgPositionerInfo {
    fn default() -> Self {
        Self {
            size: (200, 150),
            anchor_rect: (0, 0, 0, 0),
            offset: (0, 0),
        }
    }
}

impl XdgPositionerInfo {
    pub fn compute_rect(&self) -> (i32, i32, i32, i32) {
        let x = self.anchor_rect.0 + self.offset.0;
        let y = self.anchor_rect.1 + self.anchor_rect.3 + self.offset.1;
        (x, y, self.size.0.max(1), self.size.1.max(1))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct XdgPopupInfo {
    pub wl_surface_id: u32,
    pub parent_xdg_surface_id: u32,
    pub rect: (i32, i32, i32, i32),
}

#[derive(Debug)]
pub struct XdgState {
    pub surfaces: HashMap<u32, XdgSurfaceInfo>,
    pub toplevel_to_xdg_surface: HashMap<u32, u32>,
    pub deco_to_toplevel: HashMap<u32, u32>,
    pub positioners: HashMap<u32, XdgPositionerInfo>,
    pub popups: HashMap<u32, XdgPopupInfo>,
    next_serial: u32,
}

impl Default for XdgState {
    fn default() -> Self {
        Self {
            surfaces: HashMap::new(),
            toplevel_to_xdg_surface: HashMap::new(),
            deco_to_toplevel: HashMap::new(),
            positioners: HashMap::new(),
            popups: HashMap::new(),
            next_serial: 1,
        }
    }
}

impl XdgState {
    pub fn next_serial(&mut self) -> u32 {
        let s = self.next_serial;
        self.next_serial += 1;
        s
    }

    pub fn register_xdg_surface(&mut self, xdg_surface_id: u32, wl_surface_id: u32) {
        self.surfaces.insert(
            xdg_surface_id,
            XdgSurfaceInfo {
                wl_surface_id,
                toplevel_id: None,
                geometry: None,
                acked_serial: None,
            },
        );
    }

    pub fn attach_toplevel(&mut self, xdg_surface_id: u32, toplevel_id: u32) -> Option<u32> {
        let info = self.surfaces.get_mut(&xdg_surface_id)?;
        info.toplevel_id = Some(toplevel_id);
        self.toplevel_to_xdg_surface
            .insert(toplevel_id, xdg_surface_id);
        Some(info.wl_surface_id)
    }

    pub fn remove_xdg_surface(&mut self, xdg_surface_id: u32) {
        if let Some(info) = self.surfaces.remove(&xdg_surface_id)
            && let Some(tid) = info.toplevel_id
        {
            self.toplevel_to_xdg_surface.remove(&tid);
        }
    }

    pub fn remove_toplevel(&mut self, toplevel_id: u32) {
        if let Some(xdg_surface_id) = self.toplevel_to_xdg_surface.remove(&toplevel_id)
            && let Some(info) = self.surfaces.get_mut(&xdg_surface_id)
        {
            info.toplevel_id = None;
        }
    }

    /// Devuelve los popups asociados a `root_xdg_surface_id` (incluyendo submenús anidados),
    /// ordenados por `popup_id` ascendente con coordenadas relativas al área cliente raíz.
    pub fn collect_window_popups(
        &self,
        root_xdg_surface_id: u32,
    ) -> Vec<(u32, u32, (i32, i32, i32, i32))> {
        let mut out = Vec::new();
        for (&popup_id, popup) in &self.popups {
            let mut rel_x = popup.rect.0;
            let mut rel_y = popup.rect.1;
            let mut cur_parent_xdg = popup.parent_xdg_surface_id;
            let mut belongs = false;
            for _ in 0..8 {
                if cur_parent_xdg == root_xdg_surface_id {
                    belongs = true;
                    break;
                }
                let Some(parent_wl_sid) =
                    self.surfaces.get(&cur_parent_xdg).map(|s| s.wl_surface_id)
                else {
                    break;
                };
                let Some(parent_popup) = self
                    .popups
                    .values()
                    .find(|p| p.wl_surface_id == parent_wl_sid)
                else {
                    break;
                };
                rel_x += parent_popup.rect.0;
                rel_y += parent_popup.rect.1;
                cur_parent_xdg = parent_popup.parent_xdg_surface_id;
            }
            if belongs {
                out.push((
                    popup_id,
                    popup.wl_surface_id,
                    (rel_x, rel_y, popup.rect.2, popup.rect.3),
                ));
            }
        }
        out.sort_unstable_by_key(|&(popup_id, _, _)| popup_id);
        out
    }
}

/// Envía `xdg_toplevel::configure(width, height, states)` seguido de `xdg_surface::configure(serial)`.
pub fn send_toplevel_configure(
    stream: &UnixStream,
    xdg_surface_id: u32,
    toplevel_id: u32,
    serial: u32,
    width: i32,
    height: i32,
    maximized: bool,
) -> io::Result<()> {
    send_toplevel_configure_states(
        stream,
        xdg_surface_id,
        toplevel_id,
        serial,
        width,
        height,
        maximized,
        false,
    )
}

/// Envía `xdg_toplevel::configure(width, height, states)` con soporte explícito de `maximized` y `fullscreen`.
#[allow(clippy::too_many_arguments)]
pub fn send_toplevel_configure_states(
    stream: &UnixStream,
    xdg_surface_id: u32,
    toplevel_id: u32,
    serial: u32,
    width: i32,
    height: i32,
    maximized: bool,
    fullscreen: bool,
) -> io::Result<()> {
    let mut toplevel_payload = Vec::new();
    toplevel_payload.extend_from_slice(&width.to_ne_bytes());
    toplevel_payload.extend_from_slice(&height.to_ne_bytes());

    let mut states = vec![XDG_TOPLEVEL_STATE_ACTIVATED];
    if maximized {
        states.push(XDG_TOPLEVEL_STATE_MAXIMIZED);
    }
    if fullscreen {
        states.push(XDG_TOPLEVEL_STATE_FULLSCREEN);
    }
    let state_bytes_len = (states.len() * 4) as u32;
    toplevel_payload.extend_from_slice(&state_bytes_len.to_ne_bytes());
    for s in states {
        toplevel_payload.extend_from_slice(&s.to_ne_bytes());
    }

    let toplevel_ev =
        WaylandMessage::serialize(toplevel_id, XDG_TOPLEVEL_CONFIGURE_EVENT, &toplevel_payload);
    send_msg(stream, &toplevel_ev, &[])?;

    let surface_ev = WaylandMessage::serialize(
        xdg_surface_id,
        XDG_SURFACE_CONFIGURE_EVENT,
        &serial.to_ne_bytes(),
    );
    send_msg(stream, &surface_ev, &[])?;
    Ok(())
}

/// Envía `xdg_toplevel::configure(640, 480, [ACTIVATED])` inicial.
pub fn send_initial_configure(
    stream: &UnixStream,
    xdg_surface_id: u32,
    toplevel_id: u32,
    serial: u32,
) -> io::Result<()> {
    send_toplevel_configure(stream, xdg_surface_id, toplevel_id, serial, 640, 480, false)
}

/// Envía `xdg_toplevel::close` al cliente para cerrar la ventana limpiamente.
pub fn send_toplevel_close(stream: &UnixStream, toplevel_id: u32) -> io::Result<()> {
    let ev = WaylandMessage::serialize(toplevel_id, XDG_TOPLEVEL_CLOSE_EVENT, &[]);
    send_msg(stream, &ev, &[])?;
    Ok(())
}

/// Envía `xdg_popup::configure` con su geometría calculada seguido de `xdg_surface::configure(serial)`.
pub fn send_popup_configure(
    stream: &UnixStream,
    xdg_surface_id: u32,
    popup_id: u32,
    serial: u32,
    rect: (i32, i32, i32, i32),
) -> io::Result<()> {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&rect.0.to_ne_bytes());
    payload.extend_from_slice(&rect.1.to_ne_bytes());
    payload.extend_from_slice(&rect.2.to_ne_bytes());
    payload.extend_from_slice(&rect.3.to_ne_bytes());
    send_msg(
        stream,
        &WaylandMessage::serialize(popup_id, XDG_POPUP_CONFIGURE_EVENT, &payload),
        &[],
    )?;
    send_msg(
        stream,
        &WaylandMessage::serialize(
            xdg_surface_id,
            XDG_SURFACE_CONFIGURE_EVENT,
            &serial.to_ne_bytes(),
        ),
        &[],
    )?;
    Ok(())
}

/// Envía `xdg_popup::popup_done` para cerrar un popup descartado.
#[allow(dead_code)]
pub fn send_popup_done(stream: &UnixStream, popup_id: u32) -> io::Result<()> {
    send_msg(
        stream,
        &WaylandMessage::serialize(popup_id, XDG_POPUP_POPUP_DONE_EVENT, &[]),
        &[],
    )?;
    Ok(())
}

/// Envía `zxdg_toplevel_decoration_v1::configure(mode)`.
pub fn send_decoration_mode(
    stream: &UnixStream,
    decoration_id: u32,
    mode: u32,
) -> io::Result<()> {
    let ev = WaylandMessage::serialize(
        decoration_id,
        ZXDG_TOPLEVEL_DECORATION_CONFIGURE_EVENT,
        &mode.to_ne_bytes(),
    );
    send_msg(stream, &ev, &[])?;
    Ok(())
}

/// Envía `zxdg_toplevel_decoration_v1::configure(SERVER_SIDE)`.
pub fn send_decoration_server_side(stream: &UnixStream, decoration_id: u32) -> io::Result<()> {
    send_decoration_mode(
        stream,
        decoration_id,
        ZXDG_TOPLEVEL_DECORATION_MODE_SERVER_SIDE,
    )
}
