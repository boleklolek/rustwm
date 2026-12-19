//! Implementación de `wl_compositor` y `wl_surface` (doble buffer pending -> committed).

use std::collections::HashMap;

pub const WL_COMPOSITOR_CREATE_SURFACE_OPCODE: u16 = 0;
pub const WL_COMPOSITOR_CREATE_REGION_OPCODE: u16 = 1;

pub const WL_SURFACE_DESTROY_OPCODE: u16 = 0;
pub const WL_SURFACE_ATTACH_OPCODE: u16 = 1;
pub const WL_SURFACE_FRAME_OPCODE: u16 = 3;
pub const WL_SURFACE_COMMIT_OPCODE: u16 = 6;
pub const WL_SURFACE_SET_BUFFER_SCALE_OPCODE: u16 = 8;

#[derive(Debug)]
pub struct Surface {
    pub pending_buffer: Option<Option<u32>>,
    pub attached_buffer: Option<u32>,
    pub pending_frame_callbacks: Vec<u32>,
    pub buffer_scale: i32,
    pub viewport_src: Option<(f32, f32, f32, f32)>,
    pub viewport_dst: Option<(i32, i32)>,
    pub async_tearing: bool,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            pending_buffer: None,
            attached_buffer: None,
            pending_frame_callbacks: Vec::new(),
            buffer_scale: 1,
            viewport_src: None,
            viewport_dst: None,
            async_tearing: false,
        }
    }
}

impl Surface {
    /// Tamaño lógico efectivo de la superficie considerando `wp_viewport::set_destination`
    /// y `wl_surface::set_buffer_scale`.
    pub fn logical_size(&self, buf_w: u32, buf_h: u32) -> (i32, i32) {
        if let Some((dw, dh)) = self.viewport_dst {
            return (dw.max(1), dh.max(1));
        }
        let scale = self.buffer_scale.max(1);
        (
            (buf_w as i32 / scale).max(1),
            (buf_h as i32 / scale).max(1),
        )
    }

    /// Rectángulo normalizado `(u0, v0, u1, v1)` dentro de la textura/buffer considerando
    /// `wp_viewport::set_source` y `wl_surface::set_buffer_scale`.
    pub fn source_uv(&self, buf_w: u32, buf_h: u32) -> (f32, f32, f32, f32) {
        let Some((sx, sy, sw, sh)) = self.viewport_src else {
            return (0.0, 0.0, 1.0, 1.0);
        };
        let scale = self.buffer_scale.max(1) as f32;
        let bw = buf_w.max(1) as f32;
        let bh = buf_h.max(1) as f32;
        let u0 = ((sx * scale) / bw).clamp(0.0, 1.0);
        let v0 = ((sy * scale) / bh).clamp(0.0, 1.0);
        let u1 = (((sx + sw) * scale) / bw).clamp(u0, 1.0);
        let v1 = (((sy + sh) * scale) / bh).clamp(v0, 1.0);
        (u0, v0, u1, v1)
    }
}

#[derive(Debug, Default)]
pub struct SurfaceStore {
    pub surfaces: HashMap<u32, Surface>,
}

impl SurfaceStore {
    pub fn create_surface(&mut self, surface_id: u32) {
        self.surfaces.insert(surface_id, Surface::default());
    }

    pub fn destroy_surface(&mut self, surface_id: u32) {
        self.surfaces.remove(&surface_id);
    }

    pub fn attach(&mut self, surface_id: u32, buffer_id: Option<u32>) {
        if let Some(surface) = self.surfaces.get_mut(&surface_id) {
            surface.pending_buffer = Some(buffer_id);
        }
    }

    pub fn add_frame_callback(&mut self, surface_id: u32, callback_id: u32) {
        if let Some(surface) = self.surfaces.get_mut(&surface_id) {
            surface.pending_frame_callbacks.push(callback_id);
        }
    }

    pub fn set_buffer_scale(&mut self, surface_id: u32, scale: i32) {
        if let Some(surface) = self.surfaces.get_mut(&surface_id) {
            surface.buffer_scale = scale.max(1);
        }
    }

    pub fn set_viewport_source(&mut self, surface_id: u32, x: f32, y: f32, w: f32, h: f32) {
        if let Some(surface) = self.surfaces.get_mut(&surface_id) {
            if x >= 0.0 && y >= 0.0 && w > 0.0 && h > 0.0 {
                surface.viewport_src = Some((x, y, w, h));
            } else {
                surface.viewport_src = None;
            }
        }
    }

    pub fn set_viewport_destination(&mut self, surface_id: u32, width: i32, height: i32) {
        if let Some(surface) = self.surfaces.get_mut(&surface_id) {
            if width > 0 && height > 0 {
                surface.viewport_dst = Some((width, height));
            } else {
                surface.viewport_dst = None;
            }
        }
    }

    /// Aplica el buffer pendiente y devuelve `(buffer_actual, buffer_anterior_liberado, frame_callbacks_a_notificar)`.
    pub fn commit(&mut self, surface_id: u32) -> (Option<u32>, Option<u32>, Vec<u32>) {
        let Some(surface) = self.surfaces.get_mut(&surface_id) else {
            return (None, None, Vec::new());
        };

        let mut released_buffer = None;
        if let Some(pending) = surface.pending_buffer.take() {
            if let Some(old) = surface.attached_buffer
                && Some(old) != pending
            {
                released_buffer = Some(old);
            }
            surface.attached_buffer = pending;
        }
        let callbacks = std::mem::take(&mut surface.pending_frame_callbacks);
        (surface.attached_buffer, released_buffer, callbacks)
    }
}
