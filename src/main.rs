mod backend;
mod panel;
mod protocol;
mod script_bridge;
mod wire;
mod wm;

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

use backend::drm::DrmOutput;
use backend::evdev::{BTN_LEFT, EvdevManager, InputAction};
use backend::ppm::{DirtyRect, Framebuffer, draw_text_5x7, render_frame};
use panel::{current_clock_hhmm, ms_until_next_minute};
use protocol::data_device::{
    ClipboardState, DataDeviceAction, send_data_device_clear_selection,
    send_data_device_offer_and_selection, send_data_source_cancelled, send_data_source_send,
};
use protocol::{ClientState, ObjectKind};
use protocol::seat::{
    send_keyboard_enter, send_keyboard_key, send_keyboard_leave, send_keyboard_modifiers,
    send_pointer_button, send_pointer_enter, send_pointer_leave, send_pointer_motion,
};
use protocol::xdg::{send_toplevel_close, send_toplevel_configure};
use script_bridge::{NoopScriptRuntime, RustrixRuntime, ScriptRuntime, WmEvent, dispatch_events};
use wire::{WaylandMessage, recv_msg};
use wm::{
    ClickEffect, HitTarget, RESIZE_BOTTOM, RESIZE_LEFT, RESIZE_RIGHT, RESIZE_TOP, WindowManager,
    WmAction,
};

#[derive(Clone, Copy)]
enum DragMode {
    Move {
        id: u32,
        start_cx: i32,
        start_cy: i32,
        orig_x: i32,
        orig_y: i32,
    },
    Resize {
        id: u32,
        edges: u8,
        start_cx: i32,
        start_cy: i32,
        orig_x: i32,
        orig_y: i32,
        orig_w: i32,
        orig_h: i32,
    },
}

