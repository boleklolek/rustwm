//! Coordinación de alto nivel del compositor: arrastre/redimensionamiento,
//! sincronización de foco de teclado y portapapeles entre clientes.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;

use crate::protocol::data_device::{
    ClipboardState, DataDeviceAction, send_data_device_clear_selection,
    send_data_device_offer_and_selection, send_data_source_cancelled, send_data_source_send,
};
use crate::protocol::seat::{send_keyboard_enter, send_keyboard_leave, send_keyboard_modifiers};
use crate::protocol::xdg::send_toplevel_configure;
use crate::protocol::{ClientState, ObjectKind};
use crate::wm::{
    RESIZE_BOTTOM, RESIZE_LEFT, RESIZE_RIGHT, RESIZE_TOP, WindowManager, WmAction,
};

#[derive(Clone, Copy)]
pub enum DragMode {
    Move {
        id: u32,
        start_cx: i32,
        start_cy: i32,
        orig_x: i32,
        orig_y: i32,
    },
    Resize {
        id: u32,
        edges: u8,
        start_cx: i32,
        start_cy: i32,
        orig_x: i32,
        orig_y: i32,
        orig_w: i32,
        orig_h: i32,
    },
}

/// Aplica el desplazamiento del puntero sobre una operación de mover o redimensionar.
pub fn apply_drag_motion(
    drag: DragMode,
    cursor_x: i32,
    cursor_y: i32,
    wm: &mut WindowManager,
    streams: &HashMap<u64, UnixStream>,
    clients: &mut HashMap<u64, ClientState>,
) {
    match drag {
        DragMode::Move {
            id: win_id,
            start_cx: sx,
            start_cy: sy,
            orig_x: ox,
            orig_y: oy,
        } => {
            wm.apply_action(WmAction::Move {
                id: win_id,
                x: ox + (cursor_x - sx),
                y: oy + (cursor_y - sy),
            });
        }
        DragMode::Resize {
            id: win_id,
            edges,
            start_cx,
            start_cy,
            orig_x,
            orig_y,
            orig_w,
            orig_h,
        } => {
            let dx = cursor_x - start_cx;
            let dy = cursor_y - start_cy;
            let mut new_x = orig_x;
            let mut new_y = orig_y;
            let mut new_w = orig_w;
            let mut new_h = orig_h;
            if edges & RESIZE_RIGHT != 0 {
                new_w = (orig_w + dx).max(160);
            } else if edges & RESIZE_LEFT != 0 {
                new_w = (orig_w - dx).max(160);
                new_x = orig_x + (orig_w - new_w);
            }
            if edges & RESIZE_BOTTOM != 0 {
                new_h = (orig_h + dy).max(100);
            } else if edges & RESIZE_TOP != 0 {
                new_h = (orig_h - dy).max(100);
                new_y = orig_y + (orig_h - new_h);
            }
            wm.apply_action(WmAction::Move {
                id: win_id,
                x: new_x,
                y: new_y,
            });
            wm.apply_action(WmAction::Resize {
                id: win_id,
                width: new_w as u32,
                height: new_h as u32,
            });
            if let Some(win) = wm.windows.iter().find(|w| w.id == win_id)
                && let (Some(stream), Some(client)) =
                    (streams.get(&win.client_id), clients.get_mut(&win.client_id))
            {
                let serial = client.xdg.next_serial();
                let _ = send_toplevel_configure(
                    stream,
                    win.xdg_surface_id,
                    win.toplevel_id,
                    serial,
                    new_w,
                    new_h,
                    false,
                );
            }
        }
    }
}

