//! Métricas de layout compartidas entre el gestor de ventanas, el panel y el renderizador.
//!
//! Centraliza las dimensiones de bordes SSD, barra de título, barra de tareas y botones
//! para garantizar que `hit_test` y `render_frame`/`render_taskbar` nunca diverjan.

pub const WORKSPACE_COUNT: usize = 4;

pub const TASKBAR_HEIGHT: i32 = 28;
pub const BORDER_WIDTH: i32 = 3;
pub const TITLEBAR_HEIGHT: i32 = 22;

pub const START_BTN_X: i32 = 4;
pub const START_BTN_W: i32 = 54;
pub const TASKBAR_BTN_Y_OFF: i32 = 4;
pub const TASKBAR_BTN_H: i32 = 20;
pub const TASKBAR_ITEM_W: i32 = 96;
pub const TASKBAR_ITEM_GAP: i32 = 4;

pub const WS_BTN_W: i32 = 18;
pub const WS_BTN_GAP: i32 = 2;
pub const SYS_MON_W: i32 = 82;
pub const NET_MON_W: i32 = 62;
pub const CLOCK_MIN_W: i32 = 46;

pub const MENU_X: i32 = 4;
pub const MENU_W: i32 = 136;
pub const MENU_H: i32 = 96;

pub const WIN_BTN_SIZE: i32 = 16;
pub const WIN_BTN_Y_OFF: i32 = 3;
pub const WIN_BTN_GAP: i32 = 2;

/// Ancho total del selector de workspaces (`N` botones + `N-1` separaciones).
pub const fn workspace_switcher_width(ws_count: usize) -> i32 {
    if ws_count == 0 {
        return 0;
    }
    (ws_count as i32) * WS_BTN_W + (ws_count as i32 - 1) * WS_BTN_GAP
}

/// Posición X inicial del selector de workspaces a la izquierda del reloj.
pub const fn workspace_switcher_x(screen_w: i32, clock_w: i32, ws_count: usize) -> i32 {
    let clock_x = screen_w - clock_w - 4;
    clock_x - 6 - workspace_switcher_width(ws_count)
}

/// Posición X inicial de la lista de ventanas en la barra de tareas.
pub const fn taskbar_items_start_x() -> i32 {
    START_BTN_X + START_BTN_W + 6
}

/// Geometría `(wx, wy, cw, ch)` de una ventana maximizada descontando bordes, título y taskbar.
#[allow(dead_code)]
pub const fn maximized_window_rect(screen_w: i32, screen_h: i32) -> (i32, i32, i32, i32) {
    maximized_window_rect_for(screen_w, screen_h, true)
}

/// Geometría `(wx, wy, cw, ch)` de una ventana maximizada según use decoraciones SSD o CSD.
pub const fn maximized_window_rect_for(
    screen_w: i32,
    screen_h: i32,
    has_ssd: bool,
) -> (i32, i32, i32, i32) {
    if has_ssd {
        (
            0,
            0,
            screen_w - BORDER_WIDTH * 2,
            screen_h - TASKBAR_HEIGHT - TITLEBAR_HEIGHT - BORDER_WIDTH * 2,
        )
    } else {
        (0, 0, screen_w, screen_h - TASKBAR_HEIGHT)
    }
}

/// Posiciones `(min_x, max_x, close_x, btn_y)` de los botones de ventana en la barra de título.
pub const fn titlebar_buttons_x(tb_x: i32, tb_y: i32, cw: i32) -> (i32, i32, i32, i32) {
    let btn_y = tb_y + WIN_BTN_Y_OFF;
    let close_x = tb_x + cw - WIN_BTN_SIZE - 3;
    let max_x = close_x - WIN_BTN_SIZE - WIN_BTN_GAP;
    let min_x = max_x - WIN_BTN_SIZE - WIN_BTN_GAP;
    (min_x, max_x, close_x, btn_y)
}
