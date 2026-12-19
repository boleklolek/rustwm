mod backend;
mod compositor;
mod config;
mod panel;
mod protocol;
mod script_bridge;
mod wire;
mod wm;
mod xwayland;

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use backend::RenderBackendMode;
use backend::drm::DrmOutput;
use backend::evdev::{BTN_LEFT, EvdevManager, InputAction};
use backend::gpu::GpuRenderer;
use backend::ppm::{DirtyRect, Framebuffer, draw_text_5x7, render_frame};
use config::{RustWmConfig, THEME_PRESETS};
use panel::settings::{SettingsAction, handle_settings_click, render_settings_window};
use panel::{current_clock_hhmm, ms_until_next_minute};
use compositor::{
    DragMode, add_damage, apply_drag_motion, finish_resize_configure, process_data_actions,
    send_clipboard_to_client, sync_keyboard_focus, window_frame_rect,
};
use protocol::ClientState;
use protocol::data_device::ClipboardState;
use protocol::seat::{
    send_keyboard_key, send_keyboard_modifiers, send_pointer_axis, send_pointer_button,
    send_pointer_enter, send_pointer_leave, send_pointer_motion,
};
use protocol::xdg::{send_toplevel_close, send_toplevel_configure, send_toplevel_configure_states};
use script_bridge::{NoopScriptRuntime, RustrixRuntime, ScriptRuntime, WmEvent, dispatch_events};
use wire::{WaylandMessage, recv_msg, send_msg};
use wm::layout::{BORDER_WIDTH, TITLEBAR_HEIGHT};
use wm::{ClickEffect, HitTarget, OutputInfo, SnapSide, WindowManager, WindowState, WmAction};
use xwayland::{XWaylandEvent, XWaylandManager};

fn parse_outputs_spec(spec: &str) -> Vec<OutputInfo> {
    let trimmed = spec.trim();
    if let Ok(count) = trimmed.parse::<usize>()
        && count >= 1
    {
        return (0..count.min(8))
            .map(|i| OutputInfo {
                id: i as u32,
                name: format!("HEADLESS-{}", i + 1),
                x: (i as i32) * 1024,
                y: 0,
                width: 1024,
                height: 768,
                refresh_mhz: 60_000,
                scale: 1,
                active_workspace: 0,
            })
            .collect();
    }
    let mut out = Vec::new();
    let mut next_x = 0i32;
    for (idx, part) in trimmed.split(',').enumerate() {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let mut plus_parts = p.split('+');
        let wh = plus_parts.next().unwrap_or("");
        let (w, h) = wh
            .split_once('x')
            .and_then(|(ws, hs)| Some((ws.parse::<i32>().ok()?, hs.parse::<i32>().ok()?)))
            .unwrap_or((1024, 768));
        let x = plus_parts
            .next()
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(next_x);
        let y = plus_parts
            .next()
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(0);
        out.push(OutputInfo {
            id: idx as u32,
            name: format!("HEADLESS-{}", idx + 1),
            x,
            y,
            width: w.max(320),
            height: h.max(240),
            refresh_mhz: 60_000,
            scale: 1,
            active_workspace: 0,
        });
        next_x = x + w.max(320);
    }
    out
}

fn ensure_xwayland_started(
    xwayland: &mut Option<XWaylandManager>,
    next_client_id: &mut u64,
    streams: &mut HashMap<u64, UnixStream>,
    clients: &mut HashMap<u64, ClientState>,
    quiet: bool,
) -> Option<String> {
    let xwl = xwayland.as_mut()?;
    if !xwl.is_running() {
        let cid = *next_client_id;
        *next_client_id += 1;
        match xwl.spawn_on_demand(cid) {
            Ok(wl_stream) => {
                if !quiet {
                    println!("[+] XWayland lanzado bajo demanda (cliente {cid})");
                }
                streams.insert(cid, wl_stream);
                clients.insert(cid, ClientState::new(cid));
            }
            Err(e) => {
                eprintln!("[!] No se pudo lanzar Xwayland: {e}");
                *xwayland = None;
                return None;
            }
        }
    }
    Some(xwl.display_env())
}

fn find_in_path(bin: &str) -> bool {
    if let Ok(path_env) = env::var("PATH") {
        for dir in env::split_paths(&path_env) {
            if dir.join(bin).is_file() {
                return true;
            }
        }
    }
    false
}

fn configure_app_env(
    cmd: &mut Command,
    socket_name: &str,
    x11_display: Option<&str>,
    working_dir: Option<&str>,
) {
    cmd.env("WAYLAND_DISPLAY", socket_name)
        .env("XDG_SESSION_TYPE", "wayland")
        .env("GDK_BACKEND", "wayland,x11")
        .env("QT_QPA_PLATFORM", "wayland;xcb")
        .env("SDL_VIDEODRIVER", "wayland")
        .env("CLUTTER_BACKEND", "wayland")
        .env("MOZ_ENABLE_WAYLAND", "1")
        .env("ELECTRON_OZONE_PLATFORM_HINT", "auto")
        .stdin(Stdio::null());
    if let Some(dir) = working_dir
        && std::path::Path::new(dir).is_dir()
    {
        cmd.current_dir(dir);
    }
    if let Some(disp) = x11_display {
        cmd.env("DISPLAY", disp);
    } else {
        cmd.env_remove("DISPLAY");
    }
}

fn spawn_wayland_app(cmd: &str, socket_name: &str, x11_display: Option<&str>) {
    let (working_dir, cmd) = if let Some(rest) = cmd.strip_prefix("__CWD__:")
        && let Some((dir, inner_cmd)) = rest.split_once('\n')
    {
        (Some(dir), inner_cmd)
    } else {
        (None, cmd)
    };

    if let Some(inner) = cmd.strip_prefix("__TERM__:") {
        let terminals = [
            "alacritty",
            "kitty",
            "foot",
            "wezterm",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "mate-terminal",
            "lxterminal",
            "xterm",
        ];
        for term in terminals {
            if !find_in_path(term) {
                continue;
            }
            let mut proc_cmd = Command::new(term);
            if term == "gnome-terminal" {
                proc_cmd.arg("--");
            } else if term == "wezterm" {
                proc_cmd.arg("start").arg("--");
            } else {
                proc_cmd.arg("-e");
            }
            proc_cmd.arg("sh").arg("-c").arg(inner);
            configure_app_env(&mut proc_cmd, socket_name, x11_display, working_dir);
            match proc_cmd.spawn() {
                Ok(_) => return,
                Err(e) => eprintln!("[!] Error lanzando terminal {term} para `{inner}`: {e}"),
            }
        }
        eprintln!("[!] No se encontró un emulador de terminal para `{inner}`");
        return;
    }

    let candidates: &[&str] = match cmd {
        "terminal" => &[
            "alacritty",
            "kitty",
            "foot",
            "wezterm",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "xterm",
        ],
        "browser" => &[
            "firefox",
            "chromium",
            "google-chrome-stable",
            "brave",
            "epiphany",
        ],
        _ => &[],
    };

    if !candidates.is_empty() {
        for bin in candidates {
            if !find_in_path(bin) {
                continue;
            }
            let mut proc_cmd = Command::new(bin);
            configure_app_env(&mut proc_cmd, socket_name, x11_display, working_dir);
            match proc_cmd.spawn() {
                Ok(_) => return,
                Err(e) => eprintln!("[!] Error lanzando `{bin}`: {e}"),
            }
        }
        eprintln!("[!] No se pudo lanzar ninguno de: {candidates:?}");
        return;
    }

    let mut proc_cmd = Command::new("sh");
    proc_cmd.arg("-c").arg(cmd);
    configure_app_env(&mut proc_cmd, socket_name, x11_display, working_dir);
    if let Err(e) = proc_cmd.spawn() {
        eprintln!("[!] Error lanzando `{cmd}`: {e}");
    }
}

const POLLIN: i16 = 0x0001;
const POLLERR: i16 = 0x0008;
const POLLHUP: i16 = 0x0010;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;
const WNOHANG: i32 = 1;

static RUNNING: AtomicBool = AtomicBool::new(true);

extern "C" fn handle_shutdown_signal(_sig: i32) {
    RUNNING.store(false, Ordering::SeqCst);
}

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: usize, timeout: i32) -> i32;
    fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
}

