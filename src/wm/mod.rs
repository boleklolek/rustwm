//! Gestor de ventanas apiladas (estado, foco y decoraciones SSD), 100% original.
//!
//! Diseñado para desacoplar las acciones del WM de los protocolos Wayland,
//! permitiendo que el motor JS `rustrix` dispare comandos y hooks
//! (reglas de ventanas, atajos, layouts) sin acoplarse al protocolo wire.

pub mod layout;

use crate::panel::desktop_entries::{DesktopApp, MenuCategory, load_desktop_apps};
use crate::panel::icons::IconKind;
use crate::script_bridge::WmEvent;
pub use layout::WORKSPACE_COUNT;
use layout::{
    BORDER_WIDTH, CLOCK_MIN_W, MENU_H, MENU_W, MENU_X, START_BTN_W, START_BTN_X, SYS_MON_W,
    TASKBAR_BTN_H, TASKBAR_BTN_Y_OFF, TASKBAR_HEIGHT, TASKBAR_ITEM_GAP, TASKBAR_ITEM_W,
    TITLEBAR_HEIGHT, WIN_BTN_SIZE, WS_BTN_GAP, WS_BTN_W, maximized_window_rect,
    taskbar_items_start_x, titlebar_buttons_x, workspace_switcher_width, workspace_switcher_x,
};

pub const RESIZE_TOP: u8 = 1;
pub const RESIZE_BOTTOM: u8 = 2;
pub const RESIZE_LEFT: u8 = 4;
pub const RESIZE_RIGHT: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapSide {
    Left,
    Right,
}

/// Descriptor lógico/físico de una salida de vídeo (`wl_output`).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct OutputInfo {
    pub id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
    pub scale: i32,
    pub active_workspace: usize,
}

impl Default for OutputInfo {
    fn default() -> Self {
        Self {
            id: 0,
            name: "HEADLESS-1".to_string(),
            x: 0,
            y: 0,
            width: 1024,
            height: 768,
            refresh_mhz: 60_000,
            scale: 1,
            active_workspace: 0,
        }
    }
}

/// Estado de visualización de una ventana gestionada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    Normal,
    Maximized,
    Minimized,
    Fullscreen,
}

/// Ventana registrada en el compositor (respaldada por `wl_surface` + `xdg_toplevel`).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct Window {
    pub id: u32,
    pub client_id: u64,
    pub surface_id: u32,
    pub xdg_surface_id: u32,
    pub toplevel_id: u32,
    pub title: String,
    pub app_id: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub buffer_id: Option<u32>,
    pub state: WindowState,
    pub workspace: usize,
    pub committed: bool,
    pub min_width: u32,
    pub min_height: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub x11_window: Option<u32>,
}

/// Acciones de alto nivel sobre el WM (invocables por UI o scripts `rustrix`).
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WmAction {
    Focus(u32),
    Minimize(u32),
    Maximize(u32),
    Restore(u32),
    Move { id: u32, x: i32, y: i32 },
    Resize { id: u32, width: u32, height: u32 },
    SwitchWorkspace(usize),
    MoveWindowToWorkspace { id: u32, workspace: usize },
    Spawn(String),
    ExitSession,
}

/// Efecto devuelto al procesar un clic en la UI del compositor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickEffect {
    None,
    Redraw,
    ExitSession,
    CloseWindow {
        client_id: u64,
        toplevel_id: u32,
    },
    ConfigureWindow {
        client_id: u64,
        xdg_surface_id: u32,
        toplevel_id: u32,
        width: i32,
        height: i32,
        maximized: bool,
    },
    LaunchApp(String),
}

