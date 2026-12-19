//! Implementación de `wl_compositor` y `wl_surface` (doble buffer pending -> committed).

use std::collections::HashMap;

pub const WL_COMPOSITOR_CREATE_SURFACE_OPCODE: u16 = 0;
pub const WL_COMPOSITOR_CREATE_REGION_OPCODE: u16 = 1;

pub const WL_SURFACE_DESTROY_OPCODE: u16 = 0;
pub const WL_SURFACE_ATTACH_OPCODE: u16 = 1;
pub const WL_SURFACE_FRAME_OPCODE: u16 = 3;
pub const WL_SURFACE_COMMIT_OPCODE: u16 = 6;

#[derive(Debug, Default)]
pub struct Surface {
    pub pending_buffer: Option<Option<u32>>,
    pub attached_buffer: Option<u32>,
    pub pending_frame_callbacks: Vec<u32>,
    pub viewport_dst: Option<(i32, i32)>,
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