#[allow(clippy::too_many_arguments)]
fn dispatch_click_effect(
    effect: ClickEffect,
    wm: &mut WindowManager,
    xwayland: &mut Option<XWaylandManager>,
    next_client_id: &mut u64,
    streams: &mut HashMap<u64, UnixStream>,
    clients: &mut HashMap<u64, ClientState>,
    pending_close: &mut std::collections::HashSet<(u64, u32)>,
    frame_damage: &mut Option<DirtyRect>,
    fb_w: u32,
    fb_h: u32,
    socket_name: &str,
    quiet: bool,
) -> bool {
    match effect {
        ClickEffect::Redraw => {
            add_damage(frame_damage, DirtyRect::full(fb_w, fb_h));
            true
        }
        ClickEffect::CloseWindow {
            client_id,
            toplevel_id,
        } => {
            if toplevel_id == 0 {
                if let Some(xwin) = wm
                    .windows
                    .iter()
                    .find(|w| w.client_id == client_id && w.x11_window.is_some())
                    .and_then(|w| w.x11_window)
                {
                    if let Some(xwl) = xwayland.as_mut() {
                        xwl.close_window(xwin);
                    }
                    wm.remove_x11_window(xwin);
                    add_damage(frame_damage, DirtyRect::full(fb_w, fb_h));
                }
            } else {
                let key = (client_id, toplevel_id);
                let already_requested = !pending_close.insert(key);
                let send_ok = streams
                    .get(&client_id)
                    .is_some_and(|s| send_toplevel_close(s, toplevel_id).is_ok());
                if already_requested || !send_ok {
                    pending_close.remove(&key);
                    wm.remove_by_toplevel(client_id, toplevel_id);
                    add_damage(frame_damage, DirtyRect::full(fb_w, fb_h));
                }
            }
            true
        }
        ClickEffect::ConfigureWindow {
            client_id,
            xdg_surface_id,
            toplevel_id,
            width,
            height,
            maximized,
        } => {
            if let (Some(stream), Some(client)) =
                (streams.get(&client_id), clients.get_mut(&client_id))
            {
                let serial = client.xdg.next_serial();
                let _ = send_toplevel_configure(
                    stream,
                    xdg_surface_id,
                    toplevel_id,
                    serial,
                    width,
                    height,
                    maximized,
                );
            }
            add_damage(frame_damage, DirtyRect::full(fb_w, fb_h));
            true
        }
        ClickEffect::LaunchApp(app) => {
            let disp =
                ensure_xwayland_started(xwayland, next_client_id, streams, clients, quiet);
            spawn_wayland_app(&app, socket_name, disp.as_deref());
            add_damage(frame_damage, DirtyRect::full(fb_w, fb_h));
            true
        }
        ClickEffect::ExitSession => {
            RUNNING.store(false, Ordering::SeqCst);
            true
        }
        ClickEffect::None => false,
    }
}

