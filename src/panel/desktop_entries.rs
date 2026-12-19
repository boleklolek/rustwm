//! Lector XDG `.desktop` en Rust puro (cero crates externos) para el menú Inicio.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MenuCategory {
    Internet,
    Office,
    Graphics,
    Multimedia,
    Development,
    Games,
    System,
    Accessories,
}

impl MenuCategory {
    pub const ALL: [MenuCategory; 8] = [
        MenuCategory::Internet,
        MenuCategory::Office,
        MenuCategory::Graphics,
        MenuCategory::Multimedia,
        MenuCategory::Development,
        MenuCategory::Games,
        MenuCategory::System,
        MenuCategory::Accessories,
    ];

    pub fn label(self) -> &'static str {
        match self {
            MenuCategory::Internet => "Internet",
            MenuCategory::Office => "Oficina",
            MenuCategory::Graphics => "Graficos",
            MenuCategory::Multimedia => "Multimedia",
            MenuCategory::Development => "Desarrollo",
            MenuCategory::Games => "Juegos",
            MenuCategory::System => "Sistema",
            MenuCategory::Accessories => "Accesorios",
        }
    }

    pub fn from_categories_line(raw: &str) -> Self {
        let mut fallback = None;
        for token in raw.split(';') {
            let cat = token.trim();
            if cat.is_empty() {
                continue;
            }
            match cat {
                "Network" | "WebBrowser" | "Email" | "InstantMessaging" | "IRCClient"
                | "FileTransfer" | "News" => return MenuCategory::Internet,
                "Office" | "WordProcessor" | "Spreadsheet" | "Presentation" | "Calendar"
                | "ContactManagement" | "Viewer" | "Publishing" => return MenuCategory::Office,
                "Graphics" | "2DGraphics" | "3DGraphics" | "RasterGraphics" | "VectorGraphics"
                | "Photography" | "Scanning" => return MenuCategory::Graphics,
                "AudioVideo" | "Audio" | "Video" | "Music" | "Player" | "Recorder" | "Mixer" => {
                    return MenuCategory::Multimedia;
                }
                "Development" | "IDE" | "RevisionControl" | "Debugger" | "Building"
                | "GUIDesigner" => return MenuCategory::Development,
                "Game" | "ActionGame" | "AdventureGame" | "ArcadeGame" | "BoardGame"
                | "CardGame" | "LogicGame" | "RolePlaying" | "Simulation" | "SportsGame"
                | "StrategyGame" => return MenuCategory::Games,
                "System" | "Settings" | "Preferences" | "DesktopSettings"
                | "HardwareSettings" | "PackageManager" | "TerminalEmulator" | "Monitor"
                | "Security" => {
                    fallback.get_or_insert(MenuCategory::System);
                }
                "TextEditor" => {
                    fallback.get_or_insert(MenuCategory::Development);
                }
                "Utility" | "Accessories" | "Archiving" | "Compression" | "Calculator"
                | "Clock" | "FileTools" | "TextTools" => {
                    fallback.get_or_insert(MenuCategory::Accessories);
                }
                _ => {}
            }
        }
        fallback.unwrap_or(MenuCategory::Accessories)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopApp {
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
    pub category: MenuCategory,
    pub terminal: bool,
    pub working_dir: Option<String>,
}

fn clean_exec(raw: &str) -> String {
    let mut parts = Vec::new();
    for tok in raw.split_whitespace() {
        let unquoted = tok.trim_matches('"');
        if matches!(
            unquoted,
            "%u" | "%U"
                | "%f"
                | "%F"
                | "%i"
                | "%c"
                | "%k"
                | "%d"
                | "%D"
                | "%n"
                | "%N"
                | "%v"
                | "%m"
                | "@@u"
                | "@@"
        ) {
            continue;
        }
        parts.push(tok);
    }
    parts.join(" ")
}

fn executable_exists(bin: &str) -> bool {
    let bin = bin.trim_matches('"').trim();
    if bin.is_empty() {
        return false;
    }
    let path = Path::new(bin);
    if path.is_absolute() || bin.contains('/') {
        return path.is_file();
    }
    if let Ok(path_env) = env::var("PATH") {
        for dir in env::split_paths(&path_env) {
            if dir.join(bin).is_file() {
                return true;
            }
        }
    }
    false
}

/// Parsea el bloque `[Desktop Entry]` de un archivo `.desktop`.
pub fn parse_desktop_entry(contents: &str) -> Option<DesktopApp> {
    let mut in_entry = false;
    let mut app_type = None;
    let mut name = None;
    let mut exec = None;
    let mut try_exec = None;
    let mut icon = None;
    let mut categories = None;
    let mut working_dir = None;
    let mut no_display = false;
    let mut hidden = false;
    let mut terminal = false;

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if line == "[Desktop Entry]" {
                in_entry = true;
                continue;
            } else if in_entry {
                break;
            } else {
                continue;
            }
        }
        if !in_entry {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "Type" => app_type = Some(val),
            "Name" if name.is_none() => name = Some(val.to_string()),
            "Exec" if exec.is_none() => exec = Some(clean_exec(val)),
            "TryExec" if try_exec.is_none() => try_exec = Some(val.to_string()),
            "Icon" if icon.is_none() => icon = Some(val.to_string()),
            "Categories" if categories.is_none() => categories = Some(val.to_string()),
            "Path" if working_dir.is_none() => working_dir = Some(val.to_string()),
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = val.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if app_type != Some("Application") || no_display || hidden {
        return None;
    }
    if let Some(ref te) = try_exec
        && !executable_exists(te)
    {
        return None;
    }
    let name = name.filter(|s| !s.is_empty())?;
    let exec = exec.filter(|s| !s.is_empty())?;
    let category = categories
        .as_deref()
        .map(MenuCategory::from_categories_line)
        .unwrap_or(MenuCategory::Accessories);
    Some(DesktopApp {
        name,
        exec,
        icon: icon.filter(|s| !s.is_empty()),
        category,
        terminal,
        working_dir: working_dir.filter(|s| !s.is_empty()),
    })
}

fn scan_dir(dir: &Path, apps: &mut BTreeMap<String, DesktopApp>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        if let Ok(text) = fs::read_to_string(&path)
            && let Some(app) = parse_desktop_entry(&text)
        {
            apps.insert(app.name.to_lowercase(), app);
        }
    }
}

