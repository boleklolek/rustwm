//! Aceleración por GPU usando GBM + EGL + OpenGL ES 2.0 cargados dinámicamente (`dlopen`).
//!
//! Mantiene la política de cero crates externos: enlaza en tiempo de ejecución con
//! `libgbm.so.1`, `libEGL.so.1` y `libGLESv2.so.2` del sistema.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr;

use crate::backend::ppm::Framebuffer;

const RTLD_NOW: i32 = 2;

const EGL_PLATFORM_GBM_KHR: u32 = 0x31D7;
const EGL_NONE: i32 = 0x3038;
const EGL_RED_SIZE: i32 = 0x3024;
const EGL_GREEN_SIZE: i32 = 0x3023;
const EGL_BLUE_SIZE: i32 = 0x3022;
const EGL_NATIVE_VISUAL_ID: i32 = 0x302E;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_ES2_BIT: i32 = 0x0004;
const EGL_SURFACE_TYPE: i32 = 0x3033;
const EGL_WINDOW_BIT: i32 = 0x0004;
const EGL_CONTEXT_CLIENT_VERSION: i32 = 0x3098;
const EGL_OPENGL_ES_API: u32 = 0x30A0;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;

const GBM_FORMAT_XRGB8888: u32 = 0x3432_5258;
const GBM_BO_USE_SCANOUT: u32 = 1 << 0;
const GBM_BO_USE_RENDERING: u32 = 1 << 2;

const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_TEXTURE_WRAP_S: u32 = 0x2802;
const GL_TEXTURE_WRAP_T: u32 = 0x2803;
const GL_LINEAR: i32 = 0x2601;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
const GL_TRIANGLE_STRIP: u32 = 0x0005;
const GL_FLOAT: u32 = 0x1406;
const GL_FALSE: u8 = 0;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn dlerror() -> *const c_char;
}

unsafe fn load_sym<T>(handle: *mut c_void, name: &[u8]) -> io::Result<T> {
    // SAFETY: `name` termina en NUL y `handle` es válido.
    let ptr = unsafe { dlsym(handle, name.as_ptr().cast::<c_char>()) };
    if ptr.is_null() {
        let err = unsafe { dlerror() };
        let msg = if err.is_null() {
            "símbolo no encontrado".to_string()
        } else {
            unsafe { CStr::from_ptr(err) }.to_string_lossy().into_owned()
        };
        return Err(io::Error::other(format!(
            "dlsym({}): {msg}",
            String::from_utf8_lossy(name)
        )));
    }
    Ok(unsafe { std::mem::transmute_copy(&ptr) })
}

type FnGbmCreateDevice = unsafe extern "C" fn(c_int) -> *mut c_void;
type FnGbmDeviceDestroy = unsafe extern "C" fn(*mut c_void);
type FnGbmSurfaceCreate = unsafe extern "C" fn(*mut c_void, u32, u32, u32, u32) -> *mut c_void;
type FnGbmSurfaceDestroy = unsafe extern "C" fn(*mut c_void);
type FnGbmSurfaceLockFrontBuffer = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnGbmSurfaceReleaseBuffer = unsafe extern "C" fn(*mut c_void, *mut c_void);
type FnGbmBoGetHandleU32 = unsafe extern "C" fn(*mut c_void) -> u64;
type FnGbmBoGetStride = unsafe extern "C" fn(*mut c_void) -> u32;

type FnEglGetDisplay = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnEglGetPlatformDisplay =
    unsafe extern "C" fn(u32, *mut c_void, *const isize) -> *mut c_void;
type FnEglInitialize = unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> u32;
type FnEglTerminate = unsafe extern "C" fn(*mut c_void) -> u32;
type FnEglBindApi = unsafe extern "C" fn(u32) -> u32;
type FnEglChooseConfig =
    unsafe extern "C" fn(*mut c_void, *const i32, *mut *mut c_void, i32, *mut i32) -> u32;
type FnEglGetConfigAttrib =
    unsafe extern "C" fn(*mut c_void, *mut c_void, i32, *mut i32) -> u32;
type FnEglCreateContext =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const i32) -> *mut c_void;
type FnEglDestroyContext = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
type FnEglCreateWindowSurface =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const i32) -> *mut c_void;
type FnEglDestroySurface = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
type FnEglMakeCurrent =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32;
type FnEglSwapBuffers = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;

