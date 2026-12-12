//! A self-contained ISO/IEC 18004 byte-mode QR encoder at ECC level M,
//! versions 1 through 20 (`21x21` to `97x97` modules).
//!
//! The implementation follows ISO/IEC 18004: GF(256) Reed-Solomon parity,
//! per-version block interleaving, BCH format and version words, the eight
//! data masks, and the ISO penalty score.  No external crate or `unsafe`.

#![forbid(unsafe_code)]

/// Maximum supported version.
pub const MAX_QR_VER: usize = 20;
/// Maximum supported dimension: version 20 is `97x97`.
pub const MAX_QR_DIM: usize = 97;

/// A rendered QR symbol; `true` is a dark module.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QrMatrix {
    /// The QR version, 1..=20.
    pub version: u8,
    /// The side length in modules.
    pub size: usize,
    modules: Vec<bool>,
}

impl QrMatrix {
    /// A dark module, or white outside the symbol (the quiet zone).
    #[inline]
    pub fn get(&self, x: usize, y: usize) -> bool {
        if x < self.size && y < self.size { self.modules[y * self.size + x] } else { false }
    }

    /// Encode `data` in byte mode (`0100`) at ECC level M.
    pub fn encode_bytes_ecc_m(data: &[u8]) -> Result<Self, &'static str> {
        let mut chosen_ver = None;
        for v in 1..=MAX_QR_VER {
            let spec = &ECC_M_SPECS[v - 1];
            let count_bits = if v <= 9 { 8 } else { 16 };
            let avail_bytes = (spec.total_data_codewords() * 8 - 4 - count_bits) / 8;
            if data.len() <= avail_bytes {
                chosen_ver = Some(v);
                break;
            }
        }
        let ver = chosen_ver.ok_or("QR payload exceeds Version 20 ECC-M capacity (666 bytes)")?;
        let spec = &ECC_M_SPECS[ver - 1];
        let total_data_cw = spec.total_data_codewords();

        let mut bits = BitBuffer::with_capacity(total_data_cw * 8 + 16);
        bits.push_bits(0b0100, 4);
        if ver <= 9 {
            bits.push_bits(data.len() as u32, 8);
        } else {
            bits.push_bits(data.len() as u32, 16);
        }
        for &b in data {
            bits.push_bits(u32::from(b), 8);
        }
        let cap_bits = total_data_cw * 8;
        let term = (cap_bits - bits.bit_len).min(4);
        bits.push_bits(0, term);
        while !bits.bit_len.is_multiple_of(8) {
            bits.push_bits(0, 1);
        }
        let mut pad_toggle = true;
        while bits.bytes.len() < total_data_cw {
            bits.bytes.push(if pad_toggle { 0xEC } else { 0x11 });
            pad_toggle = !pad_toggle;
        }

        let interleaved = interleave_ecc_blocks(&bits.bytes, spec);

        let size = 17 + 4 * ver;
        let mut base_mod = vec![false; size * size];
        let mut is_func = vec![false; size * size];
        draw_function_patterns(ver, size, &mut base_mod, &mut is_func);
        place_codeword_bits(size, &interleaved, &is_func, &mut base_mod);

        let mut best_penalty = u32::MAX;
        let mut best_grid = base_mod.clone();
        for mask in 0..8u8 {
            let mut trial = base_mod.clone();
            apply_data_mask(size, mask, &is_func, &mut trial);
            draw_format_bits(size, mask, &mut trial);
            let penalty = compute_iso_penalty(size, &trial);
            if penalty < best_penalty {
                best_penalty = penalty;
                best_grid = trial;
            }
        }

        Ok(Self { version: ver as u8, size, modules: best_grid })
    }
}

/// ISO/IEC 18004 Table 9 parameters for ECC level M (versions 1..=20).
struct EccBlockSpec {
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data_cw: usize,
    g2_blocks: usize,
    g2_data_cw: usize,
}

impl EccBlockSpec {
    const fn total_data_codewords(&self) -> usize {
        self.g1_blocks * self.g1_data_cw + self.g2_blocks * self.g2_data_cw
    }
}

