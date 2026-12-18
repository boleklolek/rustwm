//! Puente de eventos y comandos entre el compositor y el motor JS `rustrix`.
//!
//! Carga `librustrix.so` dinámicamente mediante `dlopen`/`dlsym` de `libc` y
//! registra funciones nativas (`wm_focus`, `wm_maximize`, `wm_move`, `wm_spawn`,
//! `wm_set_theme`, etc.) manteniendo cero dependencias en `Cargo.toml`.

use std::ffi::{CStr, CString, c_char, c_double, c_int, c_void};
use std::io;
use std::path::Path;

use crate::backend::RenderBackendMode;
use crate::backend::ppm::ThemeConfig;
use crate::wm::{WindowManager, WmAction};

const RTLD_NOW: i32 = 2;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> i32;
    fn dlerror() -> *const c_char;
}

/// Eventos del compositor emitidos hacia el runtime de scripting (`rustrix`).
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WmEvent {
    WindowCreated { id: u32, title: String, app_id: String },
    WindowTitleChanged { id: u32, title: String },
    WindowClosed { id: u32 },
    WindowFocused { id: Option<u32> },
    KeyPressed { keycode: u32 },
}

/// Trait que implementan los runtimes de scripting.
pub trait ScriptRuntime {
    fn on_event(&mut self, event: &WmEvent) -> Vec<WmAction>;
    fn theme(&self) -> ThemeConfig {
        ThemeConfig::default()
    }
    fn render_mode(&self) -> RenderBackendMode {
        RenderBackendMode::Auto
    }
}

/// Runtime nulo por defecto cuando no hay scripts JS cargados.
#[derive(Debug, Default)]
pub struct NoopScriptRuntime;

impl ScriptRuntime for NoopScriptRuntime {
    fn on_event(&mut self, _event: &WmEvent) -> Vec<WmAction> {
        Vec::new()
    }
}

type FnContextNew = unsafe extern "C" fn() -> *mut c_void;
type FnContextFree = unsafe extern "C" fn(*mut c_void);
type FnEval = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type FnEvalFile = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type FnValueToString = unsafe extern "C" fn(*const c_void) -> *mut c_char;
type FnValueToNumber = unsafe extern "C" fn(*const c_void) -> c_double;
type FnValueUndefined = unsafe extern "C" fn() -> *mut c_void;
type FnValueFree = unsafe extern "C" fn(*mut c_void);
type FnFreeString = unsafe extern "C" fn(*mut c_char);
type NativeCallback =
    Option<unsafe extern "C" fn(*mut c_void, c_int, *const *const c_void, *mut c_void) -> *mut c_void>;
type FnSetFunction = unsafe extern "C" fn(*mut c_void, *const c_char, NativeCallback, *mut c_void);

struct ScriptHostState {
    queued_actions: Vec<WmAction>,
    theme: ThemeConfig,
    render_mode: RenderBackendMode,
    fn_value_to_number: FnValueToNumber,
    fn_value_to_string: FnValueToString,
    fn_free_string: FnFreeString,
    fn_value_undefined: FnValueUndefined,
}

impl ScriptHostState {
    unsafe fn arg_i32(&self, argc: c_int, argv: *const *const c_void, idx: usize) -> Option<i32> {
        if (idx as c_int) >= argc || argv.is_null() {
            return None;
        }
        // SAFETY: `idx < argc` y `argv` es un array válido de punteros.
        let val = unsafe { *argv.add(idx) };
        if val.is_null() {
            return None;
        }
        Some(unsafe { (self.fn_value_to_number)(val) } as i32)
    }

    unsafe fn arg_string(
        &self,
        argc: c_int,
        argv: *const *const c_void,
        idx: usize,
    ) -> Option<String> {
        if (idx as c_int) >= argc || argv.is_null() {
            return None;
        }
        let val = unsafe { *argv.add(idx) };
        if val.is_null() {
            return None;
        }
        unsafe {
            let c_str = (self.fn_value_to_string)(val);
            if c_str.is_null() {
                return None;
            }
            let s = CStr::from_ptr(c_str).to_string_lossy().into_owned();
            (self.fn_free_string)(c_str);
            Some(s)
        }
    }
}

fn parse_hex_color(s: &str) -> Option<u32> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    let rgb = u32::from_str_radix(hex, 16).ok()?;
    Some(0xFF00_0000 | rgb)
}

