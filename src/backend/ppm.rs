//! Backend de pruebas headless que compone el escritorio y lo exporta a `.ppm` (P6).
//!
//! Código 100% original escrito desde cero para validar visualmente el renderizado
//! antes de conectar salida DRM/KMS.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use crate::panel::render_taskbar;
use crate::protocol::ClientState;
use crate::wm::layout::{
    BORDER_WIDTH, TITLEBAR_HEIGHT, WIN_BTN_SIZE, maximized_window_rect_for, titlebar_buttons_x,
};
use crate::wm::{WindowManager, WindowState};

/// Rectángulo de región sucia (*damage tracking*) para evitar copias completas de pantalla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl DirtyRect {
    pub fn full(width: u32, height: u32) -> Self {
        Self {
            x: 0,
            y: 0,
            w: width as i32,
            h: height as i32,
        }
    }

    pub fn cursor_box(x: i32, y: i32) -> Self {
        Self { x, y, w: 10, h: 14 }
    }

    pub fn union(self, other: Self) -> Self {
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = (self.x + self.w).max(other.x + other.w);
        let y1 = (self.y + self.h).max(other.y + other.h);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0),
            h: (y1 - y0).max(0),
        }
    }
}

/// Paleta de colores del escritorio, decoraciones y barra inferior (configurable desde `rustrix`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeConfig {
    pub desktop_bg: u32,
    pub titlebar_active: u32,
    pub titlebar_inactive: u32,
    pub taskbar_bg: u32,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            desktop_bg: 0xFF2B_5868,
            titlebar_active: 0xFF1A_4B8C,
            titlebar_inactive: 0xFF70_7070,
            taskbar_bg: 0xFFC0_C0C0,
        }
    }
}

