//! Rasterizador SVG mínimo en Rust puro (cero crates externos) para iconos 14x14 del menú.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use crate::panel::png::downsample_to_14x14;

const SUPERSAMPLE_SIZE: usize = 56; // 4x de 14x14 para antialiasing limpio

#[derive(Debug, Clone, Copy)]
struct Transform([f32; 6]);

impl Transform {
    fn identity() -> Self {
        Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }

    fn mul(self, rhs: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.0;
        let [a2, b2, c2, d2, e2, f2] = rhs.0;
        Self([
            a1 * a2 + c1 * b2,
            b1 * a2 + d1 * b2,
            a1 * c2 + c1 * d2,
            b1 * c2 + d1 * d2,
            a1 * e2 + c1 * f2 + e1,
            b1 * e2 + d1 * f2 + f1,
        ])
    }

    fn apply(self, x: f32, y: f32) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    fn approx_scale(self) -> f32 {
        let [a, b, c, d, _, _] = self.0;
        let sx = (a * a + b * b).sqrt();
        let sy = (c * c + d * d).sqrt();
        0.5 * (sx + sy)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Debug, Clone)]
enum Paint {
    None,
    Color(u32),
    Url(String),
}

#[derive(Debug, Clone)]
struct Style {
    fill: Paint,
    fill_opacity: f32,
    stroke: Paint,
    stroke_opacity: f32,
    stroke_width: f32,
    opacity: f32,
    fill_rule: FillRule,
    display_none: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            fill: Paint::Color(0xFF00_0000),
            fill_opacity: 1.0,
            stroke: Paint::None,
            stroke_opacity: 1.0,
            stroke_width: 1.0,
            opacity: 1.0,
            fill_rule: FillRule::NonZero,
            display_none: false,
        }
    }
}

#[derive(Debug, Clone)]
struct GradStop {
    offset: f32,
    color: u32,
}

#[derive(Debug, Clone)]
struct Gradient {
    radial: bool,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    cx: f32,
    cy: f32,
    r: f32,
    user_space: bool,
    transform: Transform,
    href: Option<String>,
    stops: Vec<GradStop>,
}

impl Default for Gradient {
    fn default() -> Self {
        Self {
            radial: false,
            x1: 0.0,
            y1: 0.0,
            x2: 1.0,
            y2: 0.0,
            cx: 0.5,
            cy: 0.5,
            r: 0.5,
            user_space: false,
            transform: Transform::identity(),
            href: None,
            stops: Vec::new(),
        }
    }
}

enum XmlToken<'a> {
    Open {
        name: &'a str,
        attrs: Vec<(&'a str, String)>,
        self_closing: bool,
    },
    Close {
        name: &'a str,
    },
}

fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn tokenize_xml(input: &str) -> Vec<XmlToken<'_>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut out = Vec::new();

    while i < len {
        let Some(lt_rel) = input[i..].find('<') else {
            break;
        };
        i += lt_rel;
        if input[i..].starts_with("<!--") {
            if let Some(end) = input[i + 4..].find("-->") {
                i = i + 4 + end + 3;
            } else {
                break;
            }
            continue;
        }
        if input[i..].starts_with("<?") {
            if let Some(end) = input[i + 2..].find("?>") {
                i = i + 2 + end + 2;
            } else {
                break;
            }
            continue;
        }
        if input[i..].starts_with("<!") {
            if let Some(end) = input[i + 2..].find('>') {
                i = i + 2 + end + 1;
            } else {
                break;
            }
            continue;
        }

        i += 1; // saltar '<'
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }

        if bytes[i] == b'/' {
            i += 1;
            let name_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            let name = &input[name_start..i];
            if let Some(gt) = input[i..].find('>') {
                i += gt + 1;
            } else {
                i = len;
            }
            if !name.is_empty() {
                out.push(XmlToken::Close { name });
            }
            continue;
        }

        let name_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &input[name_start..i];
        let mut attrs = Vec::new();
        let mut self_closing = false;

        while i < len {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len {
                break;
            }
            if bytes[i] == b'>' {
                i += 1;
                break;
            }
            if input[i..].starts_with("/>") {
                self_closing = true;
                i += 2;
                break;
            }
            let attr_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b'='
                && bytes[i] != b'>'
                && bytes[i] != b'/'
            {
                i += 1;
            }
            let attr_name = &input[attr_start..i];
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let mut attr_val = String::new();
            if i < len && bytes[i] == b'=' {
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                    let quote = bytes[i];
                    i += 1;
                    let val_start = i;
                    while i < len && bytes[i] != quote {
                        i += 1;
                    }
                    attr_val = unescape_xml(&input[val_start..i]);
                    if i < len {
                        i += 1;
                    }
                } else {
                    let val_start = i;
                    while i < len
                        && !bytes[i].is_ascii_whitespace()
                        && bytes[i] != b'>'
                        && bytes[i] != b'/'
                    {
                        i += 1;
                    }
                    attr_val = unescape_xml(&input[val_start..i]);
                }
            }
            if !attr_name.is_empty() {
                attrs.push((attr_name, attr_val));
            }
        }

        if !name.is_empty() {
            out.push(XmlToken::Open {
                name,
                attrs,
                self_closing,
            });
        }
    }

    out
}

fn find_attr<'a>(attrs: &'a [(&str, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.as_str())
}

fn parse_len(s: &str) -> Option<f32> {
    let trimmed = s.trim();
    if let Some(pct) = trimmed.strip_suffix('%') {
        return pct.trim().parse::<f32>().ok().map(|v| v / 100.0);
    }
    let num_end = trimmed
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')))
        .unwrap_or(trimmed.len());
    if num_end == 0 {
        return None;
    }
    trimmed[..num_end].parse::<f32>().ok()
}

fn parse_number_list(s: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        if matches!(bytes[i], b'-' | b'+') {
            i += 1;
        }
        let mut saw_dot = false;
        let mut saw_digit = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() {
                saw_digit = true;
                i += 1;
            } else if b == b'.' && !saw_dot {
                saw_dot = true;
                i += 1;
            } else if matches!(b, b'e' | b'E') && saw_digit {
                i += 1;
                if i < bytes.len() && matches!(bytes[i], b'-' | b'+') {
                    i += 1;
                }
            } else {
                break;
            }
        }
        if i > start
            && saw_digit
            && let Ok(v) = s[start..i].parse::<f32>()
        {
            out.push(v);
        } else {
            i += 1;
        }
    }
    out
}