type FnGlViewport = unsafe extern "C" fn(i32, i32, i32, i32);
type FnGlClearColor = unsafe extern "C" fn(f32, f32, f32, f32);
type FnGlClear = unsafe extern "C" fn(u32);
type FnGlCreateShader = unsafe extern "C" fn(u32) -> u32;
type FnGlShaderSource = unsafe extern "C" fn(u32, i32, *const *const c_char, *const i32);
type FnGlCompileShader = unsafe extern "C" fn(u32);
type FnGlGetShaderiv = unsafe extern "C" fn(u32, u32, *mut i32);
type FnGlDeleteShader = unsafe extern "C" fn(u32);
type FnGlCreateProgram = unsafe extern "C" fn() -> u32;
type FnGlAttachShader = unsafe extern "C" fn(u32, u32);
type FnGlLinkProgram = unsafe extern "C" fn(u32);
type FnGlGetProgramiv = unsafe extern "C" fn(u32, u32, *mut i32);
type FnGlUseProgram = unsafe extern "C" fn(u32);
type FnGlDeleteProgram = unsafe extern "C" fn(u32);
type FnGlGetAttribLocation = unsafe extern "C" fn(u32, *const c_char) -> i32;
type FnGlGetUniformLocation = unsafe extern "C" fn(u32, *const c_char) -> i32;
type FnGlEnableVertexAttribArray = unsafe extern "C" fn(u32);
type FnGlVertexAttribPointer = unsafe extern "C" fn(u32, i32, u32, u8, i32, *const c_void);
type FnGlGenTextures = unsafe extern "C" fn(i32, *mut c_uint);
type FnGlDeleteTextures = unsafe extern "C" fn(i32, *const c_uint);
type FnGlActiveTexture = unsafe extern "C" fn(u32);
type FnGlBindTexture = unsafe extern "C" fn(u32, u32);
type FnGlTexParameteri = unsafe extern "C" fn(u32, u32, i32);
type FnGlTexImage2D =
    unsafe extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
type FnGlUniform1i = unsafe extern "C" fn(i32, i32);
type FnGlDrawArrays = unsafe extern "C" fn(u32, i32, i32);
type FnGlReadPixels = unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void);
type FnGlGenFramebuffers = unsafe extern "C" fn(i32, *mut c_uint);
type FnGlDeleteFramebuffers = unsafe extern "C" fn(i32, *const c_uint);
type FnGlBindFramebuffer = unsafe extern "C" fn(u32, u32);
type FnGlFramebufferTexture2D = unsafe extern "C" fn(u32, u32, u32, u32, i32);

/// Contexto acelerado por GPU (GBM + EGL + OpenGL ES 2.0).
pub struct GpuRenderer {
    lib_gbm: *mut c_void,
    lib_egl: *mut c_void,
    lib_gles: *mut c_void,
    _render_file: Option<File>,
    gbm_dev: *mut c_void,
    gbm_surface: *mut c_void,
    prev_bo: *mut c_void,
    curr_bo: *mut c_void,
    egl_display: *mut c_void,
    egl_context: *mut c_void,
    egl_surface: *mut c_void,
    program: u32,
    texture: u32,
    fbo: u32,
    fbo_tex: u32,
    width: u32,
    height: u32,
    fn_gbm_device_destroy: FnGbmDeviceDestroy,
    fn_gbm_surface_destroy: FnGbmSurfaceDestroy,
    fn_gbm_surface_lock_front_buffer: FnGbmSurfaceLockFrontBuffer,
    fn_gbm_surface_release_buffer: FnGbmSurfaceReleaseBuffer,
    fn_gbm_bo_get_handle: FnGbmBoGetHandleU32,
    fn_gbm_bo_get_stride: FnGbmBoGetStride,
    fn_egl_destroy_context: FnEglDestroyContext,
    fn_egl_destroy_surface: FnEglDestroySurface,
    fn_egl_make_current: FnEglMakeCurrent,
    fn_egl_swap_buffers: FnEglSwapBuffers,
    fn_egl_terminate: FnEglTerminate,
    fn_gl_viewport: FnGlViewport,
    fn_gl_clear_color: FnGlClearColor,
    fn_gl_clear: FnGlClear,
    fn_gl_use_program: FnGlUseProgram,
    fn_gl_delete_program: FnGlDeleteProgram,
    fn_gl_active_texture: FnGlActiveTexture,
    fn_gl_bind_texture: FnGlBindTexture,
    fn_gl_tex_image_2d: FnGlTexImage2D,
    fn_gl_delete_textures: FnGlDeleteTextures,
    fn_gl_delete_framebuffers: FnGlDeleteFramebuffers,
    fn_gl_bind_framebuffer: FnGlBindFramebuffer,
    fn_gl_draw_arrays: FnGlDrawArrays,
    fn_gl_read_pixels: FnGlReadPixels,
    pos_loc: i32,
    tex_uniform: i32,
    fn_gl_enable_vertex_attrib_array: FnGlEnableVertexAttribArray,
    fn_gl_vertex_attrib_pointer: FnGlVertexAttribPointer,
    fn_gl_uniform_1i: FnGlUniform1i,
}