/// Carga aplicaciones `.desktop` desde rutas XDG estándar, ordenadas alfabéticamente.
pub fn load_desktop_apps() -> Vec<DesktopApp> {
    let mut apps = BTreeMap::new();
    let mut dirs = vec![
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
    ];
    if let Ok(data_home) = env::var("XDG_DATA_HOME")
        && !data_home.is_empty()
    {
        dirs.push(PathBuf::from(data_home).join("applications"));
    } else if let Ok(home) = env::var("HOME")
        && !home.is_empty()
    {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }

    for dir in &dirs {
        scan_dir(dir, &mut apps);
    }
    apps.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_desktop_entry_filters_hidden_and_cleans_exec() {
        let ok_desktop = "[Desktop Entry]\nType=Application\nName=Firefox\nExec=/usr/bin/firefox %u\nIcon=firefox\nCategories=Network;WebBrowser;\nTerminal=false\n";
        let app = parse_desktop_entry(ok_desktop).unwrap();
        assert_eq!(app.name, "Firefox");
        assert_eq!(app.exec, "/usr/bin/firefox");
        assert_eq!(app.icon.as_deref(), Some("firefox"));
        assert_eq!(app.category, MenuCategory::Internet);
        assert!(!app.terminal);

        let hidden = "[Desktop Entry]\nType=Application\nName=Secret\nExec=secret\nNoDisplay=true\n";
        assert!(parse_desktop_entry(hidden).is_none());

        let term = "[Desktop Entry]\nType=Application\nName=Htop\nExec=htop\nCategories=System;Monitor;\nTerminal=true\n[Desktop Action New]\nName=Ignore\n";
        let t_app = parse_desktop_entry(term).unwrap();
        assert_eq!(t_app.name, "Htop");
        assert_eq!(t_app.category, MenuCategory::System);
        assert!(t_app.terminal);

        let quoted_exec = "[Desktop Entry]\nType=Application\nName=Quoted\nExec=\"/usr/bin/app\" \"%U\" @@u %U @@\n";
        let q_app = parse_desktop_entry(quoted_exec).unwrap();
        assert_eq!(q_app.exec, "\"/usr/bin/app\"");
        assert_eq!(q_app.category, MenuCategory::Accessories);
    }

    #[test]
    fn parse_desktop_entry_respects_try_exec() {
        let missing = "[Desktop Entry]\nType=Application\nName=Ghost\nExec=ghost\nTryExec=/definitely/nonexistent/binary_xyz_123\n";
        assert!(parse_desktop_entry(missing).is_none());
    }
}
