//! Classic Plan 9 `a.out`: the `Exec` header, its big-endian words, the
//! symbol records that follow the data segment, and the 64-bit variant
//! that carries `HDR_MAGIC` and a full entry address.

use crate::obj::{Sizes, Symbol};
use crate::util::{be32, be64};

const HDR_MAGIC: u32 = 0x0000_8000;
const DYN_MAGIC: u32 = 0x8000_0000;

/// The Plan 9 magic number a byte count produces: `_MAGIC(f, b)`.
pub const fn magic(b: u32) -> u32 {
    (4 * b) * b + 7
}

/// Any magic number the family knows, `MIN_MAGIC` 8 through 30.
pub fn known_magic(value: u32) -> bool {
    let bare = value & !(HDR_MAGIC | DYN_MAGIC);
    (8..=30).any(|b| magic(b) == bare)
}

/// The 32-byte header, plus the 8-byte entry word when expanded.
#[derive(Clone, Debug)]
pub struct Aout {
    pub bytes: Vec<u8>,
    pub magic: u32,
    pub text: u64,
    pub data: u64,
    pub bss: u64,
    pub syms: u64,
    pub entry: u64,
    pub spsz: u64,
    pub pcsz: u64,
    pub hsize: usize,
    pub wide: bool,
}

/// Whether the first bytes name a Plan 9 executable.
pub fn is_aout(bytes: &[u8]) -> bool {
    bytes.len() >= 32 && known_magic(be32(bytes, 0))
}

impl Aout {
    pub fn parse(bytes: &[u8]) -> Result<Aout, String> {
        if bytes.len() < 32 {
            return Err("short a.out header".to_string());
        }
        let magic = be32(bytes, 0);
        if !known_magic(magic) {
            return Err("not a Plan 9 a.out".to_string());
        }
        let wide = magic & HDR_MAGIC != 0;
        let hsize = if wide { 40 } else { 32 };
        if bytes.len() < hsize {
            return Err("short a.out header".to_string());
        }
        let text = be32(bytes, 4) as u64;
        let data = be32(bytes, 8) as u64;
        let bss = be32(bytes, 12) as u64;
        let syms = be32(bytes, 16) as u64;
        let entry = if wide { be64(bytes, 32) } else { be32(bytes, 20) as u64 };
        let spsz = be32(bytes, 24) as u64;
        let pcsz = be32(bytes, 28) as u64;
        let need = hsize as u64 + text + data + syms + spsz + pcsz;
        if need > bytes.len() as u64 {
            return Err("a.out header sizes reach past the file".to_string());
        }
        Ok(Aout {
            bytes: bytes.to_vec(),
            magic,
            text,
            data,
            bss,
            syms,
            entry,
            spsz,
            pcsz,
            hsize,
            wide,
        })
    }

    pub fn text_offset(&self) -> usize {
        self.hsize
    }

    pub fn data_offset(&self) -> usize {
        self.hsize + self.text as usize
    }

    pub fn symbol_offset(&self) -> usize {
        self.hsize + (self.text + self.data) as usize
    }

    pub fn sizes(&self) -> Sizes {
        Sizes { text: self.text, data: self.data, bss: self.bss }
    }

    pub fn symbols(&self) -> Vec<Symbol> {
        if self.syms == 0 {
            return Vec::new();
        }
        let start = self.symbol_offset();
        let end = start + self.syms as usize;
        if end > self.bytes.len() {
            return Vec::new();
        }
        let value_size = if self.wide { 8 } else { 4 };
        let mut out = Vec::new();
        let mut at = start;
        while at + value_size + 1 < end {
            let value =
                if value_size == 8 { be64(&self.bytes, at) } else { be32(&self.bytes, at) as u64 };
            at += value_size;
            let typ = self.bytes[at] as char;
            at += 1;
            let name_end = self.bytes[at..end].iter().position(|&b| b == 0).map_or(end, |n| at + n);
            let name = String::from_utf8_lossy(&self.bytes[at..name_end]).into_owned();
            at = name_end + 1;
            if name.is_empty() {
                continue;
            }
            let kind = match typ {
                'T' | 't' | 'D' | 'd' | 'B' | 'b' | 'U' | 'u' | 'A' | 'C' | 'R' | 'r' => {
                    if name == "etext" || name == "edata" || name == "end" {
                        'A'
                    } else {
                        typ.to_ascii_uppercase()
                    }
                }
                'f' | 'z' | 'Z' => continue,
                _ => 'A',
            };
            let global = typ.is_ascii_uppercase();
            out.push(Symbol { name, value, size: 0, kind, global });
        }
        out
    }

    /// Drop everything after the data segment.
    pub fn stripped(&self) -> Result<Vec<u8>, String> {
        let end = self.data_offset() + self.data as usize;
        if end > self.bytes.len() {
            return Err("a.out data reaches past the file".to_string());
        }
        let mut out = self.bytes[..end].to_vec();
        // The header's symbol and table sizes are zero in the stripped image.
        out[16..20].copy_from_slice(&0u32.to_be_bytes());
        out[24..28].copy_from_slice(&0u32.to_be_bytes());
        out[28..32].copy_from_slice(&0u32.to_be_bytes());
        Ok(out)
    }

    pub fn is_stripped(&self) -> bool {
        self.syms == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(w: bool) -> Vec<u8> {
        let mut b = Vec::new();
        let m = if w { magic(26) | HDR_MAGIC } else { magic(11) };
        for v in [m, 4, 2, 8, 0, 0, 0, 0] {
            b.extend_from_slice(&v.to_be_bytes());
        }
        if w {
            b.extend_from_slice(&0x2000u64.to_be_bytes());
        }
        b.extend_from_slice(&[1, 2, 3, 4, 5, 6]);
        b
    }

    #[test]
    fn the_magic_family_is_the_donors() {
        assert_eq!(magic(8), 0x107);
        assert_eq!(magic(11), 0x1eb);
        assert_eq!(magic(26) | HDR_MAGIC, 0x8a97);
        assert!(known_magic(0x8a97));
    }

    #[test]
    fn reads_a_synthetic_32_bit_header() {
        let image = header(false);
        let a = Aout::parse(&image).unwrap();
        assert!(!a.wide);
        assert_eq!(a.text, 4);
        assert_eq!(a.data, 2);
        assert_eq!(a.bss, 8);
        assert_eq!(a.entry, 0);
    }
}
