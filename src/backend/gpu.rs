//! Aceleración por GPU usando GBM + EGL + OpenGL ES 2.0 cargados dinámicamente (`dlopen`).
//!
//! Mantiene la política de cero crates externos: enlaza en tiempo de ejecución con
//! `libgbm.so.1`, `libEGL.so.1` y `libGLESv2.so.2` del sistema.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr;

use crate::backend::ppm::{DirtyRect, Framebuffer, ThemeConfig, draw_text_5x7};
use crate::panel::render_taskbar;
use crate::protocol::ClientState;
use crate::wm::layout::{
    BORDER_WIDTH, TASKBAR_HEIGHT, TITLEBAR_HEIGHT, WIN_BTN_SIZE, maximized_window_rect_for,
    titlebar_buttons_x,
};
use crate::wm::{WindowManager, WindowState};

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
const GL_BLEND: u32 = 0x0BE2;
const GL_SCISSOR_TEST: u32 = 0x0C11;
const GL_SRC_ALPHA: u32 = 0x0302;
const GL_ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
const EGL_LINUX_DMA_BUF_EXT: u32 = 0x3270;
const EGL_LINUX_DRM_FOURCC_EXT: i32 = 0x3271;
const EGL_DMA_BUF_PLANE0_FD_EXT: i32 = 0x3272;
const EGL_DMA_BUF_PLANE0_OFFSET_EXT: i32 = 0x3273;
const EGL_DMA_BUF_PLANE0_PITCH_EXT: i32 = 0x3274;
const EGL_DMA_BUF_PLANE1_FD_EXT: i32 = 0x3275;
const EGL_DMA_BUF_PLANE1_OFFSET_EXT: i32 = 0x3276;
const EGL_DMA_BUF_PLANE1_PITCH_EXT: i32 = 0x3277;
const EGL_DMA_BUF_PLANE2_FD_EXT: i32 = 0x3278;
const EGL_DMA_BUF_PLANE2_OFFSET_EXT: i32 = 0x3279;
const EGL_DMA_BUF_PLANE2_PITCH_EXT: i32 = 0x327A;
const EGL_DMA_BUF_PLANE3_FD_EXT: i32 = 0x3440;
const EGL_DMA_BUF_PLANE3_OFFSET_EXT: i32 = 0x3441;
const EGL_DMA_BUF_PLANE3_PITCH_EXT: i32 = 0x3442;
const EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT: i32 = 0x3443;
const EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT: i32 = 0x3444;
const EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT: i32 = 0x3445;
const EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT: i32 = 0x3446;
const EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT: i32 = 0x3447;
const EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT: i32 = 0x3448;
const EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT: i32 = 0x3449;
const EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT: i32 = 0x344A;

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
type FnGlUniform4f = unsafe extern "C" fn(i32, f32, f32, f32, f32);
type FnGlEnable = unsafe extern "C" fn(u32);
type FnGlDisable = unsafe extern "C" fn(u32);
type FnGlScissor = unsafe extern "C" fn(i32, i32, i32, i32);
type FnGlBlendFunc = unsafe extern "C" fn(u32, u32);
type FnEglGetProcAddress = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type FnEglCreateImageKhr =
    unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut c_void, *const i32) -> *mut c_void;
