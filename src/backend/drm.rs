//! Backend DRM/KMS para salida bare-metal TTY (`/dev/dri/card0`) en Rust puro.
//!
//! Implementado 100% desde cero usando únicamente syscalls de Linux (`ioctl`, `mmap`)
//! sin crates externos, con doble buffering y `DRM_IOCTL_MODE_PAGE_FLIP`.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::mem::size_of;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr;

use crate::backend::ppm::{DirtyRect, Framebuffer};

const O_NONBLOCK: i32 = 0o4000;
const EBUSY: i32 = 16;
const PROT_READ: i32 = 0x1;
const PROT_WRITE: i32 = 0x2;
const MAP_SHARED: i32 = 0x1;
const MAP_FAILED: *mut c_void = !0usize as *mut c_void;

const DRM_IOCTL_BASE: usize = b'd' as usize;
const DRM_MODE_CONNECTED: u32 = 1;
const DRM_MODE_CURSOR_BO: u32 = 0x01;
const DRM_MODE_CURSOR_MOVE: u32 = 0x02;
const DRM_MODE_PAGE_FLIP_EVENT: u32 = 0x01;
const DRM_MODE_PAGE_FLIP_ASYNC: u32 = 0x02;
const CURSOR_DIM: u32 = 64;

const fn drm_iowr<T>(nr: usize) -> usize {
    (3usize << 30) | (size_of::<T>() << 16) | (DRM_IOCTL_BASE << 8) | nr
}

