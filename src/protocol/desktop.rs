//! Protocolos de escritorio modernos:
//! `wp_viewporter`, `wp_fractional_scale_manager_v1`, `ext_idle_notifier_v1`,
//! `zwp_idle_inhibit_manager_v1`, `wp_cursor_shape_manager_v1` y `ext_session_lock_manager_v1`.

use std::io;
use std::os::unix::net::UnixStream;

use crate::wire::{WaylandMessage, encode_wl_string, send_msg};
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
                1 if msg.payload.len() >= 16 => {
                    let x = read_i32(&msg.payload, 0)? as f32 / 256.0;
                    let y = read_i32(&msg.payload, 4)? as f32 / 256.0;
                    let w = read_i32(&msg.payload, 8)? as f32 / 256.0;
                    let h = read_i32(&msg.payload, 12)? as f32 / 256.0;
                    if let Some(&surface_id) = self.viewport_surfaces.get(&msg.object_id) {
                        self.surfaces.set_viewport_source(surface_id, x, y, w, h);
                    }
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
                    let ev = WaylandMessage::serialize(
                        new_id,
                        0,
                        &wm.scale_factor_120.max(120).to_ne_bytes(),
                    );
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
            ObjectKind::ScreencopyManager => {
                let version = self
                    .screencopy_versions
                    .get(&msg.object_id)
                    .copied()
                    .unwrap_or(1);
                match msg.opcode {
                    0 if msg.payload.len() >= 12 => {
                        let frame_id = read_u32(&msg.payload, 0)?;
                        let region = (0, 0, wm.screen_w.max(1), wm.screen_h.max(1));
                        self.init_screencopy_frame(stream, frame_id, region, version)?;
                    }
                    1 if msg.payload.len() >= 28 => {
                        let frame_id = read_u32(&msg.payload, 0)?;
                        let x = read_i32(&msg.payload, 12)?;
                        let y = read_i32(&msg.payload, 16)?;
                        let w = read_i32(&msg.payload, 20)?;
                        let h = read_i32(&msg.payload, 24)?;
                        let rx = x.clamp(0, wm.screen_w.max(1));
                        let ry = y.clamp(0, wm.screen_h.max(1));
                        let rw = w.clamp(1, (wm.screen_w - rx).max(1));
                        let rh = h.clamp(1, (wm.screen_h - ry).max(1));
                        self.init_screencopy_frame(stream, frame_id, (rx, ry, rw, rh), version)?;
                    }
                    2 => {
                        self.screencopy_versions.remove(&msg.object_id);
                        self.objects.remove(&msg.object_id);
                    }
                    _ => {}
                }
            }
            ObjectKind::ScreencopyFrame => match msg.opcode {
                0 | 2 if msg.payload.len() >= 4 => {
                    let buffer_id = read_u32(&msg.payload, 0)?;
                    if let Some(&region) = self.screencopy_regions.get(&msg.object_id) {
                        self.pending_screencopy
                            .push((msg.object_id, buffer_id, region));
                    }
                }
                1 => {
                    self.screencopy_regions.remove(&msg.object_id);
                    self.objects.remove(&msg.object_id);
                }
                _ => {}
            },
            ObjectKind::XdgOutputManager => {
                let version = self
                    .xdg_output_versions
                    .get(&msg.object_id)
                    .copied()
                    .unwrap_or(1);
                match msg.opcode {
                    0 => {
                        self.xdg_output_versions.remove(&msg.object_id);
                        self.objects.remove(&msg.object_id);
                    }
                    1 if msg.payload.len() >= 8 => {
                        let xdg_output_id = read_u32(&msg.payload, 0)?;
                        let output_id = read_u32(&msg.payload, 4)?;
                        self.objects.insert(xdg_output_id, ObjectKind::XdgOutput);
                        let out_idx = self.output_map.get(&output_id).copied().unwrap_or(0);
                        let out = wm.outputs.get(out_idx).cloned().unwrap_or_default();
                        let s = wm.scale_factor_120.max(120) as i32;
                        let lx = (out.x * 120) / s;
                        let ly = (out.y * 120) / s;
                        let lw = ((out.width * 120 + s / 2) / s).max(1);
                        let lh = ((out.height * 120 + s / 2) / s).max(1);

                        let mut pos = Vec::with_capacity(8);
                        pos.extend_from_slice(&lx.to_ne_bytes());
                        pos.extend_from_slice(&ly.to_ne_bytes());
                        send_msg(
                            stream,
                            &WaylandMessage::serialize(xdg_output_id, 0, &pos),
                            &[],
                        )?;

                        let mut size = Vec::with_capacity(8);
                        size.extend_from_slice(&lw.to_ne_bytes());
                        size.extend_from_slice(&lh.to_ne_bytes());
                        send_msg(
                            stream,
                            &WaylandMessage::serialize(xdg_output_id, 1, &size),
                            &[],
                        )?;

                        if version >= 2 {
                            send_msg(
                                stream,
                                &WaylandMessage::serialize(
                                    xdg_output_id,
                                    3,
                                    &encode_wl_string(&out.name),
                                ),
                                &[],
                            )?;
                            send_msg(
                                stream,
                                &WaylandMessage::serialize(
                                    xdg_output_id,
                                    4,
                                    &encode_wl_string("Pure Rust Virtual Output"),
                                ),
                                &[],
                            )?;
                        }
                        if version < 3 {
                            send_msg(
                                stream,
                                &WaylandMessage::serialize(xdg_output_id, 2, &[]),
                                &[],
                            )?;
                        } else {
                            // En v3+, zxdg_output_v1.done está deprecado y se usa wl_output.done.
                            send_msg(
                                stream,
                                &WaylandMessage::serialize(
                                    output_id,
                                    super::output::WL_OUTPUT_DONE_EVENT,
                                    &[],
                                ),
                                &[],
                            )?;
                        }
                    }
                    _ => {}
                }
            }
            ObjectKind::XdgOutput => {
                if msg.opcode == 0 {
                    self.objects.remove(&msg.object_id);
                }
            }
            ObjectKind::TextInputManager => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 8 => {
                    let ti_id = read_u32(&msg.payload, 0)?;
                    self.objects.insert(ti_id, ObjectKind::TextInput);
                    self.text_input_state.insert(ti_id, (false, (0, 0, 0, 0), 0));
                }
                _ => {}
            },
            ObjectKind::TextInput => match msg.opcode {
                0 => {
                    self.text_input_state.remove(&msg.object_id);
                    self.objects.remove(&msg.object_id);
                }
                1 => {
                    // enable()
                    if let Some((enabled, _, _)) = self.text_input_state.get_mut(&msg.object_id) {
                        *enabled = true;
                    }
                    if let Some(win) = wm.focused_window_ref()
                        && win.client_id == self.client_id
                    {
                        send_msg(
                            stream,
                            &WaylandMessage::serialize(
                                msg.object_id,
                                0,
                                &win.surface_id.to_ne_bytes(),
                            ),
                            &[],
                        )?;
                    }
                }
                2 => {
                    // disable()
                    if let Some((enabled, _, _)) = self.text_input_state.get_mut(&msg.object_id) {
                        *enabled = false;
                    }
                    if let Some(win) = wm.focused_window_ref()
                        && win.client_id == self.client_id
                    {
                        send_msg(
                            stream,
                            &WaylandMessage::serialize(
                                msg.object_id,
                                1,
                                &win.surface_id.to_ne_bytes(),
                            ),
                            &[],
                        )?;
                    }
                }
                6 if msg.payload.len() >= 16 => {
                    // set_cursor_rectangle(x, y, width, height)
                    let x = read_i32(&msg.payload, 0)?;
                    let y = read_i32(&msg.payload, 4)?;
                    let w = read_i32(&msg.payload, 8)?;
                    let h = read_i32(&msg.payload, 12)?;
                    if let Some((_, rect, _)) = self.text_input_state.get_mut(&msg.object_id) {
                        *rect = (x, y, w, h);
                    }
                }
                7 => {
                    // commit() -> done(serial)
                    if let Some((_, _, serial)) = self.text_input_state.get_mut(&msg.object_id) {
                        *serial = serial.wrapping_add(1);
                        send_msg(
                            stream,
                            &WaylandMessage::serialize(msg.object_id, 5, &serial.to_ne_bytes()),
                            &[],
                        )?;
                    }
                }
                _ => {}
            },
            ObjectKind::TearingControlManager => match msg.opcode {
                0 => {
                    self.objects.remove(&msg.object_id);
                }
                1 if msg.payload.len() >= 8 => {
                    let tc_id = read_u32(&msg.payload, 0)?;
                    let surface_id = read_u32(&msg.payload, 4)?;
                    self.objects.insert(tc_id, ObjectKind::TearingControl);
                    self.tearing_surfaces.insert(tc_id, surface_id);
                }
                _ => {}
            },
            ObjectKind::TearingControl => match msg.opcode {
                0 if msg.payload.len() >= 4 => {
                    let hint = read_u32(&msg.payload, 0)?;
                    if let Some(&surface_id) = self.tearing_surfaces.get(&msg.object_id)
                        && let Some(surf) = self.surfaces.surfaces.get_mut(&surface_id)
                    {
                        surf.async_tearing = hint == 1;
                    }
                }
                1 => {
                    self.tearing_surfaces.remove(&msg.object_id);
                    self.objects.remove(&msg.object_id);
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn init_screencopy_frame(
        &mut self,
        stream: &UnixStream,
        frame_id: u32,
        region: (i32, i32, i32, i32),
        version: u32,
    ) -> io::Result<()> {
        self.objects.insert(frame_id, ObjectKind::ScreencopyFrame);
        self.screencopy_regions.insert(frame_id, region);
        let w = region.2.max(1) as u32;
        let h = region.3.max(1) as u32;
        let stride = w * 4;
        let mut buf_payload = Vec::with_capacity(16);
        buf_payload.extend_from_slice(&super::shm::WL_SHM_FORMAT_XRGB8888.to_ne_bytes());
        buf_payload.extend_from_slice(&w.to_ne_bytes());
        buf_payload.extend_from_slice(&h.to_ne_bytes());
        buf_payload.extend_from_slice(&stride.to_ne_bytes());
        send_msg(
            stream,
            &WaylandMessage::serialize(frame_id, 0, &buf_payload),
            &[],
        )?;
        if version >= 3 {
            // buffer_done (event 6, desde v3)
            send_msg(stream, &WaylandMessage::serialize(frame_id, 6, &[]), &[])?;
        }
        Ok(())
    }
}