/// Framebuffer en memoria (formato interno `0xAARRGGBB` / `u32`).
#[derive(Debug, Clone)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0xFF00_0000; (width as usize) * (height as usize)],
        }
    }

    pub fn set_pixel(&mut self, x: i32, y: i32, color: u32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = (y as usize) * (self.width as usize) + (x as usize);
        self.pixels[idx] = color;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x + w).min(self.width as i32).max(0) as usize;
        let y1 = (y + h).min(self.height as i32).max(0) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let stride = self.width as usize;
        for py in y0..y1 {
            let row = py * stride;
            self.pixels[row + x0..row + x1].fill(color);
        }
    }

    /// Dibuja un borde biselado 3D (elevado si `raised == true`, hundido si `false`).
    pub fn draw_bevel_rect(&mut self, x: i32, y: i32, w: i32, h: i32, raised: bool) {
        if w < 2 || h < 2 {
            return;
        }
        let (tl, br) = if raised {
            (0xFFF2_F2F2, 0xFF40_4040)
        } else {
            (0xFF40_4040, 0xFFF2_F2F2)
        };

        // Borde superior e izquierdo
        self.fill_rect(x, y, w, 1, tl);
        self.fill_rect(x, y, 1, h, tl);
        // Borde inferior y derecho
        self.fill_rect(x, y + h - 1, w, 1, br);
        self.fill_rect(x + w - 1, y, 1, h, br);
    }

    /// Copia un buffer `ARGB8888`/`XRGB8888` del cliente al framebuffer (con clipping previo por fila).
    /// Blit con reescalado y recorte UV (`wp_viewporter` + HiDPI `buffer_scale`).
    #[allow(clippy::too_many_arguments)]
    pub fn blit_shm_scaled(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        dst_w: i32,
        dst_h: i32,
        src_w: u32,
        src_h: u32,
        stride: u32,
        bytes: &[u8],
        uv: (f32, f32, f32, f32),
    ) {
        if dst_w <= 0 || dst_h <= 0 || src_w == 0 || src_h == 0 {
            return;
        }
        let (u0, v0, u1, v1) = uv;
        if (u1 - u0 - 1.0).abs() < 1e-5
            && (v1 - v0 - 1.0).abs() < 1e-5
            && dst_w as u32 == src_w
            && dst_h as u32 == src_h
        {
            self.blit_shm_bytes(dst_x, dst_y, src_w, src_h, stride, bytes);
            return;
        }

        let fb_w = self.width as i32;
        let fb_h = self.height as i32;
        let x0 = dst_x.max(0);
        let y0 = dst_y.max(0);
        let x1 = (dst_x + dst_w).min(fb_w);
        let y1 = (dst_y + dst_h).min(fb_h);
        if x0 >= x1 || y0 >= y1 {
            return;
        }

        let src_stride = stride as usize;
        let fb_stride = self.width as usize;
        let dw_f = dst_w as f32;
        let dh_f = dst_h as f32;
        let sw_f = src_w as f32;
        let sh_f = src_h as f32;

        for py in y0..y1 {
            let ty = (py - dst_y) as f32 / dh_f;
            let v = v0 + (v1 - v0) * ty;
            let sy = ((v * sh_f) as u32).min(src_h - 1) as usize;
            let row_off = sy * src_stride;
            let dst_row = (py as usize) * fb_stride;
            for px in x0..x1 {
                let tx = (px - dst_x) as f32 / dw_f;
                let u = u0 + (u1 - u0) * tx;
                let sx = ((u * sw_f) as u32).min(src_w - 1) as usize;
                let off = row_off + sx * 4;
                if off + 4 <= bytes.len() {
                    let b = bytes[off];
                    let g = bytes[off + 1];
                    let r = bytes[off + 2];
                    let a = bytes[off + 3];
                    self.pixels[dst_row + px as usize] = u32::from_le_bytes([b, g, r, a]);
                }
            }
        }
    }

    pub fn blit_shm_bytes(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        src_w: u32,
        src_h: u32,
        stride: u32,
        bytes: &[u8],
    ) {
        let fb_w = self.width as i32;
        let fb_h = self.height as i32;
        let sx_start = (-dst_x).max(0) as u32;
        let sy_start = (-dst_y).max(0) as u32;
        let sx_end = src_w.min((fb_w - dst_x).max(0) as u32);
        let sy_end = src_h.min((fb_h - dst_y).max(0) as u32);
        if sx_start >= sx_end || sy_start >= sy_end {
            return;
        }

        let copy_cols = (sx_end - sx_start) as usize;
        let dst_x0 = (dst_x + sx_start as i32) as usize;
        let fb_stride = self.width as usize;
        let src_stride = stride as usize;
        let src_x_bytes = (sx_start as usize) * 4;

        for sy in sy_start..sy_end {
            let row_start = (sy as usize) * src_stride + src_x_bytes;
            let row_end = row_start + copy_cols * 4;
            if row_end > bytes.len() {
                break;
            }
            let dst_row = ((dst_y + sy as i32) as usize) * fb_stride + dst_x0;
            let dst_slice = &mut self.pixels[dst_row..dst_row + copy_cols];
            for (dst_px, src_chunk) in dst_slice
                .iter_mut()
                .zip(bytes[row_start..row_end].chunks_exact(4))
            {
                let pixel =
                    u32::from_le_bytes([src_chunk[0], src_chunk[1], src_chunk[2], src_chunk[3]]);
                *dst_px = pixel | 0xFF00_0000;
            }
        }
    }

    /// Copia un buffer `wl_shm` con mezcla alfa (`ARGB8888`), útil para cursores.
    #[allow(dead_code)]
    pub fn blit_shm_bytes_alpha(
        &mut self,
        dst_x: i32,
        dst_y: i32,
        src_w: u32,
        src_h: u32,
        stride: u32,
        bytes: &[u8],
    ) {
        let fb_w = self.width as i32;
        let fb_h = self.height as i32;
        let sx_start = (-dst_x).max(0) as u32;
        let sy_start = (-dst_y).max(0) as u32;
        let sx_end = src_w.min((fb_w - dst_x).max(0) as u32);
        let sy_end = src_h.min((fb_h - dst_y).max(0) as u32);
        if sx_start >= sx_end || sy_start >= sy_end {
            return;
        }

        let copy_cols = (sx_end - sx_start) as usize;
        let dst_x0 = (dst_x + sx_start as i32) as usize;
        let fb_stride = self.width as usize;
        let src_stride = stride as usize;
        let src_x_bytes = (sx_start as usize) * 4;

        for sy in sy_start..sy_end {
            let row_start = (sy as usize) * src_stride + src_x_bytes;
            let row_end = row_start + copy_cols * 4;
            if row_end > bytes.len() {
                break;
            }
            let dst_row = ((dst_y + sy as i32) as usize) * fb_stride + dst_x0;
            for (dst_px, c) in self.pixels[dst_row..dst_row + copy_cols]
                .iter_mut()
                .zip(bytes[row_start..row_end].chunks_exact(4))
            {
                let a = c[3] as u32;
                if a == 0 {
                    continue;
                }
                if a == 255 {
                    *dst_px = u32::from_le_bytes([c[0], c[1], c[2], 0xFF]);
                    continue;
                }
                let inv_a = 255 - a;
                let dr = (*dst_px >> 16) & 0xFF;
                let dg = (*dst_px >> 8) & 0xFF;
                let db = *dst_px & 0xFF;
                let r = (c[2] as u32 * a + dr * inv_a) / 255;
                let g = (c[1] as u32 * a + dg * inv_a) / 255;
                let b = (c[0] as u32 * a + db * inv_a) / 255;
                *dst_px = 0xFF00_0000 | (r << 16) | (g << 8) | b;
            }
        }
    }

    /// Exporta el framebuffer en formato binario PPM (`P6`) de forma atómica.
    pub fn write_ppm(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let path = path.as_ref();
        let tmp_path = path.with_extension("ppm.tmp");
        let file = File::create(&tmp_path)?;
        let mut writer = BufWriter::new(file);
        writeln!(writer, "P6\n{} {}\n255", self.width, self.height)?;

        let mut chunk = [0u8; 1024 * 3];
        for pixels_chunk in self.pixels.chunks(1024) {
            let mut n = 0;
            for &px in pixels_chunk {
                chunk[n] = ((px >> 16) & 0xFF) as u8;
                chunk[n + 1] = ((px >> 8) & 0xFF) as u8;
                chunk[n + 2] = (px & 0xFF) as u8;
                n += 3;
            }
            writer.write_all(&chunk[..n])?;
        }
        writer.flush()?;
        drop(writer);
        std::fs::rename(&tmp_path, path)
    }
}