unsafe extern "C" fn js_wm_single_id(
    _ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
    kind: u8,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `userdata` es un `Box<ScriptHostState>` vivo mientras exista `RustrixRuntime`.
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    if let Some(id) = unsafe { host.arg_i32(argc, argv, 0) }
        && id > 0
    {
        let action = match kind {
            0 => WmAction::Focus(id as u32),
            1 => WmAction::Maximize(id as u32),
            2 => WmAction::Minimize(id as u32),
            _ => WmAction::Restore(id as u32),
        };
        host.queued_actions.push(action);
    }
    unsafe { (host.fn_value_undefined)() }
}

unsafe extern "C" fn js_wm_focus(
    ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    unsafe { js_wm_single_id(ctx, argc, argv, userdata, 0) }
}

unsafe extern "C" fn js_wm_maximize(
    ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    unsafe { js_wm_single_id(ctx, argc, argv, userdata, 1) }
}

unsafe extern "C" fn js_wm_minimize(
    ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    unsafe { js_wm_single_id(ctx, argc, argv, userdata, 2) }
}

unsafe extern "C" fn js_wm_restore(
    ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    unsafe { js_wm_single_id(ctx, argc, argv, userdata, 3) }
}

unsafe extern "C" fn js_wm_switch_workspace(
    _ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `userdata` es un `Box<ScriptHostState>` vivo mientras exista `RustrixRuntime`.
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    if let Some(ws) = unsafe { host.arg_i32(argc, argv, 0) }
        && ws >= 0
    {
        host.queued_actions
            .push(WmAction::SwitchWorkspace(ws as usize));
    }
    unsafe { (host.fn_value_undefined)() }
}

unsafe extern "C" fn js_wm_move_to_workspace(
    _ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `userdata` es un `Box<ScriptHostState>` vivo mientras exista `RustrixRuntime`.
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    if let (Some(id), Some(ws)) = (
        unsafe { host.arg_i32(argc, argv, 0) },
        unsafe { host.arg_i32(argc, argv, 1) },
    ) && id > 0
        && ws >= 0
    {
        host.queued_actions.push(WmAction::MoveWindowToWorkspace {
            id: id as u32,
            workspace: ws as usize,
        });
    }
    unsafe { (host.fn_value_undefined)() }
}

unsafe extern "C" fn js_wm_move(
    _ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    if let (Some(id), Some(x), Some(y)) = unsafe {
        (
            host.arg_i32(argc, argv, 0),
            host.arg_i32(argc, argv, 1),
            host.arg_i32(argc, argv, 2),
        )
    } && id > 0
    {
        host.queued_actions.push(WmAction::Move {
            id: id as u32,
            x,
            y,
        });
    }
    unsafe { (host.fn_value_undefined)() }
}

unsafe extern "C" fn js_wm_resize(
    _ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    if let (Some(id), Some(w), Some(h)) = unsafe {
        (
            host.arg_i32(argc, argv, 0),
            host.arg_i32(argc, argv, 1),
            host.arg_i32(argc, argv, 2),
        )
    } && id > 0
        && w > 0
        && h > 0
    {
        host.queued_actions.push(WmAction::Resize {
            id: id as u32,
            width: w as u32,
            height: h as u32,
        });
    }
    unsafe { (host.fn_value_undefined)() }
}

unsafe extern "C" fn js_wm_spawn(
    _ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    if let Some(cmd) = unsafe { host.arg_string(argc, argv, 0) }
        && !cmd.trim().is_empty()
    {
        host.queued_actions.push(WmAction::Spawn(cmd));
    }
    unsafe { (host.fn_value_undefined)() }
}

unsafe extern "C" fn js_wm_exit(
    _ctx: *mut c_void,
    _argc: c_int,
    _argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    host.queued_actions.push(WmAction::ExitSession);
    unsafe { (host.fn_value_undefined)() }
}

unsafe extern "C" fn js_wm_set_theme(
    _ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    if let Some(s) = unsafe { host.arg_string(argc, argv, 0) }
        && let Some(c) = parse_hex_color(&s)
    {
        host.theme.desktop_bg = c;
    }
    if let Some(s) = unsafe { host.arg_string(argc, argv, 1) }
        && let Some(c) = parse_hex_color(&s)
    {
        host.theme.titlebar_active = c;
    }
    if let Some(s) = unsafe { host.arg_string(argc, argv, 2) }
        && let Some(c) = parse_hex_color(&s)
    {
        host.theme.taskbar_bg = c;
    }
    unsafe { (host.fn_value_undefined)() }
}