fn parse_color(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("transparent") {
        return None;
    }
    if let Some(hex) = t.strip_prefix('#') {
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                return Some(0xFF00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
            }
            6 => {
                let rgb = u32::from_str_radix(hex, 16).ok()?;
                return Some(0xFF00_0000 | rgb);
            }
            8 => {
                let rgba = u32::from_str_radix(hex, 16).ok()?;
                let r = (rgba >> 24) & 0xFF;
                let g = (rgba >> 16) & 0xFF;
                let b = (rgba >> 8) & 0xFF;
                let a = rgba & 0xFF;
                return Some((a << 24) | (r << 16) | (g << 8) | b);
            }
            _ => return None,
        }
    }
    if let Some(inner) = t.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')')) {
        let nums = parse_number_list(inner);
        if nums.len() >= 3 {
            let r = nums[0].clamp(0.0, 255.0) as u32;
            let g = nums[1].clamp(0.0, 255.0) as u32;
            let b = nums[2].clamp(0.0, 255.0) as u32;
            return Some(0xFF00_0000 | (r << 16) | (g << 8) | b);
        }
    }
    if let Some(inner) = t.strip_prefix("rgba(").and_then(|x| x.strip_suffix(')')) {
        let nums = parse_number_list(inner);
        if nums.len() >= 4 {
            let r = nums[0].clamp(0.0, 255.0) as u32;
            let g = nums[1].clamp(0.0, 255.0) as u32;
            let b = nums[2].clamp(0.0, 255.0) as u32;
            let a = (nums[3].clamp(0.0, 1.0) * 255.0).round() as u32;
            return Some((a << 24) | (r << 16) | (g << 8) | b);
        }
    }
    match t.to_ascii_lowercase().as_str() {
        "black" => Some(0xFF00_0000),
        "white" => Some(0xFFFF_FFFF),
        "red" => Some(0xFFFF_0000),
        "green" => Some(0xFF00_8000),
        "lime" => Some(0xFF00_FF00),
        "blue" => Some(0xFF00_00FF),
        "yellow" => Some(0xFFFF_FF00),
        "cyan" | "aqua" => Some(0xFF00_FFFF),
        "magenta" | "fuchsia" => Some(0xFFFF_00FF),
        "gray" | "grey" => Some(0xFF80_8080),
        "silver" => Some(0xFFC0_C0C0),
        "orange" => Some(0xFFFF_A500),
        "purple" => Some(0xFF80_0080),
        _ => None,
    }
}

fn parse_paint(s: &str) -> Option<Paint> {
    let t = s.trim();
    if t.eq_ignore_ascii_case("none") {
        return Some(Paint::None);
    }
    if t.eq_ignore_ascii_case("transparent") {
        return Some(Paint::Color(0x0000_0000));
    }
    if let Some(rest) = t.strip_prefix("url(")
        && let Some(end) = rest.find(')')
    {
        let target = rest[..end].trim().trim_matches(|c| c == '"' || c == '\'');
        if let Some(id) = target.strip_prefix('#') {
            return Some(Paint::Url(id.to_string()));
        }
    }
    parse_color(t).map(Paint::Color)
}

fn apply_style_kv(style: &mut Style, key: &str, val: &str) {
    match key.trim() {
        "fill" => {
            if let Some(p) = parse_paint(val) {
                style.fill = p;
            }
        }
        "fill-opacity" => {
            if let Ok(v) = val.trim().parse::<f32>() {
                style.fill_opacity = v.clamp(0.0, 1.0);
            }
        }
        "stroke" => {
            if let Some(p) = parse_paint(val) {
                style.stroke = p;
            }
        }
        "stroke-opacity" => {
            if let Ok(v) = val.trim().parse::<f32>() {
                style.stroke_opacity = v.clamp(0.0, 1.0);
            }
        }
        "stroke-width" => {
            if let Some(v) = parse_len(val) {
                style.stroke_width = v.max(0.0);
            }
        }
        "opacity" => {
            if let Ok(v) = val.trim().parse::<f32>() {
                style.opacity = v.clamp(0.0, 1.0);
            }
        }
        "fill-rule" => {
            if val.trim().eq_ignore_ascii_case("evenodd") {
                style.fill_rule = FillRule::EvenOdd;
            } else if val.trim().eq_ignore_ascii_case("nonzero") {
                style.fill_rule = FillRule::NonZero;
            }
        }
        "display" => {
            if val.trim().eq_ignore_ascii_case("none") {
                style.display_none = true;
            }
        }
        _ => {}
    }
}

fn parse_style(parent: &Style, attrs: &[(&str, String)]) -> Style {
    let mut style = parent.clone();
    // `opacity` no se hereda acumulativamente en subelementos tras aplicarse al grupo,
    // pero en este rasterizador plano sin capas de grupo heredamos opacity multiplicada.
    for (k, v) in attrs {
        if *k == "style" {
            for decl in v.split(';') {
                if let Some((sk, sv)) = decl.split_once(':') {
                    apply_style_kv(&mut style, sk, sv);
                }
            }
        } else if *k == "opacity" {
            if let Ok(op) = v.trim().parse::<f32>() {
                style.opacity = (parent.opacity * op.clamp(0.0, 1.0)).clamp(0.0, 1.0);
            }
        } else {
            apply_style_kv(&mut style, k, v);
        }
    }
    style
}

