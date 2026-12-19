//! Configuración persistente de usuario en Rust puro (`~/.config/rustwm/config.conf`).

use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;

use crate::backend::ppm::ThemeConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBind {
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub key: String,
    pub action: String,
    pub arg: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RustWmConfig {
    pub desktop_bg: u32,
    pub titlebar_active: u32,
    pub taskbar_bg: u32,
    pub render_mode: String,
    pub scale: Option<f32>,
    pub terminal: String,
    pub browser: String,
    pub icon_theme: String,
    pub autostart: Vec<String>,
    pub keybinds: Vec<KeyBind>,
}

impl Default for RustWmConfig {
    fn default() -> Self {
        let def_theme = ThemeConfig::default();
        Self {
            desktop_bg: def_theme.desktop_bg,
            titlebar_active: def_theme.titlebar_active,
            taskbar_bg: def_theme.taskbar_bg,
            render_mode: "auto".to_string(),
            scale: None,
            terminal: "auto".to_string(),
            browser: "auto".to_string(),
            icon_theme: "auto".to_string(),
            autostart: Vec::new(),
            keybinds: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePreset {
    pub name: &'static str,
    pub desktop_bg: u32,
    pub titlebar_active: u32,
    pub taskbar_bg: u32,
}

pub const THEME_PRESETS: [ThemePreset; 4] = [
    ThemePreset {
        name: "Clasico",
        desktop_bg: 0xFF2B_5868,
        titlebar_active: 0xFF1A_4B8C,
        taskbar_bg: 0xFFC0_C0C0,
    },
    ThemePreset {
        name: "Oscuro",
        desktop_bg: 0xFF18_1C24,
        titlebar_active: 0xFF2E_3440,
        taskbar_bg: 0xFF24_2933,
    },
    ThemePreset {
        name: "Verde",
        desktop_bg: 0xFF1E_4D40,
        titlebar_active: 0xFF2B_6E5C,
        taskbar_bg: 0xFFC0_C0C0,
    },
    ThemePreset {
        name: "Azul",
        desktop_bg: 0xFF14_213D,
        titlebar_active: 0xFF1D_3557,
        taskbar_bg: 0xFFB8_C0CC,
    },
];

pub fn parse_hex_color(s: &str) -> Option<u32> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if hex.len() != 6 {
        return None;
    }
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    Some(0xFF00_0000 | rgb)
}

pub fn format_hex_color(color: u32) -> String {
    format!("#{:06X}", color & 0x00FF_FFFF)
}

fn parse_keybind(val: &str) -> Option<KeyBind> {
    let mut parts = val.splitn(3, ',').map(|s| s.trim());
    let combo = parts.next()?;
    let action = parts.next()?.to_ascii_lowercase();
    let arg = parts.next().unwrap_or("").to_string();
    if combo.is_empty() || action.is_empty() {
        return None;
    }

    let mut alt = false;
    let mut ctrl = false;
    let mut shift = false;
    let mut key = String::new();

    for tok in combo.split('+').map(|s| s.trim()) {
        match tok.to_ascii_lowercase().as_str() {
            "alt" | "mod1" => alt = true,
            "ctrl" | "control" => ctrl = true,
            "shift" => shift = true,
            _ => key = tok.to_ascii_lowercase(),
        }
    }
    if key.is_empty() {
        return None;
    }

    Some(KeyBind {
        alt,
        ctrl,
        shift,
        key,
        action,
        arg,
    })
}

impl RustWmConfig {
    pub fn config_path() -> Option<PathBuf> {
        if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("rustwm/config.conf"));
        }
        if let Ok(home) = env::var("HOME")
            && !home.is_empty()
        {
            return Some(PathBuf::from(home).join(".config/rustwm/config.conf"));
        }
        None
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            match key.as_str() {
                "desktop_bg" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.desktop_bg = c;
                    }
                }
                "titlebar_active" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.titlebar_active = c;
                    }
                }
                "taskbar_bg" => {
                    if let Some(c) = parse_hex_color(val) {
                        cfg.taskbar_bg = c;
                    }
                }
                "render" | "render_mode" => {
                    let m = val.to_ascii_lowercase();
                    if matches!(m.as_str(), "auto" | "gpu" | "cpu") {
                        cfg.render_mode = m;
                    }
                }
                "scale" => {
                    if val.eq_ignore_ascii_case("auto") {
                        cfg.scale = None;
                    } else if let Ok(s) = val.parse::<f32>()
                        && (0.5..=4.0).contains(&s)
                    {
                        cfg.scale = Some(s);
                    }
                }
                "terminal" if !val.is_empty() => cfg.terminal = val.to_string(),
                "browser" if !val.is_empty() => cfg.browser = val.to_string(),
                "icon_theme" if !val.is_empty() => cfg.icon_theme = val.to_string(),
                "exec" if !val.is_empty() => cfg.autostart.push(val.to_string()),
                "bind" => {
                    if let Some(kb) = parse_keybind(val) {
                        cfg.keybinds.push(kb);
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn load_or_create_default() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        if let Ok(text) = fs::read_to_string(&path) {
            return Self::parse(&text);
        }
        let def = Self::default();
        let _ = def.save();
        def
    }

    pub fn to_conf_string(&self) -> String {
        let mut out = String::new();
        out.push_str("# Configuracion de RustWM (~/.config/rustwm/config.conf)\n");
        out.push_str("# Colores en formato #RRGGBB\n");
        out.push_str(&format!("desktop_bg = {}\n", format_hex_color(self.desktop_bg)));
        out.push_str(&format!(
            "titlebar_active = {}\n",
            format_hex_color(self.titlebar_active)
        ));
        out.push_str(&format!("taskbar_bg = {}\n", format_hex_color(self.taskbar_bg)));
        out.push('\n');
        out.push_str("# Renderizado: auto | gpu | cpu (requiere reiniciar sesion)\n");
        out.push_str(&format!("render = {}\n", self.render_mode));
        match self.scale {
            Some(s) => out.push_str(&format!("scale = {s:.2}\n")),
            None => out.push_str("scale = auto\n"),
        }
        out.push('\n');
        out.push_str("# Aplicaciones preferidas y tema de iconos (auto o nombre)\n");
        out.push_str(&format!("terminal = {}\n", self.terminal));
        out.push_str(&format!("browser = {}\n", self.browser));
        out.push_str(&format!("icon_theme = {}\n", self.icon_theme));
        out.push('\n');
        out.push_str("# Autostart (una linea `exec = comando` por app)\n");
        for cmd in &self.autostart {
            out.push_str(&format!("exec = {cmd}\n"));
        }
        out.push_str("# Atajos personalizados: bind = Mod+Tecla, accion, argumento\n");
        out.push_str("# Ejemplo: bind = Alt+Return, spawn, terminal\n");
        for kb in &self.keybinds {
            let mut mods = Vec::new();
            if kb.ctrl {
                mods.push("Ctrl");
            }
            if kb.alt {
                mods.push("Alt");
            }
            if kb.shift {
                mods.push("Shift");
            }
            mods.push(kb.key.as_str());
            let combo = mods.join("+");
            if kb.arg.is_empty() {
                out.push_str(&format!("bind = {combo}, {}\n", kb.action));
            } else {
                out.push_str(&format!("bind = {combo}, {}, {}\n", kb.action, kb.arg));
            }
        }
        out
    }

    pub fn save(&self) -> io::Result<PathBuf> {
        let path = Self::config_path()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME/XDG_CONFIG_HOME no definido"))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, self.to_conf_string())?;
        Ok(path)
    }

    pub fn to_theme(&self) -> ThemeConfig {
        ThemeConfig {
            desktop_bg: self.desktop_bg,
            titlebar_active: self.titlebar_active,
            taskbar_bg: self.taskbar_bg,
            ..ThemeConfig::default()
        }
    }

    pub fn apply_preset(&mut self, preset: ThemePreset) {
        self.desktop_bg = preset.desktop_bg;
        self.titlebar_active = preset.titlebar_active;
        self.taskbar_bg = preset.taskbar_bg;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_roundtrip_config() {
        let raw = "\
# comentario
desktop_bg = #102030
titlebar_active = #405060
taskbar_bg = #708090
render = cpu
scale = 1.5
terminal = foot
browser = vivaldi
icon_theme = Papirus
exec = foot
bind = Alt+Return, spawn, terminal
";
        let cfg = RustWmConfig::parse(raw);
        assert_eq!(cfg.desktop_bg, 0xFF10_2030);
        assert_eq!(cfg.titlebar_active, 0xFF40_5060);
        assert_eq!(cfg.taskbar_bg, 0xFF70_8090);
        assert_eq!(cfg.render_mode, "cpu");
        assert_eq!(cfg.scale, Some(1.5));
        assert_eq!(cfg.terminal, "foot");
        assert_eq!(cfg.browser, "vivaldi");
        assert_eq!(cfg.icon_theme, "Papirus");
        assert_eq!(cfg.autostart, vec!["foot".to_string()]);
        assert_eq!(cfg.keybinds.len(), 1);
        assert!(cfg.keybinds[0].alt);
        assert_eq!(cfg.keybinds[0].key, "return");
        assert_eq!(cfg.keybinds[0].action, "spawn");
        assert_eq!(cfg.keybinds[0].arg, "terminal");

        let serialized = cfg.to_conf_string();
        let reparsed = RustWmConfig::parse(&serialized);
        assert_eq!(cfg, reparsed);
    }
}