unsafe extern "C" fn js_wm_set_render_mode(
    _ctx: *mut c_void,
    argc: c_int,
    argv: *const *const c_void,
    userdata: *mut c_void,
) -> *mut c_void {
    if userdata.is_null() {
        return std::ptr::null_mut();
    }
    let host = unsafe { &mut *(userdata as *mut ScriptHostState) };
    if let Some(s) = unsafe { host.arg_string(argc, argv, 0) }
        && let Some(mode) = RenderBackendMode::parse(&s)
    {
        host.render_mode = mode;
    }
    unsafe { (host.fn_value_undefined)() }
}

/// Adaptador dinámico hacia `librustrix.so` vía `dlopen`.
pub struct RustrixRuntime {
    lib_handle: *mut c_void,
    ctx: *mut c_void,
    host: Box<ScriptHostState>,
    fn_context_free: FnContextFree,
    fn_eval: FnEval,
    fn_eval_file: FnEvalFile,
    fn_value_free: FnValueFree,
}

unsafe fn load_sym<T>(handle: *mut c_void, name: &[u8]) -> io::Result<T> {
    // SAFETY: `name` termina en NUL y `handle` proviene de `dlopen`.
    let ptr = unsafe { dlsym(handle, name.as_ptr().cast::<c_char>()) };
    if ptr.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "símbolo faltante en librustrix: {:?}",
                CStr::from_bytes_with_nul(name)
            ),
        ));
    }
    // SAFETY: el llamador garantiza que `T` coincide con la firma C exportada por `librustrix`.
    Ok(unsafe { std::mem::transmute_copy(&ptr) })
}

impl RustrixRuntime {
    pub fn load(lib_path: &Path) -> io::Result<Self> {
        let c_path = CString::new(lib_path.to_string_lossy().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ruta inválida"))?;

        // SAFETY: `c_path` es una cadena C válida.
        let lib_handle = unsafe { dlopen(c_path.as_ptr(), RTLD_NOW) };
        if lib_handle.is_null() {
            let err_msg = unsafe {
                let p = dlerror();
                if p.is_null() {
                    "dlopen falló".to_string()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            return Err(io::Error::other(err_msg));
        }

        // SAFETY: firmas verificadas contra `rustix/src/ffi.rs`.
        unsafe {
            let fn_context_new: FnContextNew = load_sym(lib_handle, b"rustrix_context_new\0")?;
            let fn_context_free: FnContextFree = load_sym(lib_handle, b"rustrix_context_free\0")?;
            let fn_eval: FnEval = load_sym(lib_handle, b"rustrix_eval\0")?;
            let fn_eval_file: FnEvalFile = load_sym(lib_handle, b"rustrix_eval_file\0")?;
            let fn_value_to_string: FnValueToString =
                load_sym(lib_handle, b"rustrix_value_to_string\0")?;
            let fn_value_to_number: FnValueToNumber =
                load_sym(lib_handle, b"rustrix_value_to_number\0")?;
            let fn_value_undefined: FnValueUndefined =
                load_sym(lib_handle, b"rustrix_value_undefined\0")?;
            let fn_value_free: FnValueFree = load_sym(lib_handle, b"rustrix_value_free\0")?;
            let fn_free_string: FnFreeString = load_sym(lib_handle, b"rustrix_free_string\0")?;
            let fn_set_function: FnSetFunction = load_sym(lib_handle, b"rustrix_set_function\0")?;

            let ctx = fn_context_new();
            if ctx.is_null() {
                dlclose(lib_handle);
                return Err(io::Error::other("rustrix_context_new devolvió null"));
            }

            let mut host = Box::new(ScriptHostState {
                queued_actions: Vec::new(),
                theme: ThemeConfig::default(),
                render_mode: RenderBackendMode::Auto,
                fn_value_to_number,
                fn_value_to_string,
                fn_free_string,
                fn_value_undefined,
            });
            let host_ptr: *mut c_void = std::ptr::from_mut(host.as_mut()).cast::<c_void>();

            for (name, cb) in [
                (b"wm_focus\0" as &[u8], js_wm_focus as unsafe extern "C" fn(_, _, _, _) -> _),
                (b"wm_maximize\0", js_wm_maximize),
                (b"wm_minimize\0", js_wm_minimize),
                (b"wm_restore\0", js_wm_restore),
                (b"wm_move\0", js_wm_move),
                (b"wm_resize\0", js_wm_resize),
                (b"wm_switch_workspace\0", js_wm_switch_workspace),
                (b"wm_move_to_workspace\0", js_wm_move_to_workspace),
                (b"wm_spawn\0", js_wm_spawn),
                (b"wm_exit\0", js_wm_exit),
                (b"wm_set_theme\0", js_wm_set_theme),
                (b"wm_set_render_mode\0", js_wm_set_render_mode),
            ] {
                fn_set_function(ctx, name.as_ptr().cast::<c_char>(), Some(cb), host_ptr);
            }

            Ok(Self {
                lib_handle,
                ctx,
                host,
                fn_context_free,
                fn_eval,
                fn_eval_file,
                fn_value_free,
            })
        }
    }

    pub fn eval(&mut self, code: &str) -> io::Result<String> {
        let c_code = CString::new(code)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "código JS con NUL"))?;
        // SAFETY: `self.ctx` y `c_code` son válidos.
        unsafe {
            let val = (self.fn_eval)(self.ctx, c_code.as_ptr());
            if val.is_null() {
                return Ok(String::new());
            }
            let c_str = (self.host.fn_value_to_string)(val);
            let out = if c_str.is_null() {
                String::new()
            } else {
                let s = CStr::from_ptr(c_str).to_string_lossy().into_owned();
                (self.host.fn_free_string)(c_str);
                s
            };
            (self.fn_value_free)(val);
            Ok(out)
        }
    }

    pub fn eval_file(&mut self, path: &Path) -> io::Result<()> {
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "ruta inválida"))?;
        // SAFETY: `self.ctx` y `c_path` son válidos.
        unsafe {
            let val = (self.fn_eval_file)(self.ctx, c_path.as_ptr());
            if !val.is_null() {
                (self.fn_value_free)(val);
            }
        }
        Ok(())
    }
}