fn parse_transform(s: &str) -> Transform {
    let mut total = Transform::identity();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let Some(open) = rest.find('(') else {
            break;
        };
        let Some(close) = rest[open + 1..].find(')') else {
            break;
        };
        let func = rest[..open].trim();
        let args = parse_number_list(&rest[open + 1..open + 1 + close]);
        let t = match func {
            "matrix" if args.len() >= 6 => {
                Transform([args[0], args[1], args[2], args[3], args[4], args[5]])
            }
            "translate" if !args.is_empty() => {
                let tx = args[0];
                let ty = args.get(1).copied().unwrap_or(0.0);
                Transform([1.0, 0.0, 0.0, 1.0, tx, ty])
            }
            "scale" if !args.is_empty() => {
                let sx = args[0];
                let sy = args.get(1).copied().unwrap_or(sx);
                Transform([sx, 0.0, 0.0, sy, 0.0, 0.0])
            }
            "rotate" if !args.is_empty() => {
                let rad = args[0].to_radians();
                let (sin, cos) = rad.sin_cos();
                let rot = Transform([cos, sin, -sin, cos, 0.0, 0.0]);
                if args.len() >= 3 {
                    let cx = args[1];
                    let cy = args[2];
                    Transform([1.0, 0.0, 0.0, 1.0, cx, cy])
                        .mul(rot)
                        .mul(Transform([1.0, 0.0, 0.0, 1.0, -cx, -cy]))
                } else {
                    rot
                }
            }
            "skewX" if !args.is_empty() => {
                Transform([1.0, 0.0, args[0].to_radians().tan(), 1.0, 0.0, 0.0])
            }
            "skewY" if !args.is_empty() => {
                Transform([1.0, args[0].to_radians().tan(), 0.0, 1.0, 0.0, 0.0])
            }
            _ => Transform::identity(),
        };
        total = total.mul(t);
        rest = rest[open + 1 + close + 1..].trim_start();
    }
    total
}

struct PathScanner<'a> {
    s: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PathScanner<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            s,
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_sep(&mut self) {
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_whitespace() || self.bytes[self.pos] == b',')
        {
            self.pos += 1;
        }
    }

    fn peek_is_cmd(&mut self) -> bool {
        self.skip_sep();
        self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic()
    }

    fn next_cmd(&mut self) -> Option<u8> {
        self.skip_sep();
        if self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
            let c = self.bytes[self.pos];
            self.pos += 1;
            Some(c)
        } else {
            None
        }
    }

    fn next_num(&mut self) -> Option<f32> {
        self.skip_sep();
        if self.pos >= self.bytes.len() || self.bytes[self.pos].is_ascii_alphabetic() {
            return None;
        }
        let start = self.pos;
        if matches!(self.bytes[self.pos], b'-' | b'+') {
            self.pos += 1;
        }
        let mut saw_dot = false;
        let mut saw_digit = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() {
                saw_digit = true;
                self.pos += 1;
            } else if b == b'.' && !saw_dot {
                saw_dot = true;
                self.pos += 1;
            } else if matches!(b, b'e' | b'E') && saw_digit {
                self.pos += 1;
                if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'-' | b'+') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
        if !saw_digit {
            return None;
        }
        self.s[start..self.pos].parse::<f32>().ok()
    }

    fn next_flag(&mut self) -> Option<bool> {
        self.skip_sep();
        if self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'0' => {
                    self.pos += 1;
                    Some(false)
                }
                b'1' => {
                    self.pos += 1;
                    Some(true)
                }
                _ => None,
            }
        } else {
            None
        }
    }
}

fn flatten_cubic(
    pts: &mut Vec<(f32, f32)>,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
) {
    const STEPS: usize = 10;
    for s in 1..=STEPS {
        let t = s as f32 / STEPS as f32;
        let u = 1.0 - t;
        let x = u * u * u * p0.0
            + 3.0 * u * u * t * p1.0
            + 3.0 * u * t * t * p2.0
            + t * t * t * p3.0;
        let y = u * u * u * p0.1
            + 3.0 * u * u * t * p1.1
            + 3.0 * u * t * t * p2.1
            + t * t * t * p3.1;
        pts.push((x, y));
    }
}

fn flatten_quad(pts: &mut Vec<(f32, f32)>, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) {
    const STEPS: usize = 8;
    for s in 1..=STEPS {
        let t = s as f32 / STEPS as f32;
        let u = 1.0 - t;
        let x = u * u * p0.0 + 2.0 * u * t * p1.0 + t * t * p2.0;
        let y = u * u * p0.1 + 2.0 * u * t * p1.1 + t * t * p2.1;
        pts.push((x, y));
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten_arc(
    pts: &mut Vec<(f32, f32)>,
    p0: (f32, f32),
    rx_in: f32,
    ry_in: f32,
    x_rot_deg: f32,
    large_arc: bool,
    sweep: bool,
    p1: (f32, f32),
) {
    if (p0.0 - p1.0).abs() < 1e-5 && (p0.1 - p1.1).abs() < 1e-5 {
        return;
    }
    let mut rx = rx_in.abs();
    let mut ry = ry_in.abs();
    if rx < 1e-5 || ry < 1e-5 {
        pts.push(p1);
        return;
    }
    let phi = x_rot_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();

    let dx2 = (p0.0 - p1.0) * 0.5;
    let dy2 = (p0.1 - p1.1) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }

    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = rx2 * y1p2 + ry2 * x1p2;
    let coef = if den > 1e-9 {
        let sign = if large_arc == sweep { -1.0 } else { 1.0 };
        sign * (num / den).sqrt()
    } else {
        0.0
    };

    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);
    let cx = cos_phi * cxp - sin_phi * cyp + (p0.0 + p1.0) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (p0.1 + p1.1) * 0.5;

    let vec_angle = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let dot = ux * vx + uy * vy;
        let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt();
        let cos_a = if len > 1e-9 { (dot / len).clamp(-1.0, 1.0) } else { 1.0 };
        let sign = if ux * vy - uy * vx < 0.0 { -1.0 } else { 1.0 };
        sign * cos_a.acos()
    };

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let theta1 = vec_angle(1.0, 0.0, ux, uy);
    let mut dtheta = vec_angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f32::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f32::consts::TAU;
    }

    let segs = ((dtheta.abs() / (std::f32::consts::FRAC_PI_4)).ceil() as usize).clamp(4, 24);
    for s in 1..=segs {
        let t = theta1 + dtheta * (s as f32 / segs as f32);
        let (st, ct) = t.sin_cos();
        let px = cos_phi * (rx * ct) - sin_phi * (ry * st) + cx;
        let py = sin_phi * (rx * ct) + cos_phi * (ry * st) + cy;
        pts.push((px, py));
    }
}

