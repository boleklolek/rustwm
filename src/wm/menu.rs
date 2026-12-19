//! Lógica del menú Inicio: categorías, submenús, paginación y buscador.

use crate::panel::desktop_entries::{DesktopApp, MenuCategory, load_desktop_apps};
use crate::panel::icons::IconKind;
use crate::wm::layout::{MENU_H, MENU_W, MENU_X, TASKBAR_HEIGHT};
use crate::wm::{ClickEffect, WindowManager, WindowState};

pub const MENU_PAGE_SIZE: usize = 10;
pub const MENU_ITEM_H: i32 = 22;
pub const MENU_SEARCH_H: i32 = 24;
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
    NoOp,
    OpenSettings,
    Exit,
}

impl WindowManager {
    pub fn load_menu_apps(&mut self) {
        self.menu_apps = load_desktop_apps();
        self.menu_category = None;
        self.menu_page = 0;
        self.menu_hover = None;
        self.menu_search.clear();
    }

    pub fn toggle_menu(&mut self) {
        self.menu_open = !self.menu_open;
        if self.menu_open {
            self.menu_category = None;
            self.menu_page = 0;
            self.menu_hover = None;
            self.menu_search.clear();
        }
    }

    pub(crate) fn apps_in_category(&self, cat: MenuCategory) -> Vec<&DesktopApp> {
        self.menu_apps
            .iter()
            .filter(|app| app.category == cat)
            .collect()
    }

    pub(crate) fn apps_in_category_count(&self, cat: MenuCategory) -> usize {
        self.menu_apps
            .iter()
            .filter(|app| app.category == cat)
            .count()
    }

    fn search_matching_apps(&self) -> Vec<&DesktopApp> {
        let q = self.menu_search.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let mut prefix = Vec::new();
        let mut other = Vec::new();
        for app in &self.menu_apps {
            let name_lc = app.name.to_ascii_lowercase();
            if name_lc.starts_with(&q) {
                prefix.push(app);
            } else if name_lc.contains(&q) || app.exec.to_ascii_lowercase().contains(&q) {
                other.push(app);
            }
        }
        prefix.extend(other);
        prefix
    }

    fn search_matching_apps_count(&self) -> usize {
        let q = self.menu_search.trim().to_ascii_lowercase();
        if q.is_empty() {
            return 0;
        }
        self.menu_apps
            .iter()
            .filter(|app| {
                app.name.to_ascii_lowercase().contains(&q)
                    || app.exec.to_ascii_lowercase().contains(&q)
            })
            .count()
    }

    pub(crate) fn menu_left_count(&self) -> usize {
        if self.menu_apps.is_empty() {
            return 5;
        }
        if !self.menu_search.is_empty() {
            let total = self.search_matching_apps_count();
            if total == 0 {
                return 1;
            }
            let total_pages = total.div_ceil(MENU_PAGE_SIZE).max(1);
            let page = self.menu_page % total_pages;
            let start = page * MENU_PAGE_SIZE;
            let end = (start + MENU_PAGE_SIZE).min(total);
            return (end - start) + usize::from(total_pages > 1);
        }
        let cats = MenuCategory::ALL
            .iter()
            .filter(|&&cat| self.menu_apps.iter().any(|app| app.category == cat))
            .count();
        cats + 4
    }

    pub(crate) fn menu_left_category_at(&self, idx: usize) -> Option<MenuCategory> {
        if self.menu_apps.is_empty() || !self.menu_search.is_empty() {
            return None;
        }
        let mut cur = 0usize;
        for cat in MenuCategory::ALL {
            if self.menu_apps.iter().any(|app| app.category == cat) {
                if cur == idx {
                    return Some(cat);
                }
                cur += 1;
            }
        }
        None
    }

