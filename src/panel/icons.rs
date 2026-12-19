//! Iconos pixel-art 14x14 en Rust puro (cero crates externos) para el menú Inicio.

use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::backend::ppm::Framebuffer;
use crate::panel::desktop_entries::MenuCategory;
use crate::panel::png::load_png_14x14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    Internet,
    Office,
    Graphics,
    Multimedia,
    Development,
    Games,
    System,
    Accessories,
    Terminal,
    Browser,
    Minimize,
    Exit,
    NextPage,
}

impl IconKind {
    pub fn from_category(cat: MenuCategory) -> Self {
        match cat {
            MenuCategory::Internet => IconKind::Internet,
            MenuCategory::Office => IconKind::Office,
            MenuCategory::Graphics => IconKind::Graphics,
            MenuCategory::Multimedia => IconKind::Multimedia,
            MenuCategory::Development => IconKind::Development,
            MenuCategory::Games => IconKind::Games,
            MenuCategory::System => IconKind::System,
            MenuCategory::Accessories => IconKind::Accessories,
        }
    }

    pub fn for_app(name: &str, icon: Option<&str>, category: MenuCategory) -> Self {
        let mut combined = name.to_ascii_lowercase();
        if let Some(ic) = icon {
            combined.push(' ');
            combined.push_str(&ic.to_ascii_lowercase());
        }
        if combined.contains("term")
            || combined.contains("alacritty")
            || combined.contains("kitty")
            || combined.contains("konsole")
            || combined.contains("foot")
            || combined.contains("wezterm")
            || combined.contains("htop")
            || combined.contains("btop")
        {
            return IconKind::Terminal;
        }
        if combined.contains("firefox")
            || combined.contains("chrom")
            || combined.contains("brave")
            || combined.contains("browser")
            || combined.contains("epiphany")
            || combined.contains("vivaldi")
        {
            return IconKind::Browser;
        }
        Self::from_category(category)
    }
}

fn color_for_glyph(ch: u8, kind: IconKind) -> Option<u32> {
    match ch {
        b'.' => None,
        b'#' => Some(0xFF1A_1A1A),
        b'W' => Some(0xFFFF_FFFF),
        b'G' => Some(0xFF90_9090),
        b'L' => Some(0xFFD4_D4D4),
        b'B' => Some(match kind {
            IconKind::Internet | IconKind::Browser => 0xFF28_74C8,
            IconKind::Office => 0xFF2B_579A,
            IconKind::Graphics => 0xFF8E_44AD,
            IconKind::Multimedia => 0xFFD3_5400,
            IconKind::Development => 0xFF1E_8449,
            IconKind::Games => 0xFFC0_392B,
            IconKind::System => 0xFF56_6573,
            IconKind::Accessories => 0xFFD4_AC0D,
            IconKind::Terminal => 0xFF1E_272E,
            IconKind::Minimize => 0xFF2E_86C1,
            IconKind::Exit => 0xFFC0_392B,
            IconKind::NextPage => 0xFF28_74C8,
        }),
        b'C' => Some(0xFF5D_ADE2),
        b'Y' => Some(0xFFF4_D03F),
        b'E' => Some(0xFF58_D68D),
        b'R' => Some(0xFFE7_4C3C),
        b'O' => Some(0xFFF3_9C12),
        _ => None,
    }
}