fn parse_path_subpaths(d: &str) -> Vec<(Vec<(f32, f32)>, bool)> {
    let mut subpaths: Vec<(Vec<(f32, f32)>, bool)> = Vec::new();
    let mut cur = Vec::new();
    let mut pos = (0.0f32, 0.0f32);
    let mut start = (0.0f32, 0.0f32);
    let mut last_c2: Option<(f32, f32)> = None;
    let mut last_q1: Option<(f32, f32)> = None;
    let mut scanner = PathScanner::new(d);
    let mut cmd = 0u8;

    while let Some(next) = scanner.next_cmd() {
        cmd = next;
        let rel = cmd.is_ascii_lowercase();
        let up = cmd.to_ascii_uppercase();

        if up == b'Z' {
            if !cur.is_empty() {
                subpaths.push((std::mem::take(&mut cur), true));
            }
            pos = start;
            last_c2 = None;
            last_q1 = None;
            continue;
        }

        let mut first_iter = true;
        while first_iter || (!scanner.peek_is_cmd() && scanner.pos < scanner.bytes.len()) {
            let eff_up = if up == b'M' && !first_iter { b'L' } else { up };
            first_iter = false;
            let mut ok = true;

            match eff_up {
                b'M' => {
                    if let (Some(x), Some(y)) = (scanner.next_num(), scanner.next_num()) {
                        if !cur.is_empty() {
                            subpaths.push((std::mem::take(&mut cur), false));
                        }
                        pos = if rel { (pos.0 + x, pos.1 + y) } else { (x, y) };
                        start = pos;
                        cur.push(pos);
                        last_c2 = None;
                        last_q1 = None;
                    } else {
                        ok = false;
                    }
                }
                b'L' => {
                    if let (Some(x), Some(y)) = (scanner.next_num(), scanner.next_num()) {
                        pos = if rel { (pos.0 + x, pos.1 + y) } else { (x, y) };
                        cur.push(pos);
                        last_c2 = None;
                        last_q1 = None;
                    } else {
                        ok = false;
                    }
                }
                b'H' => {
                    if let Some(x) = scanner.next_num() {
                        pos.0 = if rel { pos.0 + x } else { x };
                        cur.push(pos);
                        last_c2 = None;
                        last_q1 = None;
                    } else {
                        ok = false;
                    }
                }
                b'V' => {
                    if let Some(y) = scanner.next_num() {
                        pos.1 = if rel { pos.1 + y } else { y };
                        cur.push(pos);
                        last_c2 = None;
                        last_q1 = None;
                    } else {
                        ok = false;
                    }
                }
                b'C' => {
                    if let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                    ) {
                        let p1 = if rel { (pos.0 + x1, pos.1 + y1) } else { (x1, y1) };
                        let p2 = if rel { (pos.0 + x2, pos.1 + y2) } else { (x2, y2) };
                        let p3 = if rel { (pos.0 + x, pos.1 + y) } else { (x, y) };
                        flatten_cubic(&mut cur, pos, p1, p2, p3);
                        pos = p3;
                        last_c2 = Some(p2);
                        last_q1 = None;
                    } else {
                        ok = false;
                    }
                }
                b'S' => {
                    if let (Some(x2), Some(y2), Some(x), Some(y)) = (
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                    ) {
                        let p1 = match last_c2 {
                            Some(c2) => (2.0 * pos.0 - c2.0, 2.0 * pos.1 - c2.1),
                            None => pos,
                        };
                        let p2 = if rel { (pos.0 + x2, pos.1 + y2) } else { (x2, y2) };
                        let p3 = if rel { (pos.0 + x, pos.1 + y) } else { (x, y) };
                        flatten_cubic(&mut cur, pos, p1, p2, p3);
                        pos = p3;
                        last_c2 = Some(p2);
                        last_q1 = None;
                    } else {
                        ok = false;
                    }
                }
                b'Q' => {
                    if let (Some(x1), Some(y1), Some(x), Some(y)) = (
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                    ) {
                        let p1 = if rel { (pos.0 + x1, pos.1 + y1) } else { (x1, y1) };
                        let p2 = if rel { (pos.0 + x, pos.1 + y) } else { (x, y) };
                        flatten_quad(&mut cur, pos, p1, p2);
                        pos = p2;
                        last_q1 = Some(p1);
                        last_c2 = None;
                    } else {
                        ok = false;
                    }
                }
                b'T' => {
                    if let (Some(x), Some(y)) = (scanner.next_num(), scanner.next_num()) {
                        let p1 = match last_q1 {
                            Some(q1) => (2.0 * pos.0 - q1.0, 2.0 * pos.1 - q1.1),
                            None => pos,
                        };
                        let p2 = if rel { (pos.0 + x, pos.1 + y) } else { (x, y) };
                        flatten_quad(&mut cur, pos, p1, p2);
                        pos = p2;
                        last_q1 = Some(p1);
                        last_c2 = None;
                    } else {
                        ok = false;
                    }
                }
                b'A' => {
                    if let (
                        Some(rx),
                        Some(ry),
                        Some(rot),
                        Some(large_arc),
                        Some(sweep),
                        Some(x),
                        Some(y),
                    ) = (
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_num(),
                        scanner.next_flag(),
                        scanner.next_flag(),
                        scanner.next_num(),
                        scanner.next_num(),
                    ) {
                        let p1 = if rel { (pos.0 + x, pos.1 + y) } else { (x, y) };
                        flatten_arc(&mut cur, pos, rx, ry, rot, large_arc, sweep, p1);
                        pos = p1;
                        last_c2 = None;
                        last_q1 = None;
                    } else {
                        ok = false;
                    }
                }
                _ => ok = false,
            }

            if !ok {
                break;
            }
            if scanner.peek_is_cmd() {
                break;
            }
        }
    }
    let _ = cmd;
    if !cur.is_empty() {
        subpaths.push((cur, false));
    }
    subpaths
}