type FnEglDestroyImageKhr = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
type FnGlEglImageTargetTexture2dOes = unsafe extern "C" fn(u32, *mut c_void);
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
    solid_program: u32,
    texture: u32,
    window_textures: HashMap<(u64, u32), u32>,
    shm_generations: HashMap<(u64, u32), (u64, u32, u32, u32)>,
    shm_unpack_scratch: Vec<u8>,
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
    fn_egl_create_image: Option<FnEglCreateImageKhr>,
    fn_egl_destroy_image: Option<FnEglDestroyImageKhr>,
    fn_gl_egl_image_target_tex: Option<FnGlEglImageTargetTexture2dOes>,
    fn_gl_viewport: FnGlViewport,
    fn_gl_clear_color: FnGlClearColor,
    fn_gl_clear: FnGlClear,
    fn_gl_use_program: FnGlUseProgram,
    fn_gl_delete_program: FnGlDeleteProgram,
    fn_gl_active_texture: FnGlActiveTexture,
    fn_gl_bind_texture: FnGlBindTexture,
    fn_gl_tex_parameteri: FnGlTexParameteri,
    fn_gl_tex_image_2d: FnGlTexImage2D,
    fn_gl_gen_textures: FnGlGenTextures,
    fn_gl_delete_textures: FnGlDeleteTextures,
    fn_gl_delete_framebuffers: FnGlDeleteFramebuffers,
    fn_gl_bind_framebuffer: FnGlBindFramebuffer,
    fn_gl_draw_arrays: FnGlDrawArrays,
    #[cfg_attr(not(test), allow(dead_code))]
    fn_gl_read_pixels: FnGlReadPixels,
    pos_loc: i32,
    tex_uniform: i32,
    tex_rect_uniform: i32,
    tex_uv_uniform: i32,
    solid_pos_loc: i32,
    solid_rect_uniform: i32,
    solid_color_uniform: i32,
    fn_gl_enable_vertex_attrib_array: FnGlEnableVertexAttribArray,
    fn_gl_vertex_attrib_pointer: FnGlVertexAttribPointer,
    fn_gl_uniform_1i: FnGlUniform1i,
    fn_gl_uniform_4f: FnGlUniform4f,
    fn_gl_enable: FnGlEnable,
    fn_gl_disable: FnGlDisable,
    #[allow(dead_code)]
    fn_gl_scissor: FnGlScissor,
    fn_gl_blend_func: FnGlBlendFunc,
    prev_damage: Option<DirtyRect>,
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
            let fn_gl_uniform_4f: FnGlUniform4f = load_sym(lib_gles, b"glUniform4f\0")?;
            let fn_gl_enable: FnGlEnable = load_sym(lib_gles, b"glEnable\0")?;
            let fn_gl_disable: FnGlDisable = load_sym(lib_gles, b"glDisable\0")?;
            let fn_gl_scissor: FnGlScissor = load_sym(lib_gles, b"glScissor\0")?;
            let fn_gl_blend_func: FnGlBlendFunc = load_sym(lib_gles, b"glBlendFunc\0")?;
            let fn_egl_get_proc_address: Option<FnEglGetProcAddress> =
                load_sym(lib_egl, b"eglGetProcAddress\0").ok();
            let fn_egl_create_image: Option<FnEglCreateImageKhr> =
                fn_egl_get_proc_address.and_then(|gpa| {
                    let p = gpa(c"eglCreateImageKHR".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute_copy(&p))
                });
            let fn_egl_destroy_image: Option<FnEglDestroyImageKhr> =
                fn_egl_get_proc_address.and_then(|gpa| {
                    let p = gpa(c"eglDestroyImageKHR".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute_copy(&p))
                });
            let fn_gl_egl_image_target_tex: Option<FnGlEglImageTargetTexture2dOes> =
                fn_egl_get_proc_address.and_then(|gpa| {
                    let p = gpa(c"glEGLImageTargetTexture2DOES".as_ptr());
                    (!p.is_null()).then(|| std::mem::transmute_copy(&p))
                });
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
            let mut configs = [ptr::null_mut(); 256];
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
                "attribute vec2 a_pos;\nuniform vec4 u_rect;\nuniform vec4 u_uv;\nvarying vec2 v_uv;\nvoid main() {\n  v_uv = u_uv.xy + vec2(a_pos.x * 0.5 + 0.5, 0.5 - a_pos.y * 0.5) * u_uv.zw;\n  vec2 p = a_pos * u_rect.zw + u_rect.xy;\n  gl_Position = vec4(p, 0.0, 1.0);\n}\n",
            )
            .unwrap();
            let fs_src = CString::new(
                "precision mediump float;\nvarying vec2 v_uv;\nuniform sampler2D u_tex;\nvoid main() {\n  vec4 c = texture2D(u_tex, v_uv);\n  gl_FragColor = vec4(c.b, c.g, c.r, 1.0);\n}\n",
            )
            .unwrap();
            let solid_fs_src = CString::new(
                "precision mediump float;\nuniform vec4 u_color;\nvoid main() {\n  gl_FragColor = u_color;\n}\n",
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

            let link_prog = |v_src: &CStr, f_src: &CStr| -> io::Result<u32> {
                let vs = compile(GL_VERTEX_SHADER, v_src)?;
                let fs = compile(GL_FRAGMENT_SHADER, f_src)?;
                let prog = fn_gl_create_program();
                fn_gl_attach_shader(prog, vs);
                fn_gl_attach_shader(prog, fs);
                fn_gl_link_program(prog);
                fn_gl_delete_shader(vs);
                fn_gl_delete_shader(fs);
                let mut linked = 0i32;
                fn_gl_get_programiv(prog, GL_LINK_STATUS, &mut linked);
                if linked == 0 {
                    fn_gl_delete_program(prog);
                    return Err(io::Error::other("fallo linkeando programa GLES2"));
                }
                Ok(prog)
            };

            let program = link_prog(&vs_src, &fs_src)?;
            let solid_program = link_prog(&vs_src, &solid_fs_src)?;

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
            let tex_rect_uniform = fn_gl_get_uniform_location(program, c"u_rect".as_ptr());
            let tex_uv_uniform = fn_gl_get_uniform_location(program, c"u_uv".as_ptr());
            let solid_pos_loc = fn_gl_get_attrib_location(solid_program, c"a_pos".as_ptr());
            let solid_rect_uniform = fn_gl_get_uniform_location(solid_program, c"u_rect".as_ptr());
            let solid_color_uniform = fn_gl_get_uniform_location(solid_program, c"u_color".as_ptr());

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
                solid_program,
                texture,
                window_textures: HashMap::new(),
                shm_generations: HashMap::new(),
                shm_unpack_scratch: Vec::new(),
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
                fn_egl_create_image,
                fn_egl_destroy_image,
                fn_gl_egl_image_target_tex,
                fn_gl_viewport,
                fn_gl_clear_color,
                fn_gl_clear,
                fn_gl_use_program,
                fn_gl_delete_program,
                fn_gl_active_texture,
                fn_gl_bind_texture,
                fn_gl_tex_parameteri,
                fn_gl_tex_image_2d,
                fn_gl_gen_textures,
                fn_gl_delete_textures,
                fn_gl_delete_framebuffers,
                fn_gl_bind_framebuffer,
                fn_gl_draw_arrays,
                fn_gl_read_pixels,
                pos_loc,
                tex_uniform,
                tex_rect_uniform,
                tex_uv_uniform,
                solid_pos_loc,
                solid_rect_uniform,
                solid_color_uniform,
                fn_gl_enable_vertex_attrib_array,
                fn_gl_vertex_attrib_pointer,
                fn_gl_uniform_1i,
                fn_gl_uniform_4f,
                fn_gl_enable,
                fn_gl_disable,
                fn_gl_scissor,
                fn_gl_blend_func,
                prev_damage: None,
            })
        }
    }

    /// Sube el framebuffer compuesto a textura GPU y dibuja el quad a pantalla completa con GLES2.
    #[allow(dead_code)]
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
            if self.tex_rect_uniform >= 0 {
                (self.fn_gl_uniform_4f)(self.tex_rect_uniform, 0.0, 0.0, 1.0, 1.0);
            }
            if self.tex_uv_uniform >= 0 {
                (self.fn_gl_uniform_4f)(self.tex_uv_uniform, 0.0, 0.0, 1.0, 1.0);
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
    #[allow(dead_code)]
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

    fn rect_to_ndc(&self, x: i32, y: i32, w: i32, h: i32) -> (f32, f32, f32, f32) {
        let fw = self.width.max(1) as f32;
        let fh = self.height.max(1) as f32;
        let hw = (w as f32) / fw;
        let hh = (h as f32) / fh;
        let cx = ((x as f32) / fw) * 2.0 - 1.0 + hw;
        let cy = 1.0 - ((y as f32) / fh) * 2.0 - hh;
        (cx, cy, hw, hh)
    }

    fn draw_rect_solid(&self, x: i32, y: i32, w: i32, h: i32, argb: u32) {
        const QUAD: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
        let (cx, cy, hw, hh) = self.rect_to_ndc(x, y, w, h);
        let r = ((argb >> 16) & 0xFF) as f32 / 255.0;
        let g = ((argb >> 8) & 0xFF) as f32 / 255.0;
        let b = (argb & 0xFF) as f32 / 255.0;
        unsafe {
            (self.fn_gl_use_program)(self.solid_program);
            if self.solid_rect_uniform >= 0 {
                (self.fn_gl_uniform_4f)(self.solid_rect_uniform, cx, cy, hw, hh);
            }
            if self.solid_color_uniform >= 0 {
                (self.fn_gl_uniform_4f)(self.solid_color_uniform, r, g, b, 1.0);
            }
            if self.solid_pos_loc >= 0 {
                let loc = self.solid_pos_loc as u32;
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
        }
    }

    fn draw_rect_tex(&self, tex_id: u32, x: i32, y: i32, w: i32, h: i32) {
        self.draw_rect_tex_uv(tex_id, x, y, w, h, (0.0, 0.0, 1.0, 1.0));
    }

    fn draw_rect_tex_uv(
        &self,
        tex_id: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        uv: (f32, f32, f32, f32),
    ) {
        const QUAD: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
        let (cx, cy, hw, hh) = self.rect_to_ndc(x, y, w, h);
        unsafe {
            (self.fn_gl_use_program)(self.program);
            (self.fn_gl_active_texture)(GL_TEXTURE0);
            (self.fn_gl_bind_texture)(GL_TEXTURE_2D, tex_id);
            if self.tex_uniform >= 0 {
                (self.fn_gl_uniform_1i)(self.tex_uniform, 0);
            }
            if self.tex_rect_uniform >= 0 {
                (self.fn_gl_uniform_4f)(self.tex_rect_uniform, cx, cy, hw, hh);
            }
            if self.tex_uv_uniform >= 0 {
                (self.fn_gl_uniform_4f)(
                    self.tex_uv_uniform,
                    uv.0,
                    uv.1,
                    uv.2 - uv.0,
                    uv.3 - uv.1,
                );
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
        }
    }

    /// Importa un DMA-BUF (multi-plano y con modificador DRM opcional) como textura GLES2 vía `EGLImageKHR`.
    pub fn import_dmabuf_buffer(
        &mut self,
        client_id: u64,
        buffer_id: u32,
        dmabuf: &crate::protocol::dmabuf::DmabufBuffer,
    ) -> Option<u32> {
        if let Some(&tex) = self.window_textures.get(&(client_id, buffer_id)) {
            return Some(tex);
        }
        if dmabuf.planes.is_empty() {
            return None;
        }
        let create_img = self.fn_egl_create_image?;
        let destroy_img = self.fn_egl_destroy_image?;
        let target_tex = self.fn_gl_egl_image_target_tex?;

        const PLANE_ATTRS: [(i32, i32, i32, i32, i32); 4] = [
            (
                EGL_DMA_BUF_PLANE0_FD_EXT,
                EGL_DMA_BUF_PLANE0_OFFSET_EXT,
                EGL_DMA_BUF_PLANE0_PITCH_EXT,
                EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT,
                EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT,
            ),
            (
                EGL_DMA_BUF_PLANE1_FD_EXT,
                EGL_DMA_BUF_PLANE1_OFFSET_EXT,
                EGL_DMA_BUF_PLANE1_PITCH_EXT,
                EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT,
                EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT,
            ),
            (
                EGL_DMA_BUF_PLANE2_FD_EXT,
                EGL_DMA_BUF_PLANE2_OFFSET_EXT,
                EGL_DMA_BUF_PLANE2_PITCH_EXT,
                EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT,
                EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT,
            ),
            (
                EGL_DMA_BUF_PLANE3_FD_EXT,
                EGL_DMA_BUF_PLANE3_OFFSET_EXT,
                EGL_DMA_BUF_PLANE3_PITCH_EXT,
                EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT,
                EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT,
            ),
        ];

        let build_attribs = |with_modifier: bool| -> Vec<i32> {
            let mut attribs = vec![
                0x3057, // EGL_WIDTH
                dmabuf.width,
                0x3056, // EGL_HEIGHT
                dmabuf.height,
                EGL_LINUX_DRM_FOURCC_EXT,
                dmabuf.format as i32,
            ];
            let mod_lo = (dmabuf.modifier & 0xFFFF_FFFF) as u32 as i32;
            let mod_hi = (dmabuf.modifier >> 32) as u32 as i32;
            for (idx, plane) in dmabuf.planes.iter().take(4).enumerate() {
                let (fd_k, off_k, pitch_k, mlo_k, mhi_k) = PLANE_ATTRS[idx];
                attribs.extend_from_slice(&[
                    fd_k,
                    plane.fd.as_raw_fd(),
                    off_k,
                    plane.offset,
                    pitch_k,
                    plane.stride,
                ]);
                if with_modifier {
                    attribs.extend_from_slice(&[mlo_k, mod_lo, mhi_k, mod_hi]);
                }
            }
            attribs.push(EGL_NONE);
            attribs
        };

        let has_valid_mod = dmabuf.modifier != 0x00FF_FFFF_FFFF_FFFF;
        unsafe {
            let mut img = if has_valid_mod {
                let a = build_attribs(true);
                create_img(
                    self.egl_display,
                    ptr::null_mut(),
                    EGL_LINUX_DMA_BUF_EXT,
                    ptr::null_mut(),
                    a.as_ptr(),
                )
            } else {
                ptr::null_mut()
            };
            if img.is_null() {
                let a = build_attribs(false);
                img = create_img(
                    self.egl_display,
                    ptr::null_mut(),
                    EGL_LINUX_DMA_BUF_EXT,
                    ptr::null_mut(),
                    a.as_ptr(),
                );
            }
            if img.is_null() {
                eprintln!(
                    "[!] EGLImage dmabuf import failed ({}x{}, fourcc=0x{:08x}, mod=0x{:016x}, planes={})",
                    dmabuf.width,
                    dmabuf.height,
                    dmabuf.format,
                    dmabuf.modifier,
                    dmabuf.planes.len()
                );
                return None;
            }
            let mut tex: c_uint = 0;
            (self.fn_gl_gen_textures)(1, &mut tex);
            (self.fn_gl_bind_texture)(GL_TEXTURE_2D, tex);
            (self.fn_gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (self.fn_gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (self.fn_gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (self.fn_gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            target_tex(GL_TEXTURE_2D, img);
            destroy_img(self.egl_display, img);
            self.window_textures.insert((client_id, buffer_id), tex);
            Some(tex)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_surface_tree(
        &mut self,
        wm: &WindowManager,
        client_id: u64,
        client: &ClientState,
        surface_id: u32,
        px: i32,
        py: i32,
        max_w: i32,
        max_h: i32,
        depth: u8,
    ) {
        if depth > 4 {
            return;
        }
        let s = |v: i32| wm.scale_to_phys(v);
        if let Some(surf) = client.surfaces.surfaces.get(&surface_id)
            && let Some(buf_id) = surf.attached_buffer
        {
            if let Some((shm_buf, pixels)) = client.shm.buffer_pixels(buf_id) {
                let (lw, lh) = surf.logical_size(shm_buf.width, shm_buf.height);
                let uv = surf.source_uv(shm_buf.width, shm_buf.height);
                let tw = s(lw.min(max_w.max(1)));
                let th = s(lh.min(max_h.max(1)));
                let tex = self.get_or_upload_shm_texture(
                    client_id,
                    buf_id,
                    shm_buf.width,
                    shm_buf.height,
                    shm_buf.stride,
                    shm_buf.generation,
                    pixels,
                );
                self.draw_rect_tex_uv(tex, px, py, tw, th, uv);
            } else if let Some(dmabuf) = client.dmabuf_buffers.get(&buf_id)
                && let Some(tex) = self.import_dmabuf_buffer(client_id, buf_id, dmabuf)
            {
                let bw = dmabuf.width.max(1) as u32;
                let bh = dmabuf.height.max(1) as u32;
                let (lw, lh) = surf.logical_size(bw, bh);
                let uv = surf.source_uv(bw, bh);
                let tw = s(lw.min(max_w.max(1)));
                let th = s(lh.min(max_h.max(1)));
                self.draw_rect_tex_uv(tex, px, py, tw, th, uv);
            }
        }

        for sub in client.surfaces.child_subsurfaces(surface_id) {
            self.draw_surface_tree(
                wm,
                client_id,
                client,
                sub.surface_id,
                px + s(sub.x),
                py + s(sub.y),
                (max_w - sub.x).max(1),
                (max_h - sub.y).max(1),
                depth + 1,
            );
        }
    }

    fn pack_shm_rows<'a>(
        w: u32,
        h: u32,
        stride: u32,
        pixels: &'a [u8],
        scratch: &'a mut Vec<u8>,
    ) -> &'a [u8] {
        let row_bytes = (w as usize) * 4;
        let src_stride = stride as usize;
        if src_stride == row_bytes {
            return pixels;
        }
        let rows = h as usize;
        scratch.clear();
        scratch.reserve(row_bytes * rows);
        for row in 0..rows {
            let start = row * src_stride;
            let end = start + row_bytes;
            if end <= pixels.len() {
                scratch.extend_from_slice(&pixels[start..end]);
            } else {
                scratch.resize(row_bytes * rows, 0);
                break;
            }
        }
        scratch.as_slice()
    }

    #[allow(clippy::too_many_arguments)]
    fn get_or_upload_shm_texture(
        &mut self,
        client_id: u64,
        buffer_id: u32,
        w: u32,
        h: u32,
        stride: u32,
        generation: u64,
        pixels: &[u8],
    ) -> u32 {
        let key = (client_id, buffer_id);
        if let Some(&tex) = self.window_textures.get(&key) {
            if self.shm_generations.get(&key).copied() == Some((generation, w, h, stride)) {
                return tex;
            }
            let packed = Self::pack_shm_rows(w, h, stride, pixels, &mut self.shm_unpack_scratch);
            unsafe {
                (self.fn_gl_bind_texture)(GL_TEXTURE_2D, tex);
                (self.fn_gl_tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as i32,
                    w as i32,
                    h as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    packed.as_ptr().cast::<c_void>(),
                );
            }
            self.shm_generations.insert(key, (generation, w, h, stride));
            return tex;
        }
        let packed = Self::pack_shm_rows(w, h, stride, pixels, &mut self.shm_unpack_scratch);
        let mut tex: c_uint = 0;
        unsafe {
            (self.fn_gl_gen_textures)(1, &mut tex);
            (self.fn_gl_bind_texture)(GL_TEXTURE_2D, tex);
            (self.fn_gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            (self.fn_gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            (self.fn_gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            (self.fn_gl_tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            (self.fn_gl_tex_image_2d)(
                GL_TEXTURE_2D,
                0,
                GL_RGBA as i32,
                w as i32,
                h as i32,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                packed.as_ptr().cast::<c_void>(),
            );
        }
        self.window_textures.insert(key, tex);
        self.shm_generations.insert(key, (generation, w, h, stride));
        tex
    }

    /// Composición acelerada por GPU por ventana (texturas cacheadas + marcos SSD + taskbar).
    #[allow(dead_code)]
    pub fn render_scene(
        &mut self,
        wm: &WindowManager,
        clients: &HashMap<u64, ClientState>,
        theme: &ThemeConfig,
        clock_text: &str,
        ui_fb: &mut Framebuffer,
    ) -> Option<(u32, u32)> {
        self.render_scene_damaged(wm, clients, theme, clock_text, ui_fb, None, None, None)
    }

    /// Composición acelerada por GPU (render completo por frame para evitar artefactos
    /// de daño parcial en swapchains multi-buffer `gbm_surface`).
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene_damaged(
        &mut self,
        wm: &WindowManager,
        clients: &HashMap<u64, ClientState>,
        theme: &ThemeConfig,
        clock_text: &str,
        ui_fb: &mut Framebuffer,
        _damage: Option<DirtyRect>,
        cursor: Option<(i32, i32)>,
        settings_cfg: Option<&crate::config::RustWmConfig>,
    ) -> Option<(u32, u32)> {
        self.prev_damage = None;

        let r = ((theme.desktop_bg >> 16) & 0xFF) as f32 / 255.0;
        let g = ((theme.desktop_bg >> 8) & 0xFF) as f32 / 255.0;
        let b = (theme.desktop_bg & 0xFF) as f32 / 255.0;
        let scissor_active = false;
        unsafe {
            (self.fn_gl_bind_framebuffer)(GL_FRAMEBUFFER, self.fbo);
            (self.fn_gl_viewport)(0, 0, self.width as i32, self.height as i32);
            (self.fn_gl_disable)(GL_SCISSOR_TEST);
            (self.fn_gl_enable)(GL_BLEND);
            (self.fn_gl_blend_func)(GL_SRC_ALPHA, GL_ONE_MINUS_SRC_ALPHA);
            (self.fn_gl_clear_color)(r, g, b, 1.0);
            (self.fn_gl_clear)(GL_COLOR_BUFFER_BIT);
        }

        // Libera en VRAM las texturas de buffers destruidos o clientes desconectados
        let fn_del_tex = self.fn_gl_delete_textures;
        let shm_gens = &mut self.shm_generations;
        self.window_textures.retain(|&(cid, bid), &mut tex| {
            let alive = clients.get(&cid).is_some_and(|c| {
                c.shm.buffers.contains_key(&bid) || c.dmabuf_buffers.contains_key(&bid)
            });
            if !alive {
                // SAFETY: `tex` es una textura GL válida creada en este contexto.
                unsafe { fn_del_tex(1, &tex) };
                shm_gens.remove(&(cid, bid));
            }
            alive
        });

        if wm.session_locked {
            self.draw_rect_solid(0, 0, self.width as i32, self.height as i32, 0xFF10_141A);
            if let Some((cid, sid)) = wm.lock_surface
                && let Some(client) = clients.get(&cid)
                && let Some(surf) = client.surfaces.surfaces.get(&sid)
                && let Some(buf_id) = surf.attached_buffer
                && let Some((shm_buf, pixels)) = client.shm.buffer_pixels(buf_id)
            {
                let tex = self.get_or_upload_shm_texture(
                    cid,
                    buf_id,
                    shm_buf.width,
                    shm_buf.height,
                    shm_buf.stride,
                    shm_buf.generation,
                    pixels,
                );
                self.draw_rect_tex(
                    tex,
                    0,
                    0,
                    shm_buf.width.min(self.width) as i32,
                    shm_buf.height.min(self.height) as i32,
                );
            }
            if self.egl_surface.is_null() {
                return None;
            }
            unsafe {
                (self.fn_egl_swap_buffers)(self.egl_display, self.egl_surface);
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
            return Some((handle, stride));
        }
        }

        for win in &wm.windows {
            if win.workspace != wm.active_workspace || win.state == WindowState::Minimized {
                continue;
            }
            let focused = wm.focused_window == Some(win.id);
            let s = |v: i32| wm.scale_to_phys(v);
            let (client_x, client_y, cw, ch, phys_cx, phys_cy, phys_cw, phys_ch) =
                if win.state == WindowState::Fullscreen {
                    (
                        0,
                        0,
                        wm.screen_w,
                        wm.screen_h,
                        0,
                        0,
                        self.width as i32,
                        self.height as i32,
                    )
                } else {
                    let has_ssd = win.has_ssd();
                    let (wx, wy, cw, ch) = if win.state == WindowState::Maximized {
                        maximized_window_rect_for(wm.screen_w, wm.screen_h, has_ssd)
                    } else {
                        (win.x, win.y, win.width as i32, win.height as i32)
                    };
                    let p_wx = s(wx);
                    let p_wy = s(wy);
                    let p_cw = s(cw);
                    let p_ch = s(ch);
                    if has_ssd {
                        let p_bw = s(BORDER_WIDTH);
                        let p_th = s(TITLEBAR_HEIGHT);
                        let p_btn = s(WIN_BTN_SIZE);
                        let fw = p_cw + p_bw * 2;
                        let fh = p_ch + p_th + p_bw * 2;

                        // Marco SSD + barra de título + botones
                        self.draw_rect_solid(p_wx, p_wy, fw, fh, 0xFFC0_C0C0);
                        let tb_x = p_wx + p_bw;
                        let tb_y = p_wy + p_bw;
                        let tb_color = if focused {
                            theme.titlebar_active
                        } else {
                            theme.titlebar_inactive
                        };
                        self.draw_rect_solid(tb_x, tb_y, p_cw, p_th, tb_color);
                        if cw > 0
                            && cw <= ui_fb.width as i32
                            && TITLEBAR_HEIGHT <= ui_fb.height as i32
                        {
                            ui_fb.fill_rect(0, 0, cw, TITLEBAR_HEIGHT, tb_color);
                            draw_text_5x7(ui_fb, 6, 7, &win.title, 0xFFFF_FFFF);
                            let (lmin, lmax, lclose, lby) = titlebar_buttons_x(0, 0, cw);
                            for (bx, sym) in [(lmin, "_"), (lmax, "O"), (lclose, "X")] {
                                ui_fb.fill_rect(bx, lby, WIN_BTN_SIZE, WIN_BTN_SIZE, 0xFFC0_C0C0);
                                ui_fb.draw_bevel_rect(bx, lby, WIN_BTN_SIZE, WIN_BTN_SIZE, true);
                                draw_text_5x7(ui_fb, bx + 5, lby + 5, sym, 0xFF10_1010);
                            }
                            let mut tb_pixels =
                                Vec::with_capacity((cw * TITLEBAR_HEIGHT) as usize);
                            let fb_stride = ui_fb.width as usize;
                            for row in 0..TITLEBAR_HEIGHT as usize {
                                let start = row * fb_stride;
                                tb_pixels
                                    .extend_from_slice(&ui_fb.pixels[start..start + cw as usize]);
                            }
                            unsafe {
                                (self.fn_gl_bind_texture)(GL_TEXTURE_2D, self.texture);
                                (self.fn_gl_tex_image_2d)(
                                    GL_TEXTURE_2D,
                                    0,
                                    GL_RGBA as i32,
                                    cw,
                                    TITLEBAR_HEIGHT,
                                    0,
                                    GL_RGBA,
                                    GL_UNSIGNED_BYTE,
                                    tb_pixels.as_ptr().cast::<c_void>(),
                                );
                            }
                            self.draw_rect_tex(self.texture, tb_x, tb_y, p_cw, p_th);
                        } else {
                            let (min_x, max_x, close_x, btn_y) =
                                titlebar_buttons_x(wx + BORDER_WIDTH, wy + BORDER_WIDTH, cw);
                            let p_by = s(btn_y);
                            for bx in [s(min_x), s(max_x), s(close_x)] {
                                self.draw_rect_solid(bx, p_by, p_btn, p_btn, 0xFFC0_C0C0);
                            }
                        }

                        (
                            wx + BORDER_WIDTH,
                            wy + BORDER_WIDTH + TITLEBAR_HEIGHT,
                            cw,
                            ch,
                            p_wx + p_bw,
                            p_wy + p_bw + p_th,
                            p_cw,
                            p_ch,
                        )
                    } else {
                        (wx, wy, cw, ch, p_wx, p_wy, p_cw, p_ch)
                    }
                };
            self.draw_rect_solid(phys_cx, phys_cy, phys_cw, phys_ch, 0xFF1E_1E1E);

            if let Some(client) = clients.get(&win.client_id) {
                self.draw_surface_tree(
                    wm,
                    win.client_id,
                    client,
                    win.surface_id,
                    phys_cx,
                    phys_cy,
                    cw,
                    ch,
                    0,
                );
            }

            // Popups activos asociados a esta ventana
            if let Some(client) = clients.get(&win.client_id) {
                let popups: Vec<_> = client
                    .xdg
                    .popups
                    .values()
                    .filter(|p| p.parent_xdg_surface_id == win.xdg_surface_id)
                    .copied()
                    .collect();
                for popup in popups {
                    if let Some(surf) = client.surfaces.surfaces.get(&popup.wl_surface_id)
                        && let Some(buf_id) = surf.attached_buffer
                        && let Some((shm_buf, pixels)) = client.shm.buffer_pixels(buf_id)
                    {
                        let px = s(client_x + popup.rect.0);
                        let py = s(client_y + popup.rect.1);
                        let (lw, lh) = surf.logical_size(shm_buf.width, shm_buf.height);
                        let pw = s(lw.min(popup.rect.2.max(1)));
                        let ph = s(lh.min(popup.rect.3.max(1)));
                        let uv = surf.source_uv(shm_buf.width, shm_buf.height);
                        self.draw_rect_solid(px - 1, py - 1, pw + 2, ph + 2, 0xFF80_8080);
                        let tex = self.get_or_upload_shm_texture(
                            win.client_id,
                            buf_id,
                            shm_buf.width,
                            shm_buf.height,
                            shm_buf.stride,
                            shm_buf.generation,
                            pixels,
                        );
                        self.draw_rect_tex_uv(tex, px, py, pw, ph, uv);
                    }
                }
            }
        }

        let has_fullscreen = wm
            .windows
            .iter()
            .any(|w| w.workspace == wm.active_workspace && w.state == WindowState::Fullscreen);
        if !has_fullscreen {
            // Renderizar taskbar en `ui_fb` (solo franja inferior) y subir como textura GPU
            render_taskbar(ui_fb, wm, clock_text, theme.taskbar_bg);
            let tb_y = (ui_fb.height as i32 - TASKBAR_HEIGHT).max(0) as usize;
            let row_start = tb_y * ui_fb.width as usize;
            if row_start < ui_fb.pixels.len() {
                unsafe {
                    (self.fn_gl_bind_texture)(GL_TEXTURE_2D, self.texture);
                    (self.fn_gl_tex_image_2d)(
                        GL_TEXTURE_2D,
                        0,
                        GL_RGBA as i32,
                        ui_fb.width as i32,
                        TASKBAR_HEIGHT,
                        0,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        ui_fb.pixels[row_start..].as_ptr().cast::<c_void>(),
                    );
                }
                self.draw_rect_tex(
                    self.texture,
                    0,
                    tb_y as i32,
                    ui_fb.width as i32,
                    TASKBAR_HEIGHT,
                );
            }
            if wm.menu_open {
                let (mx, menu_y, mw, mh) = wm.menu_rect(ui_fb.height as i32);
                self.upload_and_draw_ui_rect(ui_fb, mx, menu_y, mw, mh);
            }
            if wm.settings_open
                && let Some(cfg) = settings_cfg
            {
                crate::panel::settings::render_settings_window(ui_fb, wm, cfg, true);
                let (sx, sy, sw, sh) = wm.settings_rect(ui_fb.height as i32);
                self.upload_and_draw_ui_rect(ui_fb, sx, sy, sw, sh);
            }
        }

        if let Some((cx, cy)) = cursor {
            let s = |v: i32| wm.scale_to_phys(v);
            let mut drew_client_cursor = false;
            if let Some(win) = wm.focused_window_ref()
                && let Some(c) = clients.get(&win.client_id)
                && let Some((surf_id, hx, hy)) = c.cursor_surface
                && let Some(surf) = c.surfaces.surfaces.get(&surf_id)
                && let Some(buf_id) = surf.attached_buffer
                && let Some((shm_buf, pixels)) = c.shm.buffer_pixels(buf_id)
            {
                let (lw, lh) = surf.logical_size(shm_buf.width, shm_buf.height);
                let uv = surf.source_uv(shm_buf.width, shm_buf.height);
                let tex = self.get_or_upload_shm_texture(
                    c.client_id,
                    buf_id,
                    shm_buf.width,
                    shm_buf.height,
                    shm_buf.stride,
                    shm_buf.generation,
                    pixels,
                );
                self.draw_rect_tex_uv(tex, s(cx - hx), s(cy - hy), s(lw), s(lh), uv);
                drew_client_cursor = true;
            }
            if !drew_client_cursor {
                let px = s(cx);
                let py = s(cy);
                self.draw_rect_solid(px, py, s(10), s(10), 0xFF10_1010);
                self.draw_rect_solid(px + 1, py + 1, s(8), s(8), 0xFFFF_FFFF);
            }
        }

        if scissor_active {
            unsafe { (self.fn_gl_disable)(GL_SCISSOR_TEST) };
        }
        if self.egl_surface.is_null() {
            return None;
        }
        unsafe {
            (self.fn_egl_swap_buffers)(self.egl_display, self.egl_surface);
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
    fn upload_and_draw_ui_rect(&self, ui_fb: &Framebuffer, rx: i32, ry: i32, rw: i32, rh: i32) {
        if rw <= 0 || rh <= 0 || rx < 0 || ry < 0 {
            return;
        }
        let mut rect_pixels = Vec::with_capacity((rw * rh) as usize);
        let stride = ui_fb.width as usize;
        for row in 0..rh {
            let y = (ry + row) as usize;
            let start = y * stride + rx as usize;
            let end = start + rw as usize;
            if let Some(slice) = ui_fb.pixels.get(start..end) {
                rect_pixels.extend_from_slice(slice);
            }
        }
        if rect_pixels.len() == (rw * rh) as usize {
            unsafe {
                (self.fn_gl_bind_texture)(GL_TEXTURE_2D, self.texture);
                (self.fn_gl_tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as i32,
                    rw,
                    rh,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    rect_pixels.as_ptr().cast::<c_void>(),
                );
            }
            self.draw_rect_tex(self.texture, rx, ry, rw, rh);
        }
    }

    #[cfg(test)]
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
            for &tex in self.window_textures.values() {
                (self.fn_gl_delete_textures)(1, &tex);
            }
            (self.fn_gl_delete_textures)(1, &self.texture);
            (self.fn_gl_delete_program)(self.program);
            (self.fn_gl_delete_program)(self.solid_program);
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

    #[test]
    fn gpu_renderer_creates_gbm_window_surface_on_render_node() {
        if !Path::new("/dev/dri/renderD128").exists() {
            return;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(Path::new("/dev/dri/renderD128"))
            .expect("abrir renderD128");
        let fd = file.as_raw_fd();
        let _gpu = GpuRenderer::open_with_drm_fd(fd, 64, 64)
            .expect("eglCreateWindowSurface con config XRGB8888 debe tener éxito");
    }

    #[test]
    fn pack_shm_rows_strips_stride_padding() {
        // 2x2 pixels with stride=16 (8 bytes pixel data + 8 bytes padding per row)
        let padded: [u8; 32] = [
            1, 2, 3, 4, 5, 6, 7, 8, 99, 99, 99, 99, 99, 99, 99, 99,
            11, 12, 13, 14, 15, 16, 17, 18, 88, 88, 88, 88, 88, 88, 88, 88,
        ];
        let mut scratch = Vec::new();
        let packed = GpuRenderer::pack_shm_rows(2, 2, 16, &padded, &mut scratch);
        assert_eq!(
            packed,
            &[1, 2, 3, 4, 5, 6, 7, 8, 11, 12, 13, 14, 15, 16, 17, 18]
        );
    }
}
