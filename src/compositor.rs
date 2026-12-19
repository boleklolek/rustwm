//! Coordinación de alto nivel del compositor: arrastre/redimensionamiento,
//! sincronización de foco de teclado y portapapeles entre clientes.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;

use crate::backend::ppm::DirtyRect;
use crate::protocol::data_device::{
    ClipboardState, DataDeviceAction, send_data_device_clear_selection,
    send_data_device_offer_and_selection, send_data_source_cancelled, send_data_source_send,
};
use crate::protocol::seat::{send_keyboard_enter, send_keyboard_leave, send_keyboard_modifiers};
use crate::protocol::xdg::send_toplevel_configure;
use crate::protocol::{ClientState, ObjectKind};
use crate::wm::layout::maximized_window_rect_for;
use crate::wm::{
    RESIZE_BOTTOM, RESIZE_LEFT, RESIZE_RIGHT, RESIZE_TOP, Window, WindowManager, WindowState,
    WmAction,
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
        last_sent_w: i32,
        last_sent_h: i32,
        last_configure_ms: u32,
    },
}

/// Devuelve el rectángulo completo (marco SSD incluido si aplica) de una ventana.
pub fn window_frame_rect(win: &Window, screen_w: i32, screen_h: i32) -> DirtyRect {
    if win.state == WindowState::Fullscreen {
        return DirtyRect::full(screen_w.max(0) as u32, screen_h.max(0) as u32);
    }
    let has_ssd = win.has_ssd();
    let (wx, wy, cw, ch) = if win.state == WindowState::Maximized {
        maximized_window_rect_for(screen_w, screen_h, has_ssd)
    } else {
        (win.x, win.y, win.width as i32, win.height as i32)
    };
    let bw = win.border_width();
    let th = win.titlebar_height();
    DirtyRect {
        x: wx,
        y: wy,
        w: cw + bw * 2,
        h: ch + th + bw * 2,
    }
}

/// Acumula `rect` en `damage` usando unión rectangular.
pub fn add_damage(damage: &mut Option<DirtyRect>, rect: DirtyRect) {
    *damage = Some(match *damage {
        Some(prev) => prev.union(rect),
        None => rect,
    });
}