fn rect_subpath(x: f32, y: f32, w: f32, h: f32, rx: f32, ry: f32) -> Vec<(f32, f32)> {
    let rx = rx.min(w * 0.5).max(0.0);
    let ry = ry.min(h * 0.5).max(0.0);
    if rx < 0.01 || ry < 0.01 {
        return vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    }
    let mut pts = Vec::new();
    let corners = [
        (x + w - rx, y + ry, -std::f32::consts::FRAC_PI_2, 0.0),
        (x + w - rx, y + h - ry, 0.0, std::f32::consts::FRAC_PI_2),
        (x + rx, y + h - ry, std::f32::consts::FRAC_PI_2, std::f32::consts::PI),
        (x + rx, y + ry, std::f32::consts::PI, 1.5 * std::f32::consts::PI),
    ];
    for &(cx, cy, a0, a1) in &corners {
        for s in 0..=4 {
            let a = a0 + (a1 - a0) * (s as f32 / 4.0);
            pts.push((cx + rx * a.cos(), cy + ry * a.sin()));
        }
    }
    pts
}

fn ellipse_subpath(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<(f32, f32)> {
    const STEPS: usize = 24;
    (0..STEPS)
        .map(|i| {
            let a = std::f32::consts::TAU * (i as f32 / STEPS as f32);
            (cx + rx * a.cos(), cy + ry * a.sin())
        })
        .collect()
}

fn blend_over(dst: u32, src: u32) -> u32 {
    let sa = (src >> 24) & 0xFF;
    if sa == 0 {
        return dst;
    }
    if sa == 255 {
        return src;
    }
    let da = (dst >> 24) & 0xFF;
    let inv = 255 - sa;
    let out_a = sa + (da * inv) / 255;
    if out_a == 0 {
        return 0;
    }
    let sr = (src >> 16) & 0xFF;
    let sg = (src >> 8) & 0xFF;
    let sb = src & 0xFF;
    let dr = (dst >> 16) & 0xFF;
    let dg = (dst >> 8) & 0xFF;
    let db = dst & 0xFF;

    let r = (sr * sa + ((dr * da * inv) / 255)) / out_a;
    let g = (sg * sa + ((dg * da * inv) / 255)) / out_a;
    let b = (sb * sa + ((db * da * inv) / 255)) / out_a;
    (out_a.min(255) << 24) | (r.min(255) << 16) | (g.min(255) << 8) | b.min(255)
}

fn modulate_alpha(color: u32, opacity: f32) -> u32 {
    let a = ((color >> 24) & 0xFF) as f32;
    let na = (a * opacity.clamp(0.0, 1.0)).round() as u32;
    (na.min(255) << 24) | (color & 0x00FF_FFFF)
}

fn resolve_gradient<'a>(
    id: &str,
    grads: &'a HashMap<String, Gradient>,
) -> Option<(Gradient, Vec<GradStop>)> {
    let g = grads.get(id)?.clone();
    let mut stops = g.stops.clone();
    let mut cur_href = g.href.clone();
    let mut depth = 0;
    while stops.is_empty() && depth < 8 {
        let Some(ref next_id) = cur_href else {
            break;
        };
        let Some(parent) = grads.get(next_id) else {
            break;
        };
        if !parent.stops.is_empty() {
            stops = parent.stops.clone();
            break;
        }
        cur_href = parent.href.clone();
        depth += 1;
    }
    if stops.is_empty() {
        return None;
    }
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    Some((g, stops))
}

fn sample_stops(stops: &[GradStop], t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    if t <= stops[0].offset {
        return stops[0].color;
    }
    let last = stops[stops.len() - 1].clone();
    if t >= last.offset {
        return last.color;
    }
    for w in stops.windows(2) {
        let s0 = &w[0];
        let s1 = &w[1];
        if t <= s1.offset {
            let span = (s1.offset - s0.offset).max(1e-6);
            let k = ((t - s0.offset) / span).clamp(0.0, 1.0);
            let lerp = |shift: u32| -> u32 {
                let c0 = ((s0.color >> shift) & 0xFF) as f32;
                let c1 = ((s1.color >> shift) & 0xFF) as f32;
                (c0 + (c1 - c0) * k).round().clamp(0.0, 255.0) as u32
            };
            return (lerp(24) << 24) | (lerp(16) << 16) | (lerp(8) << 8) | lerp(0);
        }
    }
    last.color
}

fn sample_paint(
    paint: &Paint,
    opacity: f32,
    grads: &HashMap<String, Gradient>,
    px: f32,
    py: f32,
    bbox: (f32, f32, f32, f32),
) -> u32 {
    match paint {
        Paint::None => 0,
        Paint::Color(c) => modulate_alpha(*c, opacity),
        Paint::Url(id) => {
            let Some((g, stops)) = resolve_gradient(id, grads) else {
                return 0;
            };
            let (min_x, min_y, max_x, max_y) = bbox;
            let bw = (max_x - min_x).max(1e-3);
            let bh = (max_y - min_y).max(1e-3);

            let (gx, gy) = if g.user_space {
                (px, py)
            } else {
                ((px - min_x) / bw, (py - min_y) / bh)
            };

            let t = if g.radial {
                let (cx, cy) = g.transform.apply(g.cx, g.cy);
                let dx = gx - cx;
                let dy = gy - cy;
                let r = (g.r * g.transform.approx_scale()).max(1e-4);
                (dx * dx + dy * dy).sqrt() / r
            } else {
                let (x1, y1) = g.transform.apply(g.x1, g.y1);
                let (x2, y2) = g.transform.apply(g.x2, g.y2);
                let vx = x2 - x1;
                let vy = y2 - y1;
                let len2 = vx * vx + vy * vy;
                if len2 > 1e-6 {
                    ((gx - x1) * vx + (gy - y1) * vy) / len2
                } else {
                    0.0
                }
            };
            modulate_alpha(sample_stops(&stops, t), opacity)
        }
    }
}

