//! Ventana de Configuración en Rust puro (estética clásica biselada) compartiendo geometría entre render y clics.

use crate::backend::ppm::{Framebuffer, draw_text_5x7};
use crate::config::{RustWmConfig, THEME_PRESETS};
use crate::wm::WindowManager;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingsAction {
    None,
    ApplyPreset(usize),
    SetRenderMode(&'static str),
    SetScale(f32),
    CycleTerminal,
    CycleBrowser,
    ReloadConfig,
    SaveConfig,
    Close,
}

struct ButtonRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    label: String,
    active: bool,
    action: SettingsAction,
}

fn build_buttons(wm: &WindowManager, cfg: &RustWmConfig, rx: i32, ry: i32, rw: i32, rh: i32) -> Vec<ButtonRect> {
    let mut btns = Vec::new();

    // Botón cerrar [X] en la barra de título
    btns.push(ButtonRect {
        x: rx + rw - 20,
        y: ry + 4,
        w: 16,
        h: 14,
        label: "X".to_string(),
        active: false,
        action: SettingsAction::Close,
    });

    // Fila 1: Presets de tema (y = ry + 44)
    let preset_w = (rw - 24 - 12) / 4;
    for (idx, preset) in THEME_PRESETS.iter().enumerate() {
        let active = cfg.desktop_bg == preset.desktop_bg
            && cfg.titlebar_active == preset.titlebar_active
            && cfg.taskbar_bg == preset.taskbar_bg;
        btns.push(ButtonRect {
            x: rx + 12 + (idx as i32) * (preset_w + 4),
            y: ry + 44,
            w: preset_w,
            h: 20,
            label: preset.name.to_string(),
            active,
            action: SettingsAction::ApplyPreset(idx),
        });
    }

    // Fila 2: Renderizado (y = ry + 84)
    let modes = ["auto", "gpu", "cpu"];
    let mode_w = 56;
    for (idx, &mode) in modes.iter().enumerate() {
        btns.push(ButtonRect {
            x: rx + 100 + (idx as i32) * (mode_w + 6),
            y: ry + 84,
            w: mode_w,
            h: 20,
            label: mode.to_ascii_uppercase(),
            active: cfg.render_mode == mode,
            action: SettingsAction::SetRenderMode(mode),
        });
    }

    // Fila 3: Escala HiDPI (y = ry + 114)
    let scales = [(1.0f32, "1.0x"), (1.25, "1.25x"), (1.5, "1.5x"), (2.0, "2.0x")];
    let cur_scale = wm.scale_factor_120 as f32 / 120.0;
    let sc_w = 52;
    for (idx, &(sc, lbl)) in scales.iter().enumerate() {
        btns.push(ButtonRect {
            x: rx + 100 + (idx as i32) * (sc_w + 4),
            y: ry + 114,
            w: sc_w,
            h: 20,
            label: lbl.to_string(),
            active: (cur_scale - sc).abs() < 0.05,
            action: SettingsAction::SetScale(sc),
        });
    }

    // Fila 4: Terminal por defecto (y = ry + 144)
    btns.push(ButtonRect {
        x: rx + 100,
        y: ry + 144,
        w: rw - 112,
        h: 20,
        label: cfg.terminal.clone(),
        active: false,
        action: SettingsAction::CycleTerminal,
    });

    // Fila 5: Navegador por defecto (y = ry + 172)
    btns.push(ButtonRect {
        x: rx + 100,
        y: ry + 172,
        w: rw - 112,
        h: 20,
        label: cfg.browser.clone(),
        active: false,
        action: SettingsAction::CycleBrowser,
    });

    // Fila inferior: Recargar / Guardar / Cerrar
    let foot_y = ry + rh - 32;
    btns.push(ButtonRect {
        x: rx + 12,
        y: foot_y,
        w: 92,
        h: 22,
        label: "Recargar".to_string(),
        active: false,
        action: SettingsAction::ReloadConfig,
    });
    btns.push(ButtonRect {
        x: rx + rw - 180,
        y: foot_y,
        w: 84,
        h: 22,
        label: "Guardar".to_string(),
        active: false,
        action: SettingsAction::SaveConfig,
    });
    btns.push(ButtonRect {
        x: rx + rw - 90,
        y: foot_y,
        w: 78,
        h: 22,
        label: "Cerrar".to_string(),
        active: false,
        action: SettingsAction::Close,
    });

    btns
}

pub fn render_settings_window(
    fb: &mut Framebuffer,
    wm: &WindowManager,
    cfg: &RustWmConfig,
    gpu_active: bool,
) {
    if !wm.settings_open {
        return;
    }
    let (rx, ry, rw, rh) = wm.settings_rect(fb.height as i32);

    // Marco y fondo principal
    fb.fill_rect(rx, ry, rw, rh, 0xFFC8_C8C8);
    fb.draw_bevel_rect(rx, ry, rw, rh, true);

    // Barra de título
    fb.fill_rect(rx + 2, ry + 2, rw - 4, 20, cfg.titlebar_active);
    draw_text_5x7(fb, rx + 8, ry + 8, "Configuracion RustWM", 0xFFFF_FFFF);

    // Etiquetas
    draw_text_5x7(fb, rx + 12, ry + 30, "Tema de colores:", 0xFF10_1010);
    let render_lbl = if gpu_active {
        "Render (GPU):"
    } else {
        "Render (CPU):"
    };
    draw_text_5x7(fb, rx + 12, ry + 90, render_lbl, 0xFF10_1010);
    draw_text_5x7(fb, rx + 12, ry + 120, "Escala HiDPI:", 0xFF10_1010);
    draw_text_5x7(fb, rx + 12, ry + 150, "Terminal:", 0xFF10_1010);
    draw_text_5x7(fb, rx + 12, ry + 178, "Navegador:", 0xFF10_1010);
    draw_text_5x7(
        fb,
        rx + 12,
        ry + 200,
        "~/.config/rustwm/config.conf",
        0xFF40_4040,
    );

    for btn in build_buttons(wm, cfg, rx, ry, rw, rh) {
        let bg = if btn.active {
            0xFF1E_4E9E
        } else {
            0xFFD8_D8D8
        };
        let fg = if btn.active { 0xFFFF_FFFF } else { 0xFF10_1010 };
        fb.fill_rect(btn.x, btn.y, btn.w, btn.h, bg);
        fb.draw_bevel_rect(btn.x, btn.y, btn.w, btn.h, !btn.active);
        let max_chars = ((btn.w - 8) / 6).max(1) as usize;
        let text: String = btn.label.chars().take(max_chars).collect();
        let tx = btn.x + ((btn.w - (text.len() as i32) * 6) / 2).max(4);
        let ty = btn.y + ((btn.h - 7) / 2).max(3);
        draw_text_5x7(fb, tx, ty, &text, fg);
    }
}

pub fn handle_settings_click(
    wm: &WindowManager,
    cfg: &RustWmConfig,
    x: i32,
    y: i32,
    fb_h: i32,
) -> Option<SettingsAction> {
    if !wm.settings_open {
        return None;
    }
    let (rx, ry, rw, rh) = wm.settings_rect(fb_h);
    if x < rx || x >= rx + rw || y < ry || y >= ry + rh {
        return None;
    }
    for btn in build_buttons(wm, cfg, rx, ry, rw, rh) {
        if x >= btn.x && x < btn.x + btn.w && y >= btn.y && y < btn.y + btn.h {
            return Some(btn.action);
        }
    }
    Some(SettingsAction::None)
}
