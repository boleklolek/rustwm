//! Implementación de interfaces del protocolo Wayland.
//!
//! Módulos actuales: `wl_display`, `wl_registry`, `wl_compositor`, `wl_surface`,
//! `wl_shm`, `wl_shm_pool`, `wl_buffer`, `wl_seat`, `wl_pointer`, `wl_keyboard`,
//! `xdg_wm_base`, `xdg_surface` y `xdg_toplevel`.

pub mod data_device;
pub mod desktop;
pub mod dmabuf;
pub mod output;
pub mod seat;
pub mod shm;
pub mod surface;
pub mod xdg;

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

use crate::wire::{WaylandMessage, decode_wl_string, encode_wl_string, send_msg};
use crate::wm::{WindowManager, WindowState};
use dmabuf::{
    DmabufBuffer, DmabufParams, DmabufPlane, ZWP_LINUX_BUFFER_PARAMS_V1_ADD_OPCODE,
    ZWP_LINUX_BUFFER_PARAMS_V1_CREATE_IMMED_OPCODE, ZWP_LINUX_BUFFER_PARAMS_V1_CREATE_OPCODE,
    ZWP_LINUX_BUFFER_PARAMS_V1_DESTROY_OPCODE, ZWP_LINUX_DMABUF_V1_CREATE_PARAMS_OPCODE,
    ZWP_LINUX_DMABUF_V1_DESTROY_OPCODE, send_dmabuf_formats, send_dmabuf_params_created,
    send_dmabuf_params_failed,
};
use data_device::{
    DataDeviceAction, WL_DATA_DEVICE_MANAGER_CREATE_DATA_SOURCE_OPCODE,
    WL_DATA_DEVICE_MANAGER_GET_DATA_DEVICE_OPCODE, handle_data_device, handle_data_offer,
    handle_data_source,
};
use output::{WL_OUTPUT_RELEASE_OPCODE, send_output_info};
use seat::{
    WL_KEYBOARD_RELEASE_OPCODE, WL_POINTER_RELEASE_OPCODE, WL_POINTER_SET_CURSOR_OPCODE,
    WL_SEAT_GET_KEYBOARD_OPCODE, WL_SEAT_GET_POINTER_OPCODE, WL_SEAT_RELEASE_OPCODE,
    send_keyboard_init, send_seat_info,
};
use shm::{
    ShmState, WL_BUFFER_DESTROY_OPCODE, WL_BUFFER_RELEASE_EVENT, WL_SHM_CREATE_POOL_OPCODE,
    WL_SHM_FORMAT_ARGB8888, WL_SHM_FORMAT_XRGB8888, WL_SHM_POOL_CREATE_BUFFER_OPCODE,
    WL_SHM_POOL_DESTROY_OPCODE, WL_SHM_POOL_RESIZE_OPCODE, serialize_shm_format,
};
use surface::{
    SurfaceStore, WL_COMPOSITOR_CREATE_REGION_OPCODE, WL_COMPOSITOR_CREATE_SURFACE_OPCODE,
    WL_SURFACE_ATTACH_OPCODE, WL_SURFACE_COMMIT_OPCODE, WL_SURFACE_DESTROY_OPCODE,
    WL_SURFACE_FRAME_OPCODE, WL_SURFACE_SET_BUFFER_SCALE_OPCODE,
};
use xdg::{
    XDG_POPUP_DESTROY_OPCODE, XDG_POSITIONER_DESTROY_OPCODE,
    XDG_POSITIONER_SET_ANCHOR_RECT_OPCODE, XDG_POSITIONER_SET_OFFSET_OPCODE,
    XDG_POSITIONER_SET_SIZE_OPCODE, XDG_SURFACE_ACK_CONFIGURE_OPCODE, XDG_SURFACE_DESTROY_OPCODE,
    XDG_SURFACE_GET_POPUP_OPCODE, XDG_SURFACE_GET_TOPLEVEL_OPCODE,
    XDG_SURFACE_SET_WINDOW_GEOMETRY_OPCODE, XDG_TOPLEVEL_DESTROY_OPCODE, XDG_TOPLEVEL_MOVE_OPCODE,
    XDG_TOPLEVEL_RESIZE_OPCODE, XDG_TOPLEVEL_SET_APP_ID_OPCODE,
    XDG_TOPLEVEL_SET_FULLSCREEN_OPCODE, XDG_TOPLEVEL_SET_MAXIMIZED_OPCODE,
    XDG_TOPLEVEL_SET_MAX_SIZE_OPCODE, XDG_TOPLEVEL_SET_MINIMIZED_OPCODE,
    XDG_TOPLEVEL_SET_MIN_SIZE_OPCODE, XDG_TOPLEVEL_SET_TITLE_OPCODE,
    XDG_TOPLEVEL_SHOW_WINDOW_MENU_OPCODE, XDG_TOPLEVEL_UNSET_FULLSCREEN_OPCODE,
    XDG_TOPLEVEL_UNSET_MAXIMIZED_OPCODE,
    XDG_WM_BASE_CREATE_POSITIONER_OPCODE,
    XDG_WM_BASE_DESTROY_OPCODE, XDG_WM_BASE_GET_XDG_SURFACE_OPCODE, XDG_WM_BASE_PONG_OPCODE,
    XdgPopupInfo, XdgPositionerInfo, XdgState, ZXDG_DECORATION_MANAGER_DESTROY_OPCODE,
    ZXDG_DECORATION_MANAGER_GET_TOPLEVEL_DECORATION_OPCODE,
    ZXDG_TOPLEVEL_DECORATION_DESTROY_OPCODE, ZXDG_TOPLEVEL_DECORATION_MODE_CLIENT_SIDE,
    ZXDG_TOPLEVEL_DECORATION_MODE_SERVER_SIDE, ZXDG_TOPLEVEL_DECORATION_SET_MODE_OPCODE,
    ZXDG_TOPLEVEL_DECORATION_UNSET_MODE_OPCODE, send_decoration_mode, send_decoration_server_side,
    send_initial_configure, send_popup_configure,
};

pub const WL_DISPLAY_ID: u32 = 1;
pub const WL_DISPLAY_SYNC_OPCODE: u16 = 0;
pub const WL_DISPLAY_GET_REGISTRY_OPCODE: u16 = 1;

pub const WL_REGISTRY_BIND_OPCODE: u16 = 0;
pub const WL_REGISTRY_GLOBAL_EVENT: u16 = 0;
pub const WL_CALLBACK_DONE_EVENT: u16 = 0;

/// Tipo de objeto Wayland asociado a un ID dentro de la sesión de un cliente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Display,
    Registry,
    Compositor,
    Subcompositor,
    Subsurface,
    Surface,
    Region,
    Shm,
    ShmPool,
    ShmBuffer,
    Seat,
    Pointer,
    Keyboard,
    Output,
    DataDeviceManager,
    DataSource,
    DataDevice,
    DataOffer,
    XdgWmBase,
    XdgPositioner,
    XdgSurface,
    XdgToplevel,
    XdgPopup,
    DecorationManager,
    ToplevelDecoration,
    LinuxDmabuf,
    DmabufParams,
    DmabufBuffer,
    Viewporter,
    Viewport,
    FractionalScaleManager,
    FractionalScale,
    IdleNotifier,
    IdleNotification,
    IdleInhibitManager,
    IdleInhibitor,
    CursorShapeManager,
    CursorShapeDevice,
    SessionLockManager,
    SessionLock,
    SessionLockSurface,
    ScreencopyManager,
    ScreencopyFrame,
    XdgOutputManager,
    XdgOutput,
    TextInputManager,
    TextInput,
    TearingControlManager,
    TearingControl,
}

/// Estado por cliente conectado al compositor.
#[derive(Debug)]
pub struct ClientState {
    pub client_id: u64,
    pub objects: HashMap<u32, ObjectKind>,
    pub pending_fds: VecDeque<OwnedFd>,
    pub recv_pending: Vec<u8>,
    pub shm: ShmState,
    pub dmabuf_params: HashMap<u32, DmabufParams>,
    pub dmabuf_buffers: HashMap<u32, DmabufBuffer>,
    pub viewport_surfaces: HashMap<u32, u32>,
    pub idle_notifications: HashMap<u32, (u32, bool)>,
    pub idle_inhibitors: std::collections::HashSet<u32>,
    pub surfaces: SurfaceStore,
    pub xdg: XdgState,
    pub pointer_ids: Vec<u32>,
    pub keyboard_ids: Vec<u32>,
    pub seat_versions: HashMap<u32, u32>,
    pub cursor_surface: Option<(u32, i32, i32)>,
    pub cursor_shape: Option<u32>,
    pub screencopy_versions: HashMap<u32, u32>,
    pub xdg_output_versions: HashMap<u32, u32>,
    pub output_map: HashMap<u32, usize>,
    pub text_input_state: HashMap<u32, (bool, (i32, i32, i32, i32), u32)>,
    pub tearing_surfaces: HashMap<u32, u32>,
    pub screencopy_regions: HashMap<u32, (i32, i32, i32, i32)>,
    pub pending_screencopy: Vec<(u32, u32, (i32, i32, i32, i32))>,
    pub data_device_ids: Vec<u32>,
    pub data_sources: HashMap<u32, Vec<String>>,
    pub data_offers: HashMap<u32, (u64, u32)>,
    pub pending_data_actions: Vec<DataDeviceAction>,
    next_server_id: u32,
    pub dmabuf_enabled: bool,
    pub dirty: bool,
}

impl Default for ClientState {
    fn default() -> Self {
        Self::new(0)
    }
}

impl ClientState {
    pub fn new(client_id: u64) -> Self {
        let mut objects = HashMap::new();
        objects.insert(WL_DISPLAY_ID, ObjectKind::Display);
        Self {
            client_id,
            objects,
            pending_fds: VecDeque::new(),
            recv_pending: Vec::new(),
            shm: ShmState::default(),
            dmabuf_params: HashMap::new(),
            dmabuf_buffers: HashMap::new(),
            viewport_surfaces: HashMap::new(),
            idle_notifications: HashMap::new(),
            idle_inhibitors: std::collections::HashSet::new(),
            surfaces: SurfaceStore::default(),
            xdg: XdgState::default(),
            pointer_ids: Vec::new(),
            keyboard_ids: Vec::new(),
            seat_versions: HashMap::new(),
            cursor_surface: None,
            cursor_shape: None,
            screencopy_versions: HashMap::new(),
            xdg_output_versions: HashMap::new(),
            output_map: HashMap::new(),
            text_input_state: HashMap::new(),
            tearing_surfaces: HashMap::new(),
            screencopy_regions: HashMap::new(),
            pending_screencopy: Vec::new(),
            data_device_ids: Vec::new(),
            data_sources: HashMap::new(),
            data_offers: HashMap::new(),
            pending_data_actions: Vec::new(),
            next_server_id: 0xFF00_0000,
            dmabuf_enabled: true,
            dirty: false,
        }
    }

