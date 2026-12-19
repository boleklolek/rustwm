//! Lector XDG `.desktop` en Rust puro (cero crates externos) para el menú Inicio.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopApp {
    pub name: String,
    pub exec: String,
    pub terminal: bool,
}

fn clean_exec(raw: &str) -> String {
    let mut parts = Vec::new();
    for tok in raw.split_whitespace() {
        if matches!(
            tok,
            "%u" | "%U" | "%f" | "%F" | "%i" | "%c" | "%k" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m"
        ) {
            continue;
        }
        parts.push(tok);
    }
    parts.join(" ")
}

/// Parsea el bloque `[Desktop Entry]` de un archivo `.desktop`.
pub fn parse_desktop_entry(contents: &str) -> Option<DesktopApp> {
    let mut in_entry = false;
    let mut app_type = None;
    let mut name = None;
    let mut exec = None;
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
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = val.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if app_type != Some("Application") || no_display || hidden {
        return None;
    }
    let name = name.filter(|s| !s.is_empty())?;
    let exec = exec.filter(|s| !s.is_empty())?;
    Some(DesktopApp {
        name,
        exec,
        terminal,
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
        let ok_desktop = "[Desktop Entry]\nType=Application\nName=Firefox\nExec=/usr/bin/firefox %u\nTerminal=false\n";
        let app = parse_desktop_entry(ok_desktop).unwrap();
        assert_eq!(app.name, "Firefox");
        assert_eq!(app.exec, "/usr/bin/firefox");
        assert!(!app.terminal);

        let hidden = "[Desktop Entry]\nType=Application\nName=Secret\nExec=secret\nNoDisplay=true\n";
        assert!(parse_desktop_entry(hidden).is_none());

        let term = "[Desktop Entry]\nType=Application\nName=Htop\nExec=htop\nTerminal=true\n[Desktop Action New]\nName=Ignore\n";
        let t_app = parse_desktop_entry(term).unwrap();
        assert_eq!(t_app.name, "Htop");
        assert!(t_app.terminal);
    }
}