fn bitmap_for(kind: IconKind) -> [&'static str; 14] {
    match kind {
        IconKind::Internet | IconKind::Browser => [
            "....######....",
            "..##BBBBBB##..",
            ".#BBCCBBCCBB#.",
            ".#BCCEBBCCBB#.",
            "#BBCEEEBBBCEB#",
            "#BBBEEEBBBEEB#",
            "#BBBBBBBBCEEB#",
            "#BBCCBBBBCCCB#",
            "#BCCCCBBBBCCB#",
            "#BBCCBBBBBB#..",
            ".#BBBBBBBBBB#.",
            ".#BBBBEEBBBB#.",
            "..##BBBBBB##..",
            "....######....",
        ],
        IconKind::Office => [
            "..#########...",
            "..#WWWWWWW##..",
            "..#WBBBBBW#W#.",
            "..#WWWWWWW###.",
            "..#WGGGGGW##..",
            "..#WWWWWWWW#..",
            "..#WGGGGGGW#..",
            "..#WWWWWWWW#..",
            "..#WGGGGGGW#..",
            "..#WWWWWWWW#..",
            "..#WGGGGGGW#..",
            "..#WWWWWWWW#..",
            "..##########..",
            "..............",
        ],
        IconKind::Graphics => [
            "....######....",
            "..##YYYYYY##..",
            ".#YYRRYYBBYY#.",
            ".#YRRRYYBBBY#.",
            "#YYYYYYYYYYYY#",
            "#YEEYYYYYYYYY#",
            "#YEEEYYY###YY#",
            "#YYYYYY#...#Y#",
            "#YYOOYY#...#Y#",
            ".#YOOYYY###Y#.",
            ".#YYYYYYYYY#..",
            "..##YYYYYY##..",
            "....######....",
            "..............",
        ],
        IconKind::Multimedia => [
            "......######..",
            ".....#BBBBBB#.",
            ".....#BBBBBB#.",
            ".....#B####B#.",
            ".....#B#..#B#.",
            ".....#B#..#B#.",
            "...###B#..#B#.",
            "..#BBBB#.###..",
            ".#BBBBBB#.....",
            ".#BBBBBB#.....",
            "..#BBBB#..#...",
            "...####..###..",
            "..............",
            "..............",
        ],
        IconKind::Development => [
            ".############.",
            ".#BBBBBBBBBB#.",
            ".#BWWWWWWWWB#.",
            ".#BBBBBBBBBB#.",
            ".#B........B#.",
            ".#B..E..E..B#.",
            ".#B.E....E.B#.",
            ".#BE..##..EB#.",
            ".#B.E....E.B#.",
            ".#B..E..E..B#.",
            ".#B........B#.",
            ".#BBBBBBBBBB#.",
            ".############.",
            "..............",
        ],
        IconKind::Games => [
            "..............",
            "...########...",
            "..#GGGGGGGG#..",
            ".#GGGGGGGGGG#.",
            ".#G#W#GG#R#G#.",
            "#G###GGGG#B#G#",
            "#GG#GGGGGGGGG#",
            "#GGGGGGGGGGGG#",
            "#GGG##GG##GGG#",
            ".#GG#....#GG#.",
            ".#G#......#G#.",
            "..#........#..",
            "..............",
            "..............",
        ],
        IconKind::System => [
            ".....####.....",
            ".....#GG#.....",
            "..##.#GG#.##..",
            ".#GG##GG##GG#.",
            ".#GGGGGGGGGG#.",
            "###GG####GG###",
            "#GGGG#..#GGGG#",
            "#GGGG#..#GGGG#",
            "###GG####GG###",
            ".#GGGGGGGGGG#.",
            ".#GG##GG##GG#.",
            "..##.#GG#.##..",
            ".....#GG#.....",
            ".....####.....",
        ],
        IconKind::Accessories => [
            ".#####........",
            "#YYYYY#####...",
            "#YYYYYYYYYY#..",
            "#YWWWWWWWWY#..",
            "#YOOOOOOOOY#..",
            "#YOOOOOOOOY#..",
            "#YOOOOOOOOY#..",
            "#YOOOOOOOOY#..",
            "#YOOOOOOOOY#..",
            "#YOOOOOOOOY#..",
            "#YOOOOOOOOY#..",
            ".##########...",
            "..............",
            "..............",
        ],
        IconKind::Terminal => [
            ".############.",
            ".#GGGGGGGGGG#.",
            ".#BBBBBBBBBB#.",
            ".#B########B#.",
            ".#B#E.....#B#.",
            ".#B#.E....#B#.",
            ".#B#..E...#B#.",
            ".#B#.E....#B#.",
            ".#B#E..EE.#B#.",
            ".#B#......#B#.",
            ".#B########B#.",
            ".#BBBBBBBBBB#.",
            ".############.",
            "..............",
        ],
        IconKind::Minimize => [
            ".############.",
            ".#LLLLLLLLLL#.",
            ".#LWWWWWWWWL#.",
            ".#LWWWWWWWWL#.",
            ".#LWWWWWWWWL#.",
            ".#LWWWWWWWWL#.",
            ".#LWWWWWWWWL#.",
            ".#LWWWWWWWWL#.",
            ".#LWBBBBBBWL#.",
            ".#LWBBBBBBWL#.",
            ".#LLLLLLLLLL#.",
            ".############.",
            "..............",
            "..............",
        ],
        IconKind::Exit => [
            "....######....",
            "..##RRRRRR##..",
            ".#RRRRRRRRRR#.",
            ".#RRWRRRWRRR#.",
            "#RRRWRRRWRRRR#",
            "#RRRRWRWRRRRR#",
            "#RRRRRWRRRRRR#",
            "#RRRRWRWRRRRR#",
            "#RRRWRRRWRRRR#",
            ".#RRWRRRWRRR#.",
            ".#RRRRRRRRRR#.",
            "..##RRRRRR##..",
            "....######....",
            "..............",
        ],
        IconKind::NextPage => [
            "..............",
            "....##........",
            "....#B#.......",
            "....#BB#......",
            "....#BBB#.....",
            "....#BBBB#....",
            "....#BBBBB#...",
            "....#BBBB#....",
            "....#BBB#.....",
            "....#BB#......",
            "....#B#.......",
            "....##........",
            "..............",
            "..............",
        ],
    }
}

