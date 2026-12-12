//! bzip2 — the block-sorting codec in safe Rust: RLE1, Burrows-Wheeler,
//! move-to-front, RLE2 and canonical Huffman, with the format's CRCs.
//!
//! The encoder writes the standard "BZh" stream with fixed complete Huffman
//! tables (two identical groups, nine-bit codes), one table selector per
//! fifty symbols, and no RUNA/RUNB run optimisation: a zero run is a run of
//! literal MTF symbols.  That is a valid bzip2 stream, if a larger one than
//! libbzip2 would write.  The decoder accepts the full format — several
//! Huffman groups, selectors, RUNA/RUNB — and refuses randomized blocks,
//! which no current encoder writes.


const BLOCK_MAGIC: u64 = 0x3141_5926_5359;
const END_MAGIC: u64 = 0x1772_4538_5090;
const MAX_BLOCK: usize = 100_000;

/// Compress `data` as one bzip2 stream.
pub fn encode(data: &[u8]) -> Vec<u8> {
    let mut bits = BitWriter::default();
    bits.push_bytes(b"BZh9");
    let mut combined = 0u32;
    for chunk in data.chunks(MAX_BLOCK) {
        let block_crc = bz_crc(chunk);
        combined = combined.rotate_left(1) ^ block_crc;
        let coded = rle1_encode(chunk);
        let (bwt, orig) = bwt_forward(&coded);
        let (mtfv, used) = mtf_encode(&bwt);
        bits.write(BLOCK_MAGIC, 48);
        bits.write(u64::from(block_crc), 32);
        bits.write(0, 1); // not randomized
        bits.write(orig as u64, 24);
        // Symbol map: two-level 16-bit maps.
        let mut in_use = [false; 256];
        for &b in &used {
            in_use[usize::from(b)] = true;
        }
        let mut groups_present = 0u16;
        for group in 0..16 {
            if in_use[group * 16..group * 16 + 16].iter().any(|&b| b) {
                groups_present |= 1 << (15 - group);
            }
        }
        bits.write(u64::from(groups_present), 16);
        for group in 0..16 {
            if groups_present & (1 << (15 - group)) != 0 {
                let mut map = 0u16;
                for bit in 0..16 {
                    if in_use[group * 16 + bit] {
                        map |= 1 << (15 - bit);
                    }
                }
                bits.write(u64::from(map), 16);
            }
        }
        let alpha = used.len() + 2;
        let eob = used.len() + 1;
        let groups = 2usize;
        bits.write(groups as u64, 3);
        let mut coded = Vec::with_capacity(mtfv.len() + 16);
        let mut zero_run = 0usize;
        let flush_run = |run: usize, coded: &mut Vec<u16>| {
            if run == 0 {
                return;
            }
            let mut value = run - 1;
            loop {
                coded.push(if value & 1 != 0 { 1 } else { 0 });
                if value < 2 {
                    break;
                }
                value = (value - 2) / 2;
            }
        };
        for &value in &mtfv {
            if value == 0 {
                zero_run += 1;
            } else {
                flush_run(zero_run, &mut coded);
                zero_run = 0;
                coded.push(u16::from(value) + 1);
            }
        }
        flush_run(zero_run, &mut coded);
        let selectors = (coded.len() + 1).div_ceil(50);
        bits.write(selectors as u64, 15);
        for _ in 0..selectors {
            bits.write(0, 1); // selector 0, unary
        }
        let lens = complete_lengths(alpha);
        for _ in 0..groups {
            bits.write(u64::from(lens[0]), 5);
            let mut current = lens[0];
            for &len in &lens {
                while current != len {
                    bits.write(1, 1);
                    if len > current {
                        bits.write(0, 1);
                        current += 1;
                    } else {
                        bits.write(1, 1);
                        current -= 1;
                    }
                }
                bits.write(0, 1);
            }
        }
        let codes = canonical_codes(&lens);
        for &symbol in &coded {
            let (code, len) = codes[usize::from(symbol)];
            bits.write(u64::from(code), u32::from(len));
        }
        let (eob_code, eob_len) = codes[eob];
        bits.write(u64::from(eob_code), u32::from(eob_len));
    }
    bits.write(END_MAGIC, 48);
    bits.write(u64::from(combined), 32);
    bits.finish()
}