/// Envía la selección actual del portapapeles (o limpia la selección) a un cliente.
pub fn send_clipboard_to_client(
    cid: u64,
    clipboard: &ClipboardState,
    streams: &HashMap<u64, UnixStream>,
    clients: &mut HashMap<u64, ClientState>,
) {
    let Some(stream) = streams.get(&cid) else {
        return;
    };
    let Some(client) = clients.get_mut(&cid) else {
        return;
    };
    let dev_ids = client.data_device_ids.clone();
    if let (Some(owner_cid), Some(source_id)) = (clipboard.owner_client_id, clipboard.source_id)
        && !clipboard.mime_types.is_empty()
    {
        for dev_id in dev_ids {
            let offer_id = client.alloc_server_id();
            client.objects.insert(offer_id, ObjectKind::DataOffer);
            client.data_offers.insert(offer_id, (owner_cid, source_id));
            let _ = send_data_device_offer_and_selection(
                stream,
                dev_id,
                offer_id,
                &clipboard.mime_types,
            );
        }
    } else {
        for dev_id in dev_ids {
            let _ = send_data_device_clear_selection(stream, dev_id);
        }
    }
}

/// Procesa las acciones pendientes de `wl_data_device` de todos los clientes activos.
pub fn process_data_actions(
    client_ids: &[u64],
    clipboard: &mut ClipboardState,
    keyboard_focused_surface: Option<(u64, u32)>,
    streams: &HashMap<u64, UnixStream>,
    clients: &mut HashMap<u64, ClientState>,
) {
    for &cid in client_ids {
        let Some(actions) = clients.get_mut(&cid).map(ClientState::drain_data_actions) else {
            continue;
        };
        for action in actions {
            match action {
                DataDeviceAction::SetSelection {
                    source_id,
                    mime_types,
                } => {
                    if let (Some(old_cid), Some(old_src)) =
                        (clipboard.owner_client_id, clipboard.source_id)
                        && (old_cid, old_src) != (cid, source_id)
                        && let Some(old_stream) = streams.get(&old_cid)
                    {
                        let _ = send_data_source_cancelled(old_stream, old_src);
                    }
                    clipboard.owner_client_id = Some(cid);
                    clipboard.source_id = Some(source_id);
                    clipboard.mime_types = mime_types;
                    if let Some((focus_cid, _)) = keyboard_focused_surface {
                        send_clipboard_to_client(focus_cid, clipboard, streams, clients);
                    }
                }
                DataDeviceAction::ClearSelection => {
                    if clipboard.owner_client_id == Some(cid) {
                        *clipboard = ClipboardState::default();
                        if let Some((focus_cid, _)) = keyboard_focused_surface {
                            send_clipboard_to_client(focus_cid, clipboard, streams, clients);
                        }
                    }
                }
                DataDeviceAction::ForwardReceive {
                    target_client_id,
                    source_id,
                    mime_type,
                    fd,
                } => {
                    if let Some(target_stream) = streams.get(&target_client_id) {
                        let _ = send_data_source_send(target_stream, source_id, &mime_type, &fd);
                    }
                }
            }
        }
    }
}

/// Sincroniza `wl_keyboard::leave`/`enter` cuando cambia la ventana enfocada.
pub fn sync_keyboard_focus(
    wm: &WindowManager,
    streams: &HashMap<u64, UnixStream>,
    clients: &HashMap<u64, ClientState>,
    keyboard_focused_surface: &mut Option<(u64, u32)>,
    input_serial: &mut u32,
    mods_depressed: u32,
    mods_locked: u32,
) {
    let desired = wm
        .focused_window
        .and_then(|fid| wm.windows.iter().find(|w| w.id == fid))
        .map(|w| (w.client_id, w.surface_id));

    if *keyboard_focused_surface == desired {
        return;
    }

    if let Some((old_cid, old_sid)) = *keyboard_focused_surface
        && let (Some(old_stream), Some(old_client)) = (streams.get(&old_cid), clients.get(&old_cid))
    {
        *input_serial += 1;
        for &kid in &old_client.keyboard_ids {
            let _ = send_keyboard_leave(old_stream, kid, *input_serial, old_sid);
        }
    }

    *keyboard_focused_surface = desired;

    if let Some((new_cid, new_sid)) = desired
        && let (Some(new_stream), Some(new_client)) = (streams.get(&new_cid), clients.get(&new_cid))
    {
        *input_serial += 1;
        let serial = *input_serial;
        for &kid in &new_client.keyboard_ids {
            let _ = send_keyboard_enter(new_stream, kid, serial, new_sid);
            let _ = send_keyboard_modifiers(new_stream, kid, serial, mods_depressed, 0, mods_locked, 0);
        }
    }
}