/// Dibuja texto ASCII simple usando una matriz geométrica original de 5x7 píxeles.
pub fn draw_text_5x7(fb: &mut Framebuffer, x: i32, y: i32, text: &str, color: u32) {
    let mut cx = x;
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    fb.set_pixel(cx + rx, y + ry as i32, color);
                }
            }
        }
        cx += 6;
    }
}

/// Compone el escritorio completo: fondo, ventanas apiladas con marco SSD y barra inferior.
#[allow(clippy::too_many_arguments)]
fn blit_shm_surface_tree(
    fb: &mut Framebuffer,
    wm: &WindowManager,
    client: &ClientState,
    surface_id: u32,
    px: i32,
    py: i32,
    max_w: i32,
    max_h: i32,
    depth: u8,
) {
    if depth > 4 {
        return;
    }
    let s = |v: i32| wm.scale_to_phys(v);
    if let Some(surf) = client.surfaces.surfaces.get(&surface_id)
        && let Some(buf_id) = surf.attached_buffer
        && let Some((shm_buf, pixels)) = client.shm.buffer_pixels(buf_id)
    {
        let (lw, lh) = surf.logical_size(shm_buf.width, shm_buf.height);
        let uv = surf.source_uv(shm_buf.width, shm_buf.height);
        let dst_w = s(lw.min(max_w.max(1)));
        let dst_h = s(lh.min(max_h.max(1)));
        fb.blit_shm_scaled(
            px,
            py,
            dst_w,
            dst_h,
            shm_buf.width,
            shm_buf.height,
            shm_buf.stride,
            pixels,
            uv,
        );
    }
    for sub in client.surfaces.child_subsurfaces(surface_id) {
        blit_shm_surface_tree(
            fb,
            wm,
            client,
            sub.surface_id,
            px + s(sub.x),
            py + s(sub.y),
            (max_w - sub.x).max(1),
            (max_h - sub.y).max(1),
            depth + 1,
        );
    }
}