/// Aplica el desplazamiento del puntero sobre una operación de mover o redimensionar.
/// Retorna el `DirtyRect` cubriendo la posición anterior y la nueva.
pub fn apply_drag_motion(
    drag: &mut DragMode,
    cursor_x: i32,
    cursor_y: i32,
    now_ms: u32,
    wm: &mut WindowManager,
    streams: &HashMap<u64, UnixStream>,
    clients: &mut HashMap<u64, ClientState>,
) -> Option<DirtyRect> {
    let win_id = match *drag {
        DragMode::Move { id, .. } | DragMode::Resize { id, .. } => id,
    };
    let old_rect = wm
        .windows
        .iter()
        .find(|w| w.id == win_id)
        .map(|w| window_frame_rect(w, wm.screen_w, wm.screen_h));

    match drag {
        DragMode::Move {
            id: win_id,
            start_cx: sx,
            start_cy: sy,
            orig_x: ox,
            orig_y: oy,
        } => {
            wm.apply_action(WmAction::Move {
                id: *win_id,
                x: *ox + (cursor_x - *sx),
                y: *oy + (cursor_y - *sy),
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
            last_sent_w,
            last_sent_h,
            last_configure_ms,
        } => {
            let dx = cursor_x - *start_cx;
            let dy = cursor_y - *start_cy;
            let mut new_x = *orig_x;
            let mut new_y = *orig_y;
            let mut new_w = *orig_w;
            let mut new_h = *orig_h;
            if *edges & RESIZE_RIGHT != 0 {
                new_w = (*orig_w + dx).max(160);
            } else if *edges & RESIZE_LEFT != 0 {
                new_w = (*orig_w - dx).max(160);
                new_x = *orig_x + (*orig_w - new_w);
            }
            if *edges & RESIZE_BOTTOM != 0 {
                new_h = (*orig_h + dy).max(100);
            } else if *edges & RESIZE_TOP != 0 {
                new_h = (*orig_h - dy).max(100);
                new_y = *orig_y + (*orig_h - new_h);
            }
            wm.apply_action(WmAction::Move {
                id: *win_id,
                x: new_x,
                y: new_y,
            });
            wm.apply_action(WmAction::Resize {
                id: *win_id,
                width: new_w as u32,
                height: new_h as u32,
            });
            if (new_w != *last_sent_w || new_h != *last_sent_h)
                && now_ms.wrapping_sub(*last_configure_ms) >= 16
                && let Some(win) = wm.windows.iter().find(|w| w.id == *win_id)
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
                *last_sent_w = new_w;
                *last_sent_h = new_h;
                *last_configure_ms = now_ms;
            }
        }
    }

    let new_rect = wm
        .windows
        .iter()
        .find(|w| w.id == win_id)
        .map(|w| window_frame_rect(w, wm.screen_w, wm.screen_h));
    match (old_rect, new_rect) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}

/// Envía el `configure` final al soltar el borde tras un redimensionamiento si quedó pendiente.
pub fn finish_resize_configure(
    drag: DragMode,
    wm: &WindowManager,
    streams: &HashMap<u64, UnixStream>,
    clients: &mut HashMap<u64, ClientState>,
) {
    if let DragMode::Resize {
        id,
        last_sent_w,
        last_sent_h,
        ..
    } = drag
        && let Some(win) = wm.windows.iter().find(|w| w.id == id)
        && (win.width as i32 != last_sent_w || win.height as i32 != last_sent_h)
        && let (Some(stream), Some(client)) =
            (streams.get(&win.client_id), clients.get_mut(&win.client_id))
    {
        let serial = client.xdg.next_serial();
        let _ = send_toplevel_configure(
            stream,
            win.xdg_surface_id,
            win.toplevel_id,
            serial,
            win.width as i32,
            win.height as i32,
            false,
        );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_move_returns_union_damage_and_resize_throttles_configure() {
        let mut wm = WindowManager::default();
        let win_id = wm.create_window(1, 10, 15, 20);
        let streams = HashMap::new();
        let mut clients = HashMap::new();
        clients.insert(1, ClientState::new(1));

        let mut move_drag = DragMode::Move {
            id: win_id,
            start_cx: 100,
            start_cy: 100,
            orig_x: 40,
            orig_y: 40,
        };
        let damage = apply_drag_motion(
            &mut move_drag,
            130,
            120,
            10,
            &mut wm,
            &streams,
            &mut clients,
        )
        .unwrap();
        assert_eq!(wm.windows[0].x, 70);
        assert_eq!(wm.windows[0].y, 60);
        // Unión de (40,40,646,508) y (70,60,646,508) = (40,40,676,528)
        assert_eq!(damage, DirtyRect { x: 40, y: 40, w: 676, h: 528 });

        let mut resize_drag = DragMode::Resize {
            id: win_id,
            edges: RESIZE_RIGHT | RESIZE_BOTTOM,
            start_cx: 685,
            start_cy: 547,
            orig_x: 70,
            orig_y: 60,
            orig_w: 640,
            orig_h: 480,
            last_sent_w: 640,
            last_sent_h: 480,
            last_configure_ms: 100,
        };
        // A los 105ms (<16ms), se actualiza tamaño pero no se dispara configure todavía
        apply_drag_motion(
            &mut resize_drag,
            705,
            567,
            105,
            &mut wm,
            &streams,
            &mut clients,
        );
        assert_eq!(wm.windows[0].width, 660);
        assert_eq!(wm.windows[0].height, 500);
        if let DragMode::Resize { last_sent_w, .. } = resize_drag {
            assert_eq!(last_sent_w, 640);
        }
    }
}