fn spawn_wayland_app(cmd: &str, socket_name: &str) {
    let candidates: &[&str] = if cmd == "terminal" {
        &["alacritty", "kitty", "gnome-terminal", "xterm"]
    } else {
        &[cmd]
    };

    for bin in candidates {
        if Command::new(bin)
            .env("WAYLAND_DISPLAY", socket_name)
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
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

fn send_clipboard_to_client(
    cid: u64,
    clipboard: &ClipboardState,
    streams: &HashMap<u64, UnixStream>,
    clients: &mut HashMap<u64, ClientState>,
) {
    let Some(stream) = streams.get(&cid) else {
        return;
    };
    let Some(client) = clients.get_mut(&cid) else {
        return;
    };
    let dev_ids = client.data_device_ids.clone();
    if let (Some(owner_cid), Some(source_id)) = (clipboard.owner_client_id, clipboard.source_id)
        && !clipboard.mime_types.is_empty()
    {
        for dev_id in dev_ids {
            let offer_id = client.alloc_server_id();
            client.objects.insert(offer_id, ObjectKind::DataOffer);
            client.data_offers.insert(offer_id, (owner_cid, source_id));
            let _ = send_data_device_offer_and_selection(
                stream,
                dev_id,
                offer_id,
                &clipboard.mime_types,
            );
        }
    } else {
        for dev_id in dev_ids {
            let _ = send_data_device_clear_selection(stream, dev_id);
        }
    }
}

fn sync_keyboard_focus(
    wm: &WindowManager,
    streams: &HashMap<u64, UnixStream>,
    clients: &HashMap<u64, ClientState>,
    keyboard_focused_surface: &mut Option<(u64, u32)>,
    input_serial: &mut u32,
    mods_depressed: u32,
    mods_locked: u32,
) {
    let desired = wm
        .focused_window
        .and_then(|fid| wm.windows.iter().find(|w| w.id == fid))
        .map(|w| (w.client_id, w.surface_id));

    if *keyboard_focused_surface == desired {
        return;
    }

    if let Some((old_cid, old_sid)) = *keyboard_focused_surface
        && let (Some(old_stream), Some(old_client)) = (streams.get(&old_cid), clients.get(&old_cid))
    {
        *input_serial += 1;
        for &kid in &old_client.keyboard_ids {
            let _ = send_keyboard_leave(old_stream, kid, *input_serial, old_sid);
        }
    }

    *keyboard_focused_surface = desired;

    if let Some((new_cid, new_sid)) = desired
        && let (Some(new_stream), Some(new_client)) = (streams.get(&new_cid), clients.get(&new_cid))
    {
        *input_serial += 1;
        let serial = *input_serial;
        for &kid in &new_client.keyboard_ids {
            let _ = send_keyboard_enter(new_stream, kid, serial, new_sid);
            let _ = send_keyboard_modifiers(new_stream, kid, serial, mods_depressed, 0, mods_locked, 0);
        }
    }
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    let use_drm = args.iter().any(|a| a == "--drm");
    let quiet = args.iter().any(|a| a == "--quiet");
    let no_script = args.iter().any(|a| a == "--no-script");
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

    let runtime_dir = env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".to_string());
    let socket_name = "wayland-9";
    let socket_path = PathBuf::from(&runtime_dir).join(socket_name);
    let ppm_path = PathBuf::from(&runtime_dir).join("rswaywm_frame.ppm");

    if socket_path.exists() {
        fs::remove_file(&socket_path)?;
    }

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

    let mut wm = WindowManager::default();
    wm.set_screen_size(fb_w as i32, fb_h as i32);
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
    let mut streams: HashMap<u64, UnixStream> = HashMap::new();
    let mut clients: HashMap<u64, ClientState> = HashMap::new();
    let mut next_client_id: u64 = 1;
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
    let mut prev_cursor = (cursor_x, cursor_y);

    if let Some(drm) = drm_output.as_mut() {
        let theme = script_runtime.theme();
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
                        clients.insert(cid, ClientState::new(cid));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(err) => {
                        eprintln!("[!] Fallo al aceptar cliente: {err}");
                        break;
                    }
                }
            }
        }

        let mut frame_dirty = false;
        let mut cursor_dirty = false;
        let mut to_remove = Vec::new();

        if ready == 0 && use_drm {
            let now_clock = current_clock_hhmm();
            if now_clock != last_clock {
                last_clock = now_clock;
                frame_dirty = true;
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
                    frame_dirty = true;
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
        for &cid in &client_ids {
            let Some(actions) = clients.get_mut(&cid).map(ClientState::drain_data_actions) else {
                continue;
            };
            for action in actions {
                match action {
                    DataDeviceAction::SetSelection {
                        source_id,
                        mime_types,
                    } => {
                        if let (Some(old_cid), Some(old_src)) =
                            (clipboard.owner_client_id, clipboard.source_id)
                            && (old_cid, old_src) != (cid, source_id)
                            && let Some(old_stream) = streams.get(&old_cid)
                        {
                            let _ = send_data_source_cancelled(old_stream, old_src);
                        }
                        clipboard.owner_client_id = Some(cid);
                        clipboard.source_id = Some(source_id);
                        clipboard.mime_types = mime_types;
                        if let Some((focus_cid, _)) = keyboard_focused_surface {
                            send_clipboard_to_client(
                                focus_cid,
                                &clipboard,
                                &streams,
                                &mut clients,
                            );
                        }
                    }
                    DataDeviceAction::ClearSelection => {
                        if clipboard.owner_client_id == Some(cid) {
                            clipboard = ClipboardState::default();
                            if let Some((focus_cid, _)) = keyboard_focused_surface {
                                send_clipboard_to_client(
                                    focus_cid,
                                    &clipboard,
                                    &streams,
                                    &mut clients,
                                );
                            }
                        }
                    }
                    DataDeviceAction::ForwardReceive {
                        target_client_id,
                        source_id,
                        mime_type,
                        fd,
                    } => {
                        if let Some(target_stream) = streams.get(&target_client_id) {
                            let _ = send_data_source_send(
                                target_stream,
                                source_id,
                                &mime_type,
                                &fd,
                            );
                        }
                    }
                }
            }
        }

        if let Some(idx) = drm_poll_idx
            && pollfds[idx].revents & POLLIN != 0
            && let Some(drm) = drm_output.as_mut()
            && drm.handle_flip_event()
            && drm.has_pending_damage()
        {
            drm.flush_pending(&fb, Some((cursor_x, cursor_y)));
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
                for act in coalesced {
                    match act {
                        InputAction::PointerMove { dx, dy } => {
                            cursor_x = (cursor_x + dx).clamp(0, fb_w as i32 - 1);
                            cursor_y = (cursor_y + dy).clamp(0, fb_h as i32 - 1);

                            match dragging {
                                Some(DragMode::Move {
                                    id: win_id,
                                    start_cx: sx,
                                    start_cy: sy,
                                    orig_x: ox,
                                    orig_y: oy,
                                }) => {
                                    wm.apply_action(WmAction::Move {
                                        id: win_id,
                                        x: ox + (cursor_x - sx),
                                        y: oy + (cursor_y - sy),
                                    });
                                    frame_dirty = true;
                                }
                                Some(DragMode::Resize {
                                    id: win_id,
                                    edges,
                                    start_cx,
                                    start_cy,
                                    orig_x,
                                    orig_y,
                                    orig_w,
                                    orig_h,
                                }) => {
                                    let dx = cursor_x - start_cx;
                                    let dy = cursor_y - start_cy;
                                    let mut new_x = orig_x;
                                    let mut new_y = orig_y;
                                    let mut new_w = orig_w;
                                    let mut new_h = orig_h;
                                    if edges & RESIZE_RIGHT != 0 {
                                        new_w = (orig_w + dx).max(160);
                                    } else if edges & RESIZE_LEFT != 0 {
                                        new_w = (orig_w - dx).max(160);
                                        new_x = orig_x + (orig_w - new_w);
                                    }
                                    if edges & RESIZE_BOTTOM != 0 {
                                        new_h = (orig_h + dy).max(100);
                                    } else if edges & RESIZE_TOP != 0 {
                                        new_h = (orig_h - dy).max(100);
                                        new_y = orig_y + (orig_h - new_h);
                                    }
                                    wm.apply_action(WmAction::Move {
                                        id: win_id,
                                        x: new_x,
                                        y: new_y,
                                    });
                                    wm.apply_action(WmAction::Resize {
                                        id: win_id,
                                        width: new_w as u32,
                                        height: new_h as u32,
                                    });
                                    if let Some(win) = wm.windows.iter().find(|w| w.id == win_id)
                                        && let (Some(stream), Some(client)) =
                                            (streams.get(&win.client_id), clients.get_mut(&win.client_id))
                                    {
                                        let serial = client.xdg.next_serial();
                                        let _ = send_toplevel_configure(
                                            stream,
                                            win.xdg_surface_id,
                                            win.toplevel_id,
                                            serial,
                                            new_w,
                                            new_h,
                                            false,
                                        );
                                    }
                                    frame_dirty = true;
                                }
                                None => {
                                    if let Some(HitTarget::ClientArea {
                                        id,
                                        surface_x,
                                        surface_y,
                                    }) = wm.hit_test(cursor_x, cursor_y, fb_w as i32, fb_h as i32)
                                        && let Some(win) = wm.windows.iter().find(|w| w.id == id)
                                        && let (Some(stream), Some(client)) =
                                            (streams.get(&win.client_id), clients.get(&win.client_id))
                                    {
                                        let target = (win.client_id, win.surface_id);
                                        if hovered_surface != Some(target) {
                                            if let Some((old_cid, old_sid)) = hovered_surface
                                                && let (Some(old_stream), Some(old_client)) =
                                                    (streams.get(&old_cid), clients.get(&old_cid))
                                            {
                                                input_serial += 1;
                                                for &pid in &old_client.pointer_ids {
                                                    let _ = send_pointer_leave(
                                                        old_stream,
                                                        pid,
                                                        input_serial,
                                                        old_sid,
                                                    );
                                                }
                                            }
                                            hovered_surface = Some(target);
                                            input_serial += 1;
                                            for &pid in &client.pointer_ids {
                                                let _ = send_pointer_enter(
                                                    stream,
                                                    pid,
                                                    input_serial,
                                                    win.surface_id,
                                                    surface_x,
                                                    surface_y,
                                                );
                                            }
                                        }
                                        for &pid in &client.pointer_ids {
                                            let _ = send_pointer_motion(
                                                stream, pid, time_ms, surface_x, surface_y,
                                            );
                                        }
                                    }
                                }
                            }
                            cursor_dirty = true;
                        }
                        InputAction::PointerButton { button, pressed } => {
                            if button == BTN_LEFT as u32 {
                                if pressed {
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
                                                });
                                            }
                                        }
                                        _ => {}
                                    }
                                    match wm.handle_left_click(
                                        cursor_x,
                                        cursor_y,
                                        fb_w as i32,
                                        fb_h as i32,
                                    ) {
                                        ClickEffect::Redraw => {
                                            frame_dirty = true;
                                        }
                                        ClickEffect::CloseWindow {
                                            client_id,
                                            toplevel_id,
                                        } => {
                                            let key = (client_id, toplevel_id);
                                            let already_requested = !pending_close.insert(key);
                                            let send_ok = streams
                                                .get(&client_id)
                                                .is_some_and(|s| send_toplevel_close(s, toplevel_id).is_ok());
                                            if already_requested || !send_ok {
                                                pending_close.remove(&key);
                                                wm.remove_by_toplevel(client_id, toplevel_id);
                                                frame_dirty = true;
                                            }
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
                                            frame_dirty = true;
                                        }
                                        ClickEffect::LaunchApp(app) => {
                                            spawn_wayland_app(&app, socket_name);
                                            frame_dirty = true;
                                        }
                                        ClickEffect::ExitSession => {
                                            RUNNING.store(false, Ordering::SeqCst);
                                        }
                                        ClickEffect::None => {}
                                    }
                                } else {
                                    dragging = None;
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
                                14 if pressed && ctrl_down && alt_down => {
                                    // Ctrl+Alt+Backspace cierra la sesión limpiamente
                                    RUNNING.store(false, Ordering::SeqCst);
                                }
                                2..=5 if pressed && alt_down => {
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
                                    frame_dirty = true;
                                }
                                _ => {}
                            }

                            let mods_depressed = (u32::from(shift_down) << 0)
                                | (u32::from(ctrl_down) << 2)
                                | (u32::from(alt_down) << 3);
                            let mods_locked = u32::from(caps_lock) << 1;
                            let mods_changed =
                                mods_depressed != prev_mods || mods_locked != prev_locked;

                            if pressed {
                                wm.pending_events.push(WmEvent::KeyPressed { keycode });
                            }
                            if let Some(fid) = wm.focused_window
                                && let Some(win) = wm.windows.iter().find(|w| w.id == fid)
                                && let (Some(stream), Some(client)) =
                                    (streams.get(&win.client_id), clients.get(&win.client_id))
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
                frame_dirty = true;
            }
        }

        if frame_dirty || cursor_dirty {
            if frame_dirty {
                let events = wm.drain_events();
                dispatch_events(script_runtime.as_mut(), &mut wm, &events);
                if wm.exit_requested {
                    RUNNING.store(false, Ordering::SeqCst);
                    break;
                }
                for cmd in wm.drain_spawns() {
                    spawn_wayland_app(&cmd, socket_name);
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
                last_clock = current_clock_hhmm();
                let theme = script_runtime.theme();
                render_frame(&mut fb, &wm, &clients, &last_clock, &theme);
                let damage = DirtyRect::full(fb_w, fb_h);

                if let Some(drm) = drm_output.as_mut() {
                    drm.present_rect(&fb, damage, Some((cursor_x, cursor_y)));
                } else if let Err(err) = fb.write_ppm(&ppm_path) {
                    eprintln!("[!] Error escribiendo PPM: {err}");
                } else if !quiet {
                    println!("    [ppm] Frame exportado a {:?}", ppm_path);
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