impl GpuRenderer {
    /// Abre un contexto GPU sobre `/dev/dri/renderD128` (útil para headless/testing o offscreen).
    pub fn open_render_node(width: u32, height: u32) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(Path::new("/dev/dri/renderD128"))?;
        let fd = file.as_raw_fd();
        Self::init_with_fd(fd, Some(file), width, height, false)
    }

    /// Abre un contexto GPU sobre un descriptor DRM ya abierto (`card0`/`card1`).
    pub fn open_with_drm_fd(drm_fd: i32, width: u32, height: u32) -> io::Result<Self> {
        Self::init_with_fd(drm_fd, None, width, height, true)
    }

    fn init_with_fd(
        fd: i32,
        render_file: Option<File>,
        width: u32,
        height: u32,
        use_window_surface: bool,
    ) -> io::Result<Self> {
        // SAFETY: nombres de librerías terminados en NUL.
        unsafe {
            let lib_gbm = dlopen(c"libgbm.so.1".as_ptr(), RTLD_NOW);
            if lib_gbm.is_null() {
                return Err(io::Error::other("no se pudo cargar libgbm.so.1"));
            }
            let lib_egl = dlopen(c"libEGL.so.1".as_ptr(), RTLD_NOW);
            if lib_egl.is_null() {
                dlclose(lib_gbm);
                return Err(io::Error::other("no se pudo cargar libEGL.so.1"));
            }
            let lib_gles = dlopen(c"libGLESv2.so.2".as_ptr(), RTLD_NOW);
            if lib_gles.is_null() {
                dlclose(lib_egl);
                dlclose(lib_gbm);
                return Err(io::Error::other("no se pudo cargar libGLESv2.so.2"));
            }

            let fn_gbm_create_device: FnGbmCreateDevice = load_sym(lib_gbm, b"gbm_create_device\0")?;
            let fn_gbm_device_destroy: FnGbmDeviceDestroy =
                load_sym(lib_gbm, b"gbm_device_destroy\0")?;
            let fn_gbm_surface_create: FnGbmSurfaceCreate =
                load_sym(lib_gbm, b"gbm_surface_create\0")?;
            let fn_gbm_surface_destroy: FnGbmSurfaceDestroy =
                load_sym(lib_gbm, b"gbm_surface_destroy\0")?;
            let fn_gbm_surface_lock_front_buffer: FnGbmSurfaceLockFrontBuffer =
                load_sym(lib_gbm, b"gbm_surface_lock_front_buffer\0")?;
            let fn_gbm_surface_release_buffer: FnGbmSurfaceReleaseBuffer =
                load_sym(lib_gbm, b"gbm_surface_release_buffer\0")?;
            let fn_gbm_bo_get_handle: FnGbmBoGetHandleU32 =
                load_sym(lib_gbm, b"gbm_bo_get_handle\0")?;
            let fn_gbm_bo_get_stride: FnGbmBoGetStride =
                load_sym(lib_gbm, b"gbm_bo_get_stride\0")?;

            let fn_egl_get_display: FnEglGetDisplay = load_sym(lib_egl, b"eglGetDisplay\0")?;
            let fn_egl_get_platform_display: Option<FnEglGetPlatformDisplay> =
                load_sym(lib_egl, b"eglGetPlatformDisplay\0").ok();
            let fn_egl_initialize: FnEglInitialize = load_sym(lib_egl, b"eglInitialize\0")?;
            let fn_egl_terminate: FnEglTerminate = load_sym(lib_egl, b"eglTerminate\0")?;
            let fn_egl_bind_api: FnEglBindApi = load_sym(lib_egl, b"eglBindAPI\0")?;
            let fn_egl_choose_config: FnEglChooseConfig = load_sym(lib_egl, b"eglChooseConfig\0")?;
            let fn_egl_get_config_attrib: FnEglGetConfigAttrib =
                load_sym(lib_egl, b"eglGetConfigAttrib\0")?;
            let fn_egl_create_context: FnEglCreateContext =
                load_sym(lib_egl, b"eglCreateContext\0")?;
            let fn_egl_destroy_context: FnEglDestroyContext =
                load_sym(lib_egl, b"eglDestroyContext\0")?;
            let fn_egl_create_window_surface: FnEglCreateWindowSurface =
                load_sym(lib_egl, b"eglCreateWindowSurface\0")?;
            let fn_egl_destroy_surface: FnEglDestroySurface =
                load_sym(lib_egl, b"eglDestroySurface\0")?;
            let fn_egl_make_current: FnEglMakeCurrent = load_sym(lib_egl, b"eglMakeCurrent\0")?;
            let fn_egl_swap_buffers: FnEglSwapBuffers = load_sym(lib_egl, b"eglSwapBuffers\0")?;

            let fn_gl_viewport: FnGlViewport = load_sym(lib_gles, b"glViewport\0")?;
            let fn_gl_clear_color: FnGlClearColor = load_sym(lib_gles, b"glClearColor\0")?;
            let fn_gl_clear: FnGlClear = load_sym(lib_gles, b"glClear\0")?;
            let fn_gl_create_shader: FnGlCreateShader = load_sym(lib_gles, b"glCreateShader\0")?;
            let fn_gl_shader_source: FnGlShaderSource = load_sym(lib_gles, b"glShaderSource\0")?;
            let fn_gl_compile_shader: FnGlCompileShader =
                load_sym(lib_gles, b"glCompileShader\0")?;
            let fn_gl_get_shaderiv: FnGlGetShaderiv = load_sym(lib_gles, b"glGetShaderiv\0")?;
            let fn_gl_delete_shader: FnGlDeleteShader = load_sym(lib_gles, b"glDeleteShader\0")?;
            let fn_gl_create_program: FnGlCreateProgram =
                load_sym(lib_gles, b"glCreateProgram\0")?;
            let fn_gl_attach_shader: FnGlAttachShader = load_sym(lib_gles, b"glAttachShader\0")?;
            let fn_gl_link_program: FnGlLinkProgram = load_sym(lib_gles, b"glLinkProgram\0")?;
            let fn_gl_get_programiv: FnGlGetProgramiv = load_sym(lib_gles, b"glGetProgramiv\0")?;
            let fn_gl_use_program: FnGlUseProgram = load_sym(lib_gles, b"glUseProgram\0")?;
            let fn_gl_delete_program: FnGlDeleteProgram =
                load_sym(lib_gles, b"glDeleteProgram\0")?;
            let fn_gl_get_attrib_location: FnGlGetAttribLocation =
                load_sym(lib_gles, b"glGetAttribLocation\0")?;
            let fn_gl_get_uniform_location: FnGlGetUniformLocation =
                load_sym(lib_gles, b"glGetUniformLocation\0")?;
            let fn_gl_enable_vertex_attrib_array: FnGlEnableVertexAttribArray =
                load_sym(lib_gles, b"glEnableVertexAttribArray\0")?;
            let fn_gl_vertex_attrib_pointer: FnGlVertexAttribPointer =
                load_sym(lib_gles, b"glVertexAttribPointer\0")?;
            let fn_gl_gen_textures: FnGlGenTextures = load_sym(lib_gles, b"glGenTextures\0")?;
            let fn_gl_delete_textures: FnGlDeleteTextures =
                load_sym(lib_gles, b"glDeleteTextures\0")?;
            let fn_gl_active_texture: FnGlActiveTexture =
                load_sym(lib_gles, b"glActiveTexture\0")?;
            let fn_gl_bind_texture: FnGlBindTexture = load_sym(lib_gles, b"glBindTexture\0")?;
            let fn_gl_tex_parameteri: FnGlTexParameteri =
                load_sym(lib_gles, b"glTexParameteri\0")?;
            let fn_gl_tex_image_2d: FnGlTexImage2D = load_sym(lib_gles, b"glTexImage2D\0")?;
            let fn_gl_uniform_1i: FnGlUniform1i = load_sym(lib_gles, b"glUniform1i\0")?;
            let fn_gl_draw_arrays: FnGlDrawArrays = load_sym(lib_gles, b"glDrawArrays\0")?;
            let fn_gl_read_pixels: FnGlReadPixels = load_sym(lib_gles, b"glReadPixels\0")?;
            let fn_gl_gen_framebuffers: FnGlGenFramebuffers =
                load_sym(lib_gles, b"glGenFramebuffers\0")?;
            let fn_gl_delete_framebuffers: FnGlDeleteFramebuffers =
                load_sym(lib_gles, b"glDeleteFramebuffers\0")?;
            let fn_gl_bind_framebuffer: FnGlBindFramebuffer =
                load_sym(lib_gles, b"glBindFramebuffer\0")?;
            let fn_gl_framebuffer_texture_2d: FnGlFramebufferTexture2D =
                load_sym(lib_gles, b"glFramebufferTexture2D\0")?;

            let gbm_dev = fn_gbm_create_device(fd);
            if gbm_dev.is_null() {
                dlclose(lib_gles);
                dlclose(lib_egl);
                dlclose(lib_gbm);
                return Err(io::Error::other("gbm_create_device devolvió null"));
            }

            let egl_display = if let Some(get_plat) = fn_egl_get_platform_display {
                get_plat(EGL_PLATFORM_GBM_KHR, gbm_dev, ptr::null())
            } else {
                fn_egl_get_display(gbm_dev)
            };
            if egl_display.is_null() || fn_egl_initialize(egl_display, ptr::null_mut(), ptr::null_mut()) == 0 {
                fn_gbm_device_destroy(gbm_dev);
                dlclose(lib_gles);
                dlclose(lib_egl);
                dlclose(lib_gbm);
                return Err(io::Error::other("eglInitialize falló sobre GBM"));
            }

            if fn_egl_bind_api(EGL_OPENGL_ES_API) == 0 {
                fn_egl_terminate(egl_display);
                fn_gbm_device_destroy(gbm_dev);
                dlclose(lib_gles);
                dlclose(lib_egl);
                dlclose(lib_gbm);
                return Err(io::Error::other("eglBindAPI(EGL_OPENGL_ES_API) falló"));
            }

            let cfg_attribs = [
                EGL_SURFACE_TYPE,
                EGL_WINDOW_BIT,
                EGL_RENDERABLE_TYPE,
                EGL_OPENGL_ES2_BIT,
                EGL_RED_SIZE,
                8,
                EGL_GREEN_SIZE,
                8,
                EGL_BLUE_SIZE,
                8,
                EGL_NONE,
            ];
            let mut configs = [ptr::null_mut(); 32];
            let mut num_cfg = 0i32;
            if fn_egl_choose_config(
                egl_display,
                cfg_attribs.as_ptr(),
                configs.as_mut_ptr(),
                configs.len() as i32,
                &mut num_cfg,
            ) == 0
                || num_cfg == 0
            {
                fn_egl_terminate(egl_display);
                fn_gbm_device_destroy(gbm_dev);
                dlclose(lib_gles);
                dlclose(lib_egl);
                dlclose(lib_gbm);
                return Err(io::Error::other("eglChooseConfig sin configuración ES2 válida"));
            }
            let mut config = configs[0];
            for &c in &configs[..(num_cfg as usize).min(configs.len())] {
                let mut vis = 0i32;
                if fn_egl_get_config_attrib(egl_display, c, EGL_NATIVE_VISUAL_ID, &mut vis) != 0
                    && vis as u32 == GBM_FORMAT_XRGB8888
                {
                    config = c;
                    break;
                }
            }

            let ctx_attribs = [EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE];
            let egl_context =
                fn_egl_create_context(egl_display, config, ptr::null_mut(), ctx_attribs.as_ptr());
            if egl_context.is_null() {
                fn_egl_terminate(egl_display);
                fn_gbm_device_destroy(gbm_dev);
                dlclose(lib_gles);
                dlclose(lib_egl);
                dlclose(lib_gbm);
                return Err(io::Error::other("eglCreateContext(GLES2) falló"));
            }

            let mut gbm_surface: *mut c_void = ptr::null_mut();
            let mut egl_surface: *mut c_void = ptr::null_mut();
            if use_window_surface {
                gbm_surface = fn_gbm_surface_create(
                    gbm_dev,
                    width,
                    height,
                    GBM_FORMAT_XRGB8888,
                    GBM_BO_USE_SCANOUT | GBM_BO_USE_RENDERING,
                );
                if gbm_surface.is_null() {
                    fn_egl_destroy_context(egl_display, egl_context);
                    fn_egl_terminate(egl_display);
                    fn_gbm_device_destroy(gbm_dev);
                    dlclose(lib_gles);
                    dlclose(lib_egl);
                    dlclose(lib_gbm);
                    return Err(io::Error::other("gbm_surface_create falló"));
                }
                egl_surface =
                    fn_egl_create_window_surface(egl_display, config, gbm_surface, ptr::null());
                if egl_surface.is_null() {
                    fn_gbm_surface_destroy(gbm_surface);
                    fn_egl_destroy_context(egl_display, egl_context);
                    fn_egl_terminate(egl_display);
                    fn_gbm_device_destroy(gbm_dev);
                    dlclose(lib_gles);
                    dlclose(lib_egl);
                    dlclose(lib_gbm);
                    return Err(io::Error::other("eglCreateWindowSurface falló"));
                }
            }

            if fn_egl_make_current(egl_display, egl_surface, egl_surface, egl_context) == 0 {
                if !egl_surface.is_null() {
                    fn_egl_destroy_surface(egl_display, egl_surface);
                }
                if !gbm_surface.is_null() {
                    fn_gbm_surface_destroy(gbm_surface);
                }
                fn_egl_destroy_context(egl_display, egl_context);
                fn_egl_terminate(egl_display);
                fn_gbm_device_destroy(gbm_dev);
                dlclose(lib_gles);
                dlclose(lib_egl);
                dlclose(lib_gbm);
                return Err(io::Error::other("eglMakeCurrent falló"));
            }

            let vs_src = CString::new(
                "attribute vec2 a_pos;\nvarying vec2 v_uv;\nvoid main() {\n  v_uv = vec2(a_pos.x * 0.5 + 0.5, 0.5 - a_pos.y * 0.5);\n  gl_Position = vec4(a_pos, 0.0, 1.0);\n}\n",
            )
            .unwrap();
            let fs_src = CString::new(
                "precision mediump float;\nvarying vec2 v_uv;\nuniform sampler2D u_tex;\nvoid main() {\n  vec4 c = texture2D(u_tex, v_uv);\n  gl_FragColor = vec4(c.b, c.g, c.r, 1.0);\n}\n",
            )
            .unwrap();

            let compile = |kind: u32, src: &CStr| -> io::Result<u32> {
                let sh = fn_gl_create_shader(kind);
                let ptr = src.as_ptr();
                fn_gl_shader_source(sh, 1, &ptr, ptr::null());
                fn_gl_compile_shader(sh);
                let mut ok = 0i32;
                fn_gl_get_shaderiv(sh, GL_COMPILE_STATUS, &mut ok);
                if ok == 0 {
                    fn_gl_delete_shader(sh);
                    return Err(io::Error::other("fallo compilando shader GLES2"));
                }
                Ok(sh)
            };

            let vs = compile(GL_VERTEX_SHADER, &vs_src)?;
            let fs = compile(GL_FRAGMENT_SHADER, &fs_src)?;
            let program = fn_gl_create_program();
            fn_gl_attach_shader(program, vs);
            fn_gl_attach_shader(program, fs);
            fn_gl_link_program(program);
            fn_gl_delete_shader(vs);
            fn_gl_delete_shader(fs);
            let mut linked = 0i32;
            fn_gl_get_programiv(program, GL_LINK_STATUS, &mut linked);
            if linked == 0 {
                fn_gl_delete_program(program);
                return Err(io::Error::other("fallo linkeando programa GLES2"));
            }

            let mut fbo: c_uint = 0;
            let mut fbo_tex: c_uint = 0;
            if egl_surface.is_null() {
                fn_gl_gen_textures(1, &mut fbo_tex);
                fn_gl_bind_texture(GL_TEXTURE_2D, fbo_tex);
                fn_gl_tex_image_2d(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as i32,
                    width as i32,
                    height as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    ptr::null(),
                );
                fn_gl_gen_framebuffers(1, &mut fbo);
                fn_gl_bind_framebuffer(GL_FRAMEBUFFER, fbo);
                fn_gl_framebuffer_texture_2d(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0,
                    GL_TEXTURE_2D,
                    fbo_tex,
                    0,
                );
            }

            let mut texture: c_uint = 0;
            fn_gl_gen_textures(1, &mut texture);
            fn_gl_bind_texture(GL_TEXTURE_2D, texture);
            fn_gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            fn_gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            fn_gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            fn_gl_tex_parameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

            let pos_loc = fn_gl_get_attrib_location(program, c"a_pos".as_ptr());
            let tex_uniform = fn_gl_get_uniform_location(program, c"u_tex".as_ptr());

            Ok(Self {
                lib_gbm,
                lib_egl,
                lib_gles,
                _render_file: render_file,
                gbm_dev,
                gbm_surface,
                prev_bo: ptr::null_mut(),
                curr_bo: ptr::null_mut(),
                egl_display,
                egl_context,
                egl_surface,
                program,
                texture,
                fbo,
                fbo_tex,
                width,
                height,
                fn_gbm_device_destroy,
                fn_gbm_surface_destroy,
                fn_gbm_surface_lock_front_buffer,
                fn_gbm_surface_release_buffer,
                fn_gbm_bo_get_handle,
                fn_gbm_bo_get_stride,
                fn_egl_destroy_context,
                fn_egl_destroy_surface,
                fn_egl_make_current,
                fn_egl_swap_buffers,
                fn_egl_terminate,
                fn_gl_viewport,
                fn_gl_clear_color,
                fn_gl_clear,
                fn_gl_use_program,
                fn_gl_delete_program,
                fn_gl_active_texture,
                fn_gl_bind_texture,
                fn_gl_tex_image_2d,
                fn_gl_delete_textures,
                fn_gl_delete_framebuffers,
                fn_gl_bind_framebuffer,
                fn_gl_draw_arrays,
                fn_gl_read_pixels,
                pos_loc,
                tex_uniform,
                fn_gl_enable_vertex_attrib_array,
                fn_gl_vertex_attrib_pointer,
                fn_gl_uniform_1i,
            })
        }
    }

    /// Sube el framebuffer compuesto a textura GPU y dibuja el quad a pantalla completa con GLES2.
    pub fn present_framebuffer(&self, fb: &Framebuffer) {
        const QUAD: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
        // SAFETY: contexto EGL actual en este hilo y punteros válidos durante la llamada.
        unsafe {
            (self.fn_gl_bind_framebuffer)(GL_FRAMEBUFFER, self.fbo);
            (self.fn_gl_viewport)(0, 0, self.width as i32, self.height as i32);
            (self.fn_gl_clear_color)(0.0, 0.0, 0.0, 1.0);
            (self.fn_gl_clear)(GL_COLOR_BUFFER_BIT);
            (self.fn_gl_use_program)(self.program);
            (self.fn_gl_active_texture)(GL_TEXTURE0);
            (self.fn_gl_bind_texture)(GL_TEXTURE_2D, self.texture);
            (self.fn_gl_tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as i32,
                fb.width as i32,
                fb.height as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                fb.pixels.as_ptr().cast::<c_void>(),
            );
            if self.tex_uniform >= 0 {
                (self.fn_gl_uniform_1i)(self.tex_uniform, 0);
            }
            if self.pos_loc >= 0 {
                let loc = self.pos_loc as u32;
                (self.fn_gl_enable_vertex_attrib_array)(loc);
                (self.fn_gl_vertex_attrib_pointer)(
                    loc,
                    2,
                    GL_FLOAT,
                    GL_FALSE,
                    0,
                    QUAD.as_ptr().cast::<c_void>(),
                );
            }
            (self.fn_gl_draw_arrays)(GL_TRIANGLE_STRIP, 0, 4);
            if !self.egl_surface.is_null() {
                (self.fn_egl_swap_buffers)(self.egl_display, self.egl_surface);
            }
        }
    }

    /// Sube el framebuffer compuesto a textura GPU, dibuja con GLES2 y bloquea el BO frontal GBM.
    /// Retorna `Some((gem_handle, stride))` cuando hay `gbm_surface` para scanout DRM.
    pub fn present_and_lock_bo(&mut self, fb: &Framebuffer) -> Option<(u32, u32)> {
        self.present_framebuffer(fb);
        if self.gbm_surface.is_null() {
            return None;
        }
        // SAFETY: `self.gbm_surface` es válido y `eglSwapBuffers` ya terminó en `present_framebuffer`.
        unsafe {
            if !self.prev_bo.is_null() {
                (self.fn_gbm_surface_release_buffer)(self.gbm_surface, self.prev_bo);
                self.prev_bo = ptr::null_mut();
            }
            self.prev_bo = self.curr_bo;
            let bo = (self.fn_gbm_surface_lock_front_buffer)(self.gbm_surface);
            if bo.is_null() {
                self.curr_bo = ptr::null_mut();
                return None;
            }
            self.curr_bo = bo;
            let handle = (self.fn_gbm_bo_get_handle)(bo) as u32;
            let stride = (self.fn_gbm_bo_get_stride)(bo);
            Some((handle, stride))
        }
    }

    /// Lee píxeles RGBA del render target actual (útil en tests headless de GPU).
    #[allow(dead_code)]
    pub fn read_pixels_rgba(&self) -> Vec<u8> {
        let mut out = vec![0u8; (self.width * self.height * 4) as usize];
        // SAFETY: `out` tiene capacidad exacta `width * height * 4`.
        unsafe {
            (self.fn_gl_read_pixels)(
                0,
                0,
                self.width as i32,
                self.height as i32,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                out.as_mut_ptr().cast::<c_void>(),
            );
        }
        out
    }
}

