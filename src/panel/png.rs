//! Decodificador PNG + zlib/deflate mínimo en Rust puro (cero crates externos) para iconos.

use std::fs;
use std::path::Path;

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u32,
    bit_cnt: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn ensure(&mut self, n: u8) -> Option<()> {
        while self.bit_cnt < n {
            let b = *self.data.get(self.byte_pos)?;
            self.byte_pos += 1;
            self.bit_buf |= u32::from(b) << self.bit_cnt;
            self.bit_cnt += 8;
        }
        Some(())
    }

    fn read_bits(&mut self, n: u8) -> Option<u32> {
        if n == 0 {
            return Some(0);
        }
        self.ensure(n)?;
        let val = self.bit_buf & ((1u32 << n) - 1);
        self.bit_buf >>= n;
        self.bit_cnt -= n;
        Some(val)
    }

    fn align_byte(&mut self) {
        let discard = self.bit_cnt & 7;
        self.bit_buf >>= discard;
        self.bit_cnt -= discard;
    }

    fn read_aligned_u16(&mut self) -> Option<u16> {
        self.align_byte();
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Some(lo | (hi << 8))
    }

    fn read_aligned_bytes(&mut self, len: usize, out: &mut Vec<u8>) -> Option<()> {
        self.align_byte();
        // Drena bytes ya cargados en bit_buf
        let mut remaining = len;
        while remaining > 0 && self.bit_cnt >= 8 {
            out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_cnt -= 8;
            remaining -= 1;
        }
        let end = self.byte_pos.checked_add(remaining)?;
        let slice = self.data.get(self.byte_pos..end)?;
        out.extend_from_slice(slice);
        self.byte_pos = end;
        Some(())
    }
}

