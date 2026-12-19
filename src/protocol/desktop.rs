//! Protocolos de escritorio modernos:
//! `wp_viewporter`, `wp_fractional_scale_manager_v1`, `ext_idle_notifier_v1`,
//! `zwp_idle_inhibit_manager_v1`, `wp_cursor_shape_manager_v1` y `ext_session_lock_manager_v1`.

use std::io;
use std::os::unix::net::UnixStream;

use crate::wire::{WaylandMessage, send_msg};
use crate::wm::WindowManager;

use super::{ClientState, ObjectKind, read_i32, read_u32};

impl ClientState {
    pub(super) fn handle_desktop_extension(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage,
        kind: ObjectKind,
        wm: &mut WindowManager,
    ) -> io::Result<()> {
        match kind {
            ObjectKind::Viewporter => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 8 => {
                    let new_id = read_u32(&msg.payload, 0)?;
                    let surface_id = read_u32(&msg.payload, 4)?;
                    self.objects.insert(new_id, ObjectKind::Viewport);
                    self.viewport_surfaces.insert(new_id, surface_id);
                }
                _ => {}
            },
            ObjectKind::Viewport => match msg.opcode {
                0 => {
                    self.viewport_surfaces.remove(&msg.object_id);
                    self.objects.remove(&msg.object_id);
                }
                2 if msg.payload.len() >= 8 => {
                    let w = read_i32(&msg.payload, 0)?;
                    let h = read_i32(&msg.payload, 4)?;
                    if let Some(&surface_id) = self.viewport_surfaces.get(&msg.object_id) {
                        self.surfaces.set_viewport_destination(surface_id, w, h);
                    }
                }
                _ => {}
            },
            ObjectKind::FractionalScaleManager => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 8 => {
                    let new_id = read_u32(&msg.payload, 0)?;
                    self.objects.insert(new_id, ObjectKind::FractionalScale);
                    let ev = WaylandMessage::serialize(new_id, 0, &120u32.to_ne_bytes());
                    send_msg(stream, &ev, &[])?;
                }
                _ => {}
            },
            ObjectKind::FractionalScale => {
                if msg.opcode == 0 {
                    self.objects.remove(&msg.object_id);
                }
            }
            ObjectKind::IdleNotifier => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 12 => {
                    let new_id = read_u32(&msg.payload, 0)?;
                    let timeout_ms = read_u32(&msg.payload, 4)?;
                    self.objects.insert(new_id, ObjectKind::IdleNotification);
                    self.idle_notifications.insert(new_id, (timeout_ms, false));
                }
                _ => {}
            },
            ObjectKind::IdleNotification => {
                if msg.opcode == 0 {
                    self.idle_notifications.remove(&msg.object_id);
                    self.objects.remove(&msg.object_id);
                }
            }
            ObjectKind::IdleInhibitManager => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 8 => {
                    let new_id = read_u32(&msg.payload, 0)?;
                    self.objects.insert(new_id, ObjectKind::IdleInhibitor);
                    self.idle_inhibitors.insert(new_id);
                }
                _ => {}
            },
            ObjectKind::IdleInhibitor => {
                if msg.opcode == 0 {
                    self.idle_inhibitors.remove(&msg.object_id);
                    self.objects.remove(&msg.object_id);
                }
            }
            ObjectKind::CursorShapeManager => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 8 => {
                    let new_id = read_u32(&msg.payload, 0)?;
                    self.objects.insert(new_id, ObjectKind::CursorShapeDevice);
                }
                _ => {}
            },
            ObjectKind::CursorShapeDevice => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 8 => {
                    let shape = read_u32(&msg.payload, 4)?;
                    self.cursor_shape = Some(shape);
                }
                _ => {}
            },
            ObjectKind::SessionLockManager => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 4 => {
                    let new_id = read_u32(&msg.payload, 0)?;
                    self.objects.insert(new_id, ObjectKind::SessionLock);
                    if wm.session_locked {
                        let ev = WaylandMessage::serialize(new_id, 1, &[]);
                        send_msg(stream, &ev, &[])?;
                    } else {
                        wm.session_locked = true;
                        self.dirty = true;
                        let ev = WaylandMessage::serialize(new_id, 0, &[]);
                        send_msg(stream, &ev, &[])?;
                    }
                }
                _ => {}
            },
            ObjectKind::SessionLock => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 12 => {
                    let new_id = read_u32(&msg.payload, 0)?;
                    let surface_id = read_u32(&msg.payload, 4)?;
                    self.objects.insert(new_id, ObjectKind::SessionLockSurface);
                    wm.lock_surface = Some((self.client_id, surface_id));
                    let serial = self.xdg.next_serial();
                    let mut payload = Vec::with_capacity(12);
                    payload.extend_from_slice(&serial.to_ne_bytes());
                    payload.extend_from_slice(&(wm.screen_w.max(1) as u32).to_ne_bytes());
                    payload.extend_from_slice(&(wm.screen_h.max(1) as u32).to_ne_bytes());
                    let ev = WaylandMessage::serialize(new_id, 0, &payload);
                    send_msg(stream, &ev, &[])?;
                    self.dirty = true;
                }
                2 => {
                    wm.session_locked = false;
                    wm.lock_surface = None;
                    self.objects.remove(&msg.object_id);
                    self.dirty = true;
                }
                _ => {}
            },
            ObjectKind::SessionLockSurface => {
                if msg.opcode == 0 {
                    self.objects.remove(&msg.object_id);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