    pub fn alloc_server_id(&mut self) -> u32 {
        let id = self.next_server_id;
        self.next_server_id = self.next_server_id.wrapping_add(1).max(0xFF00_0000);
        id
    }

    pub fn drain_data_actions(&mut self) -> Vec<DataDeviceAction> {
        std::mem::take(&mut self.pending_data_actions)
    }

    pub fn push_fds(&mut self, fds: Vec<OwnedFd>) {
        self.pending_fds.extend(fds);
    }

    pub fn take_dirty(&mut self) -> bool {
        let d = self.dirty;
        self.dirty = false;
        d
    }

    pub fn handle_message(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage<'_>,
        wm: &mut WindowManager,
    ) -> io::Result<()> {
        let Some(&kind) = self.objects.get(&msg.object_id) else {
            return Ok(());
        };

        match kind {
            ObjectKind::Display => self.handle_display(stream, msg, wm),
            ObjectKind::Registry => self.handle_registry(stream, msg, wm),
            ObjectKind::Compositor => self.handle_compositor(msg),
            ObjectKind::Subcompositor => self.handle_subcompositor(msg),
            ObjectKind::Subsurface => self.handle_subsurface(msg),
            ObjectKind::Surface => self.handle_surface(stream, msg, wm),
            ObjectKind::Region => {
                if msg.opcode == 0 {
                    self.objects.remove(&msg.object_id);
                }
                Ok(())
            }
            ObjectKind::Shm => self.handle_shm(msg),
            ObjectKind::ShmPool => self.handle_shm_pool(msg),
            ObjectKind::ShmBuffer => self.handle_shm_buffer(msg),
            ObjectKind::Seat => self.handle_seat(stream, msg),
            ObjectKind::Pointer => {
                match msg.opcode {
                    WL_POINTER_SET_CURSOR_OPCODE if msg.payload.len() >= 16 => {
                        let surface_id = read_u32(&msg.payload, 4)?;
                        let hotspot_x = read_i32(&msg.payload, 8)?;
                        let hotspot_y = read_i32(&msg.payload, 12)?;
                        self.cursor_surface = if surface_id == 0 {
                            None
                        } else {
                            Some((surface_id, hotspot_x, hotspot_y))
                        };
                    }
                    WL_POINTER_RELEASE_OPCODE => {
                        self.objects.remove(&msg.object_id);
                        self.pointer_ids.retain(|&id| id != msg.object_id);
                    }
                    _ => {}
                }
                Ok(())
            }
            ObjectKind::Keyboard => {
                if msg.opcode == WL_KEYBOARD_RELEASE_OPCODE {
                    self.objects.remove(&msg.object_id);
                    self.keyboard_ids.retain(|&id| id != msg.object_id);
                }
                Ok(())
            }
            ObjectKind::Output => {
                if msg.opcode == WL_OUTPUT_RELEASE_OPCODE {
                    self.objects.remove(&msg.object_id);
                }
                Ok(())
            }
            ObjectKind::DataDeviceManager => self.handle_data_device_manager(msg),
            ObjectKind::DataSource => {
                if handle_data_source(msg, &mut self.data_sources) {
                    self.objects.remove(&msg.object_id);
                }
                Ok(())
            }
            ObjectKind::DataDevice => {
                if handle_data_device(
                    msg,
                    &self.data_sources,
                    &mut self.data_device_ids,
                    &mut self.pending_data_actions,
                ) {
                    self.objects.remove(&msg.object_id);
                }
                Ok(())
            }
            ObjectKind::DataOffer => {
                if handle_data_offer(
                    msg,
                    &mut self.pending_fds,
                    &mut self.data_offers,
                    &mut self.pending_data_actions,
                ) {
                    self.objects.remove(&msg.object_id);
                }
                Ok(())
            }
            ObjectKind::XdgWmBase => self.handle_xdg_wm_base(msg),
            ObjectKind::XdgPositioner => self.handle_xdg_positioner(msg),
            ObjectKind::XdgSurface => self.handle_xdg_surface(stream, msg, wm),
            ObjectKind::XdgToplevel => self.handle_xdg_toplevel(msg, wm),
            ObjectKind::XdgPopup => {
                if msg.opcode == XDG_POPUP_DESTROY_OPCODE {
                    self.xdg.popups.remove(&msg.object_id);
                    self.objects.remove(&msg.object_id);
                }
                Ok(())
            }
            ObjectKind::DecorationManager => self.handle_decoration_manager(stream, msg),
            ObjectKind::ToplevelDecoration => self.handle_toplevel_decoration(stream, msg, wm),
            ObjectKind::LinuxDmabuf => self.handle_linux_dmabuf(msg),
            ObjectKind::DmabufParams => self.handle_dmabuf_params(stream, msg),
            ObjectKind::DmabufBuffer => {
                if msg.opcode == WL_BUFFER_DESTROY_OPCODE {
                    self.dmabuf_buffers.remove(&msg.object_id);
                    self.objects.remove(&msg.object_id);
                }
                Ok(())
            }
            ObjectKind::Viewporter
            | ObjectKind::Viewport
            | ObjectKind::FractionalScaleManager
            | ObjectKind::FractionalScale
            | ObjectKind::IdleNotifier
            | ObjectKind::IdleNotification
            | ObjectKind::IdleInhibitManager
            | ObjectKind::IdleInhibitor
            | ObjectKind::CursorShapeManager
            | ObjectKind::CursorShapeDevice
            | ObjectKind::SessionLockManager
            | ObjectKind::SessionLock
            | ObjectKind::SessionLockSurface
            | ObjectKind::ScreencopyManager
            | ObjectKind::ScreencopyFrame
            | ObjectKind::XdgOutputManager
            | ObjectKind::XdgOutput
            | ObjectKind::TextInputManager
            | ObjectKind::TextInput
            | ObjectKind::TearingControlManager
            | ObjectKind::TearingControl => {
                self.handle_desktop_extension(stream, msg, kind, wm)
            }
        }
    }