impl Drop for RustrixRuntime {
    fn drop(&mut self) {
        // SAFETY: `self.ctx` se libera antes de que `self.host` y `self.lib_handle` se destruyan.
        unsafe {
            (self.fn_context_free)(self.ctx);
            dlclose(self.lib_handle);
        }
    }
}

fn escape_js_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

impl ScriptRuntime for RustrixRuntime {
    fn theme(&self) -> ThemeConfig {
        self.host.theme
    }

    fn render_mode(&self) -> RenderBackendMode {
        self.host.render_mode
    }

    fn on_event(&mut self, event: &WmEvent) -> Vec<WmAction> {
        let (kind, win_id, title) = match event {
            WmEvent::WindowCreated { id, title, .. } => ("created", Some(*id), title.as_str()),
            WmEvent::WindowTitleChanged { id, title } => ("title", Some(*id), title.as_str()),
            WmEvent::WindowClosed { id } => ("closed", Some(*id), ""),
            WmEvent::WindowFocused { id } => ("focused", *id, ""),
            WmEvent::KeyPressed { keycode } => ("key", Some(*keycode), ""),
        };

        let Some(id) = win_id else {
            return Vec::new();
        };

        let call = format!(
            "typeof on_wm_event === 'function' ? String(on_wm_event({kind:?}, {id}, {})) : ''",
            escape_js_str(title)
        );
        let result = self.eval(&call).unwrap_or_default();
        let mut actions = std::mem::take(&mut self.host.queued_actions);

        let trimmed = result.trim();
        if let Some(cmd) = trimmed.strip_prefix("spawn:") {
            actions.push(WmAction::Spawn(cmd.trim().to_string()));
        } else {
            match trimmed {
                "maximize" => actions.push(WmAction::Maximize(id)),
                "minimize" => actions.push(WmAction::Minimize(id)),
                "restore" => actions.push(WmAction::Restore(id)),
                "focus" => actions.push(WmAction::Focus(id)),
                _ => {}
            }
        }

        actions
    }
}