/// Dibuja un icono 14x14 en `(x, y)` sobre `Framebuffer`.
pub fn draw_icon_14x14(fb: &mut Framebuffer, x: i32, y: i32, kind: IconKind) {
    let rows = bitmap_for(kind);
    for (dy, row) in rows.iter().enumerate() {
        for (dx, ch) in row.bytes().enumerate() {
            if let Some(color) = color_for_glyph(ch, kind) {
                fb.set_pixel(x + dx as i32, y + dy as i32, color);
            }
        }
    }
}

type IconBitmap = [u32; 14 * 14];
static ICON_CACHE: OnceLock<Mutex<HashMap<String, Option<IconBitmap>>>> = OnceLock::new();

fn resolve_png_icon_path(icon_name: &str) -> Option<PathBuf> {
    let trimmed = icon_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        if trimmed.ends_with(".png") && p.is_file() {
            return Some(p.to_path_buf());
        }
        return None;
    }

    let base_name = trimmed.strip_suffix(".png").unwrap_or(trimmed);
    let mut base_dirs = Vec::new();
    if let Ok(data_home) = env::var("XDG_DATA_HOME")
        && !data_home.is_empty()
    {
        base_dirs.push(PathBuf::from(data_home).join("icons"));
    } else if let Ok(home) = env::var("HOME")
        && !home.is_empty()
    {
        base_dirs.push(PathBuf::from(home).join(".local/share/icons"));
    }
    base_dirs.push(PathBuf::from("/usr/share/icons"));

    let sizes = ["16x16", "22x22", "24x24", "32x32", "48x48", "64x64", "128x128"];
    for base in &base_dirs {
        for size in sizes {
            let candidate = base
                .join("hicolor")
                .join(size)
                .join("apps")
                .join(format!("{base_name}.png"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let pixmap = PathBuf::from(format!("/usr/share/pixmaps/{base_name}.png"));
    if pixmap.is_file() {
        return Some(pixmap);
    }

    let direct_icon = PathBuf::from(format!("/usr/share/icons/{base_name}.png"));
    if direct_icon.is_file() {
        return Some(direct_icon);
    }

    None
}

fn load_cached_icon(icon_name: &str) -> Option<IconBitmap> {
    let cache = ICON_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(icon_name)
    {
        return *cached;
    }

    let loaded = resolve_png_icon_path(icon_name).and_then(|p| load_png_14x14(&p));
    if let Ok(mut guard) = cache.lock() {
        guard.insert(icon_name.to_string(), loaded);
    }
    loaded
}

fn blend_pixel(fb: &mut Framebuffer, x: i32, y: i32, src: u32) {
    if x < 0 || y < 0 || x >= fb.width as i32 || y >= fb.height as i32 {
        return;
    }
    let sa = (src >> 24) & 0xFF;
    if sa == 0 {
        return;
    }
    let idx = (y as usize) * (fb.width as usize) + (x as usize);
    if sa == 255 {
        fb.pixels[idx] = src;
        return;
    }
    let dst = fb.pixels[idx];
    let inv = 255 - sa;
    let r = (((src >> 16) & 0xFF) * sa + ((dst >> 16) & 0xFF) * inv) / 255;
    let g = (((src >> 8) & 0xFF) * sa + ((dst >> 8) & 0xFF) * inv) / 255;
    let b = ((src & 0xFF) * sa + (dst & 0xFF) * inv) / 255;
    fb.pixels[idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
}

/// Dibuja un icono real PNG del sistema (14x14) si existe, o usa el pixel-art de respaldo.
pub fn draw_app_icon_14x14(
    fb: &mut Framebuffer,
    x: i32,
    y: i32,
    icon_name: Option<&str>,
    fallback: IconKind,
) {
    if let Some(name) = icon_name
        && let Some(bitmap) = load_cached_icon(name)
    {
        for dy in 0..14 {
            for dx in 0..14 {
                blend_pixel(fb, x + dx as i32, y + dy as i32, bitmap[dy * 14 + dx]);
            }
        }
        return;
    }
    draw_icon_14x14(fb, x, y, fallback);
}