/// Decompress a bzip2 stream.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 4 || &data[..3] != b"BZh" {
        return Err("bzip2: bad magic".into());
    }
    let level = data[3];
    if !(b'1'..=b'9').contains(&level) {
        return Err("bzip2: bad level".into());
    }
    let block_limit = usize::from(level - b'0') * 100_000;
    let mut bits = BitReader::new(&data[4..]);
    let mut out = Vec::new();
    let mut combined = 0u32;
    loop {
        let magic = bits.read(48)?;
        if magic == END_MAGIC {
            let want = bits.read(32)? as u32;
            if want != combined {
                return Err("bzip2: combined CRC mismatch".into());
            }
            return Ok(out);
        }
        if magic != BLOCK_MAGIC {
            return Err(format!("bzip2: unknown block magic {magic:x}"));
        }
        let want_crc = bits.read(32)? as u32;
        if bits.read(1)? != 0 {
            return Err("bzip2: randomized blocks are not supported".into());
        }
        let orig = bits.read(24)? as usize;
        let mut in_use = [false; 256];
        let mut group_map = [false; 16];
        for g in &mut group_map {
            *g = bits.read(1)? != 0;
        }
        for (group, &present) in group_map.iter().enumerate() {
            if present {
                let map = bits.read(16)? as u16;
                for bit in 0..16 {
                    if map & (1 << (15 - bit)) != 0 {
                        in_use[group * 16 + bit] = true;
                    }
                }
            }
        }
        let used: Vec<u8> = (0..256u16).filter(|&b| in_use[usize::from(b)]).map(|b| b as u8).collect();
        if used.is_empty() {
            return Err("bzip2: block has no symbols".into());
        }
        let alpha = used.len() + 2;
        let eob = used.len() + 1;
        let n_groups = bits.read(3)? as usize;
        if !(2..=6).contains(&n_groups) {
            return Err("bzip2: bad group count".into());
        }
        let n_selectors = bits.read(15)? as usize;
        if n_selectors == 0 || n_selectors > 32_767 {
            return Err("bzip2: bad selector count".into());
        }
        let mut selector_mtf = Vec::with_capacity(n_selectors);
        for _ in 0..n_selectors {
            let mut value = 0usize;
            while bits.read(1)? != 0 {
                value += 1;
                if value > n_groups {
                    return Err("bzip2: bad selector".into());
                }
            }
            selector_mtf.push(value);
        }
        let mut group_order: Vec<usize> = (0..n_groups).collect();
        let mut selectors = Vec::with_capacity(n_selectors);
        for value in selector_mtf {
            if value >= group_order.len() {
                return Err("bzip2: selector out of range".into());
            }
            let chosen = group_order.remove(value);
            group_order.insert(0, chosen);
            selectors.push(chosen);
        }
        let mut tables = Vec::with_capacity(n_groups);
        for _ in 0..n_groups {
            let mut current = bits.read(5)? as i32;
            let mut lens = vec![0u8; alpha];
            for len in &mut lens {
                loop {
                    if !(1..=20).contains(&current) {
                        return Err("bzip2: code too long".into());
                    }
                    if bits.read(1)? == 0 {
                        break;
                    }
                    if bits.read(1)? == 0 {
                        current += 1;
                    } else {
                        current -= 1;
                    }
                }
                *len = current as u8;
            }
            tables.push(DecodeTable::new(&lens)?);
        }
        let mut mtfv = Vec::new();
        let mut selector_at = 0usize;
        let mut group_left = 0usize;
        let mut table = 0usize;
        let mut run = 0usize;
        let mut run_bit = 0usize;
        loop {
            if group_left == 0 {
                if selector_at >= selectors.len() {
                    return Err("bzip2: selector stream ended".into());
                }
                table = selectors[selector_at];
                selector_at += 1;
                group_left = 50;
            }
            group_left -= 1;
            let sym = tables[table].decode(&mut bits)?;
            if sym == eob {
                break;
            }
            match sym {
                0 | 1 => {
                    run_bit += (if sym == 0 { 1 } else { 2 }) << run;
                    run += 1;
                    if run > 32 {
                        return Err("bzip2: run too long".into());
                    }
                }
                _ => {
                    if run > 0 {
                        if run_bit > block_limit {
                            return Err("bzip2: run exceeds block size".into());
                        }
                        mtfv.extend(std::iter::repeat_n(0u8, run_bit));
                        run = 0;
                        run_bit = 0;
                    }
                    let index = sym - 1;
                    if index >= used.len() {
                        return Err("bzip2: MTF index out of range".into());
                    }
                    mtfv.push(index as u8);
                }
            }
        }
        if run > 0 {
            mtfv.extend(std::iter::repeat_n(0u8, run_bit));
        }
        if mtfv.len() > block_limit {
            return Err("bzip2: block exceeds its level".into());
        }
        // Inverse MTF to the BWT last column.
        let mut yy: Vec<u8> = used.clone();
        let mut bwt = Vec::with_capacity(mtfv.len());
        for value in mtfv {
            let index = usize::from(value);
            if index >= yy.len() {
                return Err("bzip2: MTF index out of range".into());
            }
            let byte = yy.remove(index);
            yy.insert(0, byte);
            bwt.push(byte);
        }
        if orig >= bwt.len() {
            return Err("bzip2: origin pointer out of range".into());
        }
        let coded = bwt_inverse(&bwt, orig);
        let plain = rle1_decode(&coded);
        if bz_crc(&plain) != want_crc {
            return Err("bzip2: CRC mismatch".into());
        }
        combined = combined.rotate_left(1) ^ want_crc;
        out.extend_from_slice(&plain);
    }
}

