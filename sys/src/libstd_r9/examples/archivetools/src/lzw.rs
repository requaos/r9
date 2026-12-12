//! `compress` — the LZW `.Z` format (ncompress), encoder and decoder.
//!
//! The header is `1f 9d`, a flags byte (block mode in bit 7, the maximum
//! code width in bits 0-4), then codes packed least-significant-bit first
//! in blocks of eight.  Block mode emits a clear code when the table fills;
//! without it the encoder stops adding entries at the maximum width.  The
//! code-width transitions follow ncompress's exactly, so the streams are
//! interchangeable with it.

const MAGIC: [u8; 2] = [0x1f, 0x9d];
const INIT_BITS: u32 = 9;
const CLEAR: u16 = 256;
const FIRST: u32 = 257;

/// Compress `data` to `.Z` at `maxbits` (9-16), always in block mode.
pub fn encode(data: &[u8], maxbits: u32) -> Vec<u8> {
    let maxbits = maxbits.clamp(9, 16);
    let maxmaxcode = 1u32 << maxbits;
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);
    out.push(0x80 | maxbits as u8);
    let mut encoder = Encoder {
        n_bits: INIT_BITS,
        maxcode: (1 << INIT_BITS) - 1,
        free_ent: FIRST,
        maxbits,
        maxmaxcode,
        buf: [0; 16],
        code_count: 0,
        buf_bits: 0,
        clear_flg: false,
        out,
    };
    if data.is_empty() {
        encoder.flush_partial();
        return encoder.out;
    }
    let mut table = std::collections::HashMap::new();
    let mut ent = u16::from(data[0]);
    for &byte in &data[1..] {
        let key = (ent, byte);
        if let Some(&code) = table.get(&key) {
            ent = code;
        } else {
            encoder.output(ent);
            if encoder.free_ent < encoder.maxmaxcode {
                table.insert(key, encoder.free_ent as u16);
                encoder.free_ent += 1;
            } else {
                encoder.clear_block();
                table.clear();
            }
            ent = u16::from(byte);
        }
    }
    encoder.output(ent);
    encoder.flush_partial();
    encoder.out
}

/// Decompress a `.Z` stream.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 3 || data[..2] != MAGIC {
        return Err("compress: bad magic".into());
    }
    let flags = data[2];
    let maxbits = u32::from(flags & 0x1f);
    if !(9..=16).contains(&maxbits) {
        return Err(format!("compress: bad code width {maxbits}"));
    }
    let block_mode = flags & 0x80 != 0;
    let maxmaxcode = 1u32 << maxbits;
    let mut prefix = vec![0u16; 1 << maxbits];
    let mut suffix = vec![0u8; 1 << maxbits];
    for (code, slot) in suffix.iter_mut().enumerate().take(256) {
        *slot = code as u8;
    }
    let mut reader = Reader {
        data: &data[3..],
        at: 0,
        buf: Vec::new(),
        offset: 0,
        size_bits: 0,
        n_bits: INIT_BITS,
        maxcode: (1 << INIT_BITS) - 1,
        free_ent: if block_mode { FIRST } else { 256 },
        maxbits,
        maxmaxcode,
        clear_flg: false,
    };
    let mut out = Vec::new();
    let mut stack = [0u8; 65536];
    let mut oldcode = match reader.getcode()? {
        Some(code) => code,
        None => return Ok(out),
    };
    let mut finchar = (oldcode & 0xff) as u8;
    out.push(finchar);
    while let Some(mut code) = reader.getcode()? {
        if code == CLEAR && block_mode {
            reader.clear_flg = true;
            reader.free_ent = FIRST - 1;
            code = match reader.getcode()? {
                Some(code) => code,
                None => break,
            };
        }
        let incode = code;
        let mut top = 0usize;
        if u32::from(code) >= reader.free_ent {
            stack[top] = finchar;
            top += 1;
            code = oldcode;
        }
        while code >= 256 {
            stack[top] = suffix[usize::from(code)];
            top += 1;
            code = prefix[usize::from(code)];
        }
        finchar = suffix[usize::from(code)];
        stack[top] = finchar;
        top += 1;
        while top > 0 {
            top -= 1;
            out.push(stack[top]);
        }
        if reader.free_ent < reader.maxmaxcode {
            prefix[reader.free_ent as usize] = oldcode;
            suffix[reader.free_ent as usize] = finchar;
            reader.free_ent += 1;
        }
        oldcode = incode;
    }
    Ok(out)
}