pub const MENU_PAGE_SIZE: usize = 10;
pub const MENU_ITEM_H: i32 = 22;
pub const MENU_LEFT_W: i32 = 176;
pub const MENU_RIGHT_W: i32 = 230;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuHover {
    Left(usize),
    Right(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuEntry {
    pub label: String,
    pub icon: IconKind,
    pub icon_name: Option<String>,
    pub has_submenu: bool,
    pub active: bool,
    pub action: MenuAction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    SelectCategory(MenuCategory),
    Launch {
        exec: String,
        terminal: bool,
        working_dir: Option<String>,
    },
    MinimizeAll,
    NextPage,
    Exit,
}

/// Gestor de ventanas apiladas (orden bottom-to-top en `windows`).
#[derive(Debug)]
pub struct WindowManager {
    pub windows: Vec<Window>,
    pub focused_window: Option<u32>,
    pub active_workspace: usize,
    pub menu_open: bool,
    pub menu_apps: Vec<DesktopApp>,
    pub menu_category: Option<MenuCategory>,
    pub menu_page: usize,
    pub menu_hover: Option<MenuHover>,
    pub window_menu: Option<(u32, i32, i32)>,
    pub pending_events: Vec<WmEvent>,
    pub pending_spawns: Vec<String>,
    pub pending_configures: Vec<(u64, u32, u32, i32, i32, bool, bool)>,
    pub pending_interactive_drag: Option<(u32, Option<u8>)>,
    pub exit_requested: bool,
    pub session_locked: bool,
    pub lock_surface: Option<(u64, u32)>,
    pub screen_w: i32,
    pub screen_h: i32,
    pub phys_w: i32,
    pub phys_h: i32,
    pub scale_factor_120: u32,
    pub outputs: Vec<OutputInfo>,
    pub active_output: usize,
    next_window_id: u32,
}

impl Default for WindowManager {
    fn default() -> Self {
        Self {
            windows: Vec::new(),
            focused_window: None,
            active_workspace: 0,
            menu_open: false,
            menu_apps: Vec::new(),
            menu_category: None,
            menu_page: 0,
            menu_hover: None,
            window_menu: None,
            pending_events: Vec::new(),
            pending_spawns: Vec::new(),
            pending_configures: Vec::new(),
            pending_interactive_drag: None,
            exit_requested: false,
            session_locked: false,
            lock_surface: None,
            screen_w: 1024,
            screen_h: 768,
            phys_w: 1024,
            phys_h: 768,
            scale_factor_120: 120,
            outputs: vec![OutputInfo::default()],
            active_output: 0,
            next_window_id: 1,
        }
    }
}

impl WindowManager {
    pub fn load_menu_apps(&mut self) {
        self.menu_apps = load_desktop_apps();
        self.menu_category = None;
        self.menu_page = 0;
        self.menu_hover = None;
    }

    pub fn toggle_menu(&mut self) {
        self.menu_open = !self.menu_open;
        if self.menu_open {
            self.menu_category = None;
            self.menu_page = 0;
            self.menu_hover = None;
        }
    }

    fn apps_in_category(&self, cat: MenuCategory) -> Vec<&DesktopApp> {
        self.menu_apps
            .iter()
            .filter(|app| app.category == cat)
            .collect()
    }

    pub fn menu_entries(&self) -> Vec<MenuEntry> {
        if self.menu_apps.is_empty() {
            return vec![
                MenuEntry {
                    label: String::from("Terminal"),
                    icon: IconKind::Terminal,
                    icon_name: None,
                    has_submenu: false,
                    active: false,
                    action: MenuAction::Launch {
                        exec: String::from("terminal"),
                        terminal: false,
                        working_dir: None,
                    },
                },
                MenuEntry {
                    label: String::from("Navegador"),
                    icon: IconKind::Browser,
                    icon_name: None,
                    has_submenu: false,
                    active: false,
                    action: MenuAction::Launch {
                        exec: String::from("browser"),
                        terminal: false,
                        working_dir: None,
                    },
                },
                MenuEntry {
                    label: String::from("Minimizar"),
                    icon: IconKind::Minimize,
                    icon_name: None,
                    has_submenu: false,
                    active: false,
                    action: MenuAction::MinimizeAll,
                },
                MenuEntry {
                    label: String::from("Cerrar"),
                    icon: IconKind::Exit,
                    icon_name: None,
                    has_submenu: false,
                    active: false,
                    action: MenuAction::Exit,
                },
            ];
        }

        let mut out = Vec::new();
        for cat in MenuCategory::ALL {
            if self.menu_apps.iter().any(|app| app.category == cat) {
                out.push(MenuEntry {
                    label: String::from(cat.label()),
                    icon: IconKind::from_category(cat),
                    icon_name: None,
                    has_submenu: true,
                    active: self.menu_category == Some(cat),
                    action: MenuAction::SelectCategory(cat),
                });
            }
        }
        out.push(MenuEntry {
            label: String::from("Terminal"),
            icon: IconKind::Terminal,
            icon_name: None,
            has_submenu: false,
            active: false,
            action: MenuAction::Launch {
                exec: String::from("terminal"),
                terminal: false,
                working_dir: None,
            },
        });
        out.push(MenuEntry {
            label: String::from("Minimizar"),
            icon: IconKind::Minimize,
            icon_name: None,
            has_submenu: false,
            active: false,
            action: MenuAction::MinimizeAll,
        });
        out.push(MenuEntry {
            label: String::from("Salir"),
            icon: IconKind::Exit,
            icon_name: None,
            has_submenu: false,
            active: false,
            action: MenuAction::Exit,
        });
        out
    }

    pub fn menu_subentries(&self) -> Vec<MenuEntry> {
        let Some(cat) = self.menu_category else {
            return Vec::new();
        };
        let cat_apps = self.apps_in_category(cat);
        if cat_apps.is_empty() {
            return Vec::new();
        }
        let total_pages = cat_apps.len().div_ceil(MENU_PAGE_SIZE).max(1);
        let page = self.menu_page % total_pages;
        let start = page * MENU_PAGE_SIZE;
        let end = (start + MENU_PAGE_SIZE).min(cat_apps.len());
        let mut out: Vec<MenuEntry> = cat_apps[start..end]
            .iter()
            .map(|app| MenuEntry {
                label: app.name.chars().take(28).collect(),
                icon: IconKind::for_app(&app.name, app.icon.as_deref(), app.category),
                icon_name: app.icon.clone(),
                has_submenu: false,
                active: false,
                action: MenuAction::Launch {
                    exec: app.exec.clone(),
                    terminal: app.terminal,
                    working_dir: app.working_dir.clone(),
                },
            })
            .collect();
        if total_pages > 1 {
            out.push(MenuEntry {
                label: format!("Pag {}/{} >", page + 1, total_pages),
                icon: IconKind::NextPage,
                icon_name: None,
                has_submenu: false,
                active: false,
                action: MenuAction::NextPage,
            });
        }
        out
    }

    pub fn menu_left_rect(&self, fb_h: i32) -> (i32, i32, i32, i32) {
        if self.menu_apps.is_empty() {
            return (MENU_X, fb_h - TASKBAR_HEIGHT - MENU_H, MENU_W, MENU_H);
        }
        let count = self.menu_entries().len() as i32;
        let h = (count * MENU_ITEM_H + 8).max(48);
        (MENU_X, (fb_h - TASKBAR_HEIGHT - h).max(0), MENU_LEFT_W, h)
    }

    pub fn menu_right_rect(&self, fb_h: i32) -> Option<(i32, i32, i32, i32)> {
        let sub = self.menu_subentries();
        if sub.is_empty() {
            return None;
        }
        let (lx, _ly, lw, _lh) = self.menu_left_rect(fb_h);
        let count = sub.len() as i32;
        let h = (count * MENU_ITEM_H + 8).max(48);
        let rx = lx + lw;
        let ry = (fb_h - TASKBAR_HEIGHT - h).max(0);
        Some((rx, ry, MENU_RIGHT_W, h))
    }

    pub fn menu_rect(&self, fb_h: i32) -> (i32, i32, i32, i32) {
        let (lx, ly, lw, lh) = self.menu_left_rect(fb_h);
        if let Some((rx, ry, rw, rh)) = self.menu_right_rect(fb_h) {
            let top = ly.min(ry);
            let bottom = (ly + lh).max(ry + rh);
            let right = rx + rw;
            (lx, top, right - lx, bottom - top)
        } else {
            (lx, ly, lw, lh)
        }
    }

    pub fn handle_pointer_motion(&mut self, x: i32, y: i32, _screen_w: i32, screen_h: i32) -> bool {
        if !self.menu_open {
            return false;
        }
        let prev_hover = self.menu_hover;
        let prev_cat = self.menu_category;

        let (lx, ly, lw, lh) = self.menu_left_rect(screen_h);
        if x >= lx && x < lx + lw && y >= ly && y < ly + lh {
            let row_h = if self.menu_apps.is_empty() { 24 } else { MENU_ITEM_H };
            let entries = self.menu_entries();
            if !entries.is_empty() {
                let idx = ((y - ly - 4).max(0) / row_h).min(entries.len() as i32 - 1) as usize;
                self.menu_hover = Some(MenuHover::Left(idx));
                if let Some(entry) = entries.get(idx)
                    && let MenuAction::SelectCategory(cat) = entry.action
                    && self.menu_category != Some(cat)
                {
                    self.menu_category = Some(cat);
                    self.menu_page = 0;
                }
            }
        } else if let Some((rx, ry, rw, rh)) = self.menu_right_rect(screen_h)
            && x >= rx
            && x < rx + rw
            && y >= ry
            && y < ry + rh
        {
            let sub = self.menu_subentries();
            if !sub.is_empty() {
                let idx = ((y - ry - 4).max(0) / MENU_ITEM_H).min(sub.len() as i32 - 1) as usize;
                self.menu_hover = Some(MenuHover::Right(idx));
            }
        } else {
            self.menu_hover = None;
        }

        self.menu_hover != prev_hover || self.menu_category != prev_cat
    }

    pub fn handle_menu_scroll(&mut self, x: i32, y: i32, screen_h: i32, value: i32) -> bool {
        if !self.menu_open || value == 0 {
            return false;
        }
        let Some(cat) = self.menu_category else {
            return false;
        };
        let in_right = self
            .menu_right_rect(screen_h)
            .is_some_and(|(rx, ry, rw, rh)| x >= rx && x < rx + rw && y >= ry && y < ry + rh);
        let (lx, ly, lw, lh) = self.menu_left_rect(screen_h);
        let in_left = x >= lx && x < lx + lw && y >= ly && y < ly + lh;
        if !in_right && !in_left {
            return false;
        }

        let count = self.apps_in_category(cat).len();
        let total_pages = count.div_ceil(MENU_PAGE_SIZE).max(1);
        if total_pages <= 1 {
            return false;
        }
        if value > 0 {
            self.menu_page = (self.menu_page + 1) % total_pages;
        } else {
            self.menu_page = (self.menu_page + total_pages - 1) % total_pages;
        }
        true
    }

    pub fn focused_window_ref(&self) -> Option<&Window> {
        let fid = self.focused_window?;
        self.windows.iter().find(|w| w.id == fid)
    }

    pub fn set_screen_size(&mut self, width: i32, height: i32) {
        self.phys_w = width.max(320);
        self.phys_h = height.max(240);
        if self.outputs.len() <= 1 {
            if let Some(first) = self.outputs.first_mut() {
                first.width = self.phys_w;
                first.height = self.phys_h;
            }
        }
        self.recompute_logical_size();
    }

    /// Configura múltiples monitores/salidas y recalcula el área total del escritorio.
    pub fn set_outputs(&mut self, outputs: Vec<OutputInfo>) {
        if outputs.is_empty() {
            return;
        }
        let max_x = outputs
            .iter()
            .map(|o| o.x + o.width.max(320))
            .max()
            .unwrap_or(1024);
        let max_y = outputs
            .iter()
            .map(|o| o.y + o.height.max(240))
            .max()
            .unwrap_or(768);
        self.outputs = outputs;
        self.active_output = self.active_output.min(self.outputs.len() - 1);
        self.phys_w = max_x.max(320);
        self.phys_h = max_y.max(240);
        self.recompute_logical_size();
    }

    /// Devuelve el índice de la salida que contiene las coordenadas lógicas `(lx, ly)`.
    pub fn output_at(&self, lx: i32, ly: i32) -> usize {
        let px = self.scale_to_phys(lx);
        let py = self.scale_to_phys(ly);
        self.outputs
            .iter()
            .position(|o| px >= o.x && px < o.x + o.width && py >= o.y && py < o.y + o.height)
            .unwrap_or(0)
    }

    /// Rectángulo lógico `(x, y, w, h)` de la salida donde se encuentra el punto `(lx, ly)`.
    pub fn output_logical_rect_at(&self, lx: i32, ly: i32) -> (i32, i32, i32, i32) {
        let idx = self.output_at(lx, ly);
        if let Some(o) = self.outputs.get(idx) {
            let s = self.scale_factor_120.max(120) as i32;
            let x = (o.x * 120) / s;
            let y = (o.y * 120) / s;
            let w = ((o.width * 120 + s / 2) / s).max(320);
            let h = ((o.height * 120 + s / 2) / s).max(240);
            (x, y, w, h)
        } else {
            (0, 0, self.screen_w, self.screen_h)
        }
    }

    pub fn set_scale_factor(&mut self, scale: f32) {
        let clamped = scale.clamp(1.0, 4.0);
        self.scale_factor_120 = (clamped * 120.0).round().max(120.0) as u32;
        self.recompute_logical_size();
    }

    fn recompute_logical_size(&mut self) {
        let s = self.scale_factor_120.max(120) as i32;
        self.screen_w = ((self.phys_w * 120 + s / 2) / s).max(320);
        self.screen_h = ((self.phys_h * 120 + s / 2) / s).max(240);
    }

    pub fn scale_to_phys(&self, logical: i32) -> i32 {
        (logical * self.scale_factor_120.max(120) as i32 + 60) / 120
    }
    pub fn drain_events(&mut self) -> Vec<WmEvent> {
        std::mem::take(&mut self.pending_events)
    }

    pub fn drain_spawns(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_spawns)
    }

    pub fn drain_configures(&mut self) -> Vec<(u64, u32, u32, i32, i32, bool, bool)> {
        std::mem::take(&mut self.pending_configures)
    }

    /// Registra una ventana X11 (XWayland) respaldada por un `wl_surface`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_x11_window(
        &mut self,
        client_id: u64,
        surface_id: u32,
        xwin: u32,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> u32 {
        if let Some(existing) = self.windows.iter_mut().find(|w| w.x11_window == Some(xwin)) {
            existing.surface_id = surface_id;
            return existing.id;
        }
        let id = self.next_window_id;
        self.next_window_id += 1;
        let cascade = ((id - 1) % 8) as i32 * 28;
        let wx = if x > 0 { x } else { 40 + cascade };
        let wy = if y > 0 { y } else { 40 + cascade };
        let title = format!("X11:{xwin:#x}");
        let window = Window {
            id,
            client_id,
            surface_id,
            xdg_surface_id: 0,
            toplevel_id: 0,
            title: title.clone(),
            app_id: String::from("xwayland"),
            x: wx,
            y: wy,
            width: width.max(160),
            height: height.max(100),
            buffer_id: None,
            state: WindowState::Normal,
            workspace: self.active_workspace,
            committed: true,
            min_width: 80,
            min_height: 60,
            max_width: 0,
            max_height: 0,
            x11_window: Some(xwin),
        };
        self.windows.push(window);
        self.focused_window = Some(id);
        self.pending_events.push(WmEvent::WindowCreated {
            id,
            title,
            app_id: String::from("xwayland"),
        });
        id
    }

    pub fn set_x11_title(&mut self, xwin: u32, title: String) -> bool {
        if let Some(win) = self.windows.iter_mut().find(|w| w.x11_window == Some(xwin)) {
            win.title = title;
            true
        } else {
            false
        }
    }

    pub fn remove_x11_window(&mut self, xwin: u32) -> bool {
        let before = self.windows.len();
        self.windows.retain(|w| w.x11_window != Some(xwin));
        let removed = self.windows.len() != before;
        if removed && self.focused_window.is_some_and(|fid| !self.windows.iter().any(|w| w.id == fid)) {
            self.focused_window = self.windows.last().map(|w| w.id);
        }
        removed
    }

    pub fn take_interactive_drag(&mut self) -> Option<(u32, Option<u8>)> {
        self.pending_interactive_drag.take()
    }

    /// Ajusta la ventana enfocada a la mitad izquierda o derecha del área de trabajo.
    pub fn snap_focused_window(&mut self, side: SnapSide) {
        let Some(fid) = self.focused_window else {
            return;
        };
        let Some((cx, cy)) = self
            .windows
            .iter()
            .find(|w| w.id == fid)
            .map(|w| (w.x + w.width as i32 / 2, w.y + w.height as i32 / 2))
        else {
            return;
        };
        let (ox, oy, ow, oh) = self.output_logical_rect_at(cx, cy);
        let (mx, my, mw, mh) = maximized_window_rect(ow, oh);
        let half_w = ((mw - BORDER_WIDTH * 2) / 2).max(160);
        let target_x = match side {
            SnapSide::Left => ox + mx,
            SnapSide::Right => ox + mx + mw - half_w,
        };
        if let Some(win) = self.windows.iter_mut().find(|w| w.id == fid) {
            win.state = WindowState::Normal;
            win.x = target_x;
            win.y = oy + my;
            win.width = half_w as u32;
            win.height = mh as u32;
            self.pending_configures.push((
                win.client_id,
                win.xdg_surface_id,
                win.toplevel_id,
                half_w,
                mh,
                false,
                false,
            ));
        }
    }

    /// Alterna maximizado en la ventana enfocada y encola el `configure`.
    pub fn toggle_maximize_focused(&mut self) {
        let Some(fid) = self.focused_window else {
            return;
        };
        if let Some(win) = self.windows.iter().find(|w| w.id == fid) {
            let next = if win.state == WindowState::Maximized {
                WindowState::Normal
            } else {
                WindowState::Maximized
            };
            let (cid, tid) = (win.client_id, win.toplevel_id);
            self.set_state_by_toplevel(cid, tid, next);
        }
    }

    /// Alterna pantalla completa en la ventana enfocada y encola el `configure`.
    pub fn toggle_fullscreen_focused(&mut self) {
        let Some(fid) = self.focused_window else {
            return;
        };
        if let Some(win) = self.windows.iter().find(|w| w.id == fid) {
            let next = if win.state == WindowState::Fullscreen {
                WindowState::Normal
            } else {
                WindowState::Fullscreen
            };
            let (cid, tid) = (win.client_id, win.toplevel_id);
            self.set_state_by_toplevel(cid, tid, next);
        }
    }

    /// Crea y enfoca una nueva ventana colocándola en cascada estilo stacking WM.
    pub fn create_window(
        &mut self,
        client_id: u64,
        surface_id: u32,
        xdg_surface_id: u32,
        toplevel_id: u32,
    ) -> u32 {
        let id = self.next_window_id;
        self.next_window_id += 1;

        let cascade = ((id - 1) % 8) as i32 * 28;
        let window = Window {
            id,
            client_id,
            surface_id,
            xdg_surface_id,
            toplevel_id,
            title: String::from("Sin título"),
            app_id: String::new(),
            x: 40 + cascade,
            y: 40 + cascade,
            width: 640,
            height: 480,
            buffer_id: None,
            state: WindowState::Normal,
            workspace: self.active_workspace,
            committed: false,
            min_width: 160,
            min_height: 100,
            max_width: 0,
            max_height: 0,
            x11_window: None,
        };

        self.windows.push(window);
        self.focused_window = Some(id);
        self.pending_events.push(WmEvent::WindowCreated {
            id,
            title: String::from("Sin título"),
            app_id: String::new(),
        });
        self.pending_events
            .push(WmEvent::WindowFocused { id: Some(id) });
        id
    }

    pub fn switch_workspace(&mut self, ws: usize) {
        let ws = ws.min(WORKSPACE_COUNT - 1);
        if self.active_workspace == ws {
            self.menu_open = false;
            return;
        }
        self.active_workspace = ws;
        self.menu_open = false;
        self.focused_window = self
            .windows
            .iter()
            .rev()
            .find(|w| w.workspace == ws && w.state != WindowState::Minimized)
            .map(|w| w.id);
        self.pending_events.push(WmEvent::WindowFocused {
            id: self.focused_window,
        });
    }

    /// Cicla el foco entre las ventanas visibles del workspace activo (`Alt+Tab`).
    pub fn cycle_focus(&mut self) {
        let next_id = self
            .windows
            .iter()
            .find(|w| {
                w.workspace == self.active_workspace
                    && w.state != WindowState::Minimized
                    && Some(w.id) != self.focused_window
            })
            .map(|w| w.id);
        if let Some(id) = next_id {
            self.apply_action(WmAction::Focus(id));
            self.pending_events
                .push(WmEvent::WindowFocused { id: Some(id) });
        }
    }

    pub fn remove_by_toplevel(&mut self, client_id: u64, toplevel_id: u32) {
        if let Some(pos) = self
            .windows
            .iter()
            .position(|w| w.client_id == client_id && w.toplevel_id == toplevel_id)
        {
            let removed_id = self.windows.remove(pos).id;
            self.pending_events
                .push(WmEvent::WindowClosed { id: removed_id });
            if self.focused_window == Some(removed_id) {
                self.focused_window = self
                    .windows
                    .iter()
                    .rev()
                    .find(|w| {
                        w.workspace == self.active_workspace && w.state != WindowState::Minimized
                    })
                    .map(|w| w.id);
                self.pending_events.push(WmEvent::WindowFocused {
                    id: self.focused_window,
                });
            }
        }
    }

    /// Elimina todas las ventanas pertenecientes a un cliente desconectado.
    pub fn remove_client(&mut self, client_id: u64) -> bool {
        if self.lock_surface.is_some_and(|(cid, _)| cid == client_id) {
            self.lock_surface = None;
        }
        let mut removed = Vec::new();
        self.windows.retain(|w| {
            if w.client_id == client_id {
                removed.push(w.id);
                false
            } else {
                true
            }
        });
        if !removed.is_empty() {
            for id in removed {
                self.pending_events.push(WmEvent::WindowClosed { id });
            }
            if let Some(fid) = self.focused_window
                && !self.windows.iter().any(|w| w.id == fid)
            {
                self.focused_window = self
                    .windows
                    .iter()
                    .rev()
                    .find(|w| w.state != WindowState::Minimized)
                    .map(|w| w.id);
                self.pending_events.push(WmEvent::WindowFocused {
                    id: self.focused_window,
                });
            }
            true
        } else {
            false
        }
    }

    pub fn set_title(&mut self, client_id: u64, toplevel_id: u32, title: String) {
        if let Some(win) = self
            .windows
            .iter_mut()
            .find(|w| w.client_id == client_id && w.toplevel_id == toplevel_id)
        {
            win.title = title.clone();
            self.pending_events.push(WmEvent::WindowTitleChanged {
                id: win.id,
                title,
            });
        }
    }

    pub fn set_app_id(&mut self, client_id: u64, toplevel_id: u32, app_id: String) {
        if let Some(win) = self
            .windows
            .iter_mut()
            .find(|w| w.client_id == client_id && w.toplevel_id == toplevel_id)
        {
            win.app_id = app_id;
        }
    }

    pub fn set_state_by_toplevel(&mut self, client_id: u64, toplevel_id: u32, state: WindowState) {
        let target_rect = self
            .windows
            .iter()
            .find(|w| w.client_id == client_id && w.toplevel_id == toplevel_id)
            .map(|w| {
                self.output_logical_rect_at(w.x + w.width as i32 / 2, w.y + w.height as i32 / 2)
            })
            .unwrap_or((0, 0, self.screen_w, self.screen_h));
        let (ox, oy, ow, oh) = target_rect;
        if let Some(win) = self
            .windows
            .iter_mut()
            .find(|w| w.client_id == client_id && w.toplevel_id == toplevel_id)
        {
            win.state = state;
            let (cw, ch, maximized, fullscreen) = match state {
                WindowState::Fullscreen => {
                    win.x = ox;
                    win.y = oy;
                    (ow, oh, false, true)
                }
                WindowState::Maximized => {
                    let (mx, my, w, h) = maximized_window_rect(ow, oh);
                    win.x = ox + mx;
                    win.y = oy + my;
                    (w, h, true, false)
                }
                WindowState::Normal => (win.width as i32, win.height as i32, false, false),
                WindowState::Minimized => return,
            };
            self.pending_configures.push((
                win.client_id,
                win.xdg_surface_id,
                win.toplevel_id,
                cw,
                ch,
                maximized,
                fullscreen,
            ));
        }
    }

    pub fn set_size_limits_by_toplevel(
        &mut self,
        client_id: u64,
        toplevel_id: u32,
        min_w: i32,
        min_h: i32,
        max_w: i32,
        max_h: i32,
    ) {
        if let Some(win) = self
            .windows
            .iter_mut()
            .find(|w| w.client_id == client_id && w.toplevel_id == toplevel_id)
        {
            if min_w >= 0 {
                win.min_width = (min_w as u32).max(160);
            }
            if min_h >= 0 {
                win.min_height = (min_h as u32).max(100);
            }
            if max_w >= 0 {
                win.max_width = max_w as u32;
            }
            if max_h >= 0 {
                win.max_height = max_h as u32;
            }
        }
    }

    pub fn request_interactive_drag_by_toplevel(
        &mut self,
        client_id: u64,
        toplevel_id: u32,
        edges: Option<u8>,
    ) {
        if let Some(win) = self
            .windows
            .iter()
            .find(|w| w.client_id == client_id && w.toplevel_id == toplevel_id)
            && win.state == WindowState::Normal
        {
            self.pending_interactive_drag = Some((win.id, edges));
        }
    }

    pub fn open_window_menu_by_toplevel(
        &mut self,
        client_id: u64,
        toplevel_id: u32,
        rel_x: i32,
        rel_y: i32,
    ) {
        if let Some(win) = self
            .windows
            .iter()
            .find(|w| w.client_id == client_id && w.toplevel_id == toplevel_id)
        {
            let sx = (win.x + BORDER_WIDTH + rel_x).clamp(0, (self.screen_w - 110).max(0));
            let sy = (win.y + BORDER_WIDTH + TITLEBAR_HEIGHT + rel_y)
                .clamp(0, (self.screen_h - TASKBAR_HEIGHT - 72).max(0));
            self.window_menu = Some((win.id, sx, sy));
        }
    }

    pub fn attach_buffer(&mut self, client_id: u64, surface_id: u32, buffer_id: Option<u32>) {
        if let Some(win) = self
            .windows
            .iter_mut()
            .find(|w| w.client_id == client_id && w.surface_id == surface_id)
        {
            win.buffer_id = buffer_id;
        }
    }

    pub fn commit_surface(
        &mut self,
        client_id: u64,
        surface_id: u32,
        width: Option<u32>,
        height: Option<u32>,
    ) {
        let screen_w = self.screen_w;
        let screen_h = self.screen_h;
        if let Some(win) = self
            .windows
            .iter_mut()
            .find(|w| w.client_id == client_id && w.surface_id == surface_id)
        {
            let size_changed = width.is_some_and(|w| w != win.width)
                || height.is_some_and(|h| h != win.height);
            if let Some(w) = width {
                win.width = w;
            }
            if let Some(h) = height {
                win.height = h;
            }
            if (!win.committed || size_changed) && win.state == WindowState::Normal {
                let fw = win.width as i32 + 6;
                let fh = win.height as i32 + 28;
                if win.x + fw > screen_w {
                    win.x = (screen_w - fw).max(0);
                }
                if win.y + fh > screen_h - 28 {
                    win.y = (screen_h - 28 - fh).max(0);
                }
            }
            win.committed = true;
        }
    }

    /// Aplica una acción de alto nivel (por ejemplo desde el panel o desde `rustrix`).
    pub fn apply_action(&mut self, action: WmAction) {
        match action {
            WmAction::Focus(id) => {
                if let Some(pos) = self.windows.iter().position(|w| w.id == id) {
                    let mut win = self.windows.remove(pos);
                    if win.state == WindowState::Minimized {
                        win.state = WindowState::Normal;
                    }
                    self.windows.push(win);
                    self.focused_window = Some(id);
                }
            }
            WmAction::Minimize(id) => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                    win.state = WindowState::Minimized;
                }
                if self.focused_window == Some(id) {
                    self.focused_window = self
                        .windows
                        .iter()
                        .rev()
                        .find(|w| w.state != WindowState::Minimized)
                        .map(|w| w.id);
                }
            }
            WmAction::Maximize(id) => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                    win.state = WindowState::Maximized;
                }
            }
            WmAction::Restore(id) => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                    win.state = WindowState::Normal;
                }
            }
            WmAction::Move { id, x, y } => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                    win.x = x;
                    win.y = y;
                }
            }
            WmAction::Resize { id, width, height } => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                    let mut w = width.max(win.min_width);
                    let mut h = height.max(win.min_height);
                    if win.max_width > 0 {
                        w = w.min(win.max_width.max(win.min_width));
                    }
                    if win.max_height > 0 {
                        h = h.min(win.max_height.max(win.min_height));
                    }
                    win.width = w;
                    win.height = h;
                }
            }
            WmAction::SwitchWorkspace(ws) => {
                self.switch_workspace(ws);
            }
            WmAction::MoveWindowToWorkspace { id, workspace } => {
                let ws = workspace.min(WORKSPACE_COUNT - 1);
                if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                    win.workspace = ws;
                }
                if self.focused_window == Some(id) && ws != self.active_workspace {
                    self.focused_window = self
                        .windows
                        .iter()
                        .rev()
                        .find(|w| {
                            w.workspace == self.active_workspace
                                && w.state != WindowState::Minimized
                        })
                        .map(|w| w.id);
                }
            }
            WmAction::Spawn(cmd) => {
                self.pending_spawns.push(cmd);
            }
            WmAction::ExitSession => {
                self.exit_requested = true;
            }
        }
    }

    /// Determina qué elemento de ventana o barra inferior está bajo `(x, y)`.
    pub fn hit_test(&self, x: i32, y: i32, screen_w: i32, screen_h: i32) -> Option<HitTarget> {
        if self.session_locked {
            return None;
        }
        if let Some((win_id, mx, my)) = self.window_menu
            && x >= mx
            && x < mx + 110
            && y >= my
            && y < my + 72
        {
            let idx = ((y - my) / 24).clamp(0, 2) as usize;
            return Some(HitTarget::WindowMenuItem(win_id, idx));
        }
        if self.menu_open {
            if let Some((rx, ry, rw, rh)) = self.menu_right_rect(screen_h)
                && x >= rx
                && x < rx + rw
                && y >= ry
                && y < ry + rh
            {
                let max_idx = self.menu_subentries().len().saturating_sub(1);
                let idx = ((y - ry - 4).max(0) / MENU_ITEM_H).min(max_idx as i32) as usize;
                return Some(HitTarget::MenuSubItem(idx));
            }
            let (mx, menu_y, mw, mh) = self.menu_left_rect(screen_h);
            if x >= mx && x < mx + mw && y >= menu_y && y < menu_y + mh {
                let row_h = if self.menu_apps.is_empty() { 24 } else { MENU_ITEM_H };
                let max_idx = self.menu_entries().len().saturating_sub(1);
                let idx = ((y - menu_y - 4).max(0) / row_h).min(max_idx as i32) as usize;
                return Some(HitTarget::MenuItem(idx));
            }
        }

        // Ventanas en pantalla completa cubren toda la pantalla (incluida la taskbar).
        for win in self.windows.iter().rev() {
            if win.workspace == self.active_workspace && win.state == WindowState::Fullscreen {
                if x >= 0 && x < screen_w && y >= 0 && y < screen_h {
                    return Some(HitTarget::ClientArea {
                        id: win.id,
                        surface_x: x,
                        surface_y: y,
                    });
                }
                break;
            }
        }

        if y >= screen_h - TASKBAR_HEIGHT {
            let btn_top = screen_h - TASKBAR_HEIGHT + TASKBAR_BTN_Y_OFF;
            let btn_bot = btn_top + TASKBAR_BTN_H;
            if x >= START_BTN_X && x < START_BTN_X + START_BTN_W && y >= btn_top && y < btn_bot {
                return Some(HitTarget::MenuButton);
            }
            // Selector de workspaces a la izquierda del reloj
            let ws_total_w = workspace_switcher_width(WORKSPACE_COUNT);
            let ws_x0 = workspace_switcher_x(screen_w, CLOCK_MIN_W, WORKSPACE_COUNT);
            let ws_step = WS_BTN_W + WS_BTN_GAP;
            if y >= btn_top && y < btn_bot && x >= ws_x0 && x < ws_x0 + ws_total_w {
                let rel = x - ws_x0;
                if rel % ws_step < WS_BTN_W {
                    let ws = (rel / ws_step) as usize;
                    if ws < WORKSPACE_COUNT {
                        return Some(HitTarget::WorkspaceButton(ws));
                    }
                }
                return None;
            }
            let mut item_x = taskbar_items_start_x();
            let max_x = ws_x0 - SYS_MON_W - 10;
            for win in &self.windows {
                if win.workspace != self.active_workspace {
                    continue;
                }
                if item_x + TASKBAR_ITEM_W > max_x {
                    break;
                }
                if x >= item_x && x < item_x + TASKBAR_ITEM_W && y >= btn_top && y < btn_bot {
                    return Some(HitTarget::TaskbarWindow(win.id));
                }
                item_x += TASKBAR_ITEM_W + TASKBAR_ITEM_GAP;
            }
            return None;
        }

        for win in self.windows.iter().rev() {
            if win.workspace != self.active_workspace || win.state == WindowState::Minimized {
                continue;
            }
            let (wx, wy, cw, ch) = if win.state == WindowState::Maximized {
                maximized_window_rect(screen_w, screen_h)
            } else {
                (win.x, win.y, win.width as i32, win.height as i32)
            };

            let fw = cw + BORDER_WIDTH * 2;
            let fh = ch + TITLEBAR_HEIGHT + BORDER_WIDTH * 2;
            if x < wx || x >= wx + fw || y < wy || y >= wy + fh {
                continue;
            }

            // Detección de bordes/esquinas para redimensionar ventanas normales
            if win.state == WindowState::Normal {
                const GRAB: i32 = 5;
                let mut edges = 0u8;
                if x < wx + GRAB {
                    edges |= RESIZE_LEFT;
                } else if x >= wx + fw - GRAB {
                    edges |= RESIZE_RIGHT;
                }
                if y < wy + BORDER_WIDTH {
                    edges |= RESIZE_TOP;
                } else if y >= wy + fh - GRAB {
                    edges |= RESIZE_BOTTOM;
                }
                if edges != 0 {
                    return Some(HitTarget::ResizeBorder { id: win.id, edges });
                }
            }

            let tb_x = wx + BORDER_WIDTH;
            let tb_y = wy + BORDER_WIDTH;
            if y >= tb_y && y < tb_y + TITLEBAR_HEIGHT {
                let (min_x, max_x, close_x, btn_y) = titlebar_buttons_x(tb_x, tb_y, cw);

                if y >= btn_y && y < btn_y + WIN_BTN_SIZE {
                    if x >= close_x && x < close_x + WIN_BTN_SIZE {
                        return Some(HitTarget::CloseButton(win.id));
                    }
                    if x >= max_x && x < max_x + WIN_BTN_SIZE {
                        return Some(HitTarget::MaximizeButton(win.id));
                    }
                    if x >= min_x && x < min_x + WIN_BTN_SIZE {
                        return Some(HitTarget::MinimizeButton(win.id));
                    }
                }
                return Some(HitTarget::Titlebar(win.id));
            }

            let client_x = wx + BORDER_WIDTH;
            let client_y = wy + BORDER_WIDTH + TITLEBAR_HEIGHT;
            return Some(HitTarget::ClientArea {
                id: win.id,
                surface_x: x - client_x,
                surface_y: y - client_y,
            });
        }

        None
    }

    fn execute_menu_action(&mut self, action: MenuAction) -> ClickEffect {
        match action {
            MenuAction::SelectCategory(cat) => {
                if self.menu_category == Some(cat) {
                    self.menu_category = None;
                } else {
                    self.menu_category = Some(cat);
                }
                self.menu_page = 0;
                ClickEffect::Redraw
            }
            MenuAction::NextPage => {
                if let Some(cat) = self.menu_category {
                    let count = self.apps_in_category(cat).len();
                    let total_pages = count.div_ceil(MENU_PAGE_SIZE).max(1);
                    self.menu_page = (self.menu_page + 1) % total_pages;
                }
                ClickEffect::Redraw
            }
            MenuAction::Launch {
                exec,
                terminal,
                working_dir,
            } => {
                self.menu_open = false;
                self.menu_hover = None;
                let base = if terminal {
                    format!("__TERM__:{exec}")
                } else {
                    exec
                };
                let cmd = if let Some(dir) = working_dir {
                    format!("__CWD__:{dir}\n{base}")
                } else {
                    base
                };
                ClickEffect::LaunchApp(cmd)
            }
            MenuAction::MinimizeAll => {
                self.menu_open = false;
                self.menu_hover = None;
                for win in &mut self.windows {
                    win.state = WindowState::Minimized;
                }
                self.focused_window = None;
                ClickEffect::Redraw
            }
            MenuAction::Exit => {
                self.menu_open = false;
                self.menu_hover = None;
                self.exit_requested = true;
                ClickEffect::ExitSession
            }
        }
    }

    /// Procesa un clic izquierdo en `(x, y)` y devuelve el efecto a ejecutar.
    pub fn handle_left_click(&mut self, x: i32, y: i32, screen_w: i32, screen_h: i32) -> ClickEffect {
        let Some(target) = self.hit_test(x, y, screen_w, screen_h) else {
            if self.menu_open || self.window_menu.is_some() {
                self.menu_open = false;
                self.window_menu = None;
                return ClickEffect::Redraw;
            }
            return ClickEffect::None;
        };

        match target {
            HitTarget::WindowMenuItem(id, idx) => {
                self.window_menu = None;
                match idx {
                    0 => {
                        self.apply_action(WmAction::Minimize(id));
                        ClickEffect::Redraw
                    }
                    1 => {
                        if let Some(win) = self.windows.iter().find(|w| w.id == id).cloned() {
                            let maximizing = win.state != WindowState::Maximized;
                            if maximizing {
                                self.apply_action(WmAction::Maximize(id));
                                return ClickEffect::ConfigureWindow {
                                    client_id: win.client_id,
                                    xdg_surface_id: win.xdg_surface_id,
                                    toplevel_id: win.toplevel_id,
                                    width: screen_w - 6,
                                    height: screen_h - 28 - 22 - 6,
                                    maximized: true,
                                };
                            }
                            self.apply_action(WmAction::Restore(id));
                            return ClickEffect::ConfigureWindow {
                                client_id: win.client_id,
                                xdg_surface_id: win.xdg_surface_id,
                                toplevel_id: win.toplevel_id,
                                width: 640,
                                height: 480,
                                maximized: false,
                            };
                        }
                        ClickEffect::Redraw
                    }
                    2 => {
                        if let Some(win) = self.windows.iter().find(|w| w.id == id) {
                            return ClickEffect::CloseWindow {
                                client_id: win.client_id,
                                toplevel_id: win.toplevel_id,
                            };
                        }
                        ClickEffect::Redraw
                    }
                    _ => ClickEffect::Redraw,
                }
            }
            HitTarget::MenuButton => {
                self.toggle_menu();
                ClickEffect::Redraw
            }
            HitTarget::WorkspaceButton(ws) => {
                self.switch_workspace(ws);
                ClickEffect::Redraw
            }
            HitTarget::MenuItem(idx) => {
                let entries = self.menu_entries();
                let Some(entry) = entries.get(idx).cloned() else {
                    self.menu_open = false;
                    return ClickEffect::Redraw;
                };
                self.execute_menu_action(entry.action)
            }
            HitTarget::MenuSubItem(idx) => {
                let sub = self.menu_subentries();
                let Some(entry) = sub.get(idx).cloned() else {
                    self.menu_open = false;
                    return ClickEffect::Redraw;
                };
                self.execute_menu_action(entry.action)
            }
            HitTarget::TaskbarWindow(id) => {
                if self.focused_window == Some(id) {
                    self.apply_action(WmAction::Minimize(id));
                } else {
                    self.apply_action(WmAction::Focus(id));
                }
                ClickEffect::Redraw
            }
            HitTarget::MinimizeButton(id) => {
                self.apply_action(WmAction::Minimize(id));
                ClickEffect::Redraw
            }
            HitTarget::MaximizeButton(id) => {
                if let Some(win) = self.windows.iter().find(|w| w.id == id).cloned() {
                    let maximizing = win.state != WindowState::Maximized;
                    if maximizing {
                        self.apply_action(WmAction::Maximize(id));
                        return ClickEffect::ConfigureWindow {
                            client_id: win.client_id,
                            xdg_surface_id: win.xdg_surface_id,
                            toplevel_id: win.toplevel_id,
                            width: screen_w - 6,
                            height: screen_h - 28 - 22 - 6,
                            maximized: true,
                        };
                    } else {
                        self.apply_action(WmAction::Restore(id));
                        return ClickEffect::ConfigureWindow {
                            client_id: win.client_id,
                            xdg_surface_id: win.xdg_surface_id,
                            toplevel_id: win.toplevel_id,
                            width: 640,
                            height: 480,
                            maximized: false,
                        };
                    }
                }
                ClickEffect::None
            }
            HitTarget::CloseButton(id) => {
                if let Some(win) = self.windows.iter().find(|w| w.id == id).cloned() {
                    return ClickEffect::CloseWindow {
                        client_id: win.client_id,
                        toplevel_id: win.toplevel_id,
                    };
                }
                ClickEffect::None
            }
            HitTarget::Titlebar(id) | HitTarget::ClientArea { id, .. } | HitTarget::ResizeBorder { id, .. } => {
                self.apply_action(WmAction::Focus(id));
                ClickEffect::Redraw
            }
        }
    }
}