fn rasterize_fill(
    buf: &mut [u32],
    subpaths: &[Vec<(f32, f32)>],
    fill_rule: FillRule,
    paint: &Paint,
    opacity: f32,
    grads: &HashMap<String, Gradient>,
) {
    if matches!(paint, Paint::None) || opacity <= 0.0 || subpaths.is_empty() {
        return;
    }

    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for sp in subpaths {
        for &(x, y) in sp {
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    if !min_x.is_finite() || max_x < 0.0 || max_y < 0.0 {
        return;
    }
    let y0 = (min_y.floor() as i32).max(0);
    let y1 = (max_y.ceil() as i32).min(SUPERSAMPLE_SIZE as i32 - 1);
    let bbox = (min_x, min_y, max_x, max_y);

    let mut hits: Vec<(f32, i32)> = Vec::new();
    for py in y0..=y1 {
        let sy = py as f32 + 0.5;
        hits.clear();
        for sp in subpaths {
            if sp.len() < 3 {
                continue;
            }
            for i in 0..sp.len() {
                let (x0, y0) = sp[i];
                let (x1, y1) = sp[(i + 1) % sp.len()];
                if (y0 <= sy && y1 > sy) || (y1 <= sy && y0 > sy) {
                    let t = (sy - y0) / (y1 - y0);
                    let ix = x0 + t * (x1 - x0);
                    let dir = if y1 > y0 { 1 } else { -1 };
                    hits.push((ix, dir));
                }
            }
        }
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));

        match fill_rule {
            FillRule::EvenOdd => {
                for pair in hits.chunks_exact(2) {
                    let x_start = (pair[0].0.ceil() as i32).max(0);
                    let x_end = (pair[1].0.floor() as i32).min(SUPERSAMPLE_SIZE as i32 - 1);
                    for px in x_start..=x_end {
                        let c = sample_paint(paint, opacity, grads, px as f32 + 0.5, sy, bbox);
                        let idx = py as usize * SUPERSAMPLE_SIZE + px as usize;
                        buf[idx] = blend_over(buf[idx], c);
                    }
                }
            }
            FillRule::NonZero => {
                let mut winding = 0i32;
                for i in 0..hits.len().saturating_sub(1) {
                    winding += hits[i].1;
                    if winding != 0 {
                        let x_start = (hits[i].0.ceil() as i32).max(0);
                        let x_end = (hits[i + 1].0.floor() as i32).min(SUPERSAMPLE_SIZE as i32 - 1);
                        for px in x_start..=x_end {
                            let c = sample_paint(paint, opacity, grads, px as f32 + 0.5, sy, bbox);
                            let idx = py as usize * SUPERSAMPLE_SIZE + px as usize;
                            buf[idx] = blend_over(buf[idx], c);
                        }
                    }
                }
            }
        }
    }
}