struct HuffTree {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffTree {
    fn from_lengths(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0u16; 16];
        for &len in lengths {
            if len as usize >= 16 {
                return None;
            }
            if len > 0 {
                counts[len as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for bits in 1..16 {
            offsets[bits] = total;
            total += counts[bits];
        }
        let mut symbols = vec![0u16; total as usize];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let idx = offsets[len as usize] as usize;
                offsets[len as usize] += 1;
                symbols[idx] = sym as u16;
            }
        }
        Some(Self { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> Option<u16> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..=15 {
            code |= br.read_bits(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                return self.symbols.get((index + (code - first)) as usize).copied();
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        None
    }
}

fn fixed_trees() -> (HuffTree, HuffTree) {
    let mut lit_lens = [0u8; 288];
    lit_lens[..144].fill(8);
    lit_lens[144..256].fill(9);
    lit_lens[256..280].fill(7);
    lit_lens[280..288].fill(8);
    let dist_lens = [5u8; 32];
    (
        HuffTree::from_lengths(&lit_lens).unwrap(),
        HuffTree::from_lengths(&dist_lens).unwrap(),
    )
}

fn decode_dynamic_trees(br: &mut BitReader<'_>) -> Option<(HuffTree, HuffTree)> {
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let hlit = br.read_bits(5)? as usize + 257;
    let hdist = br.read_bits(5)? as usize + 1;
    let hclen = br.read_bits(4)? as usize + 4;

    let mut cl_lens = [0u8; 19];
    for i in 0..hclen {
        cl_lens[ORDER[i]] = br.read_bits(3)? as u8;
    }
    let cl_tree = HuffTree::from_lengths(&cl_lens)?;

    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = cl_tree.decode(br)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths.last()?;
                let rep = br.read_bits(2)? as usize + 3;
                for _ in 0..rep {
                    lengths.push(prev);
                }
            }
            17 => {
                let rep = br.read_bits(3)? as usize + 3;
                lengths.resize(lengths.len() + rep, 0);
            }
            18 => {
                let rep = br.read_bits(7)? as usize + 11;
                lengths.resize(lengths.len() + rep, 0);
            }
            _ => return None,
        }
    }
    if lengths.len() != total {
        return None;
    }
    let lit_tree = HuffTree::from_lengths(&lengths[..hlit])?;
    let dist_tree = HuffTree::from_lengths(&lengths[hlit..])?;
    Some((lit_tree, dist_tree))
}

fn inflate_zlib(zlib_data: &[u8]) -> Option<Vec<u8>> {
    if zlib_data.len() < 6 {
        return None;
    }
    let cmf = zlib_data[0];
    let flg = zlib_data[1];
    if (cmf & 0x0F) != 8 || (((u16::from(cmf) << 8) | u16::from(flg)) % 31) != 0 {
        return None;
    }
    let start = if (flg & 0x20) != 0 { 6 } else { 2 };
    let mut br = BitReader::new(zlib_data.get(start..)?);
    let mut out = Vec::new();

    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    loop {
        let bfinal = br.read_bits(1)?;
        let btype = br.read_bits(2)?;
        match btype {
            0 => {
                let len = br.read_aligned_u16()?;
                let nlen = br.read_aligned_u16()?;
                if len != !nlen {
                    return None;
                }
                br.read_aligned_bytes(len as usize, &mut out)?;
            }
            1 | 2 => {
                let (lit_tree, dist_tree) = if btype == 1 {
                    fixed_trees()
                } else {
                    decode_dynamic_trees(&mut br)?
                };
                loop {
                    let sym = lit_tree.decode(&mut br)?;
                    if sym < 256 {
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let lidx = (sym as usize).checked_sub(257)?;
                        let base_len = *LEN_BASE.get(lidx)? as usize;
                        let extra_l = *LEN_EXTRA.get(lidx)?;
                        let length = base_len + br.read_bits(extra_l)? as usize;

                        let dsym = dist_tree.decode(&mut br)? as usize;
                        let base_dist = *DIST_BASE.get(dsym)? as usize;
                        let extra_d = *DIST_EXTRA.get(dsym)?;
                        let dist = base_dist + br.read_bits(extra_d)? as usize;
                        if dist == 0 || dist > out.len() {
                            return None;
                        }
                        for _ in 0..length {
                            let b = out[out.len() - dist];
                            out.push(b);
                        }
                    }
                }
            }
            _ => return None,
        }
        if bfinal == 1 {
            break;
        }
    }
    Some(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Decodifica un archivo PNG (8-bit, no entrelazado) a un buffer ARGB `0xAARRGGBB`.
pub fn decode_png_argb(bytes: &[u8]) -> Option<(u32, u32, Vec<u32>)> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 8 || bytes[..8] != SIG {
        return None;
    }

    let mut pos = 8;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color_type = 0u8;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat = Vec::new();
    let mut saw_ihdr = false;

    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len)?;
        let crc_end = data_end.checked_add(4)?;
        if crc_end > bytes.len() {
            return None;
        }
        let chunk = &bytes[data_start..data_end];
        match kind {
            b"IHDR" => {
                if chunk.len() < 13 {
                    return None;
                }
                width = u32::from_be_bytes(chunk[0..4].try_into().ok()?);
                height = u32::from_be_bytes(chunk[4..8].try_into().ok()?);
                let bit_depth = chunk[8];
                color_type = chunk[9];
                let compression = chunk[10];
                let filter = chunk[11];
                let interlace = chunk[12];
                if width == 0
                    || height == 0
                    || width > 1024
                    || height > 1024
                    || bit_depth != 8
                    || compression != 0
                    || filter != 0
                    || interlace != 0
                {
                    return None;
                }
                saw_ihdr = true;
            }
            b"PLTE" => {
                for rgb in chunk.chunks_exact(3) {
                    palette.push([rgb[0], rgb[1], rgb[2]]);
                }
            }
            b"tRNS" => {
                trns.extend_from_slice(chunk);
            }
            b"IDAT" => idat.extend_from_slice(chunk),
            b"IEND" => break,
            _ => {}
        }
        pos = crc_end;
    }

    if !saw_ihdr || idat.is_empty() {
        return None;
    }

    let bpp = match color_type {
        0 => 1usize,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return None,
    };

    let raw = inflate_zlib(&idat)?;
    let stride = (width as usize) * bpp;
    let expected = (height as usize) * (1 + stride);
    if raw.len() < expected {
        return None;
    }

    let mut recon = vec![0u8; (height as usize) * stride];
    for y in 0..height as usize {
        let src_row = &raw[y * (1 + stride)..(y + 1) * (1 + stride)];
        let filter_type = src_row[0];
        let src = &src_row[1..];
        let dst_off = y * stride;

        for x in 0..stride {
            let a = if x >= bpp { recon[dst_off + x - bpp] } else { 0 };
            let b = if y > 0 { recon[dst_off - stride + x] } else { 0 };
            let c = if y > 0 && x >= bpp {
                recon[dst_off - stride + x - bpp]
            } else {
                0
            };
            let val = match filter_type {
                0 => src[x],
                1 => src[x].wrapping_add(a),
                2 => src[x].wrapping_add(b),
                3 => src[x].wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => src[x].wrapping_add(paeth(a, b, c)),
                _ => return None,
            };
            recon[dst_off + x] = val;
        }
    }

