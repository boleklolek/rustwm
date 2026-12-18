//! Barra de tareas inferior con estética clásica biselada (100% original).
//!
//! Muestra botón de inicio, lista de ventanas activas/minimizadas y reloj.

use crate::backend::ppm::{Framebuffer, draw_text_5x7};
use crate::wm::{WORKSPACE_COUNT, WindowManager};

pub const TASKBAR_HEIGHT: i32 = 28;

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
    let start_w = 54;
    fb.fill_rect(4, y + 4, start_w, 20, 0xFFC8_C8C8);
    fb.draw_bevel_rect(4, y + 4, start_w, 20, !wm.menu_open);
    draw_text_5x7(fb, 14, y + 11, "Menu", 0xFF10_1010);

    if wm.menu_open {
        let menu_w = 136;
        let menu_h = 74;
        let menu_x = 4;
        let menu_y = y - menu_h;
        fb.fill_rect(menu_x, menu_y, menu_w, menu_h, 0xFFC8_C8C8);
        fb.draw_bevel_rect(menu_x, menu_y, menu_w, menu_h, true);
        for (idx, label) in ["Terminal", "Minimizar", "Cerrar"].iter().enumerate() {
            let iy = menu_y + 8 + (idx as i32) * 22;
            draw_text_5x7(fb, menu_x + 12, iy, label, 0xFF10_1010);
        }
    }

    // Caja de reloj a la derecha
    let clock_w = (clock_text.len() as i32 * 6 + 12).max(46);
    let clock_x = w - clock_w - 4;
    fb.fill_rect(clock_x, y + 4, clock_w, 20, 0xFFB0_B0B0);
    fb.draw_bevel_rect(clock_x, y + 4, clock_w, 20, false);
    draw_text_5x7(fb, clock_x + 6, y + 11, clock_text, 0xFF10_1010);

    // Selector de workspaces (1..4) a la izquierda del reloj
    let ws_total_w = (WORKSPACE_COUNT as i32) * 18 + (WORKSPACE_COUNT as i32 - 1) * 2;
    let ws_x0 = clock_x - 6 - ws_total_w;
    for ws in 0..WORKSPACE_COUNT {
        let bx = ws_x0 + (ws as i32) * 20;
        let active = wm.active_workspace == ws;
        let bg = if active { 0xFFD8_D8D8 } else { 0xFFB8_B8B8 };
        fb.fill_rect(bx, y + 4, 18, 20, bg);
        fb.draw_bevel_rect(bx, y + 4, 18, 20, !active);
        let label = (ws + 1).to_string();
        draw_text_5x7(fb, bx + 6, y + 11, &label, 0xFF10_1010);
    }

    // Lista de ventanas del workspace activo entre el botón Menu y los workspaces
    let mut item_x = 4 + start_w + 6;
    let max_x = ws_x0 - 6;
    let item_w = 96;

    for win in &wm.windows {
        if win.workspace != wm.active_workspace {
            continue;
        }
        if item_x + item_w > max_x {
            break;
        }
        let focused = wm.focused_window == Some(win.id);
        let bg = if focused { 0xFFD8_D8D8 } else { 0xFFB8_B8B8 };

        fb.fill_rect(item_x, y + 4, item_w, 20, bg);
        fb.draw_bevel_rect(item_x, y + 4, item_w, 20, !focused);

        let label: String = win.title.chars().take(13).collect();
        draw_text_5x7(fb, item_x + 6, y + 11, &label, 0xFF10_1010);

        item_x += item_w + 4;
    }
}