fn rasterize_stroke(
    buf: &mut [u32],
    subpaths: &[(Vec<(f32, f32)>, bool)],
    paint: &Paint,
    opacity: f32,
    width: f32,
    grads: &HashMap<String, Gradient>,
) {
    if matches!(paint, Paint::None) || opacity <= 0.0 || width <= 0.0 {
        return;
    }
    let radius = (width * 0.5).max(0.6);
    let r2 = radius * radius;

    for (sp, closed) in subpaths {
        if sp.len() < 2 {
            continue;
        }
        let seg_count = if *closed { sp.len() } else { sp.len() - 1 };
        let bbox = (0.0, 0.0, SUPERSAMPLE_SIZE as f32, SUPERSAMPLE_SIZE as f32);
        for i in 0..seg_count {
            let (ax, ay) = sp[i];
            let (bx, by) = sp[(i + 1) % sp.len()];
            let x0 = ((ax.min(bx) - radius).floor() as i32).max(0);
            let x1 = ((ax.max(bx) + radius).ceil() as i32).min(SUPERSAMPLE_SIZE as i32 - 1);
            let y0 = ((ay.min(by) - radius).floor() as i32).max(0);
            let y1 = ((ay.max(by) + radius).ceil() as i32).min(SUPERSAMPLE_SIZE as i32 - 1);
            let vx = bx - ax;
            let vy = by - ay;
            let len2 = vx * vx + vy * vy;

            for py in y0..=y1 {
                for px in x0..=x1 {
                    let sx = px as f32 + 0.5;
                    let sy = py as f32 + 0.5;
                    let t = if len2 > 1e-6 {
                        (((sx - ax) * vx + (sy - ay) * vy) / len2).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let dx = sx - (ax + t * vx);
                    let dy = sy - (ay + t * vy);
                    if dx * dx + dy * dy <= r2 {
                        let c = sample_paint(paint, opacity, grads, sx, sy, bbox);
                        let idx = py as usize * SUPERSAMPLE_SIZE + px as usize;
                        buf[idx] = blend_over(buf[idx], c);
                    }
                }
            }
        }
    }
}

/// Decodifica y rasteriza un texto SVG a un icono `14x14` ARGB `0xAARRGGBB`.
pub fn render_svg_14x14(svg_text: &str) -> Option<[u32; 14 * 14]> {
    let tokens = tokenize_xml(svg_text);
    let mut vb_x = 0.0f32;
    let mut vb_y = 0.0f32;
    let mut vb_w = 64.0f32;
    let mut vb_h = 64.0f32;
    let mut saw_svg = false;

    let mut grads: HashMap<String, Gradient> = HashMap::new();
    let mut active_grad: Option<(String, Gradient)> = None;

    for tok in &tokens {
        match tok {
            XmlToken::Open {
                name,
                attrs,
                self_closing,
            } => match *name {
                "svg" if !saw_svg => {
                    saw_svg = true;
                    let w_attr = find_attr(attrs, "width").and_then(parse_len);
                    let h_attr = find_attr(attrs, "height").and_then(parse_len);
                    if let Some(vb) = find_attr(attrs, "viewBox") {
                        let nums = parse_number_list(vb);
                        if nums.len() >= 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                            vb_x = nums[0];
                            vb_y = nums[1];
                            vb_w = nums[2];
                            vb_h = nums[3];
                        }
                    } else if let (Some(w), Some(h)) = (w_attr, h_attr)
                        && w > 0.0
                        && h > 0.0
                    {
                        vb_w = w;
                        vb_h = h;
                    }
                }
                "linearGradient" | "radialGradient" => {
                    if let Some(id) = find_attr(attrs, "id") {
                        let mut g = Gradient {
                            radial: *name == "radialGradient",
                            ..Gradient::default()
                        };
                        if let Some(x1) = find_attr(attrs, "x1").and_then(parse_len) {
                            g.x1 = x1;
                        }
                        if let Some(y1) = find_attr(attrs, "y1").and_then(parse_len) {
                            g.y1 = y1;
                        }
                        if let Some(x2) = find_attr(attrs, "x2").and_then(parse_len) {
                            g.x2 = x2;
                        }
                        if let Some(y2) = find_attr(attrs, "y2").and_then(parse_len) {
                            g.y2 = y2;
                        }
                        if let Some(cx) = find_attr(attrs, "cx").and_then(parse_len) {
                            g.cx = cx;
                        }
                        if let Some(cy) = find_attr(attrs, "cy").and_then(parse_len) {
                            g.cy = cy;
                        }
                        if let Some(r) = find_attr(attrs, "r").and_then(parse_len) {
                            g.r = r;
                        }
                        if find_attr(attrs, "gradientUnits") == Some("userSpaceOnUse") {
                            g.user_space = true;
                        }
                        if let Some(gt) = find_attr(attrs, "gradientTransform") {
                            g.transform = parse_transform(gt);
                        }
                        if let Some(href) = find_attr(attrs, "xlink:href").or_else(|| find_attr(attrs, "href")) {
                            g.href = href.trim().strip_prefix('#').map(ToString::to_string);
                        }
                        if *self_closing {
                            grads.insert(id.to_string(), g);
                        } else {
                            active_grad = Some((id.to_string(), g));
                        }
                    }
                }
                "stop" => {
                    if let Some((_, ref mut g)) = active_grad {
                        let offset = find_attr(attrs, "offset")
                            .and_then(parse_len)
                            .unwrap_or(0.0)
                            .clamp(0.0, 1.0);
                        let mut color = 0xFF00_0000u32;
                        let mut stop_opacity = 1.0f32;
                        if let Some(st) = find_attr(attrs, "style") {
                            for decl in st.split(';') {
                                if let Some((sk, sv)) = decl.split_once(':') {
                                    match sk.trim() {
                                        "stop-color" => {
                                            if let Some(c) = parse_color(sv) {
                                                color = c;
                                            }
                                        }
                                        "stop-opacity" => {
                                            if let Ok(op) = sv.trim().parse::<f32>() {
                                                stop_opacity = op.clamp(0.0, 1.0);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        if let Some(sc) = find_attr(attrs, "stop-color").and_then(parse_color) {
                            color = sc;
                        }
                        if let Some(so) = find_attr(attrs, "stop-opacity").and_then(|v| v.trim().parse::<f32>().ok()) {
                            stop_opacity = so.clamp(0.0, 1.0);
                        }
                        g.stops.push(GradStop {
                            offset,
                            color: modulate_alpha(color, stop_opacity),
                        });
                    }
                }
                _ => {}
            },
            XmlToken::Close { name } => {
                if (*name == "linearGradient" || *name == "radialGradient")
                    && let Some((id, g)) = active_grad.take()
                {
                    grads.insert(id, g);
                }
            }
        }
    }

    if !saw_svg {
        return None;
    }

    let scale = (SUPERSAMPLE_SIZE as f32 / vb_w).min(SUPERSAMPLE_SIZE as f32 / vb_h);
    let pad_x = (SUPERSAMPLE_SIZE as f32 - vb_w * scale) * 0.5;
    let pad_y = (SUPERSAMPLE_SIZE as f32 - vb_h * scale) * 0.5;
    let root_transform = Transform([
        scale,
        0.0,
        0.0,
        scale,
        pad_x - vb_x * scale,
        pad_y - vb_y * scale,
    ]);

    // Ajustar gradientes userSpaceOnUse al espacio del framebuffer supersampleado
    for g in grads.values_mut() {
        if g.user_space {
            g.transform = root_transform.mul(g.transform);
        }
    }

    let mut buf = vec![0u32; SUPERSAMPLE_SIZE * SUPERSAMPLE_SIZE];
    let mut stack: Vec<(String, Transform, Style, bool)> = Vec::new();
    let mut in_defs = false;
    let mut defs_depth = 0usize;

    for tok in &tokens {
        match tok {
            XmlToken::Open {
                name,
                attrs,
                self_closing,
            } => {
                if matches!(
                    *name,
                    "defs"
                        | "metadata"
                        | "sodipodi:namedview"
                        | "linearGradient"
                        | "radialGradient"
                        | "clipPath"
                        | "mask"
                        | "filter"
                        | "style"
                ) {
                    if !*self_closing {
                        if !in_defs {
                            in_defs = true;
                            defs_depth = 1;
                        } else {
                            defs_depth += 1;
                        }
                    }
                    continue;
                }
                if in_defs {
                    if !*self_closing {
                        defs_depth += 1;
                    }
                    continue;
                }

                let parent_t = stack.last().map(|s| s.1).unwrap_or(root_transform);
                let parent_style = stack.last().map(|s| &s.2).cloned().unwrap_or_default();
                let parent_hidden = stack.last().is_some_and(|s| s.3);

                let local_t = find_attr(attrs, "transform")
                    .map(parse_transform)
                    .unwrap_or_else(Transform::identity);
                let cur_t = parent_t.mul(local_t);
                let cur_style = parse_style(&parent_style, attrs);
                let hidden = parent_hidden || cur_style.display_none;

                if !hidden {
                    let raw_subpaths: Vec<(Vec<(f32, f32)>, bool)> = match *name {
                        "path" => find_attr(attrs, "d")
                            .map(parse_path_subpaths)
                            .unwrap_or_default(),
                        "rect" => {
                            let x = find_attr(attrs, "x").and_then(parse_len).unwrap_or(0.0);
                            let y = find_attr(attrs, "y").and_then(parse_len).unwrap_or(0.0);
                            let w = find_attr(attrs, "width").and_then(parse_len).unwrap_or(0.0);
                            let h = find_attr(attrs, "height").and_then(parse_len).unwrap_or(0.0);
                            let rx_opt = find_attr(attrs, "rx").and_then(parse_len);
                            let ry_opt = find_attr(attrs, "ry").and_then(parse_len);
                            let rx = rx_opt.or(ry_opt).unwrap_or(0.0);
                            let ry = ry_opt.or(rx_opt).unwrap_or(0.0);
                            if w > 0.0 && h > 0.0 {
                                vec![(rect_subpath(x, y, w, h, rx, ry), true)]
                            } else {
                                Vec::new()
                            }
                        }
                        "circle" => {
                            let cx = find_attr(attrs, "cx").and_then(parse_len).unwrap_or(0.0);
                            let cy = find_attr(attrs, "cy").and_then(parse_len).unwrap_or(0.0);
                            let r = find_attr(attrs, "r").and_then(parse_len).unwrap_or(0.0);
                            if r > 0.0 {
                                vec![(ellipse_subpath(cx, cy, r, r), true)]
                            } else {
                                Vec::new()
                            }
                        }
                        "ellipse" => {
                            let cx = find_attr(attrs, "cx").and_then(parse_len).unwrap_or(0.0);
                            let cy = find_attr(attrs, "cy").and_then(parse_len).unwrap_or(0.0);
                            let rx = find_attr(attrs, "rx").and_then(parse_len).unwrap_or(0.0);
                            let ry = find_attr(attrs, "ry").and_then(parse_len).unwrap_or(0.0);
                            if rx > 0.0 && ry > 0.0 {
                                vec![(ellipse_subpath(cx, cy, rx, ry), true)]
                            } else {
                                Vec::new()
                            }
                        }
                        "polygon" | "polyline" => {
                            let nums = find_attr(attrs, "points")
                                .map(parse_number_list)
                                .unwrap_or_default();
                            let pts: Vec<(f32, f32)> =
                                nums.chunks_exact(2).map(|p| (p[0], p[1])).collect();
                            if pts.len() >= 2 {
                                vec![(pts, *name == "polygon")]
                            } else {
                                Vec::new()
                            }
                        }
                        "line" => {
                            let x1 = find_attr(attrs, "x1").and_then(parse_len).unwrap_or(0.0);
                            let y1 = find_attr(attrs, "y1").and_then(parse_len).unwrap_or(0.0);
                            let x2 = find_attr(attrs, "x2").and_then(parse_len).unwrap_or(0.0);
                            let y2 = find_attr(attrs, "y2").and_then(parse_len).unwrap_or(0.0);
                            vec![(vec![(x1, y1), (x2, y2)], false)]
                        }
                        _ => Vec::new(),
                    };

                    if !raw_subpaths.is_empty() {
                        let transformed: Vec<(Vec<(f32, f32)>, bool)> = raw_subpaths
                            .into_iter()
                            .map(|(pts, closed)| {
                                (
                                    pts.into_iter().map(|(x, y)| cur_t.apply(x, y)).collect(),
                                    closed,
                                )
                            })
                            .collect();

                        let fill_pts: Vec<Vec<(f32, f32)>> =
                            transformed.iter().map(|(pts, _)| pts.clone()).collect();
                        let fill_op = cur_style.opacity * cur_style.fill_opacity;
                        rasterize_fill(
                            &mut buf,
                            &fill_pts,
                            cur_style.fill_rule,
                            &cur_style.fill,
                            fill_op,
                            &grads,
                        );

                        let stroke_op = cur_style.opacity * cur_style.stroke_opacity;
                        let sw = cur_style.stroke_width * cur_t.approx_scale();
                        rasterize_stroke(
                            &mut buf,
                            &transformed,
                            &cur_style.stroke,
                            stroke_op,
                            sw,
                            &grads,
                        );
                    }
                }

                if !*self_closing {
                    stack.push(((*name).to_string(), cur_t, cur_style, hidden));
                }
            }
            XmlToken::Close { name } => {
                if in_defs {
                    defs_depth = defs_depth.saturating_sub(1);
                    if defs_depth == 0 {
                        in_defs = false;
                    }
                    continue;
                }
                if let Some(pos) = stack.iter().rposition(|s| s.0 == *name) {
                    stack.truncate(pos);
                }
            }
        }
    }

    let down = downsample_to_14x14(SUPERSAMPLE_SIZE as u32, SUPERSAMPLE_SIZE as u32, &buf);
    if down.iter().all(|&p| (p >> 24) == 0) {
        return None;
    }
    Some(down)
}

/// Carga un archivo `.svg` desde disco y lo rasteriza a `14x14` ARGB.
pub fn load_svg_14x14(path: &Path) -> Option<[u32; 14 * 14]> {
    let text = fs::read_to_string(path).ok()?;
    render_svg_14x14(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_simple_svg_rect_and_circle_to_14x14() {
        let svg = r##"
            <svg width="64" height="64" viewBox="0 0 64 64">
                <rect x="4" y="4" width="56" height="56" rx="8" fill="#1e88e5" />
                <circle cx="32" cy="32" r="16" fill="#ffffff" />
            </svg>
        "##;
        let bmp = render_svg_14x14(svg).expect("should render svg");
        // Centro debe ser blanco opaco
        assert_eq!(bmp[7 * 14 + 7], 0xFFFF_FFFF);
        // Esquina interior (2,2) debe ser azul (#1e88e5)
        let corner = bmp[2 * 14 + 2];
        assert_eq!((corner >> 24) & 0xFF, 255);
        assert!((corner & 0xFF) > 0xD0);
    }

    #[test]
    fn render_svg_with_linear_gradient_and_transform() {
        let svg = r##"
            <svg viewBox="0 0 32 32">
                <defs>
                    <linearGradient id="g1" x1="0" y1="0" x2="1" y2="0">
                        <stop offset="0" stop-color="#ff0000" />
                        <stop offset="1" stop-color="#0000ff" />
                    </linearGradient>
                </defs>
                <g transform="translate(2, 2)">
                    <path d="M0,0 L28,0 L28,28 L0,28 Z" fill="url(#g1)" />
                </g>
            </svg>
        "##;
        let bmp = render_svg_14x14(svg).expect("should render gradient svg");
        let left = bmp[7 * 14 + 2];
        let right = bmp[7 * 14 + 11];
        assert!(((left >> 16) & 0xFF) > ((left) & 0xFF));
        assert!((right & 0xFF) > ((right >> 16) & 0xFF));
    }
}
