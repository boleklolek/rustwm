//! Soporte XWayland bajo demanda (lazy spawn + gestor básico de ventanas X11 en Rust puro).
//!
//! Crea el socket `/tmp/.X11-unix/X<N>` sin lanzar `Xwayland` hasta que un cliente X11
//! intente conectarse. Al recibir conexión, lanza `Xwayland -rootless -terminate -wm <fd> -listenfd <fd>`
//! conectado al compositor vía `WAYLAND_SOCKET`.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

unsafe extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}

const F_SETFD: i32 = 2;

const X11_EVENT_CREATE_NOTIFY: u8 = 16;
const X11_EVENT_DESTROY_NOTIFY: u8 = 17;
const X11_EVENT_UNMAP_NOTIFY: u8 = 18;
const X11_EVENT_MAP_REQUEST: u8 = 20;
const X11_EVENT_CONFIGURE_REQUEST: u8 = 23;
const X11_EVENT_PROPERTY_NOTIFY: u8 = 28;
const X11_EVENT_CLIENT_MESSAGE: u8 = 33;

const SUBSTRUCTURE_REDIRECT_MASK: u32 = 0x0010_0000;
const SUBSTRUCTURE_NOTIFY_MASK: u32 = 0x0008_0000;
const PROPERTY_CHANGE_MASK: u32 = 0x0040_0000;
const XA_WM_NAME: u32 = 39;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct X11WindowInfo {
    pub xwin: u32,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub override_redirect: bool,
    pub wl_surface_id: Option<u32>,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XWaylandEvent {
    MapSurface {
        xwin: u32,
        wl_surface_id: u32,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    UnmapWindow {
        xwin: u32,
    },
    TitleChanged {
        xwin: u32,
        title: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupPhase {
    NeedHeader,
    NeedBody(usize),
    Ready,
}

pub struct XWaylandManager {
    pub display_num: u32,
    socket_path: PathBuf,
    child: Option<Child>,
    wm_stream: Option<UnixStream>,
    pub wl_client_id: Option<u64>,
    setup_phase: SetupPhase,
    rx_buf: Vec<u8>,
    root_window: u32,
    next_seq: u16,
    pending_atoms: Vec<(u16, &'static str)>,
    pending_props: HashMap<u16, u32>,
    atom_wl_surface_id: Option<u32>,
    atom_wm_protocols: Option<u32>,
    atom_wm_delete_window: Option<u32>,
    atom_net_wm_name: Option<u32>,
    pub windows: HashMap<u32, X11WindowInfo>,
}

impl Drop for XWaylandManager {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_file(&self.socket_path);
        let _ = fs::remove_file(format!("/tmp/.X{}-lock", self.display_num));
    }
}

impl XWaylandManager {
    /// Reserva un número de display X11 libre (`:10..:31`) sin iniciar `Xwayland` aún.
    pub fn new_lazy() -> io::Result<Self> {
        let _ = fs::create_dir_all("/tmp/.X11-unix");
        for num in 10..=31u32 {
            let lock_path = PathBuf::from(format!("/tmp/.X{num}-lock"));
            let sock_path = PathBuf::from(format!("/tmp/.X11-unix/X{num}"));
            if lock_path.exists() || sock_path.exists() {
                continue;
            }
            return Ok(Self {
                display_num: num,
                socket_path: sock_path,
                child: None,
                wm_stream: None,
                wl_client_id: None,
                setup_phase: SetupPhase::NeedHeader,
                rx_buf: Vec::new(),
                root_window: 0,
                next_seq: 1,
                pending_atoms: Vec::new(),
                pending_props: HashMap::new(),
                atom_wl_surface_id: None,
                atom_wm_protocols: None,
                atom_wm_delete_window: None,
                atom_net_wm_name: None,
                windows: HashMap::new(),
            });
        }
        Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "no se encontró display X11 libre (:10..:31)",
        ))
    }

    pub fn display_env(&self) -> String {
        format!(":{}", self.display_num)
    }

    pub fn wm_fd(&self) -> Option<RawFd> {
        self.wm_stream.as_ref().map(|s| s.as_raw_fd())
    }

    pub fn is_running(&self) -> bool {
        self.child.is_some()
    }

    /// Lanza `Xwayland` bajo demanda y devuelve el `UnixStream` Wayland del servidor X.
    pub fn spawn_on_demand(&mut self, wl_client_id: u64) -> io::Result<UnixStream> {
        if self.child.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Xwayland ya está en ejecución",
            ));
        }

        let (comp_wl, xwl_wl) = UnixStream::pair()?;
        let (comp_wm, xwl_wm) = UnixStream::pair()?;
        comp_wl.set_nonblocking(true)?;
        comp_wm.set_nonblocking(true)?;

        let xwl_wl_fd = xwl_wl.as_raw_fd();
        let xwl_wm_fd = xwl_wm.as_raw_fd();
        let disp = self.display_env();

        let mut cmd = Command::new("Xwayland");
        cmd.arg(&disp)
            .arg("-rootless")
            .arg("-terminate")
            .arg("-wm")
            .arg(xwl_wm_fd.to_string())
            .env("WAYLAND_SOCKET", xwl_wl_fd.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());

        // Limpia FD_CLOEXEC en los FDs heredados por Xwayland.
        unsafe {
            cmd.pre_exec(move || {
                fcntl(xwl_wl_fd, F_SETFD, 0);
                fcntl(xwl_wm_fd, F_SETFD, 0);
                Ok(())
            });
        }

        let child = cmd.spawn()?;
        drop(xwl_wl);
        drop(xwl_wm);

        self.child = Some(child);
        self.wl_client_id = Some(wl_client_id);
        self.setup_phase = SetupPhase::NeedHeader;
        self.rx_buf.clear();
        self.next_seq = 1;
        self.pending_atoms.clear();

        // Inicia handshake X11 little-endian en el socket WM.
        let mut wm_stream = comp_wm;
        let setup_req = [b'l', 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        wm_stream.write_all(&setup_req)?;
        self.wm_stream = Some(wm_stream);

        Ok(comp_wl)
    }

    /// Lee mensajes del socket X11 WM (`-wm`) y devuelve eventos de alto nivel para el compositor.
    pub fn poll_wm_events(&mut self) -> Vec<XWaylandEvent> {
        let mut out = Vec::new();
        let Some(stream) = self.wm_stream.as_mut() else {
            return out;
        };
        let mut tmp = [0u8; 4096];
        loop {
            match stream.read(&mut tmp) {
                Ok(0) => {
                    self.wm_stream = None;
                    self.child = None;
                    break;
                }
                Ok(n) => self.rx_buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.wm_stream = None;
                    break;
                }
            }
        }
        self.process_rx_buffer(&mut out);
        out
    }

    fn process_rx_buffer(&mut self, out: &mut Vec<XWaylandEvent>) {
        loop {
            match self.setup_phase {
                SetupPhase::NeedHeader => {
                    if self.rx_buf.len() < 8 {
                        break;
                    }
                    let status = self.rx_buf[0];
                    let extra_words =
                        u16::from_le_bytes([self.rx_buf[6], self.rx_buf[7]]) as usize;
                    if status != 1 {
                        self.rx_buf.clear();
                        break;
                    }
                    self.setup_phase = SetupPhase::NeedBody(8 + extra_words * 4);
                }
                SetupPhase::NeedBody(total) => {
                    if self.rx_buf.len() < total {
                        break;
                    }
                    let body: Vec<u8> = self.rx_buf.drain(..total).collect();
                    self.on_setup_reply(&body);
                    self.setup_phase = SetupPhase::Ready;
                }
                SetupPhase::Ready => {
                    if self.rx_buf.len() < 32 {
                        break;
                    }
                    if self.rx_buf[0] == 1 {
                        let extra_words = u32::from_le_bytes([
                            self.rx_buf[4],
                            self.rx_buf[5],
                            self.rx_buf[6],
                            self.rx_buf[7],
                        ]) as usize;
                        let total = 32 + extra_words * 4;
                        if self.rx_buf.len() < total {
                            break;
                        }
                        let pkt: [u8; 32] = self.rx_buf[..32].try_into().unwrap();
                        let extra: Vec<u8> = self.rx_buf[32..total].to_vec();
                        self.rx_buf.drain(..total);
                        self.handle_x11_reply(&pkt, &extra, out);
                    } else {
                        let pkt: [u8; 32] = self.rx_buf[..32].try_into().unwrap();
                        self.rx_buf.drain(..32);
                        self.handle_x11_packet(&pkt, out);
                    }
                }
            }
        }
    }

    fn on_setup_reply(&mut self, body: &[u8]) {
        if body.len() < 40 {
            return;
        }
        let vendor_len = u16::from_le_bytes([body[24], body[25]]) as usize;
        let num_formats = body[29] as usize;
        let vendor_padded = (vendor_len + 3) & !3;
        let root_off = 40 + vendor_padded + num_formats * 8;
        if body.len() >= root_off + 4 {
            self.root_window = u32::from_le_bytes(body[root_off..root_off + 4].try_into().unwrap());
        }

        if self.root_window != 0 {
            self.send_select_root_events(self.root_window);
            self.send_intern_atom("WL_SURFACE_ID");
            self.send_intern_atom("WM_PROTOCOLS");
            self.send_intern_atom("WM_DELETE_WINDOW");
            self.send_intern_atom("_NET_WM_NAME");
        }
    }

    fn handle_x11_reply(&mut self, pkt: &[u8; 32], extra: &[u8], out: &mut Vec<XWaylandEvent>) {
        let seq = u16::from_le_bytes([pkt[2], pkt[3]]);
        if let Some(pos) = self.pending_atoms.iter().position(|(s, _)| *s == seq) {
            let atom = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
            let (_, name) = self.pending_atoms.remove(pos);
            match name {
                "WL_SURFACE_ID" => self.atom_wl_surface_id = Some(atom),
                "WM_PROTOCOLS" => self.atom_wm_protocols = Some(atom),
                "WM_DELETE_WINDOW" => self.atom_wm_delete_window = Some(atom),
                "_NET_WM_NAME" => self.atom_net_wm_name = Some(atom),
                _ => {}
            }
            return;
        }
        if let Some(xwin) = self.pending_props.remove(&seq) {
            let format = pkt[1];
            let val_len = u32::from_le_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]) as usize;
            if format == 8 && val_len > 0 && val_len <= extra.len() {
                let title = String::from_utf8_lossy(&extra[..val_len]).trim().to_string();
                if !title.is_empty() {
                    if let Some(win) = self.windows.get_mut(&xwin) {
                        win.title = title.clone();
                    }
                    out.push(XWaylandEvent::TitleChanged { xwin, title });
                }
            }
        }
    }

    fn handle_x11_packet(&mut self, pkt: &[u8; 32], out: &mut Vec<XWaylandEvent>) {
        let code = pkt[0] & 0x7F;

        match code {
            X11_EVENT_CREATE_NOTIFY => {
                let xwin = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                let x = i16::from_le_bytes([pkt[12], pkt[13]]);
                let y = i16::from_le_bytes([pkt[14], pkt[15]]);
                let width = u16::from_le_bytes([pkt[16], pkt[17]]);
                let height = u16::from_le_bytes([pkt[18], pkt[19]]);
                let override_redirect = pkt[22] != 0;
                self.windows.insert(
                    xwin,
                    X11WindowInfo {
                        xwin,
                        x,
                        y,
                        width,
                        height,
                        override_redirect,
                        wl_surface_id: None,
                        title: format!("X11:{xwin:#x}"),
                    },
                );
            }
            X11_EVENT_DESTROY_NOTIFY | X11_EVENT_UNMAP_NOTIFY => {
                let xwin = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                if code == X11_EVENT_DESTROY_NOTIFY {
                    self.windows.remove(&xwin);
                }
                out.push(XWaylandEvent::UnmapWindow { xwin });
            }
            X11_EVENT_MAP_REQUEST => {
                let xwin = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                self.send_select_window_props(xwin);
                self.send_map_window(xwin);
                let title_atom = self.atom_net_wm_name.unwrap_or(XA_WM_NAME);
                self.send_get_property(xwin, title_atom);
                if title_atom != XA_WM_NAME {
                    self.send_get_property(xwin, XA_WM_NAME);
                }
            }
            X11_EVENT_PROPERTY_NOTIFY => {
                let xwin = u32::from_le_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
                let atom = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                if atom == XA_WM_NAME || self.atom_net_wm_name == Some(atom) {
                    self.send_get_property(xwin, atom);
                }
            }
            X11_EVENT_CONFIGURE_REQUEST => {
                let xwin = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                let x = i16::from_le_bytes([pkt[16], pkt[17]]);
                let y = i16::from_le_bytes([pkt[18], pkt[19]]);
                let w = u16::from_le_bytes([pkt[20], pkt[21]]);
                let h = u16::from_le_bytes([pkt[22], pkt[23]]);
                let mask = u16::from_le_bytes([pkt[26], pkt[27]]);
                if let Some(win) = self.windows.get_mut(&xwin) {
                    if (mask & 1) != 0 {
                        win.x = x;
                    }
                    if (mask & 2) != 0 {
                        win.y = y;
                    }
                    if (mask & 4) != 0 {
                        win.width = w;
                    }
                    if (mask & 8) != 0 {
                        win.height = h;
                    }
                }
                self.send_configure_window(xwin, x, y, w.max(1), h.max(1), mask & 0x0F);
            }
            X11_EVENT_CLIENT_MESSAGE => {
                let xwin = u32::from_le_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
                let msg_type = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                if self.atom_wl_surface_id == Some(msg_type) {
                    let wl_surface_id = u32::from_le_bytes([pkt[12], pkt[13], pkt[14], pkt[15]]);
                    if let Some(win) = self.windows.get_mut(&xwin) {
                        win.wl_surface_id = Some(wl_surface_id);
                        out.push(XWaylandEvent::MapSurface {
                            xwin,
                            wl_surface_id,
                            x: win.x as i32,
                            y: win.y as i32,
                            width: win.width.max(1) as u32,
                            height: win.height.max(1) as u32,
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn alloc_seq(&mut self) -> u16 {
        let s = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        s
    }

    fn send_x11(&mut self, bytes: &[u8]) {
        if let Some(stream) = self.wm_stream.as_mut() {
            let _ = stream.write_all(bytes);
        }
    }

    fn send_select_root_events(&mut self, root: u32) {
        let _ = self.alloc_seq();
        let mut req = [0u8; 16];
        req[0] = 2; // ChangeWindowAttributes
        req[2..4].copy_from_slice(&4u16.to_le_bytes());
        req[4..8].copy_from_slice(&root.to_le_bytes());
        req[8..12].copy_from_slice(&0x0800u32.to_le_bytes()); // CWEventMask
        req[12..16].copy_from_slice(
            &(SUBSTRUCTURE_REDIRECT_MASK | SUBSTRUCTURE_NOTIFY_MASK).to_le_bytes(),
        );
        self.send_x11(&req);
    }

    fn send_intern_atom(&mut self, name: &'static str) {
        let seq = self.alloc_seq();
        self.pending_atoms.push((seq, name));
        let nlen = name.len();
        let padded = (nlen + 3) & !3;
        let words = (8 + padded) / 4;
        let mut req = vec![0u8; 8 + padded];
        req[0] = 16; // InternAtom
        req[1] = 0; // only_if_exists = false
        req[2..4].copy_from_slice(&(words as u16).to_le_bytes());
        req[4..6].copy_from_slice(&(nlen as u16).to_le_bytes());
        req[8..8 + nlen].copy_from_slice(name.as_bytes());
        self.send_x11(&req);
    }

    fn send_map_window(&mut self, xwin: u32) {
        let _ = self.alloc_seq();
        let mut req = [0u8; 8];
        req[0] = 8; // MapWindow
        req[2..4].copy_from_slice(&2u16.to_le_bytes());
        req[4..8].copy_from_slice(&xwin.to_le_bytes());
        self.send_x11(&req);
    }

    fn send_select_window_props(&mut self, xwin: u32) {
        let _ = self.alloc_seq();
        let mut req = [0u8; 16];
        req[0] = 2; // ChangeWindowAttributes
        req[2..4].copy_from_slice(&4u16.to_le_bytes());
        req[4..8].copy_from_slice(&xwin.to_le_bytes());
        req[8..12].copy_from_slice(&0x0800u32.to_le_bytes()); // CWEventMask
        req[12..16].copy_from_slice(&PROPERTY_CHANGE_MASK.to_le_bytes());
        self.send_x11(&req);
    }

    fn send_get_property(&mut self, xwin: u32, atom: u32) {
        let seq = self.alloc_seq();
        self.pending_props.insert(seq, xwin);
        let mut req = [0u8; 24];
        req[0] = 20; // GetProperty
        req[1] = 0; // delete = false
        req[2..4].copy_from_slice(&6u16.to_le_bytes());
        req[4..8].copy_from_slice(&xwin.to_le_bytes());
        req[8..12].copy_from_slice(&atom.to_le_bytes());
        req[12..16].copy_from_slice(&0u32.to_le_bytes()); // AnyPropertyType
        req[16..20].copy_from_slice(&0u32.to_le_bytes()); // long_offset = 0
        req[20..24].copy_from_slice(&64u32.to_le_bytes()); // long_length = 256 bytes
        self.send_x11(&req);
    }

    fn send_configure_window(
        &mut self,
        xwin: u32,
        x: i16,
        y: i16,
        w: u16,
        h: u16,
        mask: u16,
    ) {
        let _ = self.alloc_seq();
        let mut vals = Vec::new();
        if (mask & 1) != 0 {
            vals.extend_from_slice(&(x as i32).to_le_bytes());
        }
        if (mask & 2) != 0 {
            vals.extend_from_slice(&(y as i32).to_le_bytes());
        }
        if (mask & 4) != 0 {
            vals.extend_from_slice(&(w as u32).to_le_bytes());
        }
        if (mask & 8) != 0 {
            vals.extend_from_slice(&(h as u32).to_le_bytes());
        }
        let words = 3 + vals.len() / 4;
        let mut req = Vec::with_capacity(words * 4);
        req.push(12); // ConfigureWindow
        req.push(0);
        req.extend_from_slice(&(words as u16).to_le_bytes());
        req.extend_from_slice(&xwin.to_le_bytes());
        req.extend_from_slice(&mask.to_le_bytes());
        req.extend_from_slice(&0u16.to_le_bytes());
        req.extend_from_slice(&vals);
        self.send_x11(&req);
    }

    /// Sincroniza el foco de entrada X11 (`SetInputFocus`, opcode 42) sobre `xwin`.
    pub fn set_input_focus(&mut self, xwin: u32) {
        let _ = self.alloc_seq();
        let mut req = [0u8; 12];
        req[0] = 42; // SetInputFocus
        req[1] = 1; // revert_to = PointerRoot
        req[2..4].copy_from_slice(&3u16.to_le_bytes());
        req[4..8].copy_from_slice(&xwin.to_le_bytes());
        req[8..12].copy_from_slice(&0u32.to_le_bytes()); // CurrentTime
        self.send_x11(&req);
    }

    /// Actualiza posición y tamaño de una ventana X11 (`ConfigureWindow`).
    pub fn configure_window(&mut self, xwin: u32, x: i16, y: i16, w: u16, h: u16) {
        self.send_configure_window(xwin, x, y, w.max(1), h.max(1), 0x0F);
    }

    /// Cierra una ventana X11 enviando `WM_DELETE_WINDOW` (`SendEvent`) o `DestroyWindow`.
    pub fn close_window(&mut self, xwin: u32) {
        if let (Some(wm_protocols), Some(wm_delete)) =
            (self.atom_wm_protocols, self.atom_wm_delete_window)
        {
            let _ = self.alloc_seq();
            let mut req = [0u8; 44];
            req[0] = 25; // SendEvent
            req[1] = 0; // propagate = false
            req[2..4].copy_from_slice(&11u16.to_le_bytes()); // 44 / 4 = 11 words
            req[4..8].copy_from_slice(&xwin.to_le_bytes()); // destination
            req[8..12].copy_from_slice(&0u32.to_le_bytes()); // event_mask = NoEventMask
            // Embedded 32-byte ClientMessage event at offset 12..44:
            req[12] = X11_EVENT_CLIENT_MESSAGE;
            req[13] = 32; // format = 32
            req[16..20].copy_from_slice(&xwin.to_le_bytes());
            req[20..24].copy_from_slice(&wm_protocols.to_le_bytes());
            req[24..28].copy_from_slice(&wm_delete.to_le_bytes());
            req[28..32].copy_from_slice(&0u32.to_le_bytes()); // CurrentTime
            self.send_x11(&req);
            return;
        }
        let _ = self.alloc_seq();
        let mut req = [0u8; 8];
        req[0] = 4; // DestroyWindow
        req[2..4].copy_from_slice(&2u16.to_le_bytes());
        req[4..8].copy_from_slice(&xwin.to_le_bytes());
        self.send_x11(&req);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_wm_setup_intern_atom_and_wl_surface_id() {
        let (mut server, client) = UnixStream::pair().unwrap();
        client.set_nonblocking(true).unwrap();
        let mut mgr = XWaylandManager {
            display_num: 19,
            socket_path: PathBuf::from("/tmp/.X11-unix/X19-test"),
            child: None,
            wm_stream: Some(client),
            wl_client_id: Some(99),
            setup_phase: SetupPhase::NeedHeader,
            rx_buf: Vec::new(),
            root_window: 0,
            next_seq: 1,
            pending_atoms: Vec::new(),
            pending_props: HashMap::new(),
            atom_wl_surface_id: None,
            atom_wm_protocols: None,
            atom_wm_delete_window: None,
            atom_net_wm_name: None,
            windows: HashMap::new(),
        };

        // Simular Setup Reply (status=1, extra_words=10 -> 48 bytes total, root=0x100)
        let mut setup = vec![0u8; 48];
        setup[0] = 1;
        setup[6..8].copy_from_slice(&10u16.to_le_bytes());
        setup[40..44].copy_from_slice(&0x100u32.to_le_bytes());
        server.write_all(&setup).unwrap();

        let evs = mgr.poll_wm_events();
        assert!(evs.is_empty());
        assert_eq!(mgr.root_window, 0x100);
        assert_eq!(mgr.pending_atoms.len(), 4);

        // Simular InternAtom reply para WL_SURFACE_ID (seq=2 -> atom=500)
        let wl_seq = mgr.pending_atoms[0].0;
        let mut reply = [0u8; 32];
        reply[0] = 1;
        reply[2..4].copy_from_slice(&wl_seq.to_le_bytes());
        reply[8..12].copy_from_slice(&500u32.to_le_bytes());
        server.write_all(&reply).unwrap();

        // Simular CreateNotify(xwin=0x200, 640x480) + ClientMessage(WL_SURFACE_ID=42)
        let mut cn = [0u8; 32];
        cn[0] = X11_EVENT_CREATE_NOTIFY;
        cn[8..12].copy_from_slice(&0x200u32.to_le_bytes());
        cn[16..18].copy_from_slice(&640u16.to_le_bytes());
        cn[18..20].copy_from_slice(&480u16.to_le_bytes());
        server.write_all(&cn).unwrap();

        let mut cm = [0u8; 32];
        cm[0] = X11_EVENT_CLIENT_MESSAGE;
        cm[4..8].copy_from_slice(&0x200u32.to_le_bytes());
        cm[8..12].copy_from_slice(&500u32.to_le_bytes());
        cm[12..16].copy_from_slice(&42u32.to_le_bytes());
        server.write_all(&cm).unwrap();

        let evs2 = mgr.poll_wm_events();
        assert_eq!(
            evs2,
            vec![XWaylandEvent::MapSurface {
                xwin: 0x200,
                wl_surface_id: 42,
                x: 0,
                y: 0,
                width: 640,
                height: 480,
            }]
        );

        mgr.set_input_focus(0x200);
        mgr.configure_window(0x200, 100, 80, 800, 600);
        let mut out_bytes = [0u8; 128];
        server.set_nonblocking(true).unwrap();
        let n = server.read(&mut out_bytes).unwrap();
        assert!(n >= 40);
    }
}