    fn handle_display(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage,
        wm: &WindowManager,
    ) -> io::Result<()> {
        match msg.opcode {
            WL_DISPLAY_SYNC_OPCODE if msg.payload.len() >= 4 => {
                let callback_id = read_u32(&msg.payload, 0)?;
                send_callback_done(stream, callback_id, 0)?;
            }
            WL_DISPLAY_GET_REGISTRY_OPCODE if msg.payload.len() >= 4 => {
                let new_registry_id = read_u32(&msg.payload, 0)?;
                self.objects.insert(new_registry_id, ObjectKind::Registry);
                println!("    [wl_display::get_registry] ID asignado: {new_registry_id}");

                announce_global(stream, new_registry_id, 1, "wl_compositor", 4)?;
                announce_global(stream, new_registry_id, 2, "wl_shm", 1)?;
                announce_global(stream, new_registry_id, 3, "xdg_wm_base", 2)?;
                announce_global(stream, new_registry_id, 4, "wl_seat", 5)?;
                for idx in 0..wm.outputs.len().max(1) {
                    let gname = if idx == 0 { 5 } else { 100 + idx as u32 };
                    announce_global(stream, new_registry_id, gname, "wl_output", 4)?;
                }
                announce_global(stream, new_registry_id, 6, "wl_data_device_manager", 3)?;
                announce_global(
                    stream,
                    new_registry_id,
                    7,
                    "zxdg_decoration_manager_v1",
                    1,
                )?;
                announce_global(stream, new_registry_id, 8, "wl_subcompositor", 1)?;
                if self.dmabuf_enabled {
                    announce_global(stream, new_registry_id, 9, "zwp_linux_dmabuf_v1", 3)?;
                }
                announce_global(stream, new_registry_id, 10, "wp_viewporter", 1)?;
                announce_global(
                    stream,
                    new_registry_id,
                    11,
                    "wp_fractional_scale_manager_v1",
                    1,
                )?;
                announce_global(stream, new_registry_id, 12, "ext_idle_notifier_v1", 1)?;
                announce_global(
                    stream,
                    new_registry_id,
                    13,
                    "zwp_idle_inhibit_manager_v1",
                    1,
                )?;
                announce_global(
                    stream,
                    new_registry_id,
                    14,
                    "wp_cursor_shape_manager_v1",
                    1,
                )?;
                announce_global(
                    stream,
                    new_registry_id,
                    15,
                    "ext_session_lock_manager_v1",
                    1,
                )?;
                announce_global(
                    stream,
                    new_registry_id,
                    16,
                    "zwlr_screencopy_manager_v1",
                    3,
                )?;
                announce_global(
                    stream,
                    new_registry_id,
                    17,
                    "zxdg_output_manager_v1",
                    3,
                )?;
                announce_global(
                    stream,
                    new_registry_id,
                    18,
                    "zwp_text_input_manager_v3",
                    1,
                )?;
                announce_global(
                    stream,
                    new_registry_id,
                    19,
                    "wp_tearing_control_manager_v1",
                    1,
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_registry(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage,
        wm: &WindowManager,
    ) -> io::Result<()> {
        if msg.opcode != WL_REGISTRY_BIND_OPCODE || msg.payload.len() < 12 {
            return Ok(());
        }

        let global_name = read_u32(&msg.payload, 0)?;
        let Some((interface, consumed)) = decode_wl_string(&msg.payload[4..]) else {
            return Ok(());
        };
        let rest_offset = 4 + consumed;
        if msg.payload.len() < rest_offset + 8 {
            return Ok(());
        }

        let version = read_u32(&msg.payload, rest_offset)?;
        let new_id = read_u32(&msg.payload, rest_offset + 4)?;

        let kind = match interface.as_str() {
            "wl_compositor" => ObjectKind::Compositor,
            "wl_shm" => ObjectKind::Shm,
            "xdg_wm_base" => ObjectKind::XdgWmBase,
            "wl_seat" => ObjectKind::Seat,
            "wl_output" => ObjectKind::Output,
            "wl_data_device_manager" => ObjectKind::DataDeviceManager,
            "zxdg_decoration_manager_v1" => ObjectKind::DecorationManager,
            "wl_subcompositor" => ObjectKind::Subcompositor,
            "zwp_linux_dmabuf_v1" => ObjectKind::LinuxDmabuf,
            "wp_viewporter" => ObjectKind::Viewporter,
            "wp_fractional_scale_manager_v1" => ObjectKind::FractionalScaleManager,
            "ext_idle_notifier_v1" => ObjectKind::IdleNotifier,
            "zwp_idle_inhibit_manager_v1" => ObjectKind::IdleInhibitManager,
            "wp_cursor_shape_manager_v1" => ObjectKind::CursorShapeManager,
            "ext_session_lock_manager_v1" => ObjectKind::SessionLockManager,
            "zwlr_screencopy_manager_v1" => ObjectKind::ScreencopyManager,
            "zxdg_output_manager_v1" => ObjectKind::XdgOutputManager,
            "zwp_text_input_manager_v3" => ObjectKind::TextInputManager,
            "wp_tearing_control_manager_v1" => ObjectKind::TearingControlManager,
            _ => return Ok(()),
        };

        self.objects.insert(new_id, kind);
        println!("    [wl_registry::bind] {interface} -> ID {new_id}");

        match kind {
            ObjectKind::Shm => {
                send_msg(stream, &serialize_shm_format(new_id, WL_SHM_FORMAT_ARGB8888), &[])?;
                send_msg(stream, &serialize_shm_format(new_id, WL_SHM_FORMAT_XRGB8888), &[])?;
            }
            ObjectKind::Seat => {
                self.seat_versions.insert(new_id, version);
                send_seat_info(stream, new_id, "seat0", version)?;
            }
            ObjectKind::Output => {
                let idx = if global_name == 5 {
                    0
                } else if global_name >= 101 {
                    (global_name - 100) as usize
                } else {
                    0
                };
                self.output_map.insert(new_id, idx);
                let out = wm.outputs.get(idx).cloned().unwrap_or_default();
                let scale_int = wm.scale_factor_120.div_ceil(120).max(out.scale.max(1) as u32) as i32;
                send_output_info(
                    stream,
                    new_id,
                    out.x,
                    out.y,
                    out.width,
                    out.height,
                    out.refresh_mhz,
                    &out.name,
                    scale_int,
                    version,
                )?;
            }
            ObjectKind::LinuxDmabuf => {
                send_dmabuf_formats(stream, new_id, version)?;
            }
            ObjectKind::ScreencopyManager => {
                self.screencopy_versions.insert(new_id, version);
            }
            ObjectKind::XdgOutputManager => {
                self.xdg_output_versions.insert(new_id, version);
            }
            _ => {}
        }

        Ok(())
    }

    fn handle_subcompositor(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            0 => {
                self.objects.remove(&msg.object_id);
            }
            1 if msg.payload.len() >= 12 => {
                let sub_id = read_u32(&msg.payload, 0)?;
                let surface_id = read_u32(&msg.payload, 4)?;
                let parent_id = read_u32(&msg.payload, 8)?;
                self.objects.insert(sub_id, ObjectKind::Subsurface);
                self.surfaces.create_subsurface(sub_id, surface_id, parent_id);
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_subsurface(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            0 => {
                self.surfaces.destroy_subsurface(msg.object_id);
                self.objects.remove(&msg.object_id);
            }
            1 if msg.payload.len() >= 8 => {
                let x = read_i32(&msg.payload, 0)?;
                let y = read_i32(&msg.payload, 4)?;
                self.surfaces.set_subsurface_position(msg.object_id, x, y);
            }
            2 if msg.payload.len() >= 4 => {
                let sibling = read_u32(&msg.payload, 0)?;
                self.surfaces.place_subsurface(msg.object_id, sibling, true);
            }
            3 if msg.payload.len() >= 4 => {
                let sibling = read_u32(&msg.payload, 0)?;
                self.surfaces.place_subsurface(msg.object_id, sibling, false);
            }
            4 => {
                self.surfaces.set_subsurface_sync(msg.object_id, true);
            }
            5 => {
                self.surfaces.set_subsurface_sync(msg.object_id, false);
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_decoration_manager(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage,
    ) -> io::Result<()> {
        match msg.opcode {
            ZXDG_DECORATION_MANAGER_DESTROY_OPCODE => {
                self.objects.remove(&msg.object_id);
            }
            ZXDG_DECORATION_MANAGER_GET_TOPLEVEL_DECORATION_OPCODE if msg.payload.len() >= 8 => {
                let deco_id = read_u32(&msg.payload, 0)?;
                let toplevel_id = read_u32(&msg.payload, 4)?;
                self.objects.insert(deco_id, ObjectKind::ToplevelDecoration);
                self.xdg.deco_to_toplevel.insert(deco_id, toplevel_id);
                send_decoration_server_side(stream, deco_id)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_toplevel_decoration(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage,
        wm: &mut WindowManager,
    ) -> io::Result<()> {
        match msg.opcode {
            ZXDG_TOPLEVEL_DECORATION_DESTROY_OPCODE => {
                self.xdg.deco_to_toplevel.remove(&msg.object_id);
                self.objects.remove(&msg.object_id);
            }
            ZXDG_TOPLEVEL_DECORATION_SET_MODE_OPCODE => {
                let requested = if msg.payload.len() >= 4 {
                    read_u32(&msg.payload, 0)?
                } else {
                    ZXDG_TOPLEVEL_DECORATION_MODE_SERVER_SIDE
                };
                let is_csd = requested == ZXDG_TOPLEVEL_DECORATION_MODE_CLIENT_SIDE;
                let mode = if is_csd {
                    ZXDG_TOPLEVEL_DECORATION_MODE_CLIENT_SIDE
                } else {
                    ZXDG_TOPLEVEL_DECORATION_MODE_SERVER_SIDE
                };
                send_decoration_mode(stream, msg.object_id, mode)?;
                if let Some(&toplevel_id) = self.xdg.deco_to_toplevel.get(&msg.object_id) {
                    wm.set_client_side_decoration_by_toplevel(self.client_id, toplevel_id, is_csd);
                    if let Some(&xdg_surface_id) = self.xdg.toplevel_to_xdg_surface.get(&toplevel_id)
                    {
                        let serial = self.xdg.next_serial();
                        send_initial_configure(stream, xdg_surface_id, toplevel_id, serial)?;
                    }
                }
            }
            ZXDG_TOPLEVEL_DECORATION_UNSET_MODE_OPCODE => {
                send_decoration_server_side(stream, msg.object_id)?;
                if let Some(&toplevel_id) = self.xdg.deco_to_toplevel.get(&msg.object_id) {
                    wm.set_client_side_decoration_by_toplevel(self.client_id, toplevel_id, false);
                    if let Some(&xdg_surface_id) = self.xdg.toplevel_to_xdg_surface.get(&toplevel_id)
                    {
                        let serial = self.xdg.next_serial();
                        send_initial_configure(stream, xdg_surface_id, toplevel_id, serial)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_compositor(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            WL_COMPOSITOR_CREATE_SURFACE_OPCODE if msg.payload.len() >= 4 => {
                let surface_id = read_u32(&msg.payload, 0)?;
                self.surfaces.create_surface(surface_id);
                self.objects.insert(surface_id, ObjectKind::Surface);
                println!("    [wl_compositor::create_surface] surface={surface_id}");
            }
            WL_COMPOSITOR_CREATE_REGION_OPCODE if msg.payload.len() >= 4 => {
                let region_id = read_u32(&msg.payload, 0)?;
                self.objects.insert(region_id, ObjectKind::Region);
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_surface(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage,
        wm: &mut WindowManager,
    ) -> io::Result<()> {
        match msg.opcode {
            WL_SURFACE_DESTROY_OPCODE => {
                self.surfaces.destroy_surface(msg.object_id);
                self.objects.remove(&msg.object_id);
            }
            WL_SURFACE_ATTACH_OPCODE if msg.payload.len() >= 12 => {
                let raw_buf = read_u32(&msg.payload, 0)?;
                let buffer_id = if raw_buf == 0 { None } else { Some(raw_buf) };
                self.surfaces.attach(msg.object_id, buffer_id);
            }
            WL_SURFACE_FRAME_OPCODE if msg.payload.len() >= 4 => {
                let callback_id = read_u32(&msg.payload, 0)?;
                self.surfaces.add_frame_callback(msg.object_id, callback_id);
            }
            WL_SURFACE_SET_BUFFER_SCALE_OPCODE if msg.payload.len() >= 4 => {
                let scale = read_i32(&msg.payload, 0)?;
                self.surfaces.set_buffer_scale(msg.object_id, scale);
            }
            WL_SURFACE_COMMIT_OPCODE => {
                let (buffer_id, released_buffer, callbacks) = self.surfaces.commit(msg.object_id);
                if let Some(bid) = buffer_id {
                    self.shm.mark_committed(bid);
                }
                let dims = buffer_id.and_then(|bid| {
                    self.shm
                        .buffers
                        .get(&bid)
                        .map(|b| (b.width, b.height))
                        .or_else(|| {
                            self.dmabuf_buffers
                                .get(&bid)
                                .map(|b| (b.width as u32, b.height as u32))
                        })
                });

                self.surfaces.apply_subsurface_positions(msg.object_id);
                wm.attach_buffer(self.client_id, msg.object_id, buffer_id);
                wm.commit_surface(
                    self.client_id,
                    msg.object_id,
                    dims.map(|(w, _)| w),
                    dims.map(|(_, h)| h),
                );

                if let Some(old_buf) = released_buffer
                    && self.objects.contains_key(&old_buf)
                {
                    let release_ev = WaylandMessage::serialize(old_buf, WL_BUFFER_RELEASE_EVENT, &[]);
                    send_msg(stream, &release_ev, &[])?;
                }

                for cb in callbacks {
                    send_callback_done(stream, cb, 0)?;
                }
                self.dirty = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_shm(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        if msg.opcode != WL_SHM_CREATE_POOL_OPCODE || msg.payload.len() < 8 {
            return Ok(());
        }

        let pool_id = read_u32(&msg.payload, 0)?;
        let size = read_i32(&msg.payload, 4)?;
        let fd = self.pending_fds.pop_front().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "wl_shm::create_pool sin descriptor SCM_RIGHTS disponible",
            )
        })?;

        self.shm.create_pool(pool_id, fd, size)?;
        self.objects.insert(pool_id, ObjectKind::ShmPool);
        println!("    [wl_shm::create_pool] pool={pool_id}, size={size}b");
        Ok(())
    }

    fn handle_shm_pool(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            WL_SHM_POOL_CREATE_BUFFER_OPCODE if msg.payload.len() >= 24 => {
                let buffer_id = read_u32(&msg.payload, 0)?;
                let offset = read_i32(&msg.payload, 4)?;
                let width = read_i32(&msg.payload, 8)?;
                let height = read_i32(&msg.payload, 12)?;
                let stride = read_i32(&msg.payload, 16)?;
                let format = read_u32(&msg.payload, 20)?;

                self.shm.create_buffer(
                    msg.object_id,
                    buffer_id,
                    offset,
                    width,
                    height,
                    stride,
                    format,
                )?;
                self.objects.insert(buffer_id, ObjectKind::ShmBuffer);
                println!(
                    "    [wl_shm_pool::create_buffer] pool={}, buf={buffer_id}, {width}x{height} (stride={stride})",
                    msg.object_id
                );
            }
            WL_SHM_POOL_DESTROY_OPCODE => {
                self.shm.destroy_pool(msg.object_id);
                self.objects.remove(&msg.object_id);
            }
            WL_SHM_POOL_RESIZE_OPCODE if msg.payload.len() >= 4 => {
                let new_size = read_i32(&msg.payload, 0)?;
                self.shm.resize_pool(msg.object_id, new_size)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_shm_buffer(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        if msg.opcode == WL_BUFFER_DESTROY_OPCODE {
            self.shm.destroy_buffer(msg.object_id);
            self.objects.remove(&msg.object_id);
        }
        Ok(())
    }

    fn handle_seat(&mut self, stream: &UnixStream, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            WL_SEAT_GET_POINTER_OPCODE if msg.payload.len() >= 4 => {
                let ptr_id = read_u32(&msg.payload, 0)?;
                self.objects.insert(ptr_id, ObjectKind::Pointer);
                self.pointer_ids.push(ptr_id);
                println!("    [wl_seat::get_pointer] pointer={ptr_id}");
            }
            WL_SEAT_GET_KEYBOARD_OPCODE if msg.payload.len() >= 4 => {
                let kbd_id = read_u32(&msg.payload, 0)?;
                self.objects.insert(kbd_id, ObjectKind::Keyboard);
                self.keyboard_ids.push(kbd_id);
                let seat_ver = self.seat_versions.get(&msg.object_id).copied().unwrap_or(5);
                send_keyboard_init(stream, kbd_id, seat_ver)?;
                println!("    [wl_seat::get_keyboard] keyboard={kbd_id}");
            }
            WL_SEAT_RELEASE_OPCODE => {
                self.objects.remove(&msg.object_id);
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_data_device_manager(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            WL_DATA_DEVICE_MANAGER_CREATE_DATA_SOURCE_OPCODE if msg.payload.len() >= 4 => {
                let src_id = read_u32(&msg.payload, 0)?;
                self.objects.insert(src_id, ObjectKind::DataSource);
                self.data_sources.insert(src_id, Vec::new());
            }
            WL_DATA_DEVICE_MANAGER_GET_DATA_DEVICE_OPCODE if msg.payload.len() >= 4 => {
                let dev_id = read_u32(&msg.payload, 0)?;
                self.objects.insert(dev_id, ObjectKind::DataDevice);
                self.data_device_ids.push(dev_id);
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_linux_dmabuf(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            ZWP_LINUX_DMABUF_V1_DESTROY_OPCODE => {
                self.objects.remove(&msg.object_id);
            }
            ZWP_LINUX_DMABUF_V1_CREATE_PARAMS_OPCODE if msg.payload.len() >= 4 => {
                let params_id = read_u32(&msg.payload, 0)?;
                self.objects.insert(params_id, ObjectKind::DmabufParams);
                self.dmabuf_params.insert(params_id, DmabufParams::default());
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_dmabuf_params(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage,
    ) -> io::Result<()> {
        match msg.opcode {
            ZWP_LINUX_BUFFER_PARAMS_V1_DESTROY_OPCODE => {
                self.dmabuf_params.remove(&msg.object_id);
                self.objects.remove(&msg.object_id);
            }
            ZWP_LINUX_BUFFER_PARAMS_V1_ADD_OPCODE if msg.payload.len() >= 20 => {
                let plane_idx = read_u32(&msg.payload, 0)?;
                let offset = read_i32(&msg.payload, 4)?;
                let stride = read_i32(&msg.payload, 8)?;
                let mod_hi = read_u32(&msg.payload, 12)?;
                let mod_lo = read_u32(&msg.payload, 16)?;
                let modifier = (u64::from(mod_hi) << 32) | u64::from(mod_lo);
                if let Some(fd) = self.pending_fds.pop_front()
                    && let Some(p) = self.dmabuf_params.get_mut(&msg.object_id)
                {
                    if p.modifier.is_none() {
                        p.modifier = Some(modifier);
                    }
                    p.planes.push(DmabufPlane {
                        plane_idx,
                        fd,
                        offset,
                        stride,
                    });
                }
            }
            ZWP_LINUX_BUFFER_PARAMS_V1_CREATE_OPCODE if msg.payload.len() >= 16 => {
                let width = read_i32(&msg.payload, 0)?;
                let height = read_i32(&msg.payload, 4)?;
                let format = read_u32(&msg.payload, 8)?;
                if let Some(mut params) = self.dmabuf_params.remove(&msg.object_id)
                    && !params.planes.is_empty()
                {
                    params.planes.sort_by_key(|pl| pl.plane_idx);
                    let buf_id = self.alloc_server_id();
                    self.objects.insert(buf_id, ObjectKind::DmabufBuffer);
                    self.dmabuf_buffers.insert(
                        buf_id,
                        DmabufBuffer {
                            planes: params.planes,
                            width,
                            height,
                            format,
                            modifier: params.modifier.unwrap_or(0x00FF_FFFF_FFFF_FFFF),
                        },
                    );
                    send_dmabuf_params_created(stream, msg.object_id, buf_id)?;
                } else {
                    send_dmabuf_params_failed(stream, msg.object_id)?;
                }
            }
            ZWP_LINUX_BUFFER_PARAMS_V1_CREATE_IMMED_OPCODE if msg.payload.len() >= 20 => {
                let buf_id = read_u32(&msg.payload, 0)?;
                let width = read_i32(&msg.payload, 4)?;
                let height = read_i32(&msg.payload, 8)?;
                let format = read_u32(&msg.payload, 12)?;
                if let Some(mut params) = self.dmabuf_params.remove(&msg.object_id)
                    && !params.planes.is_empty()
                {
                    params.planes.sort_by_key(|pl| pl.plane_idx);
                    self.objects.insert(buf_id, ObjectKind::DmabufBuffer);
                    self.dmabuf_buffers.insert(
                        buf_id,
                        DmabufBuffer {
                            planes: params.planes,
                            width,
                            height,
                            format,
                            modifier: params.modifier.unwrap_or(0x00FF_FFFF_FFFF_FFFF),
                        },
                    );
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_xdg_wm_base(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            XDG_WM_BASE_DESTROY_OPCODE => {
                self.objects.remove(&msg.object_id);
            }
            XDG_WM_BASE_CREATE_POSITIONER_OPCODE if msg.payload.len() >= 4 => {
                let pos_id = read_u32(&msg.payload, 0)?;
                self.objects.insert(pos_id, ObjectKind::XdgPositioner);
                self.xdg.positioners.insert(pos_id, XdgPositionerInfo::default());
            }
            XDG_WM_BASE_GET_XDG_SURFACE_OPCODE if msg.payload.len() >= 8 => {
                let xdg_surface_id = read_u32(&msg.payload, 0)?;
                let wl_surface_id = read_u32(&msg.payload, 4)?;
                self.xdg.register_xdg_surface(xdg_surface_id, wl_surface_id);
                self.objects.insert(xdg_surface_id, ObjectKind::XdgSurface);
                println!(
                    "    [xdg_wm_base::get_xdg_surface] xdg_surface={xdg_surface_id} -> wl_surface={wl_surface_id}"
                );
            }
            XDG_WM_BASE_PONG_OPCODE => {}
            _ => {}
        }
        Ok(())
    }

    fn handle_xdg_positioner(&mut self, msg: &WaylandMessage) -> io::Result<()> {
        match msg.opcode {
            XDG_POSITIONER_DESTROY_OPCODE => {
                self.xdg.positioners.remove(&msg.object_id);
                self.objects.remove(&msg.object_id);
            }
            XDG_POSITIONER_SET_SIZE_OPCODE if msg.payload.len() >= 8 => {
                let w = read_i32(&msg.payload, 0)?;
                let h = read_i32(&msg.payload, 4)?;
                self.xdg
                    .positioners
                    .entry(msg.object_id)
                    .or_default()
                    .size = (w, h);
            }
            XDG_POSITIONER_SET_ANCHOR_RECT_OPCODE if msg.payload.len() >= 16 => {
                let x = read_i32(&msg.payload, 0)?;
                let y = read_i32(&msg.payload, 4)?;
                let w = read_i32(&msg.payload, 8)?;
                let h = read_i32(&msg.payload, 12)?;
                self.xdg
                    .positioners
                    .entry(msg.object_id)
                    .or_default()
                    .anchor_rect = (x, y, w, h);
            }
            XDG_POSITIONER_SET_OFFSET_OPCODE if msg.payload.len() >= 8 => {
                let ox = read_i32(&msg.payload, 0)?;
                let oy = read_i32(&msg.payload, 4)?;
                self.xdg
                    .positioners
                    .entry(msg.object_id)
                    .or_default()
                    .offset = (ox, oy);
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_xdg_surface(
        &mut self,
        stream: &UnixStream,
        msg: &WaylandMessage,
        wm: &mut WindowManager,
    ) -> io::Result<()> {
        match msg.opcode {
            XDG_SURFACE_DESTROY_OPCODE => {
                self.xdg.remove_xdg_surface(msg.object_id);
                self.objects.remove(&msg.object_id);
            }
            XDG_SURFACE_GET_TOPLEVEL_OPCODE if msg.payload.len() >= 4 => {
                let toplevel_id = read_u32(&msg.payload, 0)?;
                if let Some(wl_surface_id) = self.xdg.attach_toplevel(msg.object_id, toplevel_id) {
                    self.objects.insert(toplevel_id, ObjectKind::XdgToplevel);
                    let win_id =
                        wm.create_window(self.client_id, wl_surface_id, msg.object_id, toplevel_id);
                    let serial = self.xdg.next_serial();
                    send_initial_configure(stream, msg.object_id, toplevel_id, serial)?;
                    println!(
                        "    [xdg_surface::get_toplevel] win={win_id}, toplevel={toplevel_id}, serial={serial}"
                    );
                }
            }
            XDG_SURFACE_GET_POPUP_OPCODE if msg.payload.len() >= 12 => {
                let popup_id = read_u32(&msg.payload, 0)?;
                let parent_xdg_surface_id = read_u32(&msg.payload, 4)?;
                let positioner_id = read_u32(&msg.payload, 8)?;
                let rect = self
                    .xdg
                    .positioners
                    .get(&positioner_id)
                    .map_or((0, 0, 200, 150), XdgPositionerInfo::compute_rect);
                if let Some(info) = self.xdg.surfaces.get(&msg.object_id) {
                    self.xdg.popups.insert(
                        popup_id,
                        XdgPopupInfo {
                            wl_surface_id: info.wl_surface_id,
                            parent_xdg_surface_id,
                            rect,
                        },
                    );
                }
                self.objects.insert(popup_id, ObjectKind::XdgPopup);
                let serial = self.xdg.next_serial();
                send_popup_configure(stream, msg.object_id, popup_id, serial, rect)?;
            }
            XDG_SURFACE_SET_WINDOW_GEOMETRY_OPCODE if msg.payload.len() >= 16 => {
                if let Some(info) = self.xdg.surfaces.get_mut(&msg.object_id) {
                    info.geometry = Some((
                        read_i32(&msg.payload, 0)?,
                        read_i32(&msg.payload, 4)?,
                        read_i32(&msg.payload, 8)?,
                        read_i32(&msg.payload, 12)?,
                    ));
                }
            }
            XDG_SURFACE_ACK_CONFIGURE_OPCODE if msg.payload.len() >= 4 => {
                let serial = read_u32(&msg.payload, 0)?;
                if let Some(info) = self.xdg.surfaces.get_mut(&msg.object_id) {
                    info.acked_serial = Some(serial);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_xdg_toplevel(
        &mut self,
        msg: &WaylandMessage,
        wm: &mut WindowManager,
    ) -> io::Result<()> {
        match msg.opcode {
            XDG_TOPLEVEL_DESTROY_OPCODE => {
                wm.remove_by_toplevel(self.client_id, msg.object_id);
                self.xdg.remove_toplevel(msg.object_id);
                self.objects.remove(&msg.object_id);
                self.dirty = true;
            }
            XDG_TOPLEVEL_SET_TITLE_OPCODE => {
                if let Some((title, _)) = decode_wl_string(&msg.payload) {
                    println!("    [xdg_toplevel::set_title] '{title}'");
                    wm.set_title(self.client_id, msg.object_id, title);
                    self.dirty = true;
                }
            }
            XDG_TOPLEVEL_SET_APP_ID_OPCODE => {
                if let Some((app_id, _)) = decode_wl_string(&msg.payload) {
                    wm.set_app_id(self.client_id, msg.object_id, app_id);
                }
            }
            XDG_TOPLEVEL_SHOW_WINDOW_MENU_OPCODE => {
                if let (Ok(x), Ok(y)) = (read_i32(&msg.payload, 8), read_i32(&msg.payload, 12)) {
                    wm.open_window_menu_by_toplevel(self.client_id, msg.object_id, x, y);
                    self.dirty = true;
                }
            }
            XDG_TOPLEVEL_MOVE_OPCODE => {
                wm.request_interactive_drag_by_toplevel(self.client_id, msg.object_id, None);
            }
            XDG_TOPLEVEL_RESIZE_OPCODE => {
                if let Ok(edges) = read_u32(&msg.payload, 8) {
                    let edge_mask = (edges & 0x0F) as u8;
                    if edge_mask != 0 {
                        wm.request_interactive_drag_by_toplevel(
                            self.client_id,
                            msg.object_id,
                            Some(edge_mask),
                        );
                    }
                }
            }
            XDG_TOPLEVEL_SET_MAX_SIZE_OPCODE => {
                if let (Ok(w), Ok(h)) = (read_i32(&msg.payload, 0), read_i32(&msg.payload, 4)) {
                    wm.set_size_limits_by_toplevel(self.client_id, msg.object_id, -1, -1, w, h);
                }
            }
            XDG_TOPLEVEL_SET_MIN_SIZE_OPCODE => {
                if let (Ok(w), Ok(h)) = (read_i32(&msg.payload, 0), read_i32(&msg.payload, 4)) {
                    wm.set_size_limits_by_toplevel(self.client_id, msg.object_id, w, h, -1, -1);
                }
            }
            XDG_TOPLEVEL_SET_MAXIMIZED_OPCODE => {
                wm.set_state_by_toplevel(self.client_id, msg.object_id, WindowState::Maximized);
            }
            XDG_TOPLEVEL_UNSET_MAXIMIZED_OPCODE => {
                wm.set_state_by_toplevel(self.client_id, msg.object_id, WindowState::Normal);
            }
            XDG_TOPLEVEL_SET_FULLSCREEN_OPCODE => {
                wm.set_state_by_toplevel(self.client_id, msg.object_id, WindowState::Fullscreen);
                self.dirty = true;
            }
            XDG_TOPLEVEL_UNSET_FULLSCREEN_OPCODE => {
                wm.set_state_by_toplevel(self.client_id, msg.object_id, WindowState::Normal);
                self.dirty = true;
            }
            XDG_TOPLEVEL_SET_MINIMIZED_OPCODE => {
                wm.set_state_by_toplevel(self.client_id, msg.object_id, WindowState::Minimized);
                self.dirty = true;
            }
            _ => {}
        }
        Ok(())
    }

    /// Evalúa notificaciones de inactividad (`ext_idle_notification_v1`) según `idle_elapsed_ms`.
    pub fn update_idle_notifications(
        &mut self,
        stream: &UnixStream,
        idle_elapsed_ms: u32,
        inhibited: bool,
    ) -> io::Result<()> {
        let effective_elapsed = if inhibited { 0 } else { idle_elapsed_ms };
        for (&notif_id, (timeout_ms, is_idled)) in &mut self.idle_notifications {
            let should_idle = effective_elapsed >= *timeout_ms;
            if should_idle && !*is_idled {
                let ev = WaylandMessage::serialize(notif_id, 0, &[]);
                send_msg(stream, &ev, &[])?;
                *is_idled = true;
            } else if !should_idle && *is_idled {
                let ev = WaylandMessage::serialize(notif_id, 1, &[]);
                send_msg(stream, &ev, &[])?;
                *is_idled = false;
            }
        }
        Ok(())
    }
}

fn read_u32(buf: &[u8], offset: usize) -> io::Result<u32> {
    let bytes: [u8; 4] = buf
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "u32 truncado"))?;
    Ok(u32::from_ne_bytes(bytes))
}

fn read_i32(buf: &[u8], offset: usize) -> io::Result<i32> {
    let bytes: [u8; 4] = buf
        .get(offset..offset + 4)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "i32 truncado"))?;
    Ok(i32::from_ne_bytes(bytes))
}

/// Anuncia una interfaz global al cliente mediante `wl_registry::global`.
pub fn announce_global(
    stream: &UnixStream,
    registry_id: u32,
    name: u32,
    interface: &str,
    version: u32,
) -> io::Result<()> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&name.to_ne_bytes());
    payload.extend_from_slice(&encode_wl_string(interface));
    payload.extend_from_slice(&version.to_ne_bytes());

    let event = WaylandMessage::serialize(registry_id, WL_REGISTRY_GLOBAL_EVENT, &payload);
    send_msg(stream, &event, &[])?;
    Ok(())
}

/// Envía `wl_callback::done` para responder a `wl_display::sync`.
pub fn send_callback_done(stream: &UnixStream, callback_id: u32, serial: u32) -> io::Result<()> {
    let event = WaylandMessage::serialize(callback_id, WL_CALLBACK_DONE_EVENT, &serial.to_ne_bytes());
    send_msg(stream, &event, &[])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::recv_msg;

    #[test]
    fn registry_bind_wl_shm_emits_formats() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();

        let raw_reg = WaylandMessage::serialize(
            WL_DISPLAY_ID,
            WL_DISPLAY_GET_REGISTRY_OPCODE,
            &2u32.to_ne_bytes(),
        );
        let get_reg = WaylandMessage::parse(&raw_reg).unwrap();
        state.handle_message(&server_sock, &get_reg, &mut wm).unwrap();
        assert_eq!(state.objects.get(&2), Some(&ObjectKind::Registry));

        let mut bind_payload = Vec::new();
        bind_payload.extend_from_slice(&2u32.to_ne_bytes());
        bind_payload.extend_from_slice(&encode_wl_string("wl_shm"));
        bind_payload.extend_from_slice(&1u32.to_ne_bytes());
        bind_payload.extend_from_slice(&3u32.to_ne_bytes());

        let raw_bind = WaylandMessage::serialize(2, WL_REGISTRY_BIND_OPCODE, &bind_payload);
        let bind_msg = WaylandMessage::parse(&raw_bind).unwrap();
        state.handle_message(&server_sock, &bind_msg, &mut wm).unwrap();
        assert_eq!(state.objects.get(&3), Some(&ObjectKind::Shm));

        let mut buf = [0u8; 2048];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let mut cursor = 0;
        let mut formats = Vec::new();
        while cursor < n {
            let ev = WaylandMessage::parse(&buf[cursor..n]).unwrap();
            if ev.object_id == 3 && ev.opcode == shm::WL_SHM_FORMAT_EVENT {
                formats.push(u32::from_ne_bytes(ev.payload[0..4].try_into().unwrap()));
            }
            cursor += ev.size;
        }
        assert_eq!(formats, vec![WL_SHM_FORMAT_ARGB8888, WL_SHM_FORMAT_XRGB8888]);
    }

    #[test]
    fn xdg_toplevel_registers_window_and_title() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();

        state.objects.insert(10, ObjectKind::Compositor);
        state.objects.insert(11, ObjectKind::XdgWmBase);

        let raw_surf = WaylandMessage::serialize(
            10,
            WL_COMPOSITOR_CREATE_SURFACE_OPCODE,
            &20u32.to_ne_bytes(),
        );
        let create_surf = WaylandMessage::parse(&raw_surf).unwrap();
        state
            .handle_message(&server_sock, &create_surf, &mut wm)
            .unwrap();

        let mut get_xdg = Vec::new();
        get_xdg.extend_from_slice(&21u32.to_ne_bytes());
        get_xdg.extend_from_slice(&20u32.to_ne_bytes());
        let raw_xdg = WaylandMessage::serialize(
            11,
            XDG_WM_BASE_GET_XDG_SURFACE_OPCODE,
            &get_xdg,
        );
        let get_xdg_msg = WaylandMessage::parse(&raw_xdg).unwrap();
        state
            .handle_message(&server_sock, &get_xdg_msg, &mut wm)
            .unwrap();

        let raw_tl = WaylandMessage::serialize(
            21,
            XDG_SURFACE_GET_TOPLEVEL_OPCODE,
            &22u32.to_ne_bytes(),
        );
        let get_tl = WaylandMessage::parse(&raw_tl).unwrap();
        state.handle_message(&server_sock, &get_tl, &mut wm).unwrap();

        let raw_title = WaylandMessage::serialize(
            22,
            XDG_TOPLEVEL_SET_TITLE_OPCODE,
            &encode_wl_string("XTerm"),
        );
        let set_title = WaylandMessage::parse(&raw_title).unwrap();
        state
            .handle_message(&server_sock, &set_title, &mut wm)
            .unwrap();

        assert_eq!(wm.windows.len(), 1);
        assert_eq!(wm.windows[0].title, "XTerm");
        assert_eq!(wm.windows[0].client_id, 1);
        assert_eq!(wm.windows[0].surface_id, 20);

        let mut buf = [0u8; 2048];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        assert!(n > 0);
    }

    #[test]
    fn bind_wl_seat_emits_capabilities_and_name() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();

        state.objects.insert(2, ObjectKind::Registry);

        let mut bind_payload = Vec::new();
        bind_payload.extend_from_slice(&4u32.to_ne_bytes());
        bind_payload.extend_from_slice(&encode_wl_string("wl_seat"));
        bind_payload.extend_from_slice(&5u32.to_ne_bytes());
        bind_payload.extend_from_slice(&7u32.to_ne_bytes());

        let raw_bind = WaylandMessage::serialize(2, WL_REGISTRY_BIND_OPCODE, &bind_payload);
        let bind_msg = WaylandMessage::parse(&raw_bind).unwrap();
        state.handle_message(&server_sock, &bind_msg, &mut wm).unwrap();
        assert_eq!(state.objects.get(&7), Some(&ObjectKind::Seat));

        let mut buf = [0u8; 256];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev1 = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!(ev1.object_id, 7);
        assert_eq!(ev1.opcode, seat::WL_SEAT_CAPABILITIES_EVENT);
        assert_eq!(u32::from_ne_bytes(ev1.payload[0..4].try_into().unwrap()), 3);

        let ev2 = WaylandMessage::parse(&buf[ev1.size..n]).unwrap();
        assert_eq!(ev2.object_id, 7);
        assert_eq!(ev2.opcode, seat::WL_SEAT_NAME_EVENT);
    }

    #[test]
    fn xdg_decoration_negotiates_server_side() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        state.objects.insert(30, ObjectKind::DecorationManager);

        let mut payload = Vec::new();
        payload.extend_from_slice(&31u32.to_ne_bytes());
        payload.extend_from_slice(&22u32.to_ne_bytes());
        let raw_deco = WaylandMessage::serialize(
            30,
            ZXDG_DECORATION_MANAGER_GET_TOPLEVEL_DECORATION_OPCODE,
            &payload,
        );
        let msg = WaylandMessage::parse(&raw_deco).unwrap();
        state.handle_message(&server_sock, &msg, &mut wm).unwrap();
        assert_eq!(state.objects.get(&31), Some(&ObjectKind::ToplevelDecoration));

        let mut buf = [0u8; 64];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!(ev.object_id, 31);
        assert_eq!(ev.opcode, xdg::ZXDG_TOPLEVEL_DECORATION_CONFIGURE_EVENT);
        assert_eq!(
            u32::from_ne_bytes(ev.payload[0..4].try_into().unwrap()),
            xdg::ZXDG_TOPLEVEL_DECORATION_MODE_SERVER_SIDE
        );
    }

    #[test]
    fn xdg_decoration_set_mode_latches_xdg_configure() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();

        state.objects.insert(20, ObjectKind::Surface);
        state.objects.insert(21, ObjectKind::XdgSurface);
        state.objects.insert(30, ObjectKind::DecorationManager);
        state.xdg.register_xdg_surface(21, 20);
        state.xdg.attach_toplevel(21, 22);
        state.objects.insert(22, ObjectKind::XdgToplevel);

        let mut get_deco = Vec::new();
        get_deco.extend_from_slice(&31u32.to_ne_bytes());
        get_deco.extend_from_slice(&22u32.to_ne_bytes());
        let raw_get = WaylandMessage::serialize(
            30,
            ZXDG_DECORATION_MANAGER_GET_TOPLEVEL_DECORATION_OPCODE,
            &get_deco,
        );
        state
            .handle_message(&server_sock, &WaylandMessage::parse(&raw_get).unwrap(), &mut wm)
            .unwrap();

        let raw_set = WaylandMessage::serialize(
            31,
            ZXDG_TOPLEVEL_DECORATION_SET_MODE_OPCODE,
            &xdg::ZXDG_TOPLEVEL_DECORATION_MODE_SERVER_SIDE.to_ne_bytes(),
        );
        state
            .handle_message(&server_sock, &WaylandMessage::parse(&raw_set).unwrap(), &mut wm)
            .unwrap();

        let mut buf = [0u8; 256];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let mut offset = 0;
        let mut saw_xdg_configure = false;
        while offset < n {
            let ev = WaylandMessage::parse(&buf[offset..n]).unwrap();
            if ev.object_id == 21 && ev.opcode == xdg::XDG_SURFACE_CONFIGURE_EVENT {
                saw_xdg_configure = true;
            }
            offset += ev.size;
        }
        assert!(
            saw_xdg_configure,
            "set_mode debe emitir xdg_surface::configure para latchear la decoración"
        );
    }

    #[test]
    fn xdg_decoration_client_side_disables_ssd_and_titlebar() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        let win_id = wm.create_window(1, 20, 21, 22);
        assert!(wm.windows[0].has_ssd());

        state.objects.insert(20, ObjectKind::Surface);
        state.objects.insert(21, ObjectKind::XdgSurface);
        state.objects.insert(22, ObjectKind::XdgToplevel);
        state.objects.insert(30, ObjectKind::DecorationManager);
        state.xdg.register_xdg_surface(21, 20);
        state.xdg.attach_toplevel(21, 22);

        let mut get_deco = Vec::new();
        get_deco.extend_from_slice(&31u32.to_ne_bytes());
        get_deco.extend_from_slice(&22u32.to_ne_bytes());
        let raw_get = WaylandMessage::serialize(
            30,
            ZXDG_DECORATION_MANAGER_GET_TOPLEVEL_DECORATION_OPCODE,
            &get_deco,
        );
        state
            .handle_message(&server_sock, &WaylandMessage::parse(&raw_get).unwrap(), &mut wm)
            .unwrap();

        let raw_set = WaylandMessage::serialize(
            31,
            ZXDG_TOPLEVEL_DECORATION_SET_MODE_OPCODE,
            &xdg::ZXDG_TOPLEVEL_DECORATION_MODE_CLIENT_SIDE.to_ne_bytes(),
        );
        state
            .handle_message(&server_sock, &WaylandMessage::parse(&raw_set).unwrap(), &mut wm)
            .unwrap();

        assert!(!wm.windows[0].has_ssd());
        let wx = wm.windows[0].x;
        let wy = wm.windows[0].y;
        // Con CSD, la esquina superior izquierda corresponde directamente al área cliente.
        assert_eq!(
            wm.hit_test(wx + 5, wy + 5, 1024, 768),
            Some(crate::wm::HitTarget::ClientArea {
                id: win_id,
                surface_x: 5,
                surface_y: 5,
            })
        );

        let mut buf = [0u8; 256];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let mut offset = 0;
        let mut last_deco_mode = None;
        while offset < n {
            let ev = WaylandMessage::parse(&buf[offset..n]).unwrap();
            if ev.object_id == 31 && ev.opcode == xdg::ZXDG_TOPLEVEL_DECORATION_CONFIGURE_EVENT {
                last_deco_mode = Some(u32::from_ne_bytes(ev.payload[0..4].try_into().unwrap()));
            }
            offset += ev.size;
        }
        assert_eq!(
            last_deco_mode,
            Some(xdg::ZXDG_TOPLEVEL_DECORATION_MODE_CLIENT_SIDE)
        );
    }

    #[test]
    fn clipboard_set_selection_and_offer_receive_forwards_fd() {
        let (server_a, _client_a) = UnixStream::pair().expect("UnixStream::pair");
        let (server_b, client_b) = UnixStream::pair().expect("UnixStream::pair");
        let (pipe_r, pipe_w) = UnixStream::pair().expect("pipe pair");
        let mut state_a = ClientState::new(1);
        let mut state_b = ClientState::new(2);
        let mut wm = WindowManager::default();

        state_a.objects.insert(10, ObjectKind::DataDeviceManager);
        let mut create_src = Vec::new();
        create_src.extend_from_slice(&11u32.to_ne_bytes());
        state_a
            .handle_message(
                &server_a,
                &WaylandMessage::parse(&WaylandMessage::serialize(10, 0, &create_src)).unwrap(),
                &mut wm,
            )
            .unwrap();

        let mut get_dev = Vec::new();
        get_dev.extend_from_slice(&12u32.to_ne_bytes());
        get_dev.extend_from_slice(&5u32.to_ne_bytes());
        state_a
            .handle_message(
                &server_a,
                &WaylandMessage::parse(&WaylandMessage::serialize(10, 1, &get_dev)).unwrap(),
                &mut wm,
            )
            .unwrap();

        state_a
            .handle_message(
                &server_a,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    11,
                    0,
                    &encode_wl_string("text/plain"),
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();

        let mut set_sel = Vec::new();
        set_sel.extend_from_slice(&11u32.to_ne_bytes());
        set_sel.extend_from_slice(&1u32.to_ne_bytes());
        state_a
            .handle_message(
                &server_a,
                &WaylandMessage::parse(&WaylandMessage::serialize(12, 1, &set_sel)).unwrap(),
                &mut wm,
            )
            .unwrap();

        let actions_a = state_a.drain_data_actions();
        assert_eq!(actions_a.len(), 1);
        let DataDeviceAction::SetSelection {
            source_id,
            mime_types,
        } = &actions_a[0]
        else {
            panic!("esperaba SetSelection");
        };
        assert_eq!(*source_id, 11);
        assert_eq!(mime_types, &vec![String::from("text/plain")]);

        // Cliente B recibe oferta y solicita receive() con FD
        let offer_id = state_b.alloc_server_id();
        state_b.objects.insert(offer_id, ObjectKind::DataOffer);
        state_b.data_offers.insert(offer_id, (1, *source_id));
        data_device::send_data_device_offer_and_selection(&server_b, 20, offer_id, mime_types)
            .unwrap();

        let mut buf = [0u8; 256];
        let (n, _) = recv_msg(&client_b, &mut buf).unwrap();
        let ev0 = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!(ev0.object_id, 20);
        assert_eq!(ev0.opcode, data_device::WL_DATA_DEVICE_DATA_OFFER_EVENT);

        state_b.push_fds(vec![pipe_w.into()]);
        state_b
            .handle_message(
                &server_b,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    offer_id,
                    data_device::WL_DATA_OFFER_RECEIVE_OPCODE,
                    &encode_wl_string("text/plain"),
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        drop(pipe_r);

        let actions_b = state_b.drain_data_actions();
        assert_eq!(actions_b.len(), 1);
        assert!(matches!(
            actions_b[0],
            DataDeviceAction::ForwardReceive {
                target_client_id: 1,
                source_id: 11,
                ..
            }
        ));
    }

    #[test]
    fn pointer_set_cursor_stores_surface_and_hotspot() {
        let (server_sock, _client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        state.objects.insert(8, ObjectKind::Pointer);
        state.pointer_ids.push(8);

        let mut payload = Vec::new();
        payload.extend_from_slice(&1u32.to_ne_bytes()); // serial
        payload.extend_from_slice(&42u32.to_ne_bytes()); // surface_id
        payload.extend_from_slice(&4i32.to_ne_bytes()); // hotspot_x
        payload.extend_from_slice(&6i32.to_ne_bytes()); // hotspot_y
        let raw = WaylandMessage::serialize(8, WL_POINTER_SET_CURSOR_OPCODE, &payload);
        state
            .handle_message(&server_sock, &WaylandMessage::parse(&raw).unwrap(), &mut wm)
            .unwrap();
        assert_eq!(state.cursor_surface, Some((42, 4, 6)));

        // surface_id == 0 oculta el cursor
        let mut hide = Vec::new();
        hide.extend_from_slice(&2u32.to_ne_bytes());
        hide.extend_from_slice(&0u32.to_ne_bytes());
        hide.extend_from_slice(&0i32.to_ne_bytes());
        hide.extend_from_slice(&0i32.to_ne_bytes());
        let raw_hide = WaylandMessage::serialize(8, WL_POINTER_SET_CURSOR_OPCODE, &hide);
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&raw_hide).unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(state.cursor_surface, None);
    }

    #[test]
    fn xdg_positioner_and_popup_configure_with_computed_rect() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        state.objects.insert(10, ObjectKind::XdgWmBase);
        state.objects.insert(20, ObjectKind::Surface);
        state.objects.insert(21, ObjectKind::XdgSurface);
        state.xdg.register_xdg_surface(21, 20);
        state.objects.insert(22, ObjectKind::Surface);
        state.objects.insert(23, ObjectKind::XdgSurface);
        state.xdg.register_xdg_surface(23, 22);

        // create_positioner(30)
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    10,
                    XDG_WM_BASE_CREATE_POSITIONER_OPCODE,
                    &30u32.to_ne_bytes(),
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();

        // set_size(180, 90)
        let mut sz = Vec::new();
        sz.extend_from_slice(&180i32.to_ne_bytes());
        sz.extend_from_slice(&90i32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    30,
                    XDG_POSITIONER_SET_SIZE_OPCODE,
                    &sz,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();

        // set_anchor_rect(10, 20, 50, 24)
        let mut ar = Vec::new();
        ar.extend_from_slice(&10i32.to_ne_bytes());
        ar.extend_from_slice(&20i32.to_ne_bytes());
        ar.extend_from_slice(&50i32.to_ne_bytes());
        ar.extend_from_slice(&24i32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    30,
                    XDG_POSITIONER_SET_ANCHOR_RECT_OPCODE,
                    &ar,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();

        // get_popup(popup=40, parent=21, positioner=30) en xdg_surface 23
        let mut gp = Vec::new();
        gp.extend_from_slice(&40u32.to_ne_bytes());
        gp.extend_from_slice(&21u32.to_ne_bytes());
        gp.extend_from_slice(&30u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    23,
                    XDG_SURFACE_GET_POPUP_OPCODE,
                    &gp,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();

        assert_eq!(state.xdg.popups.get(&40).unwrap().rect, (10, 44, 180, 90));

        let mut buf = [0u8; 128];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!(ev.object_id, 40);
        assert_eq!(ev.opcode, xdg::XDG_POPUP_CONFIGURE_EVENT);
        assert_eq!(i32::from_ne_bytes(ev.payload[0..4].try_into().unwrap()), 10);
        assert_eq!(i32::from_ne_bytes(ev.payload[4..8].try_into().unwrap()), 44);
        assert_eq!(i32::from_ne_bytes(ev.payload[8..12].try_into().unwrap()), 180);
        assert_eq!(i32::from_ne_bytes(ev.payload[12..16].try_into().unwrap()), 90);
    }

    #[test]
    fn dmabuf_create_params_and_create_immed_registers_buffer() {
        let (server_sock, _client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let (pipe_r, pipe_w) = UnixStream::pair().expect("fd pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        state.objects.insert(50, ObjectKind::LinuxDmabuf);

        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    50,
                    ZWP_LINUX_DMABUF_V1_CREATE_PARAMS_OPCODE,
                    &51u32.to_ne_bytes(),
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(state.objects.get(&51), Some(&ObjectKind::DmabufParams));

        state.push_fds(vec![pipe_w.into()]);
        let mut add_p = Vec::new();
        add_p.extend_from_slice(&0u32.to_ne_bytes()); // plane_idx
        add_p.extend_from_slice(&0i32.to_ne_bytes()); // offset
        add_p.extend_from_slice(&1024i32.to_ne_bytes()); // stride
        add_p.extend_from_slice(&0u32.to_ne_bytes()); // mod_hi
        add_p.extend_from_slice(&0u32.to_ne_bytes()); // mod_lo
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    51,
                    ZWP_LINUX_BUFFER_PARAMS_V1_ADD_OPCODE,
                    &add_p,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        drop(pipe_r);

        let mut immed = Vec::new();
        immed.extend_from_slice(&52u32.to_ne_bytes()); // buffer_id
        immed.extend_from_slice(&256i32.to_ne_bytes()); // width
        immed.extend_from_slice(&128i32.to_ne_bytes()); // height
        immed.extend_from_slice(&0x3432_5258u32.to_ne_bytes()); // XRGB8888
        immed.extend_from_slice(&0u32.to_ne_bytes()); // flags
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    51,
                    ZWP_LINUX_BUFFER_PARAMS_V1_CREATE_IMMED_OPCODE,
                    &immed,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();

        assert_eq!(state.objects.get(&52), Some(&ObjectKind::DmabufBuffer));
        let buf = state.dmabuf_buffers.get(&52).unwrap();
        assert_eq!((buf.width, buf.height, buf.planes[0].stride), (256, 128, 1024));
    }

    #[test]
    fn xdg_toplevel_fullscreen_limits_and_interactive_drag() {
        let (server_sock, _client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        wm.set_screen_size(1280, 720);

        state.objects.insert(20, ObjectKind::Surface);
        state.surfaces.create_surface(20);
        state.objects.insert(21, ObjectKind::XdgSurface);
        state.xdg.register_xdg_surface(21, 20);
        state.objects.insert(22, ObjectKind::XdgToplevel);
        state.xdg.attach_toplevel(21, 22);
        let win_id = wm.create_window(1, 20, 21, 22);

        // set_min_size(300, 200) y set_max_size(800, 600)
        let mut min_p = Vec::new();
        min_p.extend_from_slice(&300i32.to_ne_bytes());
        min_p.extend_from_slice(&200i32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    22,
                    XDG_TOPLEVEL_SET_MIN_SIZE_OPCODE,
                    &min_p,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        let mut max_p = Vec::new();
        max_p.extend_from_slice(&800i32.to_ne_bytes());
        max_p.extend_from_slice(&600i32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    22,
                    XDG_TOPLEVEL_SET_MAX_SIZE_OPCODE,
                    &max_p,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        wm.apply_action(crate::wm::WmAction::Resize {
            id: win_id,
            width: 1000,
            height: 150,
        });
        assert_eq!((wm.windows[0].width, wm.windows[0].height), (800, 200));

        // interactive move (opcode 5)
        let mut move_p = Vec::new();
        move_p.extend_from_slice(&1u32.to_ne_bytes()); // seat
        move_p.extend_from_slice(&99u32.to_ne_bytes()); // serial
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    22,
                    XDG_TOPLEVEL_MOVE_OPCODE,
                    &move_p,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(wm.take_interactive_drag(), Some((win_id, None)));

        // set_fullscreen (opcode 11) -> hit_test cubre toda la pantalla sin taskbar
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    22,
                    XDG_TOPLEVEL_SET_FULLSCREEN_OPCODE,
                    &0u32.to_ne_bytes(),
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(wm.windows[0].state, WindowState::Fullscreen);
        assert_eq!(
            wm.hit_test(10, 710, 1280, 720),
            Some(crate::wm::HitTarget::ClientArea {
                id: win_id,
                surface_x: 10,
                surface_y: 710,
            })
        );
        let cfgs = wm.drain_configures();
        assert_eq!(cfgs.len(), 1);
        assert_eq!((cfgs[0].3, cfgs[0].4, cfgs[0].5, cfgs[0].6), (1280, 720, false, true));

        // unset_fullscreen (opcode 12) y set_minimized (opcode 13)
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    22,
                    XDG_TOPLEVEL_UNSET_FULLSCREEN_OPCODE,
                    &[],
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(wm.windows[0].state, WindowState::Normal);
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    22,
                    XDG_TOPLEVEL_SET_MINIMIZED_OPCODE,
                    &[],
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(wm.windows[0].state, WindowState::Minimized);
    }

    #[test]
    fn viewporter_and_fractional_scale_emit_preferred_scale_and_dst() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        state.objects.insert(20, ObjectKind::Surface);
        state.surfaces.create_surface(20);
        state.objects.insert(60, ObjectKind::Viewporter);
        state.objects.insert(61, ObjectKind::FractionalScaleManager);

        let mut vp_p = Vec::new();
        vp_p.extend_from_slice(&62u32.to_ne_bytes());
        vp_p.extend_from_slice(&20u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(60, 1, &vp_p)).unwrap(),
                &mut wm,
            )
            .unwrap();
        let mut dst_p = Vec::new();
        dst_p.extend_from_slice(&800i32.to_ne_bytes());
        dst_p.extend_from_slice(&600i32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(62, 2, &dst_p)).unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(
            state.surfaces.surfaces.get(&20).unwrap().viewport_dst,
            Some((800, 600))
        );

        let mut fs_p = Vec::new();
        fs_p.extend_from_slice(&63u32.to_ne_bytes());
        fs_p.extend_from_slice(&20u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(61, 1, &fs_p)).unwrap(),
                &mut wm,
            )
            .unwrap();

        let mut buf = [0u8; 64];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!((ev.object_id, ev.opcode), (63, 0));
        assert_eq!(u32::from_ne_bytes(ev.payload[0..4].try_into().unwrap()), 120);

        // wp_viewport::set_source (opcode 1, wl_fixed 24.8) + wl_surface::set_buffer_scale (opcode 8)
        let mut src_p = Vec::new();
        for v in [10i32 * 256, 20 * 256, 100 * 256, 50 * 256] {
            src_p.extend_from_slice(&v.to_ne_bytes());
        }
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(62, 1, &src_p)).unwrap(),
                &mut wm,
            )
            .unwrap();
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(20, 8, &2i32.to_ne_bytes()))
                    .unwrap(),
                &mut wm,
            )
            .unwrap();
        let surf = state.surfaces.surfaces.get(&20).unwrap();
        assert_eq!(surf.buffer_scale, 2);
        assert_eq!(surf.logical_size(1600, 1200), (800, 600));
        let uv = surf.source_uv(400, 200);
        assert!((uv.0 - 0.05).abs() < 1e-4 && (uv.2 - 0.55).abs() < 1e-4);

        // Escala fraccionaria 1.5x -> preferred_scale = 180
        wm.set_scale_factor(1.5);
        wm.set_screen_size(1920, 1080);
        assert_eq!((wm.screen_w, wm.screen_h), (1280, 720));
        let mut fs_p2 = Vec::new();
        fs_p2.extend_from_slice(&64u32.to_ne_bytes());
        fs_p2.extend_from_slice(&20u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(61, 1, &fs_p2)).unwrap(),
                &mut wm,
            )
            .unwrap();
        let (n2, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev2 = WaylandMessage::parse(&buf[..n2]).unwrap();
        assert_eq!((ev2.object_id, ev2.opcode), (64, 0));
        assert_eq!(u32::from_ne_bytes(ev2.payload[0..4].try_into().unwrap()), 180);
    }

    #[test]
    fn idle_notifier_and_inhibit_emit_idled_and_resumed() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        state.objects.insert(70, ObjectKind::IdleNotifier);
        state.objects.insert(71, ObjectKind::IdleInhibitManager);

        let mut p = Vec::new();
        p.extend_from_slice(&72u32.to_ne_bytes()); // notification id
        p.extend_from_slice(&5000u32.to_ne_bytes()); // timeout ms
        p.extend_from_slice(&1u32.to_ne_bytes()); // seat
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(70, 1, &p)).unwrap(),
                &mut wm,
            )
            .unwrap();

        // Inhibido -> no emite idled aunque pase el tiempo
        state.update_idle_notifications(&server_sock, 6000, true).unwrap();
        assert!(!state.idle_notifications.get(&72).unwrap().1);

        // Sin inhibición -> emite idled (opcode 0)
        state.update_idle_notifications(&server_sock, 6000, false).unwrap();
        assert!(state.idle_notifications.get(&72).unwrap().1);
        let mut buf = [0u8; 64];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!((ev.object_id, ev.opcode), (72, 0));

        // Actividad -> emite resumed (opcode 1)
        state.update_idle_notifications(&server_sock, 0, false).unwrap();
        assert!(!state.idle_notifications.get(&72).unwrap().1);
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!((ev.object_id, ev.opcode), (72, 1));
    }

    #[test]
    fn cursor_shape_and_session_lock_lifecycle() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        wm.set_screen_size(1280, 720);
        state.objects.insert(80, ObjectKind::CursorShapeManager);
        state.objects.insert(81, ObjectKind::SessionLockManager);
        state.objects.insert(20, ObjectKind::Surface);
        state.surfaces.create_surface(20);

        // wp_cursor_shape_manager_v1::get_pointer -> set_shape
        let mut gp = Vec::new();
        gp.extend_from_slice(&82u32.to_ne_bytes());
        gp.extend_from_slice(&10u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(80, 1, &gp)).unwrap(),
                &mut wm,
            )
            .unwrap();
        let mut ss = Vec::new();
        ss.extend_from_slice(&1u32.to_ne_bytes());
        ss.extend_from_slice(&9u32.to_ne_bytes()); // pointer/text shape
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(82, 1, &ss)).unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(state.cursor_shape, Some(9));

        // ext_session_lock_manager_v1::lock -> emits locked (0)
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(81, 1, &83u32.to_ne_bytes()))
                    .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert!(wm.session_locked);
        assert_eq!(wm.hit_test(100, 100, 1280, 720), None);
        let mut buf = [0u8; 128];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!((ev.object_id, ev.opcode), (83, 0));

        // get_lock_surface -> emits configure(serial, 1280, 720)
        let mut gls = Vec::new();
        gls.extend_from_slice(&84u32.to_ne_bytes());
        gls.extend_from_slice(&20u32.to_ne_bytes());
        gls.extend_from_slice(&5u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(83, 1, &gls)).unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(wm.lock_surface, Some((1, 20)));
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let cfg = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!((cfg.object_id, cfg.opcode), (84, 0));
        assert_eq!(u32::from_ne_bytes(cfg.payload[4..8].try_into().unwrap()), 1280);
        assert_eq!(u32::from_ne_bytes(cfg.payload[8..12].try_into().unwrap()), 720);

        // unlock_and_destroy -> desbloquea sesión
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(83, 2, &[])).unwrap(),
                &mut wm,
            )
            .unwrap();
        assert!(!wm.session_locked);
        assert_eq!(wm.lock_surface, None);
    }

    #[test]
    fn screencopy_and_show_window_menu() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        wm.set_screen_size(800, 600);
        state.objects.insert(90, ObjectKind::ScreencopyManager);
        state.screencopy_versions.insert(90, 3);
        state.objects.insert(20, ObjectKind::Surface);
        state.surfaces.create_surface(20);
        state.objects.insert(21, ObjectKind::XdgSurface);
        state.xdg.register_xdg_surface(21, 20);
        state.objects.insert(22, ObjectKind::XdgToplevel);
        state.xdg.attach_toplevel(21, 22);
        let win_id = wm.create_window(1, 20, 21, 22);

        // capture_output(frame=91, overlay_cursor=0, output=1)
        let mut cap = Vec::new();
        cap.extend_from_slice(&91u32.to_ne_bytes());
        cap.extend_from_slice(&0i32.to_ne_bytes());
        cap.extend_from_slice(&1u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(90, 0, &cap)).unwrap(),
                &mut wm,
            )
            .unwrap();
        let mut buf = [0u8; 128];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev1 = WaylandMessage::parse(&buf[..n]).unwrap();
        assert_eq!((ev1.object_id, ev1.opcode), (91, 0));
        assert_eq!(u32::from_ne_bytes(ev1.payload[4..8].try_into().unwrap()), 800);
        assert_eq!(u32::from_ne_bytes(ev1.payload[8..12].try_into().unwrap()), 600);
        let ev2 = WaylandMessage::parse(&buf[ev1.size..n]).unwrap();
        assert_eq!((ev2.object_id, ev2.opcode), (91, 6)); // buffer_done

        // copy(buffer=99)
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(91, 0, &99u32.to_ne_bytes()))
                    .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(state.pending_screencopy.len(), 1);
        assert_eq!(state.pending_screencopy[0].1, 99);

        // show_window_menu(seat=1, serial=10, x=20, y=30)
        let mut sm = Vec::new();
        sm.extend_from_slice(&1u32.to_ne_bytes());
        sm.extend_from_slice(&10u32.to_ne_bytes());
        sm.extend_from_slice(&20i32.to_ne_bytes());
        sm.extend_from_slice(&30i32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    22,
                    XDG_TOPLEVEL_SHOW_WINDOW_MENU_OPCODE,
                    &sm,
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert!(wm.window_menu.is_some());
        assert_eq!(wm.window_menu.unwrap().0, win_id);
    }

    #[test]
    fn multi_output_registry_bind_and_maximize() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        wm.set_outputs(vec![
            crate::wm::OutputInfo {
                id: 0,
                name: "DP-1".to_string(),
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
                refresh_mhz: 60_000,
                scale: 1,
                active_workspace: 0,
            },
            crate::wm::OutputInfo {
                id: 1,
                name: "HDMI-A-1".to_string(),
                x: 1280,
                y: 0,
                width: 1920,
                height: 1080,
                refresh_mhz: 60_000,
                scale: 1,
                active_workspace: 0,
            },
        ]);
        assert_eq!((wm.screen_w, wm.screen_h), (3200, 1080));

        // get_registry(2)
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(
                    WL_DISPLAY_ID,
                    WL_DISPLAY_GET_REGISTRY_OPCODE,
                    &2u32.to_ne_bytes(),
                ))
                .unwrap(),
                &mut wm,
            )
            .unwrap();
        state.objects.insert(2, ObjectKind::Registry);

        let mut buf = [0u8; 2048];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let mut off = 0;
        let mut output_globals = Vec::new();
        while off < n {
            let ev = WaylandMessage::parse(&buf[off..n]).unwrap();
            off += ev.size;
            if ev.object_id == 2 && ev.opcode == 0 {
                let gname = u32::from_ne_bytes(ev.payload[0..4].try_into().unwrap());
                if let Some((iface, _)) = decode_wl_string(&ev.payload[4..])
                    && iface == "wl_output"
                {
                    output_globals.push(gname);
                }
            }
        }
        assert_eq!(output_globals, vec![5, 101]);

        // Bind second output (name=101, new_id=55)
        let mut bind_p = Vec::new();
        bind_p.extend_from_slice(&101u32.to_ne_bytes());
        bind_p.extend_from_slice(&encode_wl_string("wl_output"));
        bind_p.extend_from_slice(&4u32.to_ne_bytes());
        bind_p.extend_from_slice(&55u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(2, WL_REGISTRY_BIND_OPCODE, &bind_p))
                    .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert_eq!(state.output_map.get(&55), Some(&1));

        // Window placed on second monitor maximizes to second monitor's bounds
        state.objects.insert(20, ObjectKind::Surface);
        state.surfaces.create_surface(20);
        state.objects.insert(21, ObjectKind::XdgSurface);
        state.xdg.register_xdg_surface(21, 20);
        state.objects.insert(22, ObjectKind::XdgToplevel);
        state.xdg.attach_toplevel(21, 22);
        let win_id = wm.create_window(1, 20, 21, 22);
        wm.windows.iter_mut().find(|w| w.id == win_id).unwrap().x = 1400;
        wm.set_state_by_toplevel(1, 22, WindowState::Maximized);
        let w = wm.windows.iter().find(|w| w.id == win_id).unwrap();
        assert!(w.x >= 1280);
        let cfgs = wm.drain_configures();
        assert!(!cfgs.is_empty());
        assert!(cfgs[0].3 <= 1920 && cfgs[0].3 > 1280);
    }

    #[test]
    fn text_input_and_tearing_control() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        let mut state = ClientState::new(1);
        let mut wm = WindowManager::default();
        state.objects.insert(20, ObjectKind::Surface);
        state.surfaces.create_surface(20);
        state.objects.insert(21, ObjectKind::XdgSurface);
        state.xdg.register_xdg_surface(21, 20);
        state.objects.insert(22, ObjectKind::XdgToplevel);
        state.xdg.attach_toplevel(21, 22);
        let _ = wm.create_window(1, 20, 21, 22);

        // TextInputManager(100) -> get_text_input(101, seat=1)
        state.objects.insert(100, ObjectKind::TextInputManager);
        let mut ti_p = Vec::new();
        ti_p.extend_from_slice(&101u32.to_ne_bytes());
        ti_p.extend_from_slice(&1u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(100, 1, &ti_p)).unwrap(),
                &mut wm,
            )
            .unwrap();
        // enable() + set_cursor_rectangle(10, 20, 2, 16) + commit()
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(101, 1, &[])).unwrap(),
                &mut wm,
            )
            .unwrap();
        let mut rect_p = Vec::new();
        for v in [10i32, 20, 2, 16] {
            rect_p.extend_from_slice(&v.to_ne_bytes());
        }
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(101, 6, &rect_p)).unwrap(),
                &mut wm,
            )
            .unwrap();
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(101, 7, &[])).unwrap(),
                &mut wm,
            )
            .unwrap();

        let mut buf = [0u8; 256];
        let (n, _) = recv_msg(&client_sock, &mut buf).unwrap();
        let ev1 = WaylandMessage::parse(&buf[..n]).unwrap();
        let ev2 = WaylandMessage::parse(&buf[ev1.size..n]).unwrap();
        assert_eq!((ev1.object_id, ev1.opcode), (101, 0)); // enter(surface=20)
        assert_eq!((ev2.object_id, ev2.opcode), (101, 5)); // done(serial=1)

        // TearingControlManager(110) -> get_tearing_control(111, surface=20) -> set_presentation_hint(1)
        state.objects.insert(110, ObjectKind::TearingControlManager);
        let mut tc_p = Vec::new();
        tc_p.extend_from_slice(&111u32.to_ne_bytes());
        tc_p.extend_from_slice(&20u32.to_ne_bytes());
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(110, 1, &tc_p)).unwrap(),
                &mut wm,
            )
            .unwrap();
        state
            .handle_message(
                &server_sock,
                &WaylandMessage::parse(&WaylandMessage::serialize(111, 0, &1u32.to_ne_bytes()))
                    .unwrap(),
                &mut wm,
            )
            .unwrap();
        assert!(state.surfaces.surfaces.get(&20).unwrap().async_tearing);
    }
}