fn hit_test_popup(
    wm: &WindowManager,
    clients: &HashMap<u64, ClientState>,
    x: i32,
    y: i32,
) -> Option<(u64, u32, i32, i32)> {
    if wm.session_locked || wm.menu_open || wm.settings_open || wm.window_menu.is_some() {
        return None;
    }
    for win in wm.windows.iter().rev() {
        if win.workspace != wm.active_workspace || win.state == WindowState::Minimized {
            continue;
        }
        let (client_x, client_y) = if win.state == WindowState::Fullscreen {
            (0, 0)
        } else if win.has_ssd() {
            (win.x + BORDER_WIDTH, win.y + BORDER_WIDTH + TITLEBAR_HEIGHT)
        } else {
            (win.x, win.y)
        };
        let Some(client) = clients.get(&win.client_id) else {
            continue;
        };
        let popups = client.xdg.collect_window_popups(win.xdg_surface_id);
        for (_popup_id, wl_surface_id, rect) in popups.into_iter().rev() {
            let Some(surf) = client.surfaces.surfaces.get(&wl_surface_id) else {
                continue;
            };
            let (lw, lh) = if let Some(buf_id) = surf.attached_buffer
                && let Some((shm_buf, _)) = client.shm.buffer_pixels(buf_id)
            {
                surf.logical_size(shm_buf.width, shm_buf.height)
            } else {
                (rect.2.max(1), rect.3.max(1))
            };
            let pw = lw.min(rect.2.max(1));
            let ph = lh.min(rect.3.max(1));
            let px = client_x + rect.0;
            let py = client_y + rect.1;
            if x >= px && x < px + pw && y >= py && y < py + ph {
                return Some((win.client_id, wl_surface_id, x - px, y - py));
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn send_pointer_target_motion(
    target: (u64, u32),
    surface_x: i32,
    surface_y: i32,
    time_ms: u32,
    hovered_surface: &mut Option<(u64, u32)>,
    input_serial: &mut u32,
    streams: &HashMap<u64, UnixStream>,
    clients: &HashMap<u64, ClientState>,
) {
    let Some((stream, client)) = streams.get(&target.0).zip(clients.get(&target.0)) else {
        return;
    };
    if *hovered_surface != Some(target) {
        if let Some((old_cid, old_sid)) = *hovered_surface
            && let (Some(old_stream), Some(old_client)) =
                (streams.get(&old_cid), clients.get(&old_cid))
        {
            *input_serial += 1;
            for &pid in &old_client.pointer_ids {
                let _ = send_pointer_leave(old_stream, pid, *input_serial, old_sid);
            }
        }
        *hovered_surface = Some(target);
        *input_serial += 1;
        for &pid in &client.pointer_ids {
            let _ = send_pointer_enter(
                stream,
                pid,
                *input_serial,
                target.1,
                surface_x,
                surface_y,
            );
        }
    }
    for &pid in &client.pointer_ids {
        let _ = send_pointer_motion(stream, pid, time_ms, surface_x, surface_y);
    }
}

fn process_client_socket(
    stream: &UnixStream,
    client: &mut ClientState,
    wm: &mut WindowManager,
    buffer: &mut [u8],
    quiet: bool,
) -> (bool, bool) {
    let mut disconnected = false;
    let mut dirty = false;

    loop {
        match recv_msg(stream, buffer) {
            Ok((0, _)) => {
                disconnected = true;
                break;
            }
            Ok((bytes_read, fds)) => {
                if !fds.is_empty() {
                    if !quiet {
                        println!(
                            " -> [Cliente {}] Recibidos {} FDs vía SCM_RIGHTS",
                            client.client_id,
                            fds.len()
                        );
                    }
                    client.push_fds(fds);
                }

                client.recv_pending.extend_from_slice(&buffer[..bytes_read]);
                let pending = std::mem::take(&mut client.recv_pending);
                let mut cursor = 0;
                while cursor < pending.len() {
                    let Some(msg) = WaylandMessage::parse(&pending[cursor..]) else {
                        break;
                    };
                    let msg_size = msg.size;
                    if !quiet {
                        println!(
                            " -> [Cliente {}] Objeto={}, Opcode={}, Longitud={}b",
                            client.client_id, msg.object_id, msg.opcode, msg_size
                        );
                    }

                    if let Err(err) = client.handle_message(stream, &msg, wm) {
                        eprintln!("[!] Error procesando mensaje: {err}");
                    }

                    cursor += msg_size;
                }
                if cursor < pending.len() {
                    client.recv_pending.extend_from_slice(&pending[cursor..]);
                }

                if client.take_dirty() {
                    dirty = true;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) => {
                eprintln!("[!] Error en socket de cliente {}: {e}", client.client_id);
                disconnected = true;
                break;
            }
        }
    }

    (disconnected, dirty)
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    let use_drm = args.iter().any(|a| a == "--drm");
    let quiet = args.iter().any(|a| a == "--quiet");
    let no_script = args.iter().any(|a| a == "--no-script");
    let no_xwayland = args.iter().any(|a| a == "--no-xwayland");
    let eager_xwayland = args.iter().any(|a| a == "--xwayland");
    let cli_render_mode = args
        .iter()
        .find_map(|a| {
            if let Some(val) = a.strip_prefix("--render=") {
                RenderBackendMode::parse(val)
            } else if a == "--gpu" {
                Some(RenderBackendMode::Gpu)
            } else if a == "--cpu" {
                Some(RenderBackendMode::Cpu)
            } else {
                None
            }
        })
        .or_else(|| {
            args.windows(2)
                .find(|w| w[0] == "--render")
                .and_then(|w| RenderBackendMode::parse(&w[1]))
        })
        .or_else(|| {
            env::var("RUSTWM_RENDER")
                .ok()
                .and_then(|v| RenderBackendMode::parse(&v))
        });
    let explicit_script = args
        .windows(2)
        .find(|w| w[0] == "--script")
        .map(|w| PathBuf::from(&w[1]));
    let rustrix_lib_path = args
        .windows(2)
        .find(|w| w[0] == "--rustrix")
        .map(|w| PathBuf::from(&w[1]))
        .unwrap_or_else(|| {
            let local = PathBuf::from("../rustix/target/release/librustrix.so");
            if local.exists() {
                local
            } else {
                PathBuf::from("/usr/local/lib/librustrix.so")
            }
        });

    let cli_scale = args
        .iter()
        .find_map(|a| a.strip_prefix("--scale=").and_then(|v| v.parse::<f32>().ok()))
        .or_else(|| {
            args.windows(2)
                .find(|w| w[0] == "--scale")
                .and_then(|w| w[1].parse::<f32>().ok())
        })
        .or_else(|| env::var("RUSTWM_SCALE").ok().and_then(|v| v.parse::<f32>().ok()));

    let cli_outputs = args
        .iter()
        .find_map(|a| a.strip_prefix("--outputs=").map(str::to_string))
        .or_else(|| {
            args.windows(2)
                .find(|w| w[0] == "--outputs")
                .map(|w| w[1].clone())
        })
        .or_else(|| env::var("RUSTWM_OUTPUTS").ok().filter(|s| !s.is_empty()));

    let explicit_socket = args
        .windows(2)
        .find(|w| w[0] == "--socket")
        .map(|w| w[1].clone())
        .or_else(|| env::var("RUSTWM_SOCKET").ok().filter(|s| !s.is_empty()));

    let runtime_dir = env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let (socket_name, socket_path) = if let Some(name) = explicit_socket {
        let path = PathBuf::from(&runtime_dir).join(&name);
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        (name, path)
    } else {
        let mut chosen = None;
        for candidate in [
            "wayland-9",
            "wayland-1",
            "wayland-2",
            "wayland-3",
            "wayland-4",
            "wayland-5",
            "wayland-6",
            "wayland-7",
            "wayland-8",
            "wayland-0",
        ] {
            let path = PathBuf::from(&runtime_dir).join(candidate);
            if !path.exists() {
                chosen = Some((candidate.to_string(), path));
                break;
            }
            // Si es un socket huérfano (ConnectionRefused), lo reutilizamos sin pisar compositores activos.
            if let Err(e) = UnixStream::connect(&path)
                && e.kind() == io::ErrorKind::ConnectionRefused
            {
                let _ = fs::remove_file(&path);
                chosen = Some((candidate.to_string(), path));
                break;
            }
        }
        chosen.unwrap_or_else(|| {
            let name = String::from("wayland-9");
            let path = PathBuf::from(&runtime_dir).join(&name);
            (name, path)
        })
    };
    let ppm_path = PathBuf::from(&runtime_dir).join("rswaywm_frame.ppm");

    // SAFETY: `handle_shutdown_signal` solo escribe en un `AtomicBool` lock-free.
    unsafe {
        signal(SIGINT, handle_shutdown_signal);
        signal(SIGTERM, handle_shutdown_signal);
    }

    let listener = UnixListener::bind(&socket_path)?;
    listener.set_nonblocking(true)?;

    let mut drm_output = if use_drm {
        Some(DrmOutput::open_auto().map_err(|e| {
            eprintln!("[!] Error abriendo DRM (/dev/dri/card*): {e}");
            e
        })?)
    } else {
        None
    };

    let (fb_w, fb_h) = drm_output
        .as_ref()
        .map_or((1024, 768), |d| (d.width, d.height));

    let mut evdev = if use_drm {
        EvdevManager::open_all()
    } else {
        EvdevManager::open_device(std::path::Path::new("/dev/null"))
            .map(|_| EvdevManager::open_all())
            .unwrap_or_else(|_| EvdevManager::open_all())
    };
    let evdev_fds = if use_drm { evdev.fds() } else { Vec::new() };

    println!("=== Pure Rust Wayland Compositor ===");
    println!("Socket activo en: {:?}", socket_path);
    if use_drm {
        println!("Modo DRM/KMS activo: {}x{}", fb_w, fb_h);
    } else {
        println!("Frame PPM en: {:?}", ppm_path);
    }
    println!("Prueba con: WAYLAND_DISPLAY={} wayland-info", socket_name);
    let mut xwayland = if !no_xwayland {
        match XWaylandManager::new_lazy() {
            Ok(xwl) => {
                println!("XWayland bajo demanda en DISPLAY={}", xwl.display_env());
                Some(xwl)
            }
            Err(e) => {
                if !quiet {
                    eprintln!("[!] XWayland lazy deshabilitado: {e}");
                }
                None
            }
        }
    } else {
        None
    };

    let mut user_cfg = RustWmConfig::load_or_create_default();
    let mut active_theme = user_cfg.to_theme();
    let mut wm = WindowManager::default();
    wm.load_menu_apps();
    crate::panel::icons::prewarm_icon_index();
    if !quiet {
        println!("Menú Inicio: {} aplicaciones .desktop", wm.menu_apps.len());
    }
    if let Some(scale) = cli_scale.or(user_cfg.scale) {
        wm.set_scale_factor(scale);
    }
    if let Some(ref spec) = cli_outputs {
        let outs = parse_outputs_spec(spec);
        if !outs.is_empty() {
            wm.set_outputs(outs);
        } else {
            wm.set_screen_size(fb_w as i32, fb_h as i32);
        }
    } else if let Some(ref drm) = drm_output
        && !drm.heads.is_empty()
    {
        let outs = drm
            .heads
            .iter()
            .enumerate()
            .map(|(i, h)| OutputInfo {
                id: i as u32,
                name: h.name.clone(),
                x: h.x,
                y: h.y,
                width: h.width,
                height: h.height,
                refresh_mhz: h.refresh_mhz,
                scale: 1,
                active_workspace: 0,
            })
            .collect();
        wm.set_outputs(outs);
    } else {
        wm.set_screen_size(fb_w as i32, fb_h as i32);
    }
    let (fb_w, fb_h) = if use_drm {
        (fb_w, fb_h)
    } else {
        (wm.phys_w as u32, wm.phys_h as u32)
    };
    let mut script_runtime: Box<dyn ScriptRuntime> = if let Some(ref script) = explicit_script {
        let mut rt = RustrixRuntime::load(&rustrix_lib_path)?;
        rt.eval_file(script)?;
        println!("Motor JS rustrix cargado con: {:?}", script);
        Box::new(rt)
    } else if !no_script && rustrix_lib_path.exists() {
        let default_script = PathBuf::from("scripts/wm.js");
        let user_script = env::var("HOME")
            .ok()
            .map(|h| PathBuf::from(h).join(".config/rustwm/wm.js"));
        let auto_script = user_script
            .filter(|p| p.exists())
            .or_else(|| default_script.exists().then_some(default_script));
        if let Some(script) = auto_script {
            match RustrixRuntime::load(&rustrix_lib_path).and_then(|mut rt| {
                rt.eval_file(&script)?;
                Ok(rt)
            }) {
                Ok(rt) => {
                    println!("Motor JS rustrix auto-cargado con: {:?}", script);
                    Box::new(rt)
                }
                Err(err) => {
                    eprintln!("[!] No se pudo auto-cargar rustrix ({:?}): {err}", script);
                    Box::new(NoopScriptRuntime)
                }
            }
        } else {
            Box::new(NoopScriptRuntime)
        }
    } else {
        Box::new(NoopScriptRuntime)
    };
    let mut fb = Framebuffer::new(fb_w, fb_h);
    let cfg_render = match user_cfg.render_mode.as_str() {
        "gpu" => RenderBackendMode::Gpu,
        "cpu" => RenderBackendMode::Cpu,
        _ => RenderBackendMode::Auto,
    };
    let requested_render = cli_render_mode.unwrap_or_else(|| {
        if user_cfg.render_mode != "auto" {
            cfg_render
        } else {
            script_runtime.render_mode()
        }
    });
    let mut gpu_renderer = match requested_render {
        RenderBackendMode::Cpu => None,
        RenderBackendMode::Gpu => {
            let res = if let Some(ref drm) = drm_output {
                GpuRenderer::open_with_drm_fd(drm.fd(), fb_w, fb_h)
            } else {
                GpuRenderer::open_render_node(fb_w, fb_h)
            };
            match res {
                Ok(gpu) => Some(gpu),
                Err(e) => {
                    eprintln!("[!] Error inicializando aceleración GPU ({e}); usando CPU");
                    None
                }
            }
        }
        RenderBackendMode::Auto => {
            let res = if let Some(ref drm) = drm_output {
                GpuRenderer::open_with_drm_fd(drm.fd(), fb_w, fb_h)
            } else {
                GpuRenderer::open_render_node(fb_w, fb_h)
            };
            match res {
                Ok(gpu) => Some(gpu),
                Err(e) => {
                    eprintln!("[!] GPU init en modo auto falló ({e}); usando CPU");
                    None
                }
            }
        }
    };
    println!(
        "Renderizado activo: {} (config: {})",
        if gpu_renderer.is_some() {
            "GPU (GBM/EGL/GLES2)"
        } else {
            "CPU (Software SHM)"
        },
        requested_render.as_str()
    );
    let mut streams: HashMap<u64, UnixStream> = HashMap::new();
    let mut pending_gpu_damage: Option<DirtyRect> = None;
    let mut clients: HashMap<u64, ClientState> = HashMap::new();
    let mut next_client_id: u64 = 1;
    let mut prev_focused_x11: Option<u32> = None;
    if eager_xwayland {
        let _ = ensure_xwayland_started(
            &mut xwayland,
            &mut next_client_id,
            &mut streams,
            &mut clients,
            quiet,
        );
    }
    let mut cursor_x = (fb_w as i32) / 2;
    let mut cursor_y = (fb_h as i32) / 2;
    let mut dragging: Option<DragMode> = None;
    let mut hovered_surface: Option<(u64, u32)> = None;
    let mut keyboard_focused_surface: Option<(u64, u32)> = None;
    let mut pending_close: HashSet<(u64, u32)> = HashSet::new();
    let mut clipboard = ClipboardState::default();
    let mut input_serial: u32 = 1;
    let mut shift_down = false;
    let mut ctrl_down = false;
    let mut alt_down = false;
    let mut caps_lock = false;
    let start_time = Instant::now();

    if use_drm && evdev_fds.is_empty() {
        eprintln!(
            "[!] ADVERTENCIA: 0 dispositivos en /dev/input/event*. Agrega tu usuario al grupo 'input': sudo usermod -aG input $USER"
        );
    }

    let mut recv_buf = [0u8; 4096];
    let mut last_clock = current_clock_hhmm();
    let mut last_activity_ms: u32 = 0;
    let mut prev_cursor = (cursor_x, cursor_y);

    if let Some(drm) = drm_output.as_mut() {
        let theme = active_theme;
        render_frame(&mut fb, &wm, &clients, &last_clock, &theme);
        if evdev_fds.is_empty() {
            fb.fill_rect(16, 16, 460, 24, 0xFFB0_2020);
            draw_text_5x7(
                &mut fb,
                24,
                24,
                "SIN ACCESO A /dev/input - FALTA GRUPO input",
                0xFFFF_FFFF,
            );
        }
        drm.present_rect(&fb, DirtyRect::full(fb_w, fb_h), Some((cursor_x, cursor_y)));
    }

    for cmd in &user_cfg.autostart {
        let disp = ensure_xwayland_started(
            &mut xwayland,
            &mut next_client_id,
            &mut streams,
            &mut clients,
            quiet,
        );
        spawn_wayland_app(cmd, &socket_name, disp.as_deref());
    }

    while RUNNING.load(Ordering::SeqCst) {
        // Reap any exited child processes (terminals/apps) without blocking.
        // SAFETY: `waitpid(-1, null, WNOHANG)` es seguro y no bloqueante.
        while unsafe { waitpid(-1, std::ptr::null_mut(), WNOHANG) } > 0 {}

        let mut client_ids: Vec<u64> = streams.keys().copied().collect();
        client_ids.sort_unstable();

        let drm_extra = usize::from(drm_output.is_some());
        let mut pollfds = Vec::with_capacity(1 + client_ids.len() + evdev_fds.len() + drm_extra);
        pollfds.push(PollFd {
            fd: listener.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        });
        for &cid in &client_ids {
            pollfds.push(PollFd {
                fd: streams[&cid].as_raw_fd(),
                events: POLLIN,
                revents: 0,
            });
        }
        for &efd in &evdev_fds {
            pollfds.push(PollFd {
                fd: efd,
                events: POLLIN,
                revents: 0,
            });
        }
        let drm_poll_idx = drm_output.as_ref().map(|drm| {
            let idx = pollfds.len();
            pollfds.push(PollFd {
                fd: drm.fd(),
                events: POLLIN,
                revents: 0,
            });
            idx
        });
        let xwl_wm_idx = xwayland.as_ref().and_then(|x| x.wm_fd()).map(|fd| {
            let idx = pollfds.len();
            pollfds.push(PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            });
            idx
        });

        let timeout_ms = if use_drm { ms_until_next_minute() } else { -1 };
        // SAFETY: `pollfds` es un buffer contiguo válido con longitud `pollfds.len()`.
        let ready = unsafe { poll(pollfds.as_mut_ptr(), pollfds.len(), timeout_ms) };
        if ready < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }

        if pollfds[0].revents & POLLIN != 0 {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(true)?;
                        let cid = next_client_id;
                        next_client_id += 1;
                        if !quiet {
                            println!("[+] Cliente {cid} conectado");
                        }
                        streams.insert(cid, stream);
                        let mut st = ClientState::new(cid);
                        st.dmabuf_enabled = gpu_renderer.is_some();
                        clients.insert(cid, st);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) => {
                        eprintln!("[!] Fallo al aceptar cliente: {err}");
                        break;
                    }
                }
            }
        }

        let mut frame_damage: Option<DirtyRect> = None;
        let mut cursor_dirty = false;
        let mut to_remove = Vec::new();

        if let Some(idx) = xwl_wm_idx
            && pollfds[idx].revents & POLLIN != 0
            && let Some(xwl) = xwayland.as_mut()
        {
            let xwl_cid = xwl.wl_client_id.unwrap_or(0);
            for ev in xwl.poll_wm_events() {
                match ev {
                    XWaylandEvent::MapSurface {
                        xwin,
                        wl_surface_id,
                        x,
                        y,
                        width,
                        height,
                    } => {
                        wm.create_x11_window(xwl_cid, wl_surface_id, xwin, x, y, width, height);
                        add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                    }
                    XWaylandEvent::UnmapWindow { xwin } => {
                        if wm.remove_x11_window(xwin) {
                            add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                        }
                    }
                    XWaylandEvent::TitleChanged { xwin, title } => {
                        if wm.set_x11_title(xwin, title) {
                            add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                        }
                    }
                }
            }
        }

        if ready == 0 && use_drm {
            let now_clock = current_clock_hhmm();
            if now_clock != last_clock {
                last_clock = now_clock;
                add_damage(
                    &mut frame_damage,
                    DirtyRect {
                        x: 0,
                        y: fb_h as i32 - wm::layout::TASKBAR_HEIGHT,
                        w: fb_w as i32,
                        h: wm::layout::TASKBAR_HEIGHT,
                    },
                );
            }
        }

        for (idx, &cid) in client_ids.iter().enumerate() {
            let revents = pollfds[idx + 1].revents;
            if revents == 0 {
                continue;
            }

            if revents & POLLIN != 0
                && let (Some(stream), Some(client)) = (streams.get(&cid), clients.get_mut(&cid))
            {
                let (disconnected, dirty) =
                    process_client_socket(stream, client, &mut wm, &mut recv_buf, quiet);
                if dirty {
                    let mut client_rect: Option<DirtyRect> = None;
                    for win in &wm.windows {
                        if win.client_id == cid && win.workspace == wm.active_workspace {
                            add_damage(
                                &mut client_rect,
                                window_frame_rect(win, fb_w as i32, fb_h as i32),
                            );
                        }
                    }
                    add_damage(
                        &mut frame_damage,
                        client_rect.unwrap_or_else(|| DirtyRect::full(fb_w, fb_h)),
                    );
                }
                if disconnected {
                    to_remove.push(cid);
                    continue;
                }
            }

            if revents & (POLLERR | POLLHUP) != 0 {
                to_remove.push(cid);
            }
        }

        // Procesar acciones de portapapeles (wl_data_device / wl_data_offer) entre clientes
        process_data_actions(
            &client_ids,
            &mut clipboard,
            keyboard_focused_surface,
            &streams,
            &mut clients,
        );

        if let Some(idx) = drm_poll_idx
            && pollfds[idx].revents & POLLIN != 0
            && let Some(drm) = drm_output.as_mut()
            && drm.handle_flip_event()
        {
            if gpu_renderer.is_some() {
                if let Some(pending) = pending_gpu_damage.take() {
                    add_damage(&mut frame_damage, pending);
                }
            } else if drm.has_pending_damage() {
                drm.flush_pending(&fb, Some((cursor_x, cursor_y)));
            }
        }

        let evdev_base = 1 + client_ids.len();
        for i in 0..evdev_fds.len() {
            if pollfds[evdev_base + i].revents & POLLIN != 0 {
                let time_ms = start_time.elapsed().as_millis() as u32;
                let raw_actions = evdev.poll_device(i);
                let mut coalesced = Vec::with_capacity(raw_actions.len());
                for act in raw_actions {
                    match (coalesced.last_mut(), act) {
                        (
                            Some(InputAction::PointerMove { dx: px, dy: py }),
                            InputAction::PointerMove { dx, dy },
                        ) => {
                            *px += dx;
                            *py += dy;
                        }
                        (_, other) => coalesced.push(other),
                    }
                }
                if !coalesced.is_empty() {
                    last_activity_ms = time_ms;
                }
                for act in coalesced {
                    match act {
                        InputAction::PointerMove { dx, dy } => {
                            cursor_x = (cursor_x + dx).clamp(0, fb_w as i32 - 1);
                            cursor_y = (cursor_y + dy).clamp(0, fb_h as i32 - 1);
                            let prev_menu_rect = if wm.menu_open {
                                Some(wm.menu_rect(fb_h as i32))
                            } else {
                                None
                            };
                            if wm.handle_pointer_motion(
                                cursor_x,
                                cursor_y,
                                fb_w as i32,
                                fb_h as i32,
                            ) {
                                if let Some((mx, my, mw, mh)) = prev_menu_rect {
                                    add_damage(
                                        &mut frame_damage,
                                        DirtyRect {
                                            x: wm.scale_to_phys(mx),
                                            y: wm.scale_to_phys(my),
                                            w: wm.scale_to_phys(mw) + 2,
                                            h: wm.scale_to_phys(mh) + 2,
                                        },
                                    );
                                }
                                if wm.menu_open {
                                    let (mx, my, mw, mh) = wm.menu_rect(fb_h as i32);
                                    add_damage(
                                        &mut frame_damage,
                                        DirtyRect {
                                            x: wm.scale_to_phys(mx),
                                            y: wm.scale_to_phys(my),
                                            w: wm.scale_to_phys(mw) + 2,
                                            h: wm.scale_to_phys(mh) + 2,
                                        },
                                    );
                                }
                            }

                            if let Some(ref mut drag) = dragging {
                                if let Some(rect) = apply_drag_motion(
                                    drag,
                                    cursor_x,
                                    cursor_y,
                                    time_ms,
                                    &mut wm,
                                    &streams,
                                    &mut clients,
                                ) {
                                    add_damage(&mut frame_damage, rect);
                                } else {
                                    add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                                }
                            } else if let Some((cid, popup_sid, sx, sy)) =
                                hit_test_popup(&wm, &clients, cursor_x, cursor_y)
                            {
                                send_pointer_target_motion(
                                    (cid, popup_sid),
                                    sx,
                                    sy,
                                    time_ms,
                                    &mut hovered_surface,
                                    &mut input_serial,
                                    &streams,
                                    &clients,
                                );
                            } else if let Some(HitTarget::ClientArea {
                                id,
                                surface_x,
                                surface_y,
                            }) = wm.hit_test(cursor_x, cursor_y, fb_w as i32, fb_h as i32)
                                && let Some(win) = wm.windows.iter().find(|w| w.id == id)
                            {
                                send_pointer_target_motion(
                                    (win.client_id, win.surface_id),
                                    surface_x,
                                    surface_y,
                                    time_ms,
                                    &mut hovered_surface,
                                    &mut input_serial,
                                    &streams,
                                    &clients,
                                );
                            }
                            cursor_dirty = true;
                        }
                        InputAction::PointerButton { button, pressed } => {
                            if let Some((cid, _, _, _)) =
                                hit_test_popup(&wm, &clients, cursor_x, cursor_y)
                            {
                                if let (Some(stream), Some(client)) =
                                    (streams.get(&cid), clients.get(&cid))
                                {
                                    input_serial += 1;
                                    for &pid in &client.pointer_ids {
                                        let _ = send_pointer_button(
                                            stream,
                                            pid,
                                            input_serial,
                                            time_ms,
                                            button,
                                            pressed,
                                        );
                                    }
                                }
                                continue;
                            }
                            if button == BTN_LEFT as u32 {
                                if pressed {
                                    if let Some(act) = handle_settings_click(
                                        &wm,
                                        &user_cfg,
                                        cursor_x,
                                        cursor_y,
                                        fb_h as i32,
                                    ) {
                                        match act {
                                            SettingsAction::ApplyPreset(idx) => {
                                                if let Some(&preset) = THEME_PRESETS.get(idx) {
                                                    user_cfg.apply_preset(preset);
                                                    active_theme = user_cfg.to_theme();
                                                }
                                            }
                                            SettingsAction::SetRenderMode(mode) => {
                                                user_cfg.render_mode = mode.to_string();
                                            }
                                            SettingsAction::SetScale(sc) => {
                                                user_cfg.scale = Some(sc);
                                                wm.set_scale_factor(sc);
                                            }
                                            SettingsAction::CycleTerminal => {
                                                let opts = [
                                                    "auto",
                                                    "alacritty",
                                                    "foot",
                                                    "kitty",
                                                    "wezterm",
                                                    "konsole",
                                                    "xterm",
                                                ];
                                                let cur = opts
                                                    .iter()
                                                    .position(|&o| o == user_cfg.terminal)
                                                    .unwrap_or(0);
                                                user_cfg.terminal =
                                                    opts[(cur + 1) % opts.len()].to_string();
                                            }
                                            SettingsAction::CycleBrowser => {
                                                let opts = [
                                                    "auto",
                                                    "firefox",
                                                    "google-chrome-stable",
                                                    "vivaldi",
                                                    "chromium",
                                                    "brave",
                                                ];
                                                let cur = opts
                                                    .iter()
                                                    .position(|&o| o == user_cfg.browser)
                                                    .unwrap_or(0);
                                                user_cfg.browser =
                                                    opts[(cur + 1) % opts.len()].to_string();
                                            }
                                            SettingsAction::ReloadConfig => {
                                                user_cfg = RustWmConfig::load_or_create_default();
                                                active_theme = user_cfg.to_theme();
                                                if let Some(sc) = user_cfg.scale {
                                                    wm.set_scale_factor(sc);
                                                }
                                            }
                                            SettingsAction::SaveConfig => {
                                                if let Err(e) = user_cfg.save() {
                                                    eprintln!("[!] Error guardando config.conf: {e}");
                                                } else {
                                                    wm.settings_open = false;
                                                }
                                            }
                                            SettingsAction::Close => {
                                                wm.settings_open = false;
                                            }
                                            SettingsAction::None => {}
                                        }
                                        add_damage(
                                            &mut frame_damage,
                                            DirtyRect::full(fb_w, fb_h),
                                        );
                                        continue;
                                    }
                                    match wm.hit_test(cursor_x, cursor_y, fb_w as i32, fb_h as i32) {
                                        Some(HitTarget::Titlebar(id)) => {
                                            if let Some(win) = wm.windows.iter().find(|w| w.id == id) {
                                                dragging = Some(DragMode::Move {
                                                    id,
                                                    start_cx: cursor_x,
                                                    start_cy: cursor_y,
                                                    orig_x: win.x,
                                                    orig_y: win.y,
                                                });
                                            }
                                        }
                                        Some(HitTarget::ResizeBorder { id, edges }) => {
                                            if let Some(win) = wm.windows.iter().find(|w| w.id == id) {
                                                dragging = Some(DragMode::Resize {
                                                    id,
                                                    edges,
                                                    start_cx: cursor_x,
                                                    start_cy: cursor_y,
                                                    orig_x: win.x,
                                                    orig_y: win.y,
                                                    orig_w: win.width as i32,
                                                    orig_h: win.height as i32,
                                                    last_sent_w: win.width as i32,
                                                    last_sent_h: win.height as i32,
                                                    last_configure_ms: 0,
                                                });
                                            }
                                        }
                                        _ => {}
                                    }
                                    let effect = wm.handle_left_click(
                                        cursor_x,
                                        cursor_y,
                                        fb_w as i32,
                                        fb_h as i32,
                                    );
                                    dispatch_click_effect(
                                        effect,
                                        &mut wm,
                                        &mut xwayland,
                                        &mut next_client_id,
                                        &mut streams,
                                        &mut clients,
                                        &mut pending_close,
                                        &mut frame_damage,
                                        fb_w,
                                        fb_h,
                                        &socket_name,
                                        quiet,
                                    );
                                } else if let Some(prev_drag) = dragging.take() {
                                    finish_resize_configure(
                                        prev_drag,
                                        &wm,
                                        &streams,
                                        &mut clients,
                                    );
                                    let dragged_id = match prev_drag {
                                        DragMode::Move { id, .. }
                                        | DragMode::Resize { id, .. } => id,
                                    };
                                    if let Some(w) = wm.windows.iter().find(|w| w.id == dragged_id)
                                        && let Some(xwin) = w.x11_window
                                        && let Some(xwl) = xwayland.as_mut()
                                    {
                                        xwl.configure_window(
                                            xwin,
                                            w.x as i16,
                                            w.y as i16,
                                            w.width as u16,
                                            w.height as u16,
                                        );
                                    }
                                }
                            }

                            if let Some(HitTarget::ClientArea { id, .. }) =
                                wm.hit_test(cursor_x, cursor_y, fb_w as i32, fb_h as i32)
                                && let Some(win) = wm.windows.iter().find(|w| w.id == id)
                                && let (Some(stream), Some(client)) =
                                    (streams.get(&win.client_id), clients.get(&win.client_id))
                            {
                                input_serial += 1;
                                for &pid in &client.pointer_ids {
                                    let _ = send_pointer_button(
                                        stream,
                                        pid,
                                        input_serial,
                                        time_ms,
                                        button,
                                        pressed,
                                    );
                                }
                            }
                        }
                        InputAction::PointerAxis { horizontal, value } => {
                            if !horizontal
                                && wm.handle_menu_scroll(cursor_x, cursor_y, fb_h as i32, value)
                            {
                                add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                            } else if let Some((cid, _, _, _)) =
                                hit_test_popup(&wm, &clients, cursor_x, cursor_y)
                                && let (Some(stream), Some(client)) =
                                    (streams.get(&cid), clients.get(&cid))
                            {
                                let axis = u32::from(horizontal);
                                for &pid in &client.pointer_ids {
                                    let _ = send_pointer_axis(stream, pid, time_ms, axis, value);
                                }
                            } else if let Some(HitTarget::ClientArea { id, .. }) =
                                wm.hit_test(cursor_x, cursor_y, fb_w as i32, fb_h as i32)
                                && let Some(win) = wm.windows.iter().find(|w| w.id == id)
                                && let (Some(stream), Some(client)) =
                                    (streams.get(&win.client_id), clients.get(&win.client_id))
                            {
                                let axis = u32::from(horizontal);
                                for &pid in &client.pointer_ids {
                                    let _ = send_pointer_axis(stream, pid, time_ms, axis, value);
                                }
                            }
                        }
                        InputAction::Key { keycode, pressed } => {
                            let prev_mods = (u32::from(shift_down) << 0)
                                | (u32::from(ctrl_down) << 2)
                                | (u32::from(alt_down) << 3);
                            let prev_locked = u32::from(caps_lock) << 1;

                            match keycode {
                                42 | 54 => shift_down = pressed, // KEY_LEFTSHIFT | KEY_RIGHTSHIFT
                                29 | 97 => ctrl_down = pressed,  // KEY_LEFTCTRL | KEY_RIGHTCTRL
                                56 | 100 => alt_down = pressed,  // KEY_LEFTALT | KEY_RIGHTALT
                                58 if pressed => caps_lock = !caps_lock, // KEY_CAPSLOCK
                                14 if pressed && ctrl_down && alt_down && !wm.session_locked => {
                                    // Ctrl+Alt+Backspace cierra la sesión limpiamente
                                    RUNNING.store(false, Ordering::SeqCst);
                                }
                                15 if pressed && alt_down && !wm.session_locked => {
                                    // Alt+Tab cicla foco entre ventanas del workspace activo
                                    wm.cycle_focus();
                                    add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                                }
                                28 if pressed && alt_down && !wm.session_locked => {
                                    // Alt+Enter abre terminal
                                    let disp = ensure_xwayland_started(
                                        &mut xwayland,
                                        &mut next_client_id,
                                        &mut streams,
                                        &mut clients,
                                        quiet,
                                    );
                                    spawn_wayland_app("terminal", &socket_name, disp.as_deref());
                                }
                                57 if pressed && alt_down && !wm.session_locked => {
                                    // Alt+Space abre/cierra el menú Inicio
                                    wm.toggle_menu();
                                    add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                                }
                                105 if pressed && alt_down && !wm.session_locked => {
                                    // Alt+Left ajusta la ventana a la mitad izquierda
                                    wm.snap_focused_window(SnapSide::Left);
                                    add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                                }
                                106 if pressed && alt_down && !wm.session_locked => {
                                    // Alt+Right ajusta la ventana a la mitad derecha
                                    wm.snap_focused_window(SnapSide::Right);
                                    add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                                }
                                103 if pressed && alt_down && !wm.session_locked => {
                                    // Alt+Up alterna maximizado
                                    wm.toggle_maximize_focused();
                                    add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                                }
                                87 if pressed && alt_down && !wm.session_locked => {
                                    // Alt+F11 alterna pantalla completa
                                    wm.toggle_fullscreen_focused();
                                    add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                                }
                                2..=5 if pressed && alt_down && !wm.session_locked => {
                                    let ws = (keycode - 2) as usize;
                                    if shift_down
                                        && let Some(fid) = wm.focused_window
                                    {
                                        wm.apply_action(WmAction::MoveWindowToWorkspace {
                                            id: fid,
                                            workspace: ws,
                                        });
                                    }
                                    wm.switch_workspace(ws);
                                    add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
                                }
                                _ => {}
                            }

                            let mods_depressed = (u32::from(shift_down) << 0)
                                | (u32::from(ctrl_down) << 2)
                                | (u32::from(alt_down) << 3);
                            let mods_locked = u32::from(caps_lock) << 1;
                            let mods_changed =
                                mods_depressed != prev_mods || mods_locked != prev_locked;

                            let menu_consumed = if pressed
                                && !wm.session_locked
                                && wm.menu_open
                                && !ctrl_down
                                && !alt_down
                                && !matches!(keycode, 42 | 54 | 29 | 97 | 56 | 100 | 58)
                            {
                                let effect = wm.handle_menu_key(keycode, shift_down);
                                dispatch_click_effect(
                                    effect,
                                    &mut wm,
                                    &mut xwayland,
                                    &mut next_client_id,
                                    &mut streams,
                                    &mut clients,
                                    &mut pending_close,
                                    &mut frame_damage,
                                    fb_w,
                                    fb_h,
                                    &socket_name,
                                    quiet,
                                )
                            } else {
                                false
                            };

                            if pressed && !wm.session_locked {
                                wm.pending_events.push(WmEvent::KeyPressed { keycode });
                            }
                            let kbd_target_cid = if menu_consumed {
                                None
                            } else if wm.session_locked {
                                wm.lock_surface.map(|(cid, _)| cid)
                            } else {
                                wm.focused_window
                                    .and_then(|fid| wm.windows.iter().find(|w| w.id == fid))
                                    .map(|w| w.client_id)
                            };
                            if let Some(target_cid) = kbd_target_cid
                                && let (Some(stream), Some(client)) =
                                    (streams.get(&target_cid), clients.get(&target_cid))
                            {
                                input_serial += 1;
                                let serial = input_serial;
                                for &kid in &client.keyboard_ids {
                                    let _ = send_keyboard_key(
                                        stream,
                                        kid,
                                        serial,
                                        time_ms,
                                        keycode,
                                        pressed,
                                    );
                                    if mods_changed {
                                        let _ = send_keyboard_modifiers(
                                            stream,
                                            kid,
                                            serial,
                                            mods_depressed,
                                            0,
                                            mods_locked,
                                            0,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        for cid in to_remove {
            if !quiet {
                println!("[-] Cliente {cid} desconectado");
            }
            streams.remove(&cid);
            clients.remove(&cid);
            pending_close.retain(|&(c, _)| c != cid);
            if hovered_surface.is_some_and(|(c, _)| c == cid) {
                hovered_surface = None;
            }
            if keyboard_focused_surface.is_some_and(|(c, _)| c == cid) {
                keyboard_focused_surface = None;
            }
            if clipboard.owner_client_id == Some(cid) {
                clipboard = ClipboardState::default();
            }
            if wm.remove_client(cid) {
                add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
            }
        }

        for (cid, xdg_surface_id, toplevel_id, w, h, maximized, fullscreen) in wm.drain_configures() {
            if let (Some(stream), Some(client)) = (streams.get(&cid), clients.get_mut(&cid)) {
                let serial = client.xdg.next_serial();
                let _ = send_toplevel_configure_states(
                    stream,
                    xdg_surface_id,
                    toplevel_id,
                    serial,
                    w,
                    h,
                    maximized,
                    fullscreen,
                );
                add_damage(&mut frame_damage, DirtyRect::full(fb_w, fb_h));
            }
        }
        if let Some((drag_win_id, edges_opt)) = wm.take_interactive_drag()
            && let Some(win) = wm.windows.iter().find(|w| w.id == drag_win_id)
        {
            dragging = Some(match edges_opt {
                None => DragMode::Move {
                    id: win.id,
                    start_cx: cursor_x,
                    start_cy: cursor_y,
                    orig_x: win.x,
                    orig_y: win.y,
                },
                Some(edges) => DragMode::Resize {
                    id: win.id,
                    edges,
                    start_cx: cursor_x,
                    start_cy: cursor_y,
                    orig_x: win.x,
                    orig_y: win.y,
                    orig_w: win.width as i32,
                    orig_h: win.height as i32,
                    last_sent_w: win.width as i32,
                    last_sent_h: win.height as i32,
                    last_configure_ms: 0,
                },
            });
        }

        let idle_now_ms = start_time.elapsed().as_millis() as u32;
        let idle_elapsed_ms = idle_now_ms.saturating_sub(last_activity_ms);
        let idle_inhibited = clients.values().any(|c| !c.idle_inhibitors.is_empty());
        for (&cid, client) in &mut clients {
            if !client.idle_notifications.is_empty()
                && let Some(stream) = streams.get(&cid)
            {
                let _ = client.update_idle_notifications(stream, idle_elapsed_ms, idle_inhibited);
            }
        }

        if frame_damage.is_some() || cursor_dirty {
            if let Some(damage) = frame_damage {
                let events = wm.drain_events();
                dispatch_events(script_runtime.as_mut(), &mut wm, &events);
                if wm.exit_requested {
                    RUNNING.store(false, Ordering::SeqCst);
                    break;
                }
                for cmd in wm.drain_spawns() {
                    let disp = ensure_xwayland_started(
                        &mut xwayland,
                        &mut next_client_id,
                        &mut streams,
                        &mut clients,
                        quiet,
                    );
                    spawn_wayland_app(&cmd, &socket_name, disp.as_deref());
                }
                pending_close.retain(|&(cid, tid)| {
                    wm.windows
                        .iter()
                        .any(|w| w.client_id == cid && w.toplevel_id == tid)
                });
                let mods_depressed = (u32::from(shift_down) << 0)
                    | (u32::from(ctrl_down) << 2)
                    | (u32::from(alt_down) << 3);
                let mods_locked = u32::from(caps_lock) << 1;
                let prev_kbd_cid = keyboard_focused_surface.map(|(c, _)| c);
                sync_keyboard_focus(
                    &wm,
                    &streams,
                    &clients,
                    &mut keyboard_focused_surface,
                    &mut input_serial,
                    mods_depressed,
                    mods_locked,
                );
                if let Some((new_cid, _)) = keyboard_focused_surface
                    && prev_kbd_cid != Some(new_cid)
                {
                    send_clipboard_to_client(new_cid, &clipboard, &streams, &mut clients);
                }
                let cur_focused_x11 = wm.focused_window_ref().and_then(|w| w.x11_window);
                if cur_focused_x11 != prev_focused_x11 {
                    if let Some(xwin) = cur_focused_x11
                        && let Some(xwl) = xwayland.as_mut()
                    {
                        xwl.set_input_focus(xwin);
                    }
                    prev_focused_x11 = cur_focused_x11;
                }
                last_clock = current_clock_hhmm();
                let theme = active_theme;

                if let Some(ref mut gpu) = gpu_renderer {
                    if drm_output.as_ref().is_some_and(|d| d.is_flip_pending()) {
                        add_damage(&mut pending_gpu_damage, damage);
                    } else {
                        let sw_cursor = if drm_output.as_ref().is_some_and(|d| !d.has_hw_cursor()) {
                            Some((cursor_x, cursor_y))
                        } else {
                            None
                        };
                        let locked_bo = gpu.render_scene_damaged(
                            &wm,
                            &clients,
                            &theme,
                            &last_clock,
                            &mut fb,
                            Some(damage),
                            sw_cursor,
                            Some(&user_cfg),
                        );
                        if let Some(drm) = drm_output.as_mut() {
                            let async_flip = wm
                                .focused_window_ref()
                                .filter(|w| w.state == wm::WindowState::Fullscreen)
                                .and_then(|w| {
                                    clients
                                        .get(&w.client_id)
                                        .and_then(|c| c.surfaces.surfaces.get(&w.surface_id))
                                        .map(|s| s.async_tearing)
                                })
                                .unwrap_or(false);
                            let ok = locked_bo.is_some_and(|(handle, stride)| {
                                drm.present_gbm_bo_ex(
                                    handle,
                                    stride,
                                    Some((cursor_x, cursor_y)),
                                    async_flip,
                                )
                                .is_ok()
                            });
                            if !ok {
                                render_frame(&mut fb, &wm, &clients, &last_clock, &theme);
                                render_settings_window(&mut fb, &wm, &user_cfg, true);
                                drm.present_rect(&fb, damage, Some((cursor_x, cursor_y)));
                            }
                        } else {
                            render_frame(&mut fb, &wm, &clients, &last_clock, &theme);
                            render_settings_window(&mut fb, &wm, &user_cfg, true);
                            if let Err(err) = fb.write_ppm(&ppm_path) {
                                eprintln!("[!] Error escribiendo PPM: {err}");
                            } else if !quiet {
                                println!("    [ppm] Frame exportado a {:?}", ppm_path);
                            }
                        }
                    }
                } else {
                    render_frame(&mut fb, &wm, &clients, &last_clock, &theme);
                    render_settings_window(&mut fb, &wm, &user_cfg, false);
                    if let Some(drm) = drm_output.as_mut() {
                        drm.present_rect(&fb, damage, Some((cursor_x, cursor_y)));
                    } else if let Err(err) = fb.write_ppm(&ppm_path) {
                        eprintln!("[!] Error escribiendo PPM: {err}");
                    } else if !quiet {
                        println!("    [ppm] Frame exportado a {:?}", ppm_path);
                    }
                }
            } else if let Some(drm) = drm_output.as_mut() {
                if !drm.move_cursor(cursor_x, cursor_y) {
                    let damage = DirtyRect::cursor_box(prev_cursor.0, prev_cursor.1)
                        .union(DirtyRect::cursor_box(cursor_x, cursor_y));
                    drm.present_rect(&fb, damage, Some((cursor_x, cursor_y)));
                }
            }
            prev_cursor = (cursor_x, cursor_y);
        }

        // Procesar capturas de pantalla pendientes (zwlr_screencopy_frame_v1)
        let has_screencopy = clients.values().any(|c| !c.pending_screencopy.is_empty());
        if has_screencopy {
            let theme = script_runtime.theme();
            render_frame(&mut fb, &wm, &clients, &last_clock, &theme);
            let sc_cids: Vec<u64> = clients
                .iter()
                .filter(|(_, c)| !c.pending_screencopy.is_empty())
                .map(|(&cid, _)| cid)
                .collect();
            for cid in sc_cids {
                let Some(client) = clients.get_mut(&cid) else {
                    continue;
                };
                let requests = std::mem::take(&mut client.pending_screencopy);
                let Some(stream) = streams.get(&cid) else {
                    continue;
                };
                for (frame_id, buffer_id, (rx, ry, rw, rh)) in requests {
                    let copied = if !wm.session_locked
                        && let Some((shm_buf, dst)) = client.shm.buffer_pixels_mut(buffer_id)
                    {
                        let copy_w = (rw as u32).min(shm_buf.width).min(fb.width.saturating_sub(rx as u32));
                        let copy_h = (rh as u32).min(shm_buf.height).min(fb.height.saturating_sub(ry as u32));
                        let dst_stride = shm_buf.stride as usize;
                        for row in 0..copy_h as usize {
                            let src_y = ry as usize + row;
                            let src_start = src_y * fb.width as usize + rx as usize;
                            let dst_row_start = row * dst_stride;
                            for col in 0..copy_w as usize {
                                let px = fb.pixels[src_start + col].to_ne_bytes();
                                let off = dst_row_start + col * 4;
                                if off + 4 <= dst.len() {
                                    dst[off..off + 4].copy_from_slice(&px);
                                }
                            }
                        }
                        true
                    } else {
                        false
                    };
                    if copied {
                        // flags(0) + ready(tv_sec_hi=0, tv_sec_lo=0, tv_nsec=0)
                        let _ = send_msg(
                            stream,
                            &WaylandMessage::serialize(frame_id, 1, &0u32.to_ne_bytes()),
                            &[],
                        );
                        let _ = send_msg(
                            stream,
                            &WaylandMessage::serialize(frame_id, 2, &[0u8; 12]),
                            &[],
                        );
                    } else {
                        let _ = send_msg(
                            stream,
                            &WaylandMessage::serialize(frame_id, 3, &[]),
                            &[],
                        );
                    }
                }
            }
        }
    }

    let _ = fs::remove_file(&socket_path);
    println!("=== Compositor detenido limpiamente ===");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend::ppm::ThemeConfig;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::fd::{AsFd, OwnedFd};
    use wire::{encode_wl_string, send_msg};

    #[test]
    fn end_to_end_shm_client_renders_ppm_frame() {
        let (server_sock, client_sock) = UnixStream::pair().expect("UnixStream::pair");
        server_sock.set_nonblocking(true).unwrap();

        let mut wm = WindowManager::default();
        let mut clients = HashMap::new();
        clients.insert(1, ClientState::new(1));

        // 1. Cliente solicita registry y hace bind a wl_compositor(10), wl_shm(11), xdg_wm_base(12)
        send_msg(
            &client_sock,
            &WaylandMessage::serialize(1, 1, &2u32.to_ne_bytes()),
            &[],
        )
        .unwrap();

        for (name, iface, new_id) in [
            (1u32, "wl_compositor", 10u32),
            (2u32, "wl_shm", 11u32),
            (3u32, "xdg_wm_base", 12u32),
        ] {
            let mut p = Vec::new();
            p.extend_from_slice(&name.to_ne_bytes());
            p.extend_from_slice(&encode_wl_string(iface));
            p.extend_from_slice(&1u32.to_ne_bytes());
            p.extend_from_slice(&new_id.to_ne_bytes());
            send_msg(&client_sock, &WaylandMessage::serialize(2, 0, &p), &[]).unwrap();
        }

        // 2. Cliente crea archivo SHM de 64x48 y envía FD vía SCM_RIGHTS en wl_shm::create_pool(13)
        let shm_path =
            std::env::temp_dir().join(format!("rswaywm_e2e_shm_{}.bin", std::process::id()));
        let pixels = vec![0xFFu8; 64 * 48 * 4];
        {
            let mut f = OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .open(&shm_path)
                .unwrap();
            f.write_all(&pixels).unwrap();
            let fd = OwnedFd::from(f);

            let mut pool_p = Vec::new();
            pool_p.extend_from_slice(&13u32.to_ne_bytes());
            pool_p.extend_from_slice(&(pixels.len() as i32).to_ne_bytes());
            send_msg(
                &client_sock,
                &WaylandMessage::serialize(11, 0, &pool_p),
                &[fd.as_fd()],
            )
            .unwrap();
        }

        // 3. create_buffer(14), create_surface(15), get_xdg_surface(16), get_toplevel(17), set_title, attach, commit
        let mut buf_p = Vec::new();
        buf_p.extend_from_slice(&14u32.to_ne_bytes());
        buf_p.extend_from_slice(&0i32.to_ne_bytes());
        buf_p.extend_from_slice(&64i32.to_ne_bytes());
        buf_p.extend_from_slice(&48i32.to_ne_bytes());
        buf_p.extend_from_slice(&(64i32 * 4).to_ne_bytes());
        buf_p.extend_from_slice(&0u32.to_ne_bytes());
        send_msg(&client_sock, &WaylandMessage::serialize(13, 0, &buf_p), &[]).unwrap();

        send_msg(
            &client_sock,
            &WaylandMessage::serialize(10, 0, &15u32.to_ne_bytes()),
            &[],
        )
        .unwrap();

        let mut xdg_p = Vec::new();
        xdg_p.extend_from_slice(&16u32.to_ne_bytes());
        xdg_p.extend_from_slice(&15u32.to_ne_bytes());
        send_msg(&client_sock, &WaylandMessage::serialize(12, 2, &xdg_p), &[]).unwrap();
        send_msg(
            &client_sock,
            &WaylandMessage::serialize(16, 1, &17u32.to_ne_bytes()),
            &[],
        )
        .unwrap();
        send_msg(
            &client_sock,
            &WaylandMessage::serialize(17, 2, &encode_wl_string("App Rust")),
            &[],
        )
        .unwrap();

        let mut attach_p = Vec::new();
        attach_p.extend_from_slice(&14u32.to_ne_bytes());
        attach_p.extend_from_slice(&0i32.to_ne_bytes());
        attach_p.extend_from_slice(&0i32.to_ne_bytes());
        send_msg(
            &client_sock,
            &WaylandMessage::serialize(15, 1, &attach_p),
            &[],
        )
        .unwrap();
        send_msg(&client_sock, &WaylandMessage::serialize(15, 6, &[]), &[]).unwrap();

        let mut buf = [0u8; 4096];
        let (_disconnected, dirty) = process_client_socket(
            &server_sock,
            clients.get_mut(&1).unwrap(),
            &mut wm,
            &mut buf,
            true,
        );
        assert!(dirty);
        assert_eq!(wm.windows.len(), 1);
        assert_eq!(wm.windows[0].title, "App Rust");
        assert_eq!(wm.windows[0].width, 64);
        assert_eq!(wm.windows[0].height, 48);
        assert!(wm.windows[0].committed);

        let mut fb = Framebuffer::new(320, 240);
        render_frame(&mut fb, &wm, &clients, "15:26", &ThemeConfig::default());
        let ppm_path =
            std::env::temp_dir().join(format!("rswaywm_e2e_frame_{}.ppm", std::process::id()));
        fb.write_ppm(&ppm_path).unwrap();
        assert!(ppm_path.exists());

        let _ = std::fs::remove_file(shm_path);
        let _ = std::fs::remove_file(ppm_path);
    }

    #[test]
    #[ignore]
    fn bench_wire_scm_and_render_release() {
        use std::time::Instant;

        // 1. Wire serialize + parse (100,000 mensajes)
        let payload = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let t0 = Instant::now();
        let mut acc = 0usize;
        for i in 0..100_000u32 {
            let bytes = WaylandMessage::serialize(i, 1, &payload);
            let msg = WaylandMessage::parse(&bytes).unwrap();
            acc += msg.size;
        }
        let wire_dt = t0.elapsed();
        println!(
            "[bench] wire serialize+parse 100k msgs: {:?} ({:.2} M msgs/s, acc={})",
            wire_dt,
            100_000.0 / wire_dt.as_secs_f64() / 1e6,
            acc
        );

        // 2. SCM_RIGHTS FD-passing roundtrip (1,000 FDs)
        let (sock_a, sock_b) = UnixStream::pair().unwrap();
        let (pipe_r, _pipe_w) = io::pipe().unwrap();
        let msg = WaylandMessage::serialize(2, 0, &[0xAA, 0xBB, 0xCC, 0xDD]);
        let mut buf = [0u8; 64];
        let t1 = Instant::now();
        for _ in 0..1_000 {
            send_msg(&sock_a, &msg, &[pipe_r.as_fd()]).unwrap();
            let (_n, fds) = recv_msg(&sock_b, &mut buf).unwrap();
            assert_eq!(fds.len(), 1);
        }
        let scm_dt = t1.elapsed();
        println!(
            "[bench] SCM_RIGHTS 1k FDs roundtrip: {:?} ({:.2} us/FD)",
            scm_dt,
            scm_dt.as_secs_f64() * 1e6 / 1_000.0
        );

        // 3. Software framebuffer composition 1024x768 con 4 ventanas + taskbar (200 frames)
        let mut wm = WindowManager::default();
        let mut clients = HashMap::new();
        let mut client = ClientState::new(1);
        let shm_path =
            std::env::temp_dir().join(format!("rswaywm_bench_shm_{}.bin", std::process::id()));
        let pixels = vec![0x88u8; 400 * 300 * 4];
        {
            let mut f = OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .open(&shm_path)
                .unwrap();
            f.write_all(&pixels).unwrap();
            let fd = OwnedFd::from(f);
            client.shm.create_pool(1, fd, pixels.len() as i32).unwrap();
            client
                .shm
                .create_buffer(1, 2, 0, 400, 300, 400 * 4, 0)
                .unwrap();
        }
        clients.insert(1, client);

        for i in 0..4u32 {
            let sid = 10 + i;
            let tid = 20 + i;
            wm.create_window(1, sid, 30 + i, tid);
            wm.set_title(1, tid, format!("Ventana {}", i + 1));
            wm.attach_buffer(1, sid, Some(2));
            wm.commit_surface(1, sid, Some(400), Some(300));
        }

        let mut fb = Framebuffer::new(1024, 768);
        let t2 = Instant::now();
        for _ in 0..200 {
            render_frame(&mut fb, &wm, &clients, "15:30", &ThemeConfig::default());
        }
        let render_dt = t2.elapsed();
        println!(
            "[bench] render_frame 1024x768 (4 ventanas SHM) 200 frames: {:?} ({:.2} ms/frame, {:.1} FPS)",
            render_dt,
            render_dt.as_secs_f64() * 1e3 / 200.0,
            200.0 / render_dt.as_secs_f64()
        );

        let _ = std::fs::remove_file(shm_path);
    }
}