struct Encoder {
    n_bits: u32,
    maxcode: u32,
    free_ent: u32,
    maxbits: u32,
    maxmaxcode: u32,
    buf: [u8; 16],
    code_count: u32,
    buf_bits: u32,
    clear_flg: bool,
    out: Vec<u8>,
}

impl Encoder {
    fn output(&mut self, code: u16) {
        let shift = self.buf_bits;
        let width = self.n_bits;
        for bit in 0..width {
            let at = (shift + bit) as usize;
            if (u32::from(code) >> bit) & 1 != 0 {
                self.buf[at / 8] |= 1 << (at % 8);
            }
        }
        self.buf_bits += width;
        self.code_count += 1;
        if self.buf_bits == width * 8 {
            self.flush_full();
        }
        if self.free_ent > self.maxcode || self.clear_flg {
            if self.buf_bits > 0 {
                self.flush_full();
            }
            if self.clear_flg {
                self.n_bits = INIT_BITS;
                self.maxcode = (1 << INIT_BITS) - 1;
                self.clear_flg = false;
            } else {
                self.n_bits += 1;
                self.maxcode =
                    if self.n_bits == self.maxbits { self.maxmaxcode } else { (1u32 << self.n_bits) - 1 };
            }
        }
    }

    fn flush_full(&mut self) {
        let bytes = self.n_bits as usize;
        self.out.extend_from_slice(&self.buf[..bytes]);
        self.buf = [0; 16];
        self.buf_bits = 0;
        self.code_count = 0;
    }

    fn flush_partial(&mut self) {
        let bytes = self.buf_bits.div_ceil(8) as usize;
        if bytes > 0 {
            self.out.extend_from_slice(&self.buf[..bytes]);
        }
        self.buf = [0; 16];
        self.buf_bits = 0;
        self.code_count = 0;
    }

    fn clear_block(&mut self) {
        self.free_ent = FIRST;
        self.clear_flg = true;
        self.output(CLEAR);
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    buf: Vec<u8>,
    offset: u32,
    size_bits: u32,
    n_bits: u32,
    maxcode: u32,
    free_ent: u32,
    maxbits: u32,
    maxmaxcode: u32,
    clear_flg: bool,
}

impl Reader<'_> {
    fn getcode(&mut self) -> Result<Option<u16>, String> {
        if self.clear_flg || self.offset >= self.size_bits || self.free_ent > self.maxcode {
            if self.free_ent > self.maxcode {
                self.n_bits += 1;
                self.maxcode = if self.n_bits == self.maxbits {
                    self.maxmaxcode
                } else {
                    (1u32 << self.n_bits) - 1
                };
            }
            if self.clear_flg {
                self.n_bits = INIT_BITS;
                self.maxcode = (1 << INIT_BITS) - 1;
                self.clear_flg = false;
            }
            let take = self.n_bits as usize;
            if self.at >= self.data.len() {
                return Ok(None);
            }
            let end = (self.at + take).min(self.data.len());
            self.buf = self.data[self.at..end].to_vec();
            self.at = end;
            self.offset = 0;
            self.size_bits = (self.buf.len() as u32) * 8 - (self.n_bits - 1);
        }
        let mut code = 0u32;
        for bit in 0..self.n_bits {
            let at = (self.offset + bit) as usize;
            let value = (self.buf[at / 8] >> (at % 8)) & 1;
            code |= u32::from(value) << bit;
        }
        self.offset += self.n_bits;
        Ok(Some(code as u16))
    }
}