    pub(crate) fn menu_right_count(&self) -> usize {
        if !self.menu_search.is_empty() {
            return 0;
        }
        let Some(cat) = self.menu_category else {
            return 0;
        };
        let total = self.apps_in_category_count(cat);
        if total == 0 {
            return 0;
        }
        let total_pages = total.div_ceil(MENU_PAGE_SIZE).max(1);
        let page = self.menu_page % total_pages;
        let start = page * MENU_PAGE_SIZE;
        let end = (start + MENU_PAGE_SIZE).min(total);
        (end - start) + usize::from(total_pages > 1)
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
                    label: String::from("Config"),
                    icon: IconKind::System,
                    icon_name: None,
                    has_submenu: false,
                    active: self.settings_open,
                    action: MenuAction::OpenSettings,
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

        if !self.menu_search.is_empty() {
            let matches = self.search_matching_apps();
            if matches.is_empty() {
                return vec![MenuEntry {
                    label: String::from("Sin resultados"),
                    icon: IconKind::Accessories,
                    icon_name: None,
                    has_submenu: false,
                    active: false,
                    action: MenuAction::NoOp,
                }];
            }
            let total_pages = matches.len().div_ceil(MENU_PAGE_SIZE).max(1);
            let page = self.menu_page % total_pages;
            let start = page * MENU_PAGE_SIZE;
            let end = (start + MENU_PAGE_SIZE).min(matches.len());
            let mut out: Vec<MenuEntry> = matches[start..end]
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
            return out;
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
            label: String::from("Config"),
            icon: IconKind::System,
            icon_name: None,
            has_submenu: false,
            active: self.settings_open,
            action: MenuAction::OpenSettings,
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
        if !self.menu_search.is_empty() {
            return Vec::new();
        }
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
        let count = self.menu_left_count() as i32;
        if self.menu_apps.is_empty() {
            let h = (count * 24 + 8).max(MENU_H);
            return (MENU_X, (fb_h - TASKBAR_HEIGHT - h).max(0), MENU_W, h);
        }
        let w = if self.menu_search.is_empty() {
            MENU_LEFT_W
        } else {
            MENU_RIGHT_W
        };
        let h = (count * MENU_ITEM_H + MENU_SEARCH_H + 8).max(48);
        (MENU_X, (fb_h - TASKBAR_HEIGHT - h).max(0), w, h)
    }

    pub fn menu_right_rect(&self, fb_h: i32) -> Option<(i32, i32, i32, i32)> {
        let count = self.menu_right_count() as i32;
        if count == 0 {
            return None;
        }
        let (lx, _ly, lw, _lh) = self.menu_left_rect(fb_h);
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
            let left_count = self.menu_left_count();
            let search_top = if self.menu_apps.is_empty() {
                ly + lh
            } else {
                ly + lh - MENU_SEARCH_H - 4
            };
            if y >= search_top {
                self.menu_hover = None;
            } else if left_count > 0 {
                let idx = ((y - ly - 4).max(0) / row_h).min(left_count as i32 - 1) as usize;
                self.menu_hover = Some(MenuHover::Left(idx));
                if let Some(cat) = self.menu_left_category_at(idx)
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
            let right_count = self.menu_right_count();
            if right_count > 0 {
                let idx = ((y - ry - 4).max(0) / MENU_ITEM_H).min(right_count as i32 - 1) as usize;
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
        let in_right = self
            .menu_right_rect(screen_h)
            .is_some_and(|(rx, ry, rw, rh)| x >= rx && x < rx + rw && y >= ry && y < ry + rh);
        let (lx, ly, lw, lh) = self.menu_left_rect(screen_h);
        let in_left = x >= lx && x < lx + lw && y >= ly && y < ly + lh;
        if !in_right && !in_left {
            return false;
        }

        let count = if !self.menu_search.is_empty() {
            self.search_matching_apps_count()
        } else if let Some(cat) = self.menu_category {
            self.apps_in_category_count(cat)
        } else {
            return false;
        };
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

    pub fn handle_menu_key(&mut self, keycode: u32, shift: bool) -> ClickEffect {
        if !self.menu_open {
            return ClickEffect::None;
        }
        match keycode {
            1 => {
                if !self.menu_search.is_empty() {
                    self.menu_search.clear();
                    self.menu_page = 0;
                    self.menu_hover = None;
                } else {
                    self.menu_open = false;
                    self.menu_hover = None;
                }
                ClickEffect::Redraw
            }
            14 => {
                if self.menu_search.pop().is_some() {
                    self.menu_page = 0;
                    self.menu_hover = if self.menu_search.is_empty() {
                        None
                    } else {
                        Some(MenuHover::Left(0))
                    };
                    ClickEffect::Redraw
                } else {
                    ClickEffect::None
                }
            }
            103 => {
                let count = self.menu_left_count();
                if count > 0 {
                    let next = match self.menu_hover {
                        Some(MenuHover::Left(i)) => (i + count - 1) % count,
                        _ => count - 1,
                    };
                    self.menu_hover = Some(MenuHover::Left(next));
                    if let Some(cat) = self.menu_left_category_at(next) {
                        self.menu_category = Some(cat);
                        self.menu_page = 0;
                    }
                    return ClickEffect::Redraw;
                }
                ClickEffect::None
            }
            108 => {
                let count = self.menu_left_count();
                if count > 0 {
                    let next = match self.menu_hover {
                        Some(MenuHover::Left(i)) => (i + 1) % count,
                        _ => 0,
                    };
                    self.menu_hover = Some(MenuHover::Left(next));
                    if let Some(cat) = self.menu_left_category_at(next) {
                        self.menu_category = Some(cat);
                        self.menu_page = 0;
                    }
                    return ClickEffect::Redraw;
                }
                ClickEffect::None
            }
            28 | 96 => {
                if !self.menu_search.is_empty() {
                    let idx = match self.menu_hover {
                        Some(MenuHover::Left(i)) => i,
                        _ => 0,
                    };
                    let entries = self.menu_entries();
                    if let Some(entry) = entries.get(idx).cloned() {
                        return self.execute_menu_action(entry.action);
                    }
                    return ClickEffect::None;
                }
                match self.menu_hover {
                    Some(MenuHover::Right(i)) => {
                        let sub = self.menu_subentries();
                        if let Some(entry) = sub.get(i).cloned() {
                            return self.execute_menu_action(entry.action);
                        }
                    }
                    Some(MenuHover::Left(i)) => {
                        let entries = self.menu_entries();
                        if let Some(entry) = entries.get(i).cloned() {
                            return self.execute_menu_action(entry.action);
                        }
                    }
                    None => {}
                }
                ClickEffect::None
            }
            _ => {
                if let Some(ch) = evdev_keycode_to_char(keycode, shift)
                    && self.menu_search.len() < 48
                {
                    self.menu_search.push(ch);
                    self.menu_page = 0;
                    self.menu_hover = Some(MenuHover::Left(0));
                    return ClickEffect::Redraw;
                }
                ClickEffect::None
            }
        }
    }

    pub(crate) fn execute_menu_action(&mut self, action: MenuAction) -> ClickEffect {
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
                let count = if !self.menu_search.is_empty() {
                    self.search_matching_apps_count()
                } else if let Some(cat) = self.menu_category {
                    self.apps_in_category_count(cat)
                } else {
                    0
                };
                if count > 0 {
                    let total_pages = count.div_ceil(MENU_PAGE_SIZE).max(1);
                    self.menu_page = (self.menu_page + 1) % total_pages;
                }
                ClickEffect::Redraw
            }
            MenuAction::NoOp => ClickEffect::Redraw,
            MenuAction::Launch {
                exec,
                terminal,
                working_dir,
            } => {
                self.menu_open = false;
                self.menu_hover = None;
                self.menu_search.clear();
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
            MenuAction::OpenSettings => {
                self.menu_open = false;
                self.menu_hover = None;
                self.settings_open = true;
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
}

fn evdev_keycode_to_char(keycode: u32, shift: bool) -> Option<char> {
    let ch = match keycode {
        2 => if shift { '!' } else { '1' },
        3 => if shift { '@' } else { '2' },
        4 => if shift { '#' } else { '3' },
        5 => if shift { '$' } else { '4' },
        6 => if shift { '%' } else { '5' },
        7 => if shift { '^' } else { '6' },
        8 => if shift { '&' } else { '7' },
        9 => if shift { '*' } else { '8' },
        10 => if shift { '(' } else { '9' },
        11 => if shift { ')' } else { '0' },
        12 => if shift { '_' } else { '-' },
        13 => if shift { '+' } else { '=' },
        16 => if shift { 'Q' } else { 'q' },
        17 => if shift { 'W' } else { 'w' },
        18 => if shift { 'E' } else { 'e' },
        19 => if shift { 'R' } else { 'r' },
        20 => if shift { 'T' } else { 't' },
        21 => if shift { 'Y' } else { 'y' },
        22 => if shift { 'U' } else { 'u' },
        23 => if shift { 'I' } else { 'i' },
        24 => if shift { 'O' } else { 'o' },
        25 => if shift { 'P' } else { 'p' },
        26 => if shift { '{' } else { '[' },
        27 => if shift { '}' } else { ']' },
        30 => if shift { 'A' } else { 'a' },
        31 => if shift { 'S' } else { 's' },
        32 => if shift { 'D' } else { 'd' },
        33 => if shift { 'F' } else { 'f' },
        34 => if shift { 'G' } else { 'g' },
        35 => if shift { 'H' } else { 'h' },
        36 => if shift { 'J' } else { 'j' },
        37 => if shift { 'K' } else { 'k' },
        38 => if shift { 'L' } else { 'l' },
        39 => if shift { ':' } else { ';' },
        40 => if shift { '"' } else { '\'' },
        43 => if shift { '|' } else { '\\' },
        44 => if shift { 'Z' } else { 'z' },
        45 => if shift { 'X' } else { 'x' },
        46 => if shift { 'C' } else { 'c' },
        47 => if shift { 'V' } else { 'v' },
        48 => if shift { 'B' } else { 'b' },
        49 => if shift { 'N' } else { 'n' },
        50 => if shift { 'M' } else { 'm' },
        51 => if shift { '<' } else { ',' },
        52 => if shift { '>' } else { '.' },
        53 => if shift { '?' } else { '/' },
        57 => ' ',
        _ => return None,
    };
    Some(ch)
}