#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
struct DrmModeModeInfo {
    clock: u32,
    hdisplay: u16,
    hsync_start: u16,
    hsync_end: u16,
    htotal: u16,
    hskew: u16,
    vdisplay: u16,
    vsync_start: u16,
    vsync_end: u16,
    vtotal: u16,
    vscan: u16,
    vrefresh: u32,
    flags: u32,
    type_: u32,
    name: [u8; 32],
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCardRes {
    fb_id_ptr: u64,
    crtc_id_ptr: u64,
    connector_id_ptr: u64,
    encoder_id_ptr: u64,
    count_fbs: u32,
    count_crtcs: u32,
    count_connectors: u32,
    count_encoders: u32,
    min_width: u32,
    max_width: u32,
    min_height: u32,
    max_height: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeGetConnector {
    encoders_ptr: u64,
    modes_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    connector_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeGetEncoder {
    encoder_id: u32,
    encoder_type: u32,
    crtc_id: u32,
    possible_crtcs: u32,
    possible_clones: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCrtc {
    set_connectors_ptr: u64,
    count_connectors: u32,
    crtc_id: u32,
    fb_id: u32,
    x: u32,
    y: u32,
    gamma_size: u32,
    mode_valid: u32,
    mode: DrmModeModeInfo,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeMapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

#[allow(dead_code)]
#[repr(C)]
#[derive(Default)]
struct DrmModeDestroyDumb {
    handle: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeFbCmd {
    fb_id: u32,
    width: u32,
    height: u32,
    pitch: u32,
    bpp: u32,
    depth: u32,
    handle: u32,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCrtcPageFlip {
    crtc_id: u32,
    fb_id: u32,
    flags: u32,
    reserved: u32,
    user_data: u64,
}

#[repr(C)]
#[derive(Default)]
struct DrmModeCursor {
    flags: u32,
    crtc_id: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    handle: u32,
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: usize, ...) -> i32;
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void;
    #[allow(dead_code)]
    fn munmap(addr: *mut c_void, len: usize) -> i32;
}

fn drm_ioctl<T>(fd: i32, request: usize, arg: &mut T) -> io::Result<()> {
    loop {
        // SAFETY: `fd` es un descriptor DRM abierto y `arg` apunta a la struct C esperada por `request`.
        let ret = unsafe { ioctl(fd, request, ptr::from_mut(arg)) };
        if ret >= 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

struct DrmDumbBuffer {
    fb_id: u32,
    handle: u32,
    pitch: u32,
    map_ptr: *mut u8,
    map_size: usize,
}

impl DrmDumbBuffer {
    fn allocate_dumb(fd: i32, width: u32, height: u32, add_fb: bool) -> io::Result<Self> {
        let mut create_dumb = DrmModeCreateDumb {
            width,
            height,
            bpp: 32,
            ..Default::default()
        };
        drm_ioctl(fd, drm_iowr::<DrmModeCreateDumb>(0xB2), &mut create_dumb)?;

        let fb_id = if add_fb {
            let mut fb_cmd = DrmModeFbCmd {
                width,
                height,
                pitch: create_dumb.pitch,
                bpp: 32,
                depth: 24,
                handle: create_dumb.handle,
                ..Default::default()
            };
            drm_ioctl(fd, drm_iowr::<DrmModeFbCmd>(0xAE), &mut fb_cmd)?;
            fb_cmd.fb_id
        } else {
            0
        };

        let mut map_dumb = DrmModeMapDumb {
            handle: create_dumb.handle,
            ..Default::default()
        };
        drm_ioctl(fd, drm_iowr::<DrmModeMapDumb>(0xB3), &mut map_dumb)?;

        let map_size = create_dumb.size as usize;
        // SAFETY: `fd` y `map_dumb.offset` provienen de `DRM_IOCTL_MODE_MAP_DUMB`.
        let mapped = unsafe {
            mmap(
                ptr::null_mut(),
                map_size,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                fd,
                map_dumb.offset as i64,
            )
        };
        if mapped == MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            fb_id,
            handle: create_dumb.handle,
            pitch: create_dumb.pitch,
            map_ptr: mapped.cast::<u8>(),
            map_size,
        })
    }

    fn allocate(fd: i32, width: u32, height: u32) -> io::Result<Self> {
        Self::allocate_dumb(fd, width, height, true)
    }

    fn destroy(&self, fd: i32) {
        if !self.map_ptr.is_null() && self.map_size > 0 {
            // SAFETY: `self.map_ptr` y `self.map_size` provienen de `mmap`.
            unsafe {
                munmap(self.map_ptr.cast::<c_void>(), self.map_size);
            }
        }
        if self.fb_id != 0 {
            let mut rmfb = self.fb_id;
            let _ = drm_ioctl(fd, drm_iowr::<u32>(0xAF), &mut rmfb);
        }
        let mut destroy = DrmModeDestroyDumb {
            handle: self.handle,
        };
        let _ = drm_ioctl(fd, drm_iowr::<DrmModeDestroyDumb>(0xB4), &mut destroy);
    }
}

/// Salida DRM/KMS con doble buffering (`XRGB8888`) para TTY bare-metal.
fn connector_type_name(connector_type: u32) -> &'static str {
    match connector_type {
        1 => "VGA",
        2 => "DVI-I",
        3 => "DVI-D",
        4 => "DVI-A",
        10 => "DP",
        11 => "HDMI-A",
        12 => "HDMI-B",
        14 => "eDP",
        15 => "DSI",
        _ => "DRM",
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DrmConnectorHead {
    pub connector_id: u32,
    pub crtc_id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
    mode: DrmModeModeInfo,
}

pub struct DrmOutput {
    file: File,
    crtc_id: u32,
    connector_id: u32,
    pub heads: Vec<DrmConnectorHead>,
    buffers: [DrmDumbBuffer; 2],
    secondary_buffers: Vec<DrmDumbBuffer>,
    cursor_buf: Option<DrmDumbBuffer>,
    hw_cursor: bool,
    back: usize,
    flip_pending: bool,
    pending_damage: Option<DirtyRect>,
    prev_damage: DirtyRect,
    gbm_fbs: Vec<(u32, u32)>,
    pub width: u32,
    pub height: u32,
    mode: DrmModeModeInfo,
}

impl DrmOutput {
    /// Busca automáticamente el primer nodo `/dev/dri/card*` con un conector conectado.
    pub fn open_auto() -> io::Result<Self> {
        let mut candidates = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/dev/dri") {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("card"))
                {
                    candidates.push(path);
                }
            }
        }
        candidates.sort();

        let mut last_err = io::Error::new(
            io::ErrorKind::NotFound,
            "no se encontró ningún dispositivo /dev/dri/card*",
        );
        for path in candidates {
            match Self::open(&path) {
                Ok(out) => return Ok(out),
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    /// Abre un nodo DRI (p. ej. `/dev/dri/card1`), detecta el primer conector conectado
    /// y asigna dos dumb buffers `XRGB8888` para presentar frames sin tearing.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(O_NONBLOCK)
            .open(path)?;
        let fd = file.as_raw_fd();

        let mut res = DrmModeCardRes::default();
        drm_ioctl(fd, drm_iowr::<DrmModeCardRes>(0xA0), &mut res)?;

        let mut connectors = vec![0u32; res.count_connectors as usize];
        let mut crtcs = vec![0u32; res.count_crtcs as usize];
        res.fb_id_ptr = 0;
        res.encoder_id_ptr = 0;
        res.count_fbs = 0;
        res.count_encoders = 0;
        res.connector_id_ptr = connectors.as_mut_ptr() as u64;
        res.crtc_id_ptr = crtcs.as_mut_ptr() as u64;
        drm_ioctl(fd, drm_iowr::<DrmModeCardRes>(0xA0), &mut res)?;

        let mut heads = Vec::new();
        let mut used_crtcs = Vec::new();
        let mut next_x = 0i32;
        let mut primary_mode = None;

        for &conn_id in &connectors {
            let mut conn = DrmModeGetConnector {
                connector_id: conn_id,
                ..Default::default()
            };
            drm_ioctl(fd, drm_iowr::<DrmModeGetConnector>(0xA7), &mut conn)?;

            if conn.connection == DRM_MODE_CONNECTED && conn.count_modes > 0 {
                let mut modes = vec![DrmModeModeInfo::default(); conn.count_modes as usize];
                conn.modes_ptr = modes.as_mut_ptr() as u64;
                conn.count_props = 0;
                conn.count_encoders = 0;
                drm_ioctl(fd, drm_iowr::<DrmModeGetConnector>(0xA7), &mut conn)?;

                let mode = modes[0];
                let mut enc_crtc = 0u32;
                let mut possible_mask = 0u32;
                if conn.encoder_id != 0 {
                    let mut enc = DrmModeGetEncoder {
                        encoder_id: conn.encoder_id,
                        ..Default::default()
                    };
                    if drm_ioctl(fd, drm_iowr::<DrmModeGetEncoder>(0xA6), &mut enc).is_ok() {
                        enc_crtc = enc.crtc_id;
                        possible_mask = enc.possible_crtcs;
                    }
                }
                let picked_crtc = if enc_crtc != 0 && !used_crtcs.contains(&enc_crtc) {
                    Some(enc_crtc)
                } else {
                    crtcs
                        .iter()
                        .enumerate()
                        .find(|(idx, cid)| {
                            !used_crtcs.contains(cid)
                                && (possible_mask == 0 || (possible_mask & (1 << idx)) != 0)
                        })
                        .map(|(_, &cid)| cid)
                };
                let Some(head_crtc) = picked_crtc else {
                    continue;
                };
                used_crtcs.push(head_crtc);

                let w = mode.hdisplay as i32;
                let h = mode.vdisplay as i32;
                let refresh = if mode.vrefresh > 0 {
                    (mode.vrefresh as i32) * 1000
                } else {
                    60_000
                };
                let name = format!(
                    "{}-{}",
                    connector_type_name(conn.connector_type),
                    conn.connector_type_id.max(1)
                );
                if primary_mode.is_none() {
                    primary_mode = Some((conn_id, head_crtc, mode));
                }
                heads.push(DrmConnectorHead {
                    connector_id: conn_id,
                    crtc_id: head_crtc,
                    name,
                    x: next_x,
                    y: 0,
                    width: w,
                    height: h,
                    refresh_mhz: refresh,
                    mode,
                });
                next_x += w;
            }
        }

        let (connector_id, crtc_id, chosen_mode) = primary_mode.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "no hay conectores DRM conectados")
        })?;

        let width = chosen_mode.hdisplay as u32;
        let height = chosen_mode.vdisplay as u32;

        let buf0 = DrmDumbBuffer::allocate(fd, width, height)?;
        let buf1 = DrmDumbBuffer::allocate(fd, width, height)?;

        let mut conn_id_mut = connector_id;
        let mut crtc = DrmModeCrtc {
            set_connectors_ptr: ptr::addr_of_mut!(conn_id_mut) as u64,
            count_connectors: 1,
            crtc_id,
            fb_id: buf0.fb_id,
            mode_valid: 1,
            mode: chosen_mode,
            ..Default::default()
        };
        drm_ioctl(fd, drm_iowr::<DrmModeCrtc>(0xA2), &mut crtc)?;

        let (cursor_buf, hw_cursor) = Self::init_hw_cursor(fd, crtc_id);
        let mut secondary_buffers = Vec::new();
        for head in heads.iter().skip(1) {
            if let Ok(sec_buf) =
                DrmDumbBuffer::allocate(fd, head.width.max(1) as u32, head.height.max(1) as u32)
            {
                let mut sec_conn = head.connector_id;
                let mut sec_crtc = DrmModeCrtc {
                    set_connectors_ptr: ptr::addr_of_mut!(sec_conn) as u64,
                    count_connectors: 1,
                    crtc_id: head.crtc_id,
                    fb_id: sec_buf.fb_id,
                    mode_valid: 1,
                    mode: head.mode,
                    ..Default::default()
                };
                let _ = drm_ioctl(fd, drm_iowr::<DrmModeCrtc>(0xA2), &mut sec_crtc);
                secondary_buffers.push(sec_buf);
            }
        }

        let total_w = heads
            .iter()
            .map(|h| (h.x + h.width).max(1) as u32)
            .max()
            .unwrap_or(width);
        let total_h = heads
            .iter()
            .map(|h| (h.y + h.height).max(1) as u32)
            .max()
            .unwrap_or(height);

        Ok(Self {
            file,
            crtc_id,
            connector_id,
            heads,
            buffers: [buf0, buf1],
            secondary_buffers,
            cursor_buf,
            hw_cursor,
            back: 1,
            flip_pending: false,
            pending_damage: None,
            prev_damage: DirtyRect::full(width, height),
            gbm_fbs: Vec::new(),
            width: total_w,
            height: total_h,
            mode: chosen_mode,
        })
    }

    fn init_hw_cursor(fd: i32, crtc_id: u32) -> (Option<DrmDumbBuffer>, bool) {
        let Ok(cbuf) = DrmDumbBuffer::allocate_dumb(fd, CURSOR_DIM, CURSOR_DIM, false) else {
            return (None, false);
        };
        // SAFETY: `cbuf.map_ptr` apunta a `cbuf.map_size` bytes mapeados con `PROT_WRITE`.
        unsafe {
            ptr::write_bytes(cbuf.map_ptr, 0, cbuf.map_size);
        }
        draw_arrow_into_argb(cbuf.map_ptr, cbuf.pitch as usize, cbuf.map_size, 0, 0, CURSOR_DIM, CURSOR_DIM);

        let mut cur = DrmModeCursor {
            flags: DRM_MODE_CURSOR_BO,
            crtc_id,
            x: 0,
            y: 0,
            width: CURSOR_DIM,
            height: CURSOR_DIM,
            handle: cbuf.handle,
        };
        if drm_ioctl(fd, drm_iowr::<DrmModeCursor>(0xA3), &mut cur).is_ok() {
            (Some(cbuf), true)
        } else {
            cbuf.destroy(fd);
            (None, false)
        }
    }

    pub fn fd(&self) -> i32 {
        self.file.as_raw_fd()
    }

    pub fn has_hw_cursor(&self) -> bool {
        self.hw_cursor
    }

    pub fn has_pending_damage(&self) -> bool {
        self.pending_damage.is_some()
    }

    /// Mueve el cursor por hardware sin re-dibujar ni hacer page-flip.
    /// Retorna `false` si el driver no soporta cursor por hardware.
    pub fn move_cursor(&self, x: i32, y: i32) -> bool {
        if !self.hw_cursor {
            return false;
        }
        let mut cur = DrmModeCursor {
            flags: DRM_MODE_CURSOR_MOVE,
            crtc_id: self.crtc_id,
            x,
            y,
            ..Default::default()
        };
        drm_ioctl(self.file.as_raw_fd(), drm_iowr::<DrmModeCursor>(0xA3), &mut cur).is_ok()
    }

    /// Procesa eventos de finalización de `PAGE_FLIP` en el descriptor DRM.
    pub fn is_flip_pending(&self) -> bool {
        self.flip_pending
    }

    pub fn handle_flip_event(&mut self) -> bool {
        let mut buf = [0u8; 256];
        let mut completed = false;
        loop {
            match self.file.read(&mut buf) {
                Ok(0) => break,
                Ok(_) => completed = true,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        if completed {
            self.flip_pending = false;
        }
        completed
    }

    /// Presenta cualquier daño acumulado una vez que el flip anterior haya terminado.
    pub fn flush_pending(&mut self, fb: &Framebuffer, cursor: Option<(i32, i32)>) {
        if !self.flip_pending
            && let Some(damage) = self.pending_damage.take()
        {
            self.present_rect(fb, damage, cursor);
        }
    }

    /// Copia el `Framebuffer` completo al buffer trasero y hace `PAGE_FLIP`.
    #[allow(dead_code)]
    pub fn present(&mut self, fb: &Framebuffer) {
        self.present_rect(fb, DirtyRect::full(self.width, self.height), None);
    }

    /// Copia únicamente la región `damage` del `Framebuffer` al buffer trasero,
    /// opcionalmente dibuja el cursor en `(cx, cy)` sin tocar `fb`, y hace `PAGE_FLIP`.
    pub fn present_rect(
        &mut self,
        fb: &Framebuffer,
        damage: DirtyRect,
        cursor: Option<(i32, i32)>,
    ) {
        if self.flip_pending {
            self.pending_damage = Some(match self.pending_damage {
                Some(prev) => prev.union(damage),
                None => damage,
            });
            return;
        }

        let copy_damage = damage.union(self.prev_damage);
        let x0 = copy_damage.x.max(0) as usize;
        let y0 = copy_damage.y.max(0) as usize;
        let x1 = (copy_damage.x + copy_damage.w)
            .min(fb.width.min(self.width) as i32)
            .max(0) as usize;
        let y1 = (copy_damage.y + copy_damage.h)
            .min(fb.height.min(self.height) as i32)
            .max(0) as usize;

        let buf = &self.buffers[self.back];
        let dst_pitch = buf.pitch as usize;
        let fb_stride = fb.width as usize;

        if x0 < x1 && y0 < y1 {
            let copy_w = x1 - x0;
            for y in y0..y1 {
                let src_start = y * fb_stride + x0;
                let src_row = &fb.pixels[src_start..src_start + copy_w];
                let dst_row_offset = y * dst_pitch + x0 * 4;
                if dst_row_offset + copy_w * 4 > buf.map_size {
                    break;
                }
                // SAFETY: `dst_row_offset + copy_w * 4 <= buf.map_size` sobre memoria DRM mapeada.
                unsafe {
                    let dst_ptr = buf.map_ptr.add(dst_row_offset).cast::<u32>();
                    ptr::copy_nonoverlapping(src_row.as_ptr(), dst_ptr, copy_w);
                }
            }
        }

        if let Some((cx, cy)) = cursor {
            if self.hw_cursor {
                let _ = self.move_cursor(cx, cy);
            } else {
                draw_arrow_into_argb(
                    buf.map_ptr,
                    dst_pitch,
                    buf.map_size,
                    cx,
                    cy,
                    self.width,
                    self.height,
                );
            }
        }

        let fd = self.file.as_raw_fd();
        for (head, sec_buf) in self.heads.iter().skip(1).zip(self.secondary_buffers.iter()) {
            let hx = head.x.max(0) as usize;
            let hy = head.y.max(0) as usize;
            let hw = (head.width.max(0) as usize).min(fb_stride.saturating_sub(hx));
            let hh = (head.height.max(0) as usize).min((fb.height as usize).saturating_sub(hy));
            let sec_pitch = sec_buf.pitch as usize;
            for row in 0..hh {
                let src_start = (hy + row) * fb_stride + hx;
                let dst_off = row * sec_pitch;
                if dst_off + hw * 4 <= sec_buf.map_size && src_start + hw <= fb.pixels.len() {
                    // SAFETY: `dst_off + hw * 4 <= sec_buf.map_size` sobre buffer DRM mapeado.
                    unsafe {
                        ptr::copy_nonoverlapping(
                            fb.pixels[src_start..src_start + hw].as_ptr(),
                            sec_buf.map_ptr.add(dst_off).cast::<u32>(),
                            hw,
                        );
                    }
                }
            }
            let mut sec_conn = head.connector_id;
            let mut sec_crtc = DrmModeCrtc {
                set_connectors_ptr: ptr::addr_of_mut!(sec_conn) as u64,
                count_connectors: 1,
                crtc_id: head.crtc_id,
                fb_id: sec_buf.fb_id,
                mode_valid: 1,
                mode: head.mode,
                ..Default::default()
            };
            let _ = drm_ioctl(fd, drm_iowr::<DrmModeCrtc>(0xA2), &mut sec_crtc);
        }

        let mut flip = DrmModeCrtcPageFlip {
            crtc_id: self.crtc_id,
            fb_id: buf.fb_id,
            flags: DRM_MODE_PAGE_FLIP_EVENT,
            reserved: 0,
            user_data: 0,
        };
        match drm_ioctl(fd, drm_iowr::<DrmModeCrtcPageFlip>(0xB0), &mut flip) {
            Ok(()) => {
                self.flip_pending = true;
                self.prev_damage = damage;
                self.back = 1 - self.back;
            }
            Err(e) if e.raw_os_error() == Some(EBUSY) => {
                self.flip_pending = true;
                self.pending_damage = Some(match self.pending_damage {
                    Some(prev) => prev.union(damage),
                    None => damage,
                });
            }
            Err(_) => {
                let mut conn_id_mut = self.connector_id;
                let mut crtc = DrmModeCrtc {
                    set_connectors_ptr: ptr::addr_of_mut!(conn_id_mut) as u64,
                    count_connectors: 1,
                    crtc_id: self.crtc_id,
                    fb_id: buf.fb_id,
                    mode_valid: 1,
                    mode: self.mode,
                    ..Default::default()
                };
                let _ = drm_ioctl(fd, drm_iowr::<DrmModeCrtc>(0xA2), &mut crtc);
                self.prev_damage = damage;
                self.back = 1 - self.back;
            }
        }
    }

    /// Registra (si es necesario) un `gbm_bo` como framebuffer DRM y lo presenta vía `PAGE_FLIP`/`SETCRTC`.
    #[allow(dead_code)]
    pub fn present_gbm_bo(
        &mut self,
        handle: u32,
        stride: u32,
        cursor: Option<(i32, i32)>,
    ) -> io::Result<()> {
        self.present_gbm_bo_ex(handle, stride, cursor, false)
    }

    /// Igual que `present_gbm_bo`, permitiendo `DRM_MODE_PAGE_FLIP_ASYNC` (tearing/VRR) con fallback a vsync.
    pub fn present_gbm_bo_ex(
        &mut self,
        handle: u32,
        stride: u32,
        cursor: Option<(i32, i32)>,
        async_flip: bool,
    ) -> io::Result<()> {
        if let Some((cx, cy)) = cursor {
            let _ = self.move_cursor(cx, cy);
        }
        let fd = self.file.as_raw_fd();
        let fb_id = if let Some(&(_, id)) = self.gbm_fbs.iter().find(|&&(h, _)| h == handle) {
            id
        } else {
            let mut fb_cmd = DrmModeFbCmd {
                width: self.width,
                height: self.height,
                pitch: stride,
                bpp: 32,
                depth: 24,
                handle,
                ..Default::default()
            };
            drm_ioctl(fd, drm_iowr::<DrmModeFbCmd>(0xAE), &mut fb_cmd)?;
            self.gbm_fbs.push((handle, fb_cmd.fb_id));
            fb_cmd.fb_id
        };

        for head in self.heads.iter().skip(1) {
            let mut sec_conn = head.connector_id;
            let mut sec_crtc = DrmModeCrtc {
                set_connectors_ptr: ptr::addr_of_mut!(sec_conn) as u64,
                count_connectors: 1,
                crtc_id: head.crtc_id,
                fb_id,
                x: head.x.max(0) as u32,
                y: head.y.max(0) as u32,
                mode_valid: 1,
                mode: head.mode,
                ..Default::default()
            };
            let _ = drm_ioctl(fd, drm_iowr::<DrmModeCrtc>(0xA2), &mut sec_crtc);
        }

        let flags = DRM_MODE_PAGE_FLIP_EVENT | if async_flip { DRM_MODE_PAGE_FLIP_ASYNC } else { 0 };
        let mut flip = DrmModeCrtcPageFlip {
            crtc_id: self.crtc_id,
            fb_id,
            flags,
            reserved: 0,
            user_data: 0,
        };
        let res = drm_ioctl(fd, drm_iowr::<DrmModeCrtcPageFlip>(0xB0), &mut flip);
        let res = if res.is_err() && async_flip {
            flip.flags = DRM_MODE_PAGE_FLIP_EVENT;
            drm_ioctl(fd, drm_iowr::<DrmModeCrtcPageFlip>(0xB0), &mut flip)
        } else {
            res
        };
        match res {
            Ok(()) => {
                self.flip_pending = true;
                Ok(())
            }
            Err(e) if e.raw_os_error() == Some(EBUSY) => {
                self.flip_pending = true;
                Ok(())
            }
            Err(_) => {
                let mut conn_id_mut = self.connector_id;
                let mut crtc = DrmModeCrtc {
                    set_connectors_ptr: ptr::addr_of_mut!(conn_id_mut) as u64,
                    count_connectors: 1,
                    crtc_id: self.crtc_id,
                    fb_id,
                    mode_valid: 1,
                    mode: self.mode,
                    ..Default::default()
                };
                drm_ioctl(fd, drm_iowr::<DrmModeCrtc>(0xA2), &mut crtc)
            }
        }
    }
}

fn draw_arrow_into_argb(
    map_ptr: *mut u8,
    pitch: usize,
    map_size: usize,
    cx: i32,
    cy: i32,
    max_w: u32,
    max_h: u32,
) {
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
        let py = cy + ry as i32;
        if py < 0 || py >= max_h as i32 {
            continue;
        }
        for (rx, &cell) in row.iter().enumerate() {
            let px = cx + rx as i32;
            if px < 0 || px >= max_w as i32 {
                continue;
            }
            let color = match cell {
                b'1' => 0xFF10_1010,
                b'2' => 0xFFFF_FFFF,
                _ => continue,
            };
            let off = (py as usize) * pitch + (px as usize) * 4;
            if off + 4 <= map_size {
                // SAFETY: `off + 4 <= map_size` dentro del dumb buffer mapeado.
                unsafe {
                    ptr::write(map_ptr.add(off).cast::<u32>(), color);
                }
            }
        }
    }
}

impl Drop for DrmOutput {
    fn drop(&mut self) {
        let fd = self.file.as_raw_fd();
        if self.hw_cursor {
            let mut cur = DrmModeCursor {
                flags: DRM_MODE_CURSOR_BO,
                crtc_id: self.crtc_id,
                ..Default::default()
            };
            let _ = drm_ioctl(fd, drm_iowr::<DrmModeCursor>(0xA3), &mut cur);
        }
        if let Some(cbuf) = &self.cursor_buf {
            cbuf.destroy(fd);
        }
        self.buffers[0].destroy(fd);
        self.buffers[1].destroy(fd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drm_ioctl_numbers_match_linux_abi() {
        assert_eq!(drm_iowr::<DrmModeCardRes>(0xA0), 0xC040_64A0);
        assert_eq!(drm_iowr::<DrmModeCrtcPageFlip>(0xB0), 0xC018_64B0);
        assert_eq!(drm_iowr::<DrmModeCreateDumb>(0xB2), 0xC020_64B2);
        assert_eq!(drm_iowr::<DrmModeMapDumb>(0xB3), 0xC010_64B3);
    }
}
