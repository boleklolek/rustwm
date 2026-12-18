pub mod drm;
pub mod evdev;
pub mod gpu;
pub mod ppm;

/// Modo de renderizado configurable por el usuario (CLI, `RUSTWM_RENDER` o `rustrix`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderBackendMode {
    #[default]
    Auto,
    Cpu,
    Gpu,
}

impl RenderBackendMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "cpu" | "software" | "shm" => Some(Self::Cpu),
            "gpu" | "egl" | "gles" | "gles2" => Some(Self::Gpu),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
        }
    }
}