    let mut argb = Vec::with_capacity((width * height) as usize);
    for px in recon.chunks_exact(bpp) {
        let (r, g, b, a) = match color_type {
            0 => (px[0], px[0], px[0], 255),
            2 => (px[0], px[1], px[2], 255),
            3 => {
                let idx = px[0] as usize;
                let rgb = *palette.get(idx)?;
                let alpha = trns.get(idx).copied().unwrap_or(255);
                (rgb[0], rgb[1], rgb[2], alpha)
            }
            4 => (px[0], px[0], px[0], px[1]),
            6 => (px[0], px[1], px[2], px[3]),
            _ => return None,
        };
        argb.push(
            (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
        );
    }

    Some((width, height, argb))
}

/// Carga un PNG desde disco y lo reescala con promedio de área a `14x14` ARGB.
pub fn load_png_14x14(path: &Path) -> Option<[u32; 14 * 14]> {
    let bytes = fs::read(path).ok()?;
    let (w, h, src) = decode_png_argb(&bytes)?;
    Some(downsample_to_14x14(w, h, &src))
}

pub fn downsample_to_14x14(w: u32, h: u32, src: &[u32]) -> [u32; 14 * 14] {
    let mut out = [0u32; 14 * 14];
    let w = w as usize;
    let h = h as usize;
    if w == 0 || h == 0 || src.len() < w * h {
        return out;
    }

    for dy in 0..14 {
        let y0 = (dy * h) / 14;
        let y1 = (((dy + 1) * h) / 14).max(y0 + 1).min(h);
        for dx in 0..14 {
            let x0 = (dx * w) / 14;
            let x1 = (((dx + 1) * w) / 14).max(x0 + 1).min(w);

            let mut sum_a = 0u32;
            let mut sum_r = 0u32;
            let mut sum_g = 0u32;
            let mut sum_b = 0u32;
            let mut count = 0u32;

            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = src[sy * w + sx];
                    let a = (p >> 24) & 0xFF;
                    let r = (p >> 16) & 0xFF;
                    let g = (p >> 8) & 0xFF;
                    let b = p & 0xFF;
                    sum_a += a;
                    sum_r += r * a;
                    sum_g += g * a;
                    sum_b += b * a;
                    count += 1;
                }
            }

            if count > 0 && sum_a > 0 {
                let avg_a = (sum_a / count).min(255);
                let avg_r = (sum_r / sum_a).min(255);
                let avg_g = (sum_g / sum_a).min(255);
                let avg_b = (sum_b / sum_a).min(255);
                out[dy * 14 + dx] = (avg_a << 24) | (avg_r << 16) | (avg_g << 8) | avg_b;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adler32(data: &[u8]) -> u32 {
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }

    fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        out.extend_from_slice(&0u32.to_be_bytes()); // CRC no verificado por el decodificador ligero
    }

    #[test]
    fn decode_uncompressed_zlib_rgba_png_and_downsample() {
        // 2x2 RGBA PNG con zlib stored block
        let raw_scanlines = [
            0u8, 255, 0, 0, 255, 0, 255, 0, 255, // fila 0: rojo, verde
            0u8, 0, 0, 255, 255, 255, 255, 255, 255, // fila 1: azul, blanco
        ];
        let mut zlib = vec![0x78u8, 0x01, 0x01];
        let len = raw_scanlines.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw_scanlines);
        zlib.extend_from_slice(&adler32(&raw_scanlines).to_be_bytes());

        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        push_chunk(&mut png, b"IHDR", &ihdr);
        push_chunk(&mut png, b"IDAT", &zlib);
        push_chunk(&mut png, b"IEND", &[]);

        let (w, h, argb) = decode_png_argb(&png).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(argb[0], 0xFFFF_0000);
        assert_eq!(argb[1], 0xFF00_FF00);
        assert_eq!(argb[2], 0xFF00_00FF);
        assert_eq!(argb[3], 0xFFFF_FFFF);

        let scaled = downsample_to_14x14(w, h, &argb);
        assert_eq!(scaled[0], 0xFFFF_0000);
        assert_eq!(scaled[13], 0xFF00_FF00);
        assert_eq!(scaled[13 * 14], 0xFF00_00FF);
        assert_eq!(scaled[13 * 14 + 13], 0xFFFF_FFFF);
    }
}