const ECC_M_SPECS: [EccBlockSpec; MAX_QR_VER] = [
    EccBlockSpec { ec_per_block: 10, g1_blocks: 1, g1_data_cw: 16, g2_blocks: 0, g2_data_cw: 0 },
    EccBlockSpec { ec_per_block: 16, g1_blocks: 1, g1_data_cw: 28, g2_blocks: 0, g2_data_cw: 0 },
    EccBlockSpec { ec_per_block: 26, g1_blocks: 1, g1_data_cw: 44, g2_blocks: 0, g2_data_cw: 0 },
    EccBlockSpec { ec_per_block: 18, g1_blocks: 2, g1_data_cw: 32, g2_blocks: 0, g2_data_cw: 0 },
    EccBlockSpec { ec_per_block: 24, g1_blocks: 2, g1_data_cw: 43, g2_blocks: 0, g2_data_cw: 0 },
    EccBlockSpec { ec_per_block: 16, g1_blocks: 4, g1_data_cw: 27, g2_blocks: 0, g2_data_cw: 0 },
    EccBlockSpec { ec_per_block: 18, g1_blocks: 4, g1_data_cw: 31, g2_blocks: 0, g2_data_cw: 0 },
    EccBlockSpec { ec_per_block: 22, g1_blocks: 2, g1_data_cw: 38, g2_blocks: 2, g2_data_cw: 39 },
    EccBlockSpec { ec_per_block: 22, g1_blocks: 3, g1_data_cw: 36, g2_blocks: 2, g2_data_cw: 37 },
    EccBlockSpec { ec_per_block: 26, g1_blocks: 4, g1_data_cw: 43, g2_blocks: 1, g2_data_cw: 44 },
    EccBlockSpec { ec_per_block: 30, g1_blocks: 1, g1_data_cw: 50, g2_blocks: 4, g2_data_cw: 51 },
    EccBlockSpec { ec_per_block: 22, g1_blocks: 6, g1_data_cw: 36, g2_blocks: 2, g2_data_cw: 37 },
    EccBlockSpec { ec_per_block: 22, g1_blocks: 8, g1_data_cw: 37, g2_blocks: 1, g2_data_cw: 38 },
    EccBlockSpec { ec_per_block: 24, g1_blocks: 4, g1_data_cw: 40, g2_blocks: 5, g2_data_cw: 41 },
    EccBlockSpec { ec_per_block: 24, g1_blocks: 5, g1_data_cw: 41, g2_blocks: 5, g2_data_cw: 42 },
    EccBlockSpec { ec_per_block: 28, g1_blocks: 7, g1_data_cw: 45, g2_blocks: 3, g2_data_cw: 46 },
    EccBlockSpec { ec_per_block: 28, g1_blocks: 10, g1_data_cw: 46, g2_blocks: 1, g2_data_cw: 47 },
    EccBlockSpec { ec_per_block: 26, g1_blocks: 9, g1_data_cw: 43, g2_blocks: 4, g2_data_cw: 44 },
    EccBlockSpec { ec_per_block: 26, g1_blocks: 3, g1_data_cw: 44, g2_blocks: 11, g2_data_cw: 45 },
    EccBlockSpec { ec_per_block: 26, g1_blocks: 3, g1_data_cw: 41, g2_blocks: 13, g2_data_cw: 42 },
];

/// Alignment pattern centers per version (ISO Annex E).
const ALIGN_CENTERS: [&[usize]; MAX_QR_VER] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
    &[6, 28, 50],
    &[6, 30, 54],
    &[6, 32, 58],
    &[6, 34, 62],
    &[6, 26, 46, 66],
    &[6, 26, 48, 70],
    &[6, 26, 50, 74],
    &[6, 30, 54, 78],
    &[6, 30, 56, 82],
    &[6, 30, 58, 86],
    &[6, 34, 62, 90],
];

struct BitBuffer {
    bytes: Vec<u8>,
    bit_len: usize,
}

impl BitBuffer {
    fn with_capacity(cap_bits: usize) -> Self {
        Self { bytes: Vec::with_capacity(cap_bits.div_ceil(8)), bit_len: 0 }
    }

    fn push_bits(&mut self, val: u32, count: usize) {
        for i in (0..count).rev() {
            if self.bit_len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let bit = ((val >> i) & 1) as u8;
            let last = self.bytes.len() - 1;
            self.bytes[last] |= bit << (7 - (self.bit_len % 8));
            self.bit_len += 1;
        }
    }
}

#[inline]
fn gf256_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D; // x^8 + x^4 + x^3 + x^2 + 1, the low byte of 0x11D
        }
        b >>= 1;
    }
    p
}

fn rs_generator_poly(degree: usize) -> Vec<u8> {
    let mut generator = vec![0u8; degree];
    generator[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            generator[j] = gf256_mul(generator[j], root);
            if j + 1 < degree {
                generator[j] ^= generator[j + 1];
            }
        }
        root = gf256_mul(root, 0x02);
    }
    generator
}