/// bzip2's CRC: CRC-32 MSB-first, polynomial 0x04c11db7, no final complement.
fn bz_crc(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 { (crc << 1) ^ 0x04c1_1db7 } else { crc << 1 };
        }
    }
    !crc
}

/// RLE1: a run of four or more equal bytes becomes four bytes and a count.
fn rle1_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0usize;
    while at < data.len() {
        let byte = data[at];
        let mut end = at + 1;
        while end < data.len() && data[end] == byte {
            end += 1;
        }
        let mut run = end - at;
        while run >= 4 {
            let take = run.min(259);
            out.extend_from_slice(&[byte; 4]);
            out.push((take - 4) as u8);
            run -= take;
        }
        out.extend(std::iter::repeat_n(byte, run));
        at = end;
    }
    out
}

fn rle1_decode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut at = 0usize;
    while at < data.len() {
        let byte = data[at];
        let mut run = 0usize;
        while at < data.len() && data[at] == byte {
            run += 1;
            at += 1;
            if run == 4 {
                let extra = usize::from(data.get(at).copied().unwrap_or(0));
                at += 1;
                run = 4 + extra;
                break;
            }
        }
        out.extend(std::iter::repeat_n(byte, run));
    }
    out
}

/// The Burrows-Wheeler last column and the row of the original rotation.
fn bwt_forward(data: &[u8]) -> (Vec<u8>, usize) {
    let n = data.len();
    if n == 0 {
        return (Vec::new(), 0);
    }
    let mut mut_double = Vec::with_capacity(2 * n);
    mut_double.extend_from_slice(data);
    mut_double.extend_from_slice(data);
    let sa = suffix_array(&mut_double);
    let mut bwt = Vec::with_capacity(n);
    let mut orig = 0usize;
    for &position in &sa {
        if position < n {
            if position == 0 {
                orig = bwt.len();
            }
            bwt.push(data[(position + n - 1) % n]);
        }
    }
    (bwt, orig)
}

fn suffix_array(data: &[u8]) -> Vec<usize> {
    let n = data.len();
    let mut sa: Vec<usize> = (0..n).collect();
    let mut rank: Vec<i64> = data.iter().map(|&b| i64::from(b)).collect();
    let mut k = 1usize;
    let mut next = vec![0i64; n];
    while k < n {
        sa.sort_by_key(|&i| (rank[i], if i + k < n { rank[i + k] } else { -1 }));
        next[sa[0]] = 0;
        for j in 1..n {
            let a = sa[j - 1];
            let b = sa[j];
            let ra = (rank[a], if a + k < n { rank[a + k] } else { -1 });
            let rb = (rank[b], if b + k < n { rank[b + k] } else { -1 });
            next[b] = next[a] + i64::from(ra != rb);
        }
        std::mem::swap(&mut rank, &mut next);
        if rank[sa[n - 1]] == n as i64 - 1 {
            break;
        }
        k *= 2;
    }
    sa
}

fn bwt_inverse(last: &[u8], orig: usize) -> Vec<u8> {
    let n = last.len();
    let mut counts = [0usize; 256];
    for &b in last {
        counts[usize::from(b)] += 1;
    }
    let mut starts = [0usize; 256];
    let mut total = 0usize;
    for (i, count) in counts.iter().enumerate() {
        starts[i] = total;
        total += count;
    }
    let mut next = vec![0usize; n];
    for (i, &b) in last.iter().enumerate() {
        next[starts[usize::from(b)]] = i;
        starts[usize::from(b)] += 1;
    }
    let mut out = Vec::with_capacity(n);
    let mut p = next[orig];
    for _ in 0..n {
        out.push(last[p]);
        p = next[p];
    }
    out
}