/// Resultado de hit-testing sobre ventanas y barra de tareas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    MenuButton,
    MenuItem(usize),
    MenuSubItem(usize),
    WindowMenuItem(u32, usize),
    WorkspaceButton(usize),
    TaskbarWindow(u32),
    MinimizeButton(u32),
    MaximizeButton(u32),
    CloseButton(u32),
    Titlebar(u32),
    ResizeBorder { id: u32, edges: u8 },
    ClientArea { id: u32, surface_x: i32, surface_y: i32 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacking_focus_and_minimize() {
        let mut wm = WindowManager::default();
        let w1 = wm.create_window(1, 10, 15, 20);
        let w2 = wm.create_window(2, 11, 16, 21);
        assert_eq!(wm.focused_window, Some(w2));

        wm.apply_action(WmAction::Focus(w1));
        assert_eq!(wm.focused_window, Some(w1));
        assert_eq!(wm.windows.last().unwrap().id, w1);

        wm.apply_action(WmAction::Minimize(w1));
        assert_eq!(wm.focused_window, Some(w2));
    }

    #[test]
    fn hit_test_buttons_and_taskbar() {
        let mut wm = WindowManager::default();
        let w1 = wm.create_window(1, 10, 15, 20);
        // w1: x=40, y=40, width=640, height=480 -> tb_x=43, tb_y=43, close_x=43+640-19=664
        assert_eq!(
            wm.hit_test(666, 50, 1024, 768),
            Some(HitTarget::CloseButton(w1))
        );
        assert_eq!(
            wm.hit_test(100, 50, 1024, 768),
            Some(HitTarget::Titlebar(w1))
        );
        assert_eq!(
            wm.hit_test(80, 750, 1024, 768),
            Some(HitTarget::TaskbarWindow(w1))
        );

        assert_eq!(
            wm.handle_left_click(80, 750, 1024, 768),
            ClickEffect::Redraw
        );
        assert_eq!(wm.windows[0].state, WindowState::Minimized);

        assert_eq!(
            wm.handle_left_click(666, 50, 1024, 768),
            ClickEffect::None
        );
        // Al restaurar y pulsar X, debe devolver ClickEffect::CloseWindow
        wm.apply_action(WmAction::Focus(w1));
        assert_eq!(
            wm.handle_left_click(666, 50, 1024, 768),
            ClickEffect::CloseWindow {
                client_id: 1,
                toplevel_id: 20,
            }
        );

        // Abrir menú y pulsar "Cerrar" (ítem 2) debe devolver ClickEffect::ExitSession
        assert_eq!(
            wm.handle_left_click(20, 750, 1024, 768),
            ClickEffect::Redraw
        );
        assert!(wm.menu_open);
        assert_eq!(
            wm.handle_left_click(20, 768 - 28 - 10, 1024, 768),
            ClickEffect::ExitSession
        );
        assert!(wm.exit_requested);
    }

    #[test]
    fn workspaces_isolate_windows_and_switch_focus() {
        let mut wm = WindowManager::default();
        let w1 = wm.create_window(1, 10, 15, 20);
        assert_eq!(wm.active_workspace, 0);
        assert_eq!(wm.focused_window, Some(w1));

        // Pulsar botón del workspace 2 (índice 1): ws_x0 = 1024 - 50 - 6 - 78 = 890, botón 1 en [910..928)
        assert_eq!(
            wm.hit_test(915, 750, 1024, 768),
            Some(HitTarget::WorkspaceButton(1))
        );
        assert_eq!(
            wm.handle_left_click(915, 750, 1024, 768),
            ClickEffect::Redraw
        );
        assert_eq!(wm.active_workspace, 1);
        assert_eq!(wm.focused_window, None);
        // w1 no debe ser visible en hit_test en el workspace 1
        assert_eq!(wm.hit_test(100, 50, 1024, 768), None);

        let w2 = wm.create_window(2, 11, 16, 21);
        assert_eq!(wm.windows.iter().find(|w| w.id == w2).unwrap().workspace, 1);
        assert_eq!(wm.focused_window, Some(w2));

        // Volver al workspace 0 restaura foco a w1
        wm.switch_workspace(0);
        assert_eq!(wm.focused_window, Some(w1));
    }

    #[test]
    fn hit_test_resize_borders() {
        let mut wm = WindowManager::default();
        let w1 = wm.create_window(1, 10, 15, 20);
        // w1: x=40, y=40, fw=646, fh=508 -> esquina inferior derecha en (685, 547)
        assert_eq!(
            wm.hit_test(41, 200, 1024, 768),
            Some(HitTarget::ResizeBorder {
                id: w1,
                edges: RESIZE_LEFT
            })
        );
        assert_eq!(
            wm.hit_test(684, 546, 1024, 768),
            Some(HitTarget::ResizeBorder {
                id: w1,
                edges: RESIZE_RIGHT | RESIZE_BOTTOM
            })
        );
        assert_eq!(
            wm.hit_test(200, 41, 1024, 768),
            Some(HitTarget::ResizeBorder {
                id: w1,
                edges: RESIZE_TOP
            })
        );
    }

    #[test]
    fn alt_tab_cycles_focus_in_active_workspace() {
        let mut wm = WindowManager::default();
        let w1 = wm.create_window(1, 10, 15, 20);
        let w2 = wm.create_window(2, 11, 16, 21);
        assert_eq!(wm.focused_window, Some(w2));

        wm.cycle_focus();
        assert_eq!(wm.focused_window, Some(w1));
        wm.cycle_focus();
        assert_eq!(wm.focused_window, Some(w2));
    }

    #[test]
    fn snap_and_toggle_maximize_fullscreen_queue_configures() {
        let mut wm = WindowManager::default();
        wm.set_screen_size(1280, 720);
        let _w1 = wm.create_window(1, 10, 15, 20);

        wm.snap_focused_window(SnapSide::Left);
        assert_eq!(wm.windows[0].x, 0);
        assert_eq!(wm.windows[0].y, 0);
        assert_eq!(wm.windows[0].width, 634);
        assert_eq!(wm.drain_configures().len(), 1);

        wm.snap_focused_window(SnapSide::Right);
        assert_eq!(wm.windows[0].x, 640);
        assert_eq!(wm.windows[0].width, 634);
        assert_eq!(wm.drain_configures().len(), 1);

        wm.toggle_maximize_focused();
        assert_eq!(wm.windows[0].state, WindowState::Maximized);
        assert_eq!(wm.drain_configures().len(), 1);

        wm.toggle_fullscreen_focused();
        assert_eq!(wm.windows[0].state, WindowState::Fullscreen);
        assert_eq!(wm.drain_configures().len(), 1);
    }

    #[test]
    fn menu_categories_and_submenu_launch() {
        let mut wm = WindowManager::default();
        wm.menu_apps = vec![
            DesktopApp {
                name: String::from("Firefox"),
                exec: String::from("/usr/bin/firefox"),
                icon: Some(String::from("firefox")),
                category: MenuCategory::Internet,
                terminal: false,
                working_dir: None,
            },
            DesktopApp {
                name: String::from("Htop"),
                exec: String::from("htop"),
                icon: None,
                category: MenuCategory::System,
                terminal: true,
                working_dir: None,
            },
        ];

        wm.toggle_menu();
        assert!(wm.menu_open);
        assert_eq!(wm.menu_category, None);

        let left = wm.menu_entries();
        assert_eq!(left[0].label, "Internet");
        assert!(left[0].has_submenu);
        assert_eq!(left[1].label, "Sistema");
        assert!(left[1].has_submenu);

        // Hover sobre la primera categoría ("Internet") abre su submenú
        let (lx, ly, _, _) = wm.menu_left_rect(768);
        assert!(wm.handle_pointer_motion(lx + 10, ly + 8, 1024, 768));
        assert_eq!(wm.menu_category, Some(MenuCategory::Internet));

        let right = wm.menu_subentries();
        assert_eq!(right.len(), 1);
        assert_eq!(right[0].label, "Firefox");
        assert_eq!(right[0].icon, IconKind::Browser);

        let (rx, ry, _, _) = wm.menu_right_rect(768).unwrap();
        assert_eq!(
            wm.handle_left_click(rx + 10, ry + 8, 1024, 768),
            ClickEffect::LaunchApp(String::from("/usr/bin/firefox"))
        );
        assert!(!wm.menu_open);
    }

    #[test]
    fn menu_scroll_and_working_dir() {
        let mut wm = WindowManager::default();
        wm.menu_apps = (0..12)
            .map(|i| DesktopApp {
                name: format!("App {i}"),
                exec: format!("app{i}"),
                icon: None,
                category: MenuCategory::Accessories,
                terminal: false,
                working_dir: if i == 0 {
                    Some(String::from("/tmp"))
                } else {
                    None
                },
            })
            .collect();

        wm.toggle_menu();
        wm.menu_category = Some(MenuCategory::Accessories);
        assert_eq!(wm.menu_page, 0);

        let (rx, ry, _, rh) = wm.menu_right_rect(768).unwrap();
        assert!(wm.handle_menu_scroll(rx + 10, ry + rh - 10, 768, 15));
        assert_eq!(wm.menu_page, 1);
        assert!(wm.handle_menu_scroll(rx + 10, ry + rh - 10, 768, -15));
        assert_eq!(wm.menu_page, 0);

        assert_eq!(
            wm.handle_left_click(rx + 10, ry + 8, 1024, 768),
            ClickEffect::LaunchApp(String::from("__CWD__:/tmp\napp0"))
        );
    }
}