pub fn render_frame(
    fb: &mut Framebuffer,
    wm: &WindowManager,
    clients: &HashMap<u64, ClientState>,
    clock_text: &str,
    theme: &ThemeConfig,
) {
    // Fondo de escritorio clásico
    if wm.session_locked {
        fb.fill_rect(0, 0, fb.width as i32, fb.height as i32, 0xFF10_141A);
        if let Some((cid, sid)) = wm.lock_surface
            && let Some(client) = clients.get(&cid)
            && let Some(surf) = client.surfaces.surfaces.get(&sid)
            && let Some(buf_id) = surf.attached_buffer
            && let Some((shm_buf, pixels)) = client.shm.buffer_pixels(buf_id)
        {
            fb.blit_shm_bytes(
                0,
                0,
                shm_buf.width.min(fb.width),
                shm_buf.height.min(fb.height),
                shm_buf.stride,
                pixels,
            );
        }
        return;
    }
    fb.fill_rect(0, 0, fb.width as i32, fb.height as i32, theme.desktop_bg);

    // Ventanas en orden bottom-to-top (solo workspace activo)
    for win in &wm.windows {
        if win.workspace != wm.active_workspace || win.state == WindowState::Minimized {
            continue;
        }

        let focused = wm.focused_window == Some(win.id);
        let s = |v: i32| wm.scale_to_phys(v);
        let (client_x, client_y, cw, ch, phys_cx, phys_cy, phys_cw, phys_ch) =
            if win.state == WindowState::Fullscreen {
                (
                    0,
                    0,
                    wm.screen_w,
                    wm.screen_h,
                    0,
                    0,
                    fb.width as i32,
                    fb.height as i32,
                )
            } else {
                let has_ssd = win.has_ssd();
                let (wx, wy, cw, ch) = if win.state == WindowState::Maximized {
                    maximized_window_rect_for(wm.screen_w, wm.screen_h, has_ssd)
                } else {
                    (win.x, win.y, win.width as i32, win.height as i32)
                };

                let p_wx = s(wx);
                let p_wy = s(wy);
                let p_cw = s(cw);
                let p_ch = s(ch);

                if has_ssd {
                    let p_bw = s(BORDER_WIDTH);
                    let p_th = s(TITLEBAR_HEIGHT);
                    let p_btn = s(WIN_BTN_SIZE);

                    let frame_w = p_cw + p_bw * 2;
                    let frame_h = p_ch + p_th + p_bw * 2;

                    // Marco exterior
                    fb.fill_rect(p_wx, p_wy, frame_w, frame_h, 0xFFC0_C0C0);
                    fb.draw_bevel_rect(p_wx, p_wy, frame_w, frame_h, true);

                    // Barra de título
                    let tb_x = p_wx + p_bw;
                    let tb_y = p_wy + p_bw;
                    let tb_color = if focused {
                        theme.titlebar_active
                    } else {
                        theme.titlebar_inactive
                    };
                    fb.fill_rect(tb_x, tb_y, p_cw, p_th, tb_color);
                    draw_text_5x7(fb, tb_x + s(6), tb_y + s(7), &win.title, 0xFFFF_FFFF);

                    // Botones de ventana: minimizar, maximizar, cerrar (derecha)
                    let (min_x, max_x, close_x, btn_y) =
                        titlebar_buttons_x(wx + BORDER_WIDTH, wy + BORDER_WIDTH, cw);
                    for (bx, sym) in [(s(min_x), "_"), (s(max_x), "O"), (s(close_x), "X")] {
                        let p_by = s(btn_y);
                        fb.fill_rect(bx, p_by, p_btn, p_btn, 0xFFC0_C0C0);
                        fb.draw_bevel_rect(bx, p_by, p_btn, p_btn, true);
                        draw_text_5x7(fb, bx + s(5), p_by + s(5), sym, 0xFF10_1010);
                    }

                    (
                        wx + BORDER_WIDTH,
                        wy + BORDER_WIDTH + TITLEBAR_HEIGHT,
                        cw,
                        ch,
                        p_wx + p_bw,
                        p_wy + p_bw + p_th,
                        p_cw,
                        p_ch,
                    )
                } else {
                    (wx, wy, cw, ch, p_wx, p_wy, p_cw, p_ch)
                }
            };

        // Área cliente
        fb.fill_rect(phys_cx, phys_cy, phys_cw, phys_ch, 0xFF1E_1E1E);

        if let Some(client) = clients.get(&win.client_id) {
            blit_shm_surface_tree(
                fb,
                wm,
                client,
                win.surface_id,
                phys_cx,
                phys_cy,
                cw,
                ch,
                0,
            );
        }

        // Popups activos asociados a esta ventana
        if let Some(client) = clients.get(&win.client_id) {
            for popup in client.xdg.popups.values() {
                if popup.parent_xdg_surface_id != win.xdg_surface_id {
                    continue;
                }
                if let Some(surf) = client.surfaces.surfaces.get(&popup.wl_surface_id)
                    && let Some(buf_id) = surf.attached_buffer
                    && let Some((shm_buf, pixels)) = client.shm.buffer_pixels(buf_id)
                {
                    let px = s(client_x + popup.rect.0);
                    let py = s(client_y + popup.rect.1);
                    let (lw, lh) = surf.logical_size(shm_buf.width, shm_buf.height);
                    let pw = s(lw.min(popup.rect.2.max(1)));
                    let ph = s(lh.min(popup.rect.3.max(1)));
                    let uv = surf.source_uv(shm_buf.width, shm_buf.height);
                    fb.draw_bevel_rect(px - 1, py - 1, pw + 2, ph + 2, true);
                    fb.blit_shm_scaled(
                        px,
                        py,
                        pw,
                        ph,
                        shm_buf.width,
                        shm_buf.height,
                        shm_buf.stride,
                        pixels,
                        uv,
                    );
                }
            }
        }
    }

    let has_fullscreen = wm
        .windows
        .iter()
        .any(|w| w.workspace == wm.active_workspace && w.state == WindowState::Fullscreen);
    if !has_fullscreen {
        render_taskbar(fb, wm, clock_text, theme.taskbar_bg);
    }

    if let Some((_win_id, mx, my)) = wm.window_menu {
        fb.fill_rect(mx, my, 110, 72, 0xFFD0_D0D0);
        fb.draw_bevel_rect(mx, my, 110, 72, true);
        for (idx, label) in ["Minimizar", "Maximizar", "Cerrar"].iter().enumerate() {
            draw_text_5x7(fb, mx + 8, my + 8 + (idx as i32) * 22, label, 0xFF10_1010);
        }
    }
}