/// Despacha un lote de eventos al runtime y aplica las acciones resultantes al `WindowManager`.
pub fn dispatch_events(
    runtime: &mut dyn ScriptRuntime,
    wm: &mut WindowManager,
    events: &[WmEvent],
) {
    for ev in events {
        for action in runtime.on_event(ev) {
            wm.apply_action(action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct AutoMaximizeTerminal;

    impl ScriptRuntime for AutoMaximizeTerminal {
        fn on_event(&mut self, event: &WmEvent) -> Vec<WmAction> {
            match event {
                WmEvent::WindowTitleChanged { id, title } if title.contains("Terminal") => {
                    vec![WmAction::Maximize(*id)]
                }
                _ => Vec::new(),
            }
        }
    }

    #[test]
    fn script_runtime_can_drive_wm_actions() {
        let mut wm = WindowManager::default();
        let win_id = wm.create_window(1, 10, 15, 20);
        let mut runtime = AutoMaximizeTerminal;

        dispatch_events(
            &mut runtime,
            &mut wm,
            &[WmEvent::WindowTitleChanged {
                id: win_id,
                title: "Terminal".to_string(),
            }],
        );

        assert_eq!(wm.windows[0].state, crate::wm::WindowState::Maximized);
    }

    #[test]
    fn rustrix_cdylib_executes_js_hook() {
        let lib_path = Path::new("/home/bolek/Proyectos/rustix/target/release/librustrix.so");
        if !lib_path.exists() {
            return;
        }

        let mut rt = RustrixRuntime::load(lib_path).expect("cargar librustrix.so");
        rt.eval(
            "function on_wm_event(kind, id, title) { return (kind === 'title' && title === 'Terminal') ? 'maximize' : ''; }",
        )
        .expect("evaluar handler JS");

        let mut wm = WindowManager::default();
        let win_id = wm.create_window(1, 10, 15, 20);
        dispatch_events(
            &mut rt,
            &mut wm,
            &[WmEvent::WindowTitleChanged {
                id: win_id,
                title: "Terminal".to_string(),
            }],
        );

        assert_eq!(wm.windows[0].state, crate::wm::WindowState::Maximized);
    }

    #[test]
    fn rustrix_native_functions_drive_wm_and_theme() {
        let lib_path = Path::new("/home/bolek/Proyectos/rustix/target/release/librustrix.so");
        if !lib_path.exists() {
            return;
        }

        let mut rt = RustrixRuntime::load(lib_path).expect("cargar librustrix.so");
        rt.eval(
            r##"
            wm_set_theme("#102030", "#405060", "#708090");
            function on_wm_event(kind, id, title) {
                if (kind === "created") {
                    wm_move(id, 120, 80);
                    wm_maximize(id);
                }
            }
            "##,
        )
        .expect("evaluar API nativa");

        assert_eq!(rt.theme().desktop_bg, 0xFF10_2030);
        assert_eq!(rt.theme().titlebar_active, 0xFF40_5060);
        assert_eq!(rt.theme().taskbar_bg, 0xFF70_8090);

        let mut wm = WindowManager::default();
        let _win_id = wm.create_window(1, 10, 15, 20);
        let events = wm.drain_events();
        dispatch_events(&mut rt, &mut wm, &events);

        assert_eq!(wm.windows[0].x, 120);
        assert_eq!(wm.windows[0].y, 80);
        assert_eq!(wm.windows[0].state, crate::wm::WindowState::Maximized);
    }

    #[test]
    fn rustrix_workspace_functions_switch_and_move_windows() {
        let lib_path = Path::new("/home/bolek/Proyectos/rustix/target/release/librustrix.so");
        if !lib_path.exists() {
            return;
        }

        let mut rt = RustrixRuntime::load(lib_path).expect("cargar librustrix.so");
        rt.eval(
            r#"
            function on_wm_event(kind, id, title) {
                if (kind === "created") {
                    wm_move_to_workspace(id, 2);
                    wm_switch_workspace(2);
                }
            }
            "#,
        )
        .expect("evaluar reglas de workspace");

        let mut wm = WindowManager::default();
        let win_id = wm.create_window(1, 10, 15, 20);
        let events = wm.drain_events();
        dispatch_events(&mut rt, &mut wm, &events);

        assert_eq!(wm.active_workspace, 2);
        assert_eq!(wm.windows[0].workspace, 2);
        assert_eq!(wm.focused_window, Some(win_id));
    }

    #[test]
    fn rustrix_can_customize_render_mode() {
        let lib_path = Path::new("/home/bolek/Proyectos/rustix/target/release/librustrix.so");
        if !lib_path.exists() {
            return;
        }
        let mut rt = RustrixRuntime::load(lib_path).expect("cargar librustrix.so");
        assert_eq!(rt.render_mode(), RenderBackendMode::Auto);
        rt.eval(r#"wm_set_render_mode("gpu");"#).unwrap();
        assert_eq!(rt.render_mode(), RenderBackendMode::Gpu);
        rt.eval(r#"wm_set_render_mode("cpu");"#).unwrap();
        assert_eq!(rt.render_mode(), RenderBackendMode::Cpu);
    }
}