impl Drop for GpuRenderer {
    fn drop(&mut self) {
        // SAFETY: libera recursos GLES/EGL/GBM y cierra los handles `dlopen` en orden inverso.
        unsafe {
            if self.fbo != 0 {
                (self.fn_gl_delete_framebuffers)(1, &self.fbo);
                (self.fn_gl_delete_textures)(1, &self.fbo_tex);
            }
            (self.fn_gl_delete_textures)(1, &self.texture);
            (self.fn_gl_delete_program)(self.program);
            (self.fn_egl_make_current)(
                self.egl_display,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            if !self.egl_surface.is_null() {
                (self.fn_egl_destroy_surface)(self.egl_display, self.egl_surface);
            }
            if !self.gbm_surface.is_null() {
                if !self.curr_bo.is_null() {
                    (self.fn_gbm_surface_release_buffer)(self.gbm_surface, self.curr_bo);
                }
                if !self.prev_bo.is_null() {
                    (self.fn_gbm_surface_release_buffer)(self.gbm_surface, self.prev_bo);
                }
                (self.fn_gbm_surface_destroy)(self.gbm_surface);
            }
            (self.fn_egl_destroy_context)(self.egl_display, self.egl_context);
            (self.fn_egl_terminate)(self.egl_display);
            (self.fn_gbm_device_destroy)(self.gbm_dev);
            dlclose(self.lib_gles);
            dlclose(self.lib_egl);
            dlclose(self.lib_gbm);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_renderer_draws_framebuffer_on_render_node() {
        if !Path::new("/dev/dri/renderD128").exists() {
            return;
        }
        let gpu = GpuRenderer::open_render_node(64, 64).expect("abrir renderD128 con GBM/EGL");
        let mut fb = Framebuffer::new(64, 64);
        fb.fill_rect(0, 0, 64, 64, 0xFF12_3456);
        gpu.present_framebuffer(&fb);
        let rgba = gpu.read_pixels_rgba();
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert_eq!(rgba[0], 0x12);
        assert_eq!(rgba[1], 0x34);
        assert_eq!(rgba[2], 0x56);
        assert_eq!(rgba[3], 0xFF);
    }
}