/// Dibuja el cursor del cliente si definió `wl_pointer::set_cursor`, o la flecha por defecto.
#[allow(dead_code)]
pub fn draw_client_cursor(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    client: Option<&ClientState>,
) {
    if let Some(c) = client
        && let Some((surf_id, hx, hy)) = c.cursor_surface
        && let Some(surf) = c.surfaces.surfaces.get(&surf_id)
        && let Some(buf_id) = surf.attached_buffer
        && let Some((shm_buf, pixels)) = c.shm.buffer_pixels(buf_id)
    {
        fb.blit_shm_bytes_alpha(
            x - hx,
            y - hy,
            shm_buf.width,
            shm_buf.height,
            shm_buf.stride,
            pixels,
        );
        return;
    }
    draw_cursor(fb, x, y);
}

/// Dibuja un puntero de flecha 10x14 original en `(x, y)`.
#[allow(dead_code)]
pub fn draw_cursor(fb: &mut Framebuffer, x: i32, y: i32) {
    const ARROW: [&[u8; 10]; 14] = [
        b"1000000000",
        b"1100000000",
        b"1210000000",
        b"1221000000",
        b"1222100000",
        b"1222210000",
        b"1222221000",
        b"1222222100",
        b"1222222210",
        b"1222211111",
        b"1212210000",
        b"1101221000",
        b"1001221000",
        b"0000110000",
    ];

    for (ry, row) in ARROW.iter().enumerate() {
        for (rx, &cell) in row.iter().enumerate() {
            match cell {
                b'1' => fb.set_pixel(x + rx as i32, y + ry as i32, 0xFF10_1010),
                b'2' => fb.set_pixel(x + rx as i32, y + ry as i32, 0xFFFF_FFFF),
                _ => {}
            }
        }
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        ' ' => [0b00000; 7],
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::shm::WL_SHM_FORMAT_ARGB8888;
    use std::fs::OpenOptions;
    use std::os::fd::OwnedFd;

    #[test]
    fn render_desktop_and_export_ppm() {
        let mut fb = Framebuffer::new(320, 240);
        let mut wm = WindowManager::default();
        let mut clients = HashMap::new();
        let mut client = ClientState::new(1);

        // Crear un buffer SHM de 100x60 con gradiente azul/verde
        let path_shm = std::env::temp_dir().join(format!("rustwm_ppm_shm_{}.bin", std::process::id()));
        let mut raw = Vec::with_capacity(100 * 60 * 4);
        for y in 0..60u8 {
            for x in 0..100u8 {
                raw.extend_from_slice(&[x.saturating_mul(2), y.saturating_mul(4), 40, 255]);
            }
        }
        {
            let mut f = OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .open(&path_shm)
                .unwrap();
            f.write_all(&raw).unwrap();
            let fd = OwnedFd::from(f);
            client.shm.create_pool(1, fd, raw.len() as i32).unwrap();
            client
                .shm
                .create_buffer(1, 2, 0, 100, 60, 400, WL_SHM_FORMAT_ARGB8888)
                .unwrap();
        }
        clients.insert(1, client);

        let w1 = wm.create_window(1, 10, 15, 20);
        wm.set_title(1, 20, "Terminal".to_string());
        wm.commit_surface(1, 10, Some(120), Some(80));

        let _w2 = wm.create_window(1, 11, 16, 21);
        wm.set_title(1, 21, "Editor".to_string());
        wm.attach_buffer(1, 11, Some(2));
        wm.commit_surface(1, 11, Some(100), Some(60));
        assert!(wm.focused_window != Some(w1));

        render_frame(&mut fb, &wm, &clients, "15:18", &ThemeConfig::default());

        let ppm_path = std::env::temp_dir().join(format!("rustwm_frame_{}.ppm", std::process::id()));
        fb.write_ppm(&ppm_path).expect("escribir ppm");

        let written = std::fs::read(&ppm_path).expect("leer ppm");
        let header = b"P6\n320 240\n255\n";
        assert!(written.starts_with(header));
        assert_eq!(written.len(), header.len() + 320 * 240 * 3);

        let _ = std::fs::remove_file(path_shm);
        let _ = std::fs::remove_file(ppm_path);
    }
}