/// MTF over the sorted list of used bytes: the encoded symbols (index plus
/// three) and the used-byte list.
fn mtf_encode(data: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut used: Vec<u8> = Vec::new();
    let mut seen = [false; 256];
    for &b in data {
        if !seen[usize::from(b)] {
            seen[usize::from(b)] = true;
            used.push(b);
        }
    }
    used.sort_unstable();
    let mut list = used.clone();
    let mut out = Vec::with_capacity(data.len());
    for &b in data {
        let index = list.iter().position(|&x| x == b).expect("a used byte");
        let value = list.remove(index);
        list.insert(0, value);
        out.push(index as u8);
    }
    (out, used)
}

/// Complete canonical lengths for `n` symbols: the shallowest depth whose
/// full tree can carry them, with the extra leaves at the greater depth.
fn complete_lengths(n: usize) -> Vec<u8> {
    let mut depth = 1u32;
    while (1usize << depth) < n {
        depth += 1;
    }
    let short = (1usize << depth) - n;
    let mut lens = vec![depth as u8; n];
    for len in lens.iter_mut().take(short) {
        *len = (depth - 1) as u8;
    }
    lens
}

fn canonical_codes(lens: &[u8]) -> Vec<(u32, u8)> {
    let max = lens.iter().copied().max().unwrap_or(0);
    let mut count = vec![0u32; usize::from(max) + 1];
    for &len in lens {
        count[usize::from(len)] += 1;
    }
    let mut next = vec![0u32; usize::from(max) + 1];
    let mut code = 0u32;
    for bits in 1..=usize::from(max) {
        code = (code + count[bits - 1]) << 1;
        next[bits] = code;
    }
    lens.iter()
        .map(|&len| {
            let l = usize::from(len);
            let c = next[l];
            next[l] += 1;
            (c, len)
        })
        .collect()
}

struct DecodeTable {
    entries: Vec<Vec<Option<u16>>>,
}

impl DecodeTable {
    fn new(lens: &[u8]) -> Result<DecodeTable, String> {
        let max = lens.iter().copied().max().unwrap_or(0);
        let mut entries: Vec<Vec<Option<u16>>> = vec![Vec::new(); usize::from(max) + 1];
        let mut code = 0u32;
        let mut count = vec![0u32; usize::from(max) + 1];
        for &len in lens {
            count[usize::from(len)] += 1;
        }
        for bits in 1..=usize::from(max) {
            code = (code + count[bits - 1]) << 1;
            entries[bits] = vec![None; 1 << bits];
        }
        let mut next = vec![0u32; usize::from(max) + 1];
        let mut running = 0u32;
        for (bits, slot) in next.iter_mut().enumerate().skip(1) {
            running = (running + count[bits - 1]) << 1;
            *slot = running;
        }
        for (symbol, &len) in lens.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let l = usize::from(len);
            let c = next[l];
            next[l] += 1;
            if c >= (1 << l) {
                return Err("bzip2: code table overfull".into());
            }
            entries[l][c as usize] = Some(symbol as u16);
        }
        Ok(DecodeTable { entries })
    }

    fn decode(&self, bits: &mut BitReader<'_>) -> Result<usize, String> {
        let mut code = 0usize;
        for len in 1..self.entries.len() {
            code = (code << 1) | bits.read(1)? as usize;
            if let Some(symbol) = self.entries[len][code] {
                return Ok(usize::from(symbol));
            }
        }
        Err("bzip2: no code for bits".into())
    }
}

#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    byte: u8,
    used: u8,
}

impl BitWriter {
    fn push_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write(u64::from(b), 8);
        }
    }

    fn write(&mut self, value: u64, bits: u32) {
        for bit in (0..bits).rev() {
            self.byte = (self.byte << 1) | ((value >> bit) & 1) as u8;
            self.used += 1;
            if self.used == 8 {
                self.out.push(self.byte);
                self.byte = 0;
                self.used = 0;
            }
        }
    }

    fn pad_block(&mut self) {
        if self.used != 0 {
            self.byte <<= 8 - self.used;
            self.out.push(self.byte);
            self.byte = 0;
            self.used = 0;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.pad_block();
        self.out
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    at: usize,
    bit: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader { data, at: 0, bit: 0 }
    }

    fn read(&mut self, bits: u32) -> Result<u64, String> {
        let mut value = 0u64;
        for _ in 0..bits {
            if self.at >= self.data.len() {
                return Err("bzip2: truncated stream".into());
            }
            let byte = self.data[self.at];
            value = (value << 1) | u64::from((byte >> (7 - self.bit)) & 1);
            self.bit += 1;
            if self.bit == 8 {
                self.bit = 0;
                self.at += 1;
            }
        }
        Ok(value)
    }
}
