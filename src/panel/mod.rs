//! Barra de tareas inferior con estética clásica biselada (100% original).
//!
//! Muestra botón de inicio, lista de ventanas activas/minimizadas y reloj.

pub mod desktop_entries;
pub mod icons;
pub mod png;

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::backend::ppm::{Framebuffer, draw_text_5x7};
use crate::panel::icons::draw_app_icon_14x14;
use crate::wm::layout::{
    CLOCK_MIN_W, START_BTN_W, START_BTN_X, SYS_MON_W, TASKBAR_BTN_H, TASKBAR_BTN_Y_OFF,
    TASKBAR_HEIGHT, TASKBAR_ITEM_GAP, TASKBAR_ITEM_W, WORKSPACE_COUNT, WS_BTN_GAP, WS_BTN_W,
    taskbar_items_start_x, workspace_switcher_x,
};
use crate::wm::{MENU_ITEM_H, MenuEntry, MenuHover, WindowManager};

struct SysStatsCache {
    last_read: Instant,
    prev_total: u64,
    prev_idle: u64,
    cpu_pct: u8,
    ram_pct: u8,
}

static SYS_STATS_CACHE: OnceLock<Mutex<SysStatsCache>> = OnceLock::new();

/// Lee el porcentaje de uso de CPU (`/proc/stat`) y RAM (`/proc/meminfo`), cacheado cada 1 s.
pub fn sample_cpu_ram_percent() -> (u8, u8) {
    let cache_mutex = SYS_STATS_CACHE.get_or_init(|| {
        Mutex::new(SysStatsCache {
            last_read: Instant::now() - Duration::from_secs(2),
            prev_total: 0,
            prev_idle: 0,
            cpu_pct: 0,
            ram_pct: 0,
        })
    });
    let mut cache = cache_mutex.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if now.duration_since(cache.last_read) < Duration::from_secs(1) {
        return (cache.cpu_pct, cache.ram_pct);
    }
    cache.last_read = now;

    if let Ok(stat) = std::fs::read_to_string("/proc/stat")
        && let Some(line) = stat.lines().next()
    {
        let vals: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        if vals.len() >= 4 {
            let idle = vals[3] + vals.get(4).copied().unwrap_or(0);
            let total: u64 = vals.iter().sum();
            let dt = total.saturating_sub(cache.prev_total);
            let di = idle.saturating_sub(cache.prev_idle);
            if dt > 0 {
                cache.cpu_pct = ((dt.saturating_sub(di) * 100) / dt).min(100) as u8;
            }
            cache.prev_total = total;
            cache.prev_idle = idle;
        }
    }

    if let Ok(mem) = std::fs::read_to_string("/proc/meminfo") {
        let mut total_kb = 0u64;
        let mut avail_kb = 0u64;
        for line in mem.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kb = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            }
            if total_kb > 0 && avail_kb > 0 {
                break;
            }
        }
        if total_kb > 0 {
            cache.ram_pct = (((total_kb.saturating_sub(avail_kb)) * 100) / total_kb).min(100) as u8;
        }
    }

    (cache.cpu_pct, cache.ram_pct)
}

#[repr(C)]
struct LibcTm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    tm_gmtoff: isize,
    tm_zone: *const u8,
}

unsafe extern "C" {
    fn time(tloc: *mut isize) -> isize;
    fn localtime_r(timep: *const isize, result: *mut LibcTm) -> *mut LibcTm;
}

/// Retorna la hora local actual en formato `HH:MM` usando `localtime_r`.
pub fn current_clock_hhmm() -> String {
    let mut now: isize = 0;
    let mut tm = LibcTm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: std::ptr::null(),
    };
    // SAFETY: `now` y `tm` son variables locales válidas en el stack.
    unsafe {
        time(&mut now);
        if !localtime_r(&now, &mut tm).is_null() {
            return format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
        }
    }
    String::from("00:00")
}

/// Milisegundos restantes hasta el próximo minuto para dormir `poll` con 0% CPU.
pub fn ms_until_next_minute() -> i32 {
    let mut now: isize = 0;
    let mut tm = LibcTm {
        tm_sec: 0,
        tm_min: 0,
        tm_hour: 0,
        tm_mday: 0,
        tm_mon: 0,
        tm_year: 0,
        tm_wday: 0,
        tm_yday: 0,
        tm_isdst: 0,
        tm_gmtoff: 0,
        tm_zone: std::ptr::null(),
    };
    // SAFETY: `now` y `tm` son variables locales válidas en el stack.
    unsafe {
        time(&mut now);
        if !localtime_r(&now, &mut tm).is_null() {
            let secs = (60 - tm.tm_sec).clamp(1, 60);
            return secs * 1000;
        }
    }
    60_000
}