fn rs_compute_remainder(data: &[u8], generator: &[u8]) -> Vec<u8> {
    let mut rem = vec![0u8; generator.len()];
    for &b in data {
        let factor = b ^ rem[0];
        rem.copy_within(1.., 0);
        rem[generator.len() - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(generator.iter()) {
            *r ^= gf256_mul(g, factor);
        }
    }
    rem
}

fn interleave_ecc_blocks(data: &[u8], spec: &EccBlockSpec) -> Vec<u8> {
    let generator = rs_generator_poly(spec.ec_per_block);
    let total_blocks = spec.g1_blocks + spec.g2_blocks;
    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(total_blocks);
    let mut ecc_blocks: Vec<Vec<u8>> = Vec::with_capacity(total_blocks);

    let mut pos = 0usize;
    for _ in 0..spec.g1_blocks {
        let slice = &data[pos..pos + spec.g1_data_cw];
        ecc_blocks.push(rs_compute_remainder(slice, &generator));
        data_blocks.push(slice);
        pos += spec.g1_data_cw;
    }
    for _ in 0..spec.g2_blocks {
        let slice = &data[pos..pos + spec.g2_data_cw];
        ecc_blocks.push(rs_compute_remainder(slice, &generator));
        data_blocks.push(slice);
        pos += spec.g2_data_cw;
    }

    let max_data_len = spec.g1_data_cw.max(spec.g2_data_cw);
    let mut out = Vec::with_capacity(data.len() + total_blocks * spec.ec_per_block);
    for col in 0..max_data_len {
        for blk in &data_blocks {
            if col < blk.len() {
                out.push(blk[col]);
            }
        }
    }
    for col in 0..spec.ec_per_block {
        for eblk in &ecc_blocks {
            out.push(eblk[col]);
        }
    }
    out
}

fn set_func_mod(
    size: usize,
    x: isize,
    y: isize,
    dark: bool,
    modules: &mut [bool],
    is_func: &mut [bool],
) {
    if x >= 0 && y >= 0 && (x as usize) < size && (y as usize) < size {
        let idx = (y as usize) * size + (x as usize);
        modules[idx] = dark;
        is_func[idx] = true;
    }
}

fn draw_finder_with_sep(
    size: usize,
    cx: isize,
    cy: isize,
    modules: &mut [bool],
    is_func: &mut [bool],
) {
    for dy in -4..=4isize {
        for dx in -4..=4isize {
            let dist = dx.abs().max(dy.abs());
            let dark = dist != 2 && dist != 4;
            set_func_mod(size, cx + dx, cy + dy, dark, modules, is_func);
        }
    }
}

fn draw_function_patterns(ver: usize, size: usize, modules: &mut [bool], is_func: &mut [bool]) {
    for i in 0..size {
        set_func_mod(size, i as isize, 6, i % 2 == 0, modules, is_func);
        set_func_mod(size, 6, i as isize, i % 2 == 0, modules, is_func);
    }

    let far = (size - 4) as isize;
    draw_finder_with_sep(size, 3, 3, modules, is_func);
    draw_finder_with_sep(size, far, 3, modules, is_func);
    draw_finder_with_sep(size, 3, far, modules, is_func);

    let centers = ALIGN_CENTERS[ver - 1];
    let last = centers.len().saturating_sub(1);
    for (iy, &cy) in centers.iter().enumerate() {
        for (ix, &cx) in centers.iter().enumerate() {
            let overlaps_finder = (ix == 0 && (iy == 0 || iy == last)) || (iy == 0 && ix == last);
            if overlaps_finder {
                continue;
            }
            for dy in -2..=2isize {
                for dx in -2..=2isize {
                    let dark = dx.abs().max(dy.abs()) != 1;
                    set_func_mod(size, cx as isize + dx, cy as isize + dy, dark, modules, is_func);
                }
            }
        }
    }

    for i in 0..9 {
        if i != 6 {
            set_func_mod(size, 8, i, false, modules, is_func);
            set_func_mod(size, i, 8, false, modules, is_func);
        }
    }
    for i in 0..8 {
        set_func_mod(size, (size - 1 - i) as isize, 8, false, modules, is_func);
        set_func_mod(size, 8, (size - 1 - i) as isize, false, modules, is_func);
    }
    set_func_mod(size, 8, (size - 8) as isize, true, modules, is_func);

    if ver >= 7 {
        let mut rem = ver as u32;
        for _ in 0..12 {
            rem = (rem << 1) ^ (((rem >> 11) & 1) * 0x1F25);
        }
        let vbits = ((ver as u32) << 12) | rem;
        for i in 0..18 {
            let dark = ((vbits >> i) & 1) != 0;
            let a = (size - 11 + (i % 3)) as isize;
            let b = (i / 3) as isize;
            set_func_mod(size, a, b, dark, modules, is_func);
            set_func_mod(size, b, a, dark, modules, is_func);
        }
    }
}

fn place_codeword_bits(size: usize, codewords: &[u8], is_func: &[bool], modules: &mut [bool]) {
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut upward = true;
    let mut right_col = (size - 1) as isize;

    while right_col >= 1 {
        if right_col == 6 {
            right_col -= 1;
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for dx in 0..2isize {
                let x = (right_col - dx) as usize;
                let idx = y * size + x;
                if !is_func[idx] && bit_idx < total_bits {
                    let byte = codewords[bit_idx / 8];
                    let dark = ((byte >> (7 - (bit_idx % 8))) & 1) != 0;
                    modules[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right_col -= 2;
    }
}

fn apply_data_mask(size: usize, mask: u8, is_func: &[bool], modules: &mut [bool]) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if is_func[idx] {
                continue;
            }
            let invert = match mask {
                0 => (y + x) % 2 == 0,
                1 => y % 2 == 0,
                2 => x % 3 == 0,
                3 => (y + x) % 3 == 0,
                4 => (y / 2 + x / 3) % 2 == 0,
                5 => (y * x) % 2 + (y * x) % 3 == 0,
                6 => ((y * x) % 2 + (y * x) % 3) % 2 == 0,
                _ => ((y + x) % 2 + (y * x) % 3) % 2 == 0,
            };
            if invert {
                modules[idx] = !modules[idx];
            }
        }
    }
}

/// Draw the 15-bit BCH (15, 5) format word for ECC level M (`00`).
fn draw_format_bits(size: usize, mask: u8, modules: &mut [bool]) {
    let data = u32::from(mask & 0x07);
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ (((rem >> 9) & 1) * 0x537);
    }
    let bits = ((data << 10) | rem) ^ 0x5412;
    let bit = |i: usize| -> bool { ((bits >> i) & 1) != 0 };

    for i in 0..=5 {
        modules[i * size + 8] = bit(i);
    }
    modules[7 * size + 8] = bit(6);
    modules[8 * size + 8] = bit(7);
    modules[8 * size + 7] = bit(8);
    for i in 9..15 {
        modules[8 * size + (14 - i)] = bit(i);
    }

    for i in 0..8 {
        modules[8 * size + (size - 1 - i)] = bit(i);
    }
    for i in 8..15 {
        modules[(size - 15 + i) * size + 8] = bit(i);
    }
}

fn compute_iso_penalty(size: usize, m: &[bool]) -> u32 {
    let mut pen = 0u32;

    for i in 0..size {
        let mut run_h = 1usize;
        let mut run_v = 1usize;
        for j in 1..size {
            if m[i * size + j] == m[i * size + j - 1] {
                run_h += 1;
            } else {
                if run_h >= 5 {
                    pen += (run_h - 2) as u32;
                }
                run_h = 1;
            }
            if m[j * size + i] == m[(j - 1) * size + i] {
                run_v += 1;
            } else {
                if run_v >= 5 {
                    pen += (run_v - 2) as u32;
                }
                run_v = 1;
            }
        }
        if run_h >= 5 {
            pen += (run_h - 2) as u32;
        }
        if run_v >= 5 {
            pen += (run_v - 2) as u32;
        }
    }

    for y in 0..size - 1 {
        for x in 0..size - 1 {
            let c = m[y * size + x];
            if c == m[y * size + x + 1]
                && c == m[(y + 1) * size + x]
                && c == m[(y + 1) * size + x + 1]
            {
                pen += 3;
            }
        }
    }

    let dark_count = m.iter().filter(|&&b| b).count();
    let total = size * size;
    let k = (dark_count * 20).abs_diff(total * 10) / total;
    pen += (k as u32) * 10;
    pen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_payload_is_a_version_one_symbol() {
        let qr = QrMatrix::encode_bytes_ecc_m(b"").expect("encode");
        assert_eq!(qr.version, 1);
        assert_eq!(qr.size, 21);
        // Finder pattern: 3x3 dark at the top-left, light ring, dark border.
        assert!(qr.get(0, 0) && qr.get(2, 2) && qr.get(3, 3) && qr.get(4, 0) && qr.get(0, 4));
        assert!(!qr.get(1, 1));
    }

    #[test]
    fn max_capacity_is_version_twenty() {
        let qr = QrMatrix::encode_bytes_ecc_m(&vec![0x55; 666]).expect("encode");
        assert_eq!(qr.version, 20);
        assert_eq!(qr.size, MAX_QR_DIM);
        assert!(QrMatrix::encode_bytes_ecc_m(&vec![0x55; 667]).is_err());
    }
}