/// Dibuja la barra de tareas en la parte inferior del `Framebuffer`.
pub fn render_taskbar(fb: &mut Framebuffer, wm: &WindowManager, clock_text: &str, bg_color: u32) {
    let w = fb.width as i32;
    let h = fb.height as i32;
    if h < TASKBAR_HEIGHT {
        return;
    }

    let y = h - TASKBAR_HEIGHT;

    // Fondo gris biselado de la barra
    fb.fill_rect(0, y, w, TASKBAR_HEIGHT, bg_color);
    fb.fill_rect(0, y, w, 1, 0xFFF2_F2F2);

    // Botón de inicio
    fb.fill_rect(
        START_BTN_X,
        y + TASKBAR_BTN_Y_OFF,
        START_BTN_W,
        TASKBAR_BTN_H,
        0xFFC8_C8C8,
    );
    fb.draw_bevel_rect(
        START_BTN_X,
        y + TASKBAR_BTN_Y_OFF,
        START_BTN_W,
        TASKBAR_BTN_H,
        !wm.menu_open,
    );
    draw_text_5x7(fb, START_BTN_X + 10, y + 11, "Menu", 0xFF10_1010);

    if wm.menu_open {
        let (lx, ly, lw, lh) = wm.menu_left_rect(h);
        let left_entries = wm.menu_entries();
        let hover_left = match wm.menu_hover {
            Some(MenuHover::Left(i)) => Some(i),
            _ => None,
        };
        render_menu_column(fb, lx, ly, lw, lh, &left_entries, hover_left);

        if let Some((rx, ry, rw, rh)) = wm.menu_right_rect(h) {
            let right_entries = wm.menu_subentries();
            let hover_right = match wm.menu_hover {
                Some(MenuHover::Right(i)) => Some(i),
                _ => None,
            };
            render_menu_column(fb, rx, ry, rw, rh, &right_entries, hover_right);
        }
    }

    // Caja de reloj a la derecha
    let clock_w = (clock_text.len() as i32 * 6 + 12).max(CLOCK_MIN_W);
    let clock_x = w - clock_w - 4;
    fb.fill_rect(clock_x, y + TASKBAR_BTN_Y_OFF, clock_w, TASKBAR_BTN_H, 0xFFB0_B0B0);
    fb.draw_bevel_rect(clock_x, y + TASKBAR_BTN_Y_OFF, clock_w, TASKBAR_BTN_H, false);
    draw_text_5x7(fb, clock_x + 6, y + 11, clock_text, 0xFF10_1010);

    // Selector de workspaces (1..4) a la izquierda del reloj
    let ws_x0 = workspace_switcher_x(w, clock_w, WORKSPACE_COUNT);
    let ws_step = WS_BTN_W + WS_BTN_GAP;
    for ws in 0..WORKSPACE_COUNT {
        let bx = ws_x0 + (ws as i32) * ws_step;
        let active = wm.active_workspace == ws;
        let bg = if active { 0xFFD8_D8D8 } else { 0xFFB8_B8B8 };
        fb.fill_rect(bx, y + TASKBAR_BTN_Y_OFF, WS_BTN_W, TASKBAR_BTN_H, bg);
        fb.draw_bevel_rect(bx, y + TASKBAR_BTN_Y_OFF, WS_BTN_W, TASKBAR_BTN_H, !active);
        let label = (ws + 1).to_string();
        draw_text_5x7(fb, bx + 6, y + 11, &label, 0xFF10_1010);
    }

    // Monitor compacto de CPU / RAM a la izquierda del selector de workspaces
    let mon_x = ws_x0 - SYS_MON_W - 6;
    if mon_x > taskbar_items_start_x() {
        let (cpu_pct, ram_pct) = sample_cpu_ram_percent();
        fb.fill_rect(mon_x, y + TASKBAR_BTN_Y_OFF, SYS_MON_W, TASKBAR_BTN_H, 0xFFB0_B0B0);
        fb.draw_bevel_rect(mon_x, y + TASKBAR_BTN_Y_OFF, SYS_MON_W, TASKBAR_BTN_H, false);
        let mon_text = format!("C:{:>2}% R:{:>2}%", cpu_pct.min(99), ram_pct.min(99));
        draw_text_5x7(fb, mon_x + 5, y + 11, &mon_text, 0xFF10_1010);
    }

    // Lista de ventanas del workspace activo entre el botón Menu y los monitores
    let mut item_x = taskbar_items_start_x();
    let max_x = mon_x - 4;

    for win in &wm.windows {
        if win.workspace != wm.active_workspace {
            continue;
        }
        if item_x + TASKBAR_ITEM_W > max_x {
            break;
        }
        let focused = wm.focused_window == Some(win.id);
        let bg = if focused { 0xFFD8_D8D8 } else { 0xFFB8_B8B8 };

        fb.fill_rect(item_x, y + TASKBAR_BTN_Y_OFF, TASKBAR_ITEM_W, TASKBAR_BTN_H, bg);
        fb.draw_bevel_rect(
            item_x,
            y + TASKBAR_BTN_Y_OFF,
            TASKBAR_ITEM_W,
            TASKBAR_BTN_H,
            !focused,
        );

        let label: String = win.title.chars().take(13).collect();
        draw_text_5x7(fb, item_x + 6, y + 11, &label, 0xFF10_1010);

        item_x += TASKBAR_ITEM_W + TASKBAR_ITEM_GAP;
    }
}

fn render_menu_column(
    fb: &mut Framebuffer,
    mx: i32,
    my: i32,
    mw: i32,
    mh: i32,
    entries: &[MenuEntry],
    hovered_idx: Option<usize>,
) {
    fb.fill_rect(mx, my, mw, mh, 0xFFC8_C8C8);
    fb.draw_bevel_rect(mx, my, mw, mh, true);

    for (idx, entry) in entries.iter().enumerate() {
        let row_y = my + 4 + (idx as i32) * MENU_ITEM_H;
        let highlighted = hovered_idx == Some(idx) || entry.active;
        let text_color = if highlighted {
            fb.fill_rect(mx + 3, row_y, mw - 6, MENU_ITEM_H, 0xFF1E_4E9E);
            0xFFFF_FFFF
        } else {
            0xFF10_1010
        };

        draw_app_icon_14x14(fb, mx + 6, row_y + 4, entry.icon_name.as_deref(), entry.icon);
        draw_text_5x7(fb, mx + 25, row_y + 7, &entry.label, text_color);
        if entry.has_submenu {
            draw_text_5x7(fb, mx + mw - 14, row_y + 7, ">", text_color);
        }
    }
}
