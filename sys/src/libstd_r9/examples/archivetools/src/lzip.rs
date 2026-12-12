//! lzip — the LZMA1 stream format: a six-byte member header, a range-coded
//! LZMA stream with the format's fixed lc/lp/pb, and a twenty-byte trailer.
//!
//! The decoder implements the whole LZMA1 symbol set — literals (plain and
//! matched), matches, repeated matches and the end marker.  The encoder
//! writes literal-only members: valid lzip, simple, and larger than a
//! match-finding encoder would make.  Both are pure Rust.

use crate::crc32::crc32;

const MAGIC: &[u8; 4] = b"LZIP";
const VERSION: u8 = 1;

const PROB_INIT: u16 = 1024;
const MOVE_BITS: u32 = 5;
const TOP: u32 = 1 << 24;
const STATES: usize = 12;
const POS_STATES: usize = 4;
const POS_MASK: usize = POS_STATES - 1;
const LITERAL_CONTEXT_BITS: u32 = 3;
const LITERAL_CONTEXTS: usize = 1 << LITERAL_CONTEXT_BITS;
const LEN_LOW_BITS: u32 = 3;
const LEN_MID_BITS: u32 = 3;
const LEN_HIGH_BITS: u32 = 8;
const MIN_MATCH: usize = 2;
const MAX_MATCH: usize = 273;
const DIS_SLOT_BITS: u32 = 6;
const START_DIS_MODEL: u32 = 4;
const END_DIS_MODEL: u32 = 14;
const MODELED_DISTANCES: usize = 128;
const ALIGN_BITS: u32 = 4;
const ALIGN_SIZE: usize = 1 << ALIGN_BITS;
const MARKER: u32 = 0xffff_ffff;

/// Compress `data` as one lzip member with the default 1 MiB dictionary.
pub fn encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(20); // 1 << 20 bytes
    let mut coder = RangeEncoder::new();
    let mut probs = Probs::new();
    let mut position = 0usize;
    for &byte in data {
        let state = 0usize; // literal-only: the state never leaves a char state
        let pos_state = position & POS_MASK;
        coder.encode_bit(&mut probs.is_match[state][pos_state], 0);
        let previous = if position == 0 { 0 } else { data[position - 1] };
        let context = usize::from(previous) >> (8 - LITERAL_CONTEXT_BITS);
        encode_literal(&mut coder, &mut probs.literal[context], byte);
        position += 1;
    }
    let state = 0usize;
    let pos_state = position & POS_MASK;
    coder.encode_bit(&mut probs.is_match[state][pos_state], 1);
    coder.encode_bit(&mut probs.is_rep[state], 0);
    encode_len(&mut coder, &mut probs.match_len, pos_state, 0);
    encode_tree(&mut coder, &mut probs.dis_slot[0], DIS_SLOT_BITS, 63);
    coder.encode_direct(0x03ff_ffff, 26);
    encode_reverse_tree(&mut coder, &mut probs.align, ALIGN_BITS, 0xf);
    out.extend_from_slice(&coder.finish());
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u64).to_le_bytes());
    out.extend_from_slice(&(out.len() as u64 + 8).to_le_bytes());
    out
}

/// Decompress every member of `data`.
pub fn decode(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at < data.len() {
        let (plain, used) = decode_member(&data[at..])?;
        out.extend_from_slice(&plain);
        at += used;
    }
    Ok(out)
}

/// Decode one member: its plaintext and its whole length.
pub fn decode_member(data: &[u8]) -> Result<(Vec<u8>, usize), String> {
    if data.len() < 6 || &data[..4] != MAGIC {
        return Err("lzip: bad magic".into());
    }
    if data[4] != VERSION {
        return Err(format!("lzip: unsupported version {}", data[4]));
    }
    let dict_byte = data[5];
    let mut dict_size = 1usize << (dict_byte & 0x1f);
    if dict_byte & 0xe0 != 0 {
        dict_size -= (dict_size / 16) * usize::from((dict_byte >> 5) & 7);
    }
    let mut decoder = RangeDecoder::new(&data[6..]);
    let mut probs = Probs::new();
    let mut out = Vec::new();
    let mut state = 0usize;
    let mut reps = [0usize; 4];
    loop {
        let pos_state = out.len() & POS_MASK;
        if decoder.decode_bit(&mut probs.is_match[state][pos_state])? == 0 {
            let prev = out.last().copied().unwrap_or(0);
            let context = usize::from(prev) >> (8 - LITERAL_CONTEXT_BITS);
            let byte = if state < 7 {
                decode_literal(&mut decoder, &mut probs.literal[context])?
            } else {
                decode_matched(&mut decoder, &mut probs.literal[context], peek(&out, reps[0])?)?
            };
            out.push(byte);
            state -= if state < 4 {
                state
            } else if state < 10 {
                3
            } else {
                6
            };
            continue;
        }
        if decoder.decode_bit(&mut probs.is_rep[state])? != 0 {
            if decoder.decode_bit(&mut probs.rep0[state])? == 0 {
                if decoder.decode_bit(&mut probs.len[state][pos_state])? == 0 {
                    state = set_short_rep(state);
                    out.push(peek(&out, reps[0])?);
                    continue;
                }
            } else {
                let distance = if decoder.decode_bit(&mut probs.rep1[state])? == 0 {
                    reps[1]
                } else {
                    if decoder.decode_bit(&mut probs.rep2[state])? == 0 {
                        reps[2]
                    } else {
                        let distance = reps[3];
                        reps[3] = reps[2];
                        distance
                    }
                };
                if distance != reps[1] {
                    reps[2] = reps[1];
                }
                reps[1] = reps[0];
                reps[0] = distance;
            }
            state = set_rep(state);
            let len = MIN_MATCH + decode_len(&mut decoder, &mut probs.rep_len, pos_state)?;
            if len > MAX_MATCH {
                return Err("lzip: match too long".into());
            }
            copy_match(&mut out, reps[0], len)?;
        } else {
            let len = MIN_MATCH + decode_len(&mut decoder, &mut probs.match_len, pos_state)?;
            if len > MAX_MATCH {
                return Err("lzip: match too long".into());
            }
            let len_state = (len - MIN_MATCH).min(3);
            let slot = decode_tree(&mut decoder, &mut probs.dis_slot[len_state], DIS_SLOT_BITS)? as u32;
            let distance = if slot < START_DIS_MODEL {
                slot as usize
            } else {
                let direct_bits = (slot >> 1) - 1;
                let mut distance = (2 | (slot & 1)) << direct_bits;
                if slot < END_DIS_MODEL {
                    let base = (distance - slot) as usize;
                    distance += decode_reverse_tree(
                        &mut decoder,
                        &mut probs.dis[base..],
                        direct_bits,
                    )? as u32;
                } else {
                    distance +=
                        decoder.decode_direct(direct_bits - ALIGN_BITS)? << ALIGN_BITS;
                    distance += decode_reverse_tree(&mut decoder, &mut probs.align, ALIGN_BITS)? as u32;
                    if distance == MARKER {
                        if len == MIN_MATCH {
                            return verify(data, out, decoder.consumed());
                        }
                        return Err(format!("lzip: unsupported marker {len}"));
                    }
                }
                distance as usize
            };
            reps[3] = reps[2];
            reps[2] = reps[1];
            reps[1] = reps[0];
            reps[0] = distance;
            if distance >= dict_size || distance >= out.len() {
                return Err("lzip: distance outside the data".into());
            }
            state = set_match(state);
            copy_match(&mut out, distance, len)?;
        }
    }
}

fn verify(data: &[u8], plain: Vec<u8>, stream_len: usize) -> Result<(Vec<u8>, usize), String> {
    let trailer_at = 6 + stream_len;
    if trailer_at + 20 > data.len() {
        return Err("lzip: truncated trailer".into());
    }
    let trailer = &data[trailer_at..trailer_at + 20];
    let want_crc = u32::from_le_bytes(trailer[0..4].try_into().unwrap());
    let want_size = u64::from_le_bytes(trailer[4..12].try_into().unwrap());
    let want_member = u64::from_le_bytes(trailer[12..20].try_into().unwrap());
    if crc32(&plain) != want_crc {
        return Err("lzip: CRC mismatch".into());
    }
    if plain.len() as u64 != want_size {
        return Err("lzip: data size mismatch".into());
    }
    if trailer_at as u64 + 20 != want_member {
        return Err("lzip: member size mismatch".into());
    }
    Ok((plain, trailer_at + 20))
}

fn set_match(state: usize) -> usize {
    if state < 7 { 7 } else { 10 }
}

fn set_rep(state: usize) -> usize {
    if state < 7 { 8 } else { 11 }
}

fn set_short_rep(state: usize) -> usize {
    if state < 7 { 9 } else { 11 }
}

fn peek(out: &[u8], distance: usize) -> Result<u8, String> {
    if distance >= out.len() {
        return Err("lzip: distance outside the data".into());
    }
    Ok(out[out.len() - 1 - distance])
}

fn copy_match(out: &mut Vec<u8>, distance: usize, len: usize) -> Result<(), String> {
    if distance >= out.len() {
        return Err("lzip: distance outside the data".into());
    }
    for _ in 0..len {
        let byte = out[out.len() - 1 - distance];
        out.push(byte);
    }
    Ok(())
}

struct Probs {
    is_match: [[u16; POS_STATES]; STATES],
    is_rep: [u16; STATES],
    rep0: [u16; STATES],
    rep1: [u16; STATES],
    rep2: [u16; STATES],
    len: [[u16; POS_STATES]; STATES],
    literal: [[u16; 0x300]; LITERAL_CONTEXTS],
    dis_slot: [[u16; 1 << DIS_SLOT_BITS]; 4],
    dis: [u16; MODELED_DISTANCES - END_DIS_MODEL as usize + 1],
    align: [u16; ALIGN_SIZE],
    match_len: LenProbs,
    rep_len: LenProbs,
}

impl Probs {
    fn new() -> Probs {
        Probs {
            is_match: [[PROB_INIT; POS_STATES]; STATES],
            is_rep: [PROB_INIT; STATES],
            rep0: [PROB_INIT; STATES],
            rep1: [PROB_INIT; STATES],
            rep2: [PROB_INIT; STATES],
            len: [[PROB_INIT; POS_STATES]; STATES],
            literal: [[PROB_INIT; 0x300]; LITERAL_CONTEXTS],
            dis_slot: [[PROB_INIT; 1 << DIS_SLOT_BITS]; 4],
            dis: [PROB_INIT; MODELED_DISTANCES - END_DIS_MODEL as usize + 1],
            align: [PROB_INIT; ALIGN_SIZE],
            match_len: LenProbs::new(),
            rep_len: LenProbs::new(),
        }
    }
}

struct LenProbs {
    choice: u16,
    choice2: u16,
    low: [[u16; 1 << LEN_LOW_BITS]; POS_STATES],
    mid: [[u16; 1 << LEN_MID_BITS]; POS_STATES],
    high: [u16; 1 << LEN_HIGH_BITS],
}

impl LenProbs {
    fn new() -> LenProbs {
        LenProbs {
            choice: PROB_INIT,
            choice2: PROB_INIT,
            low: [[PROB_INIT; 1 << LEN_LOW_BITS]; POS_STATES],
            mid: [[PROB_INIT; 1 << LEN_MID_BITS]; POS_STATES],
            high: [PROB_INIT; 1 << LEN_HIGH_BITS],
        }
    }
}

struct RangeDecoder<'a> {
    data: &'a [u8],
    at: usize,
    code: u32,
    range: u32,
}

impl<'a> RangeDecoder<'a> {
    fn new(data: &'a [u8]) -> RangeDecoder<'a> {
        let mut code = 0u32;
        for i in 0..5 {
            code = (code << 8) | u32::from(data.get(i).copied().unwrap_or(0xff));
        }
        RangeDecoder { data, at: 5.min(data.len()), code, range: 0xffff_ffff }
    }

    fn consumed(&self) -> usize {
        self.at
    }

    fn next(&mut self) -> u8 {
        let byte = self.data.get(self.at).copied().unwrap_or(0xff);
        self.at = (self.at + 1).min(self.data.len());
        byte
    }

    fn normalize(&mut self) {
        if self.range < TOP {
            self.range <<= 8;
            self.code = (self.code << 8) | u32::from(self.next());
        }
    }

    fn decode_bit(&mut self, prob: &mut u16) -> Result<u32, String> {
        let bound = (self.range >> 11) * u32::from(*prob);
        let bit = if self.code < bound {
            self.range = bound;
            *prob += (2048 - *prob) >> MOVE_BITS;
            0
        } else {
            self.range -= bound;
            self.code -= bound;
            *prob -= *prob >> MOVE_BITS;
            1
        };
        self.normalize();
        Ok(bit)
    }

    fn decode_direct(&mut self, bits: u32) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..bits {
            self.range >>= 1;
            let bit = if self.code >= self.range {
                self.code -= self.range;
                1
            } else {
                0
            };
            value = (value << 1) | bit;
            self.normalize();
        }
        Ok(value)
    }
}

fn decode_literal(decoder: &mut RangeDecoder<'_>, probs: &mut [u16]) -> Result<u8, String> {
    let mut symbol = 1usize;
    while symbol < 0x100 {
        let bit = decoder.decode_bit(&mut probs[symbol])? as usize;
        symbol = (symbol << 1) | bit;
    }
    Ok((symbol - 0x100) as u8)
}

fn decode_matched(
    decoder: &mut RangeDecoder<'_>,
    probs: &mut [u16],
    match_byte: u8,
) -> Result<u8, String> {
    let mut symbol = 1usize;
    let mut same = true;
    for i in 0..8 {
        let match_bit = usize::from((match_byte >> (7 - i)) & 1);
        if same {
            let index = 0x100 + (match_bit << 8) + symbol;
            let bit = decoder.decode_bit(&mut probs[index])? as usize;
            symbol = (symbol << 1) | bit;
            same = bit == match_bit;
        } else {
            let bit = decoder.decode_bit(&mut probs[symbol])? as usize;
            symbol = (symbol << 1) | bit;
        }
    }
    Ok((symbol - 0x100) as u8)
}

fn decode_tree(
    decoder: &mut RangeDecoder<'_>,
    probs: &mut [u16],
    bits: u32,
) -> Result<u32, String> {
    let mut symbol = 1usize;
    for _ in 0..bits {
        let bit = decoder.decode_bit(&mut probs[symbol])? as usize;
        symbol = (symbol << 1) | bit;
    }
    Ok((symbol - (1 << bits)) as u32)
}

fn decode_reverse_tree(
    decoder: &mut RangeDecoder<'_>,
    probs: &mut [u16],
    bits: u32,
) -> Result<u32, String> {
    let mut symbol = 1usize;
    let mut value = 0u32;
    for i in 0..bits {
        let bit = decoder.decode_bit(&mut probs[symbol])?;
        symbol = (symbol << 1) | bit as usize;
        value |= bit << i;
    }
    Ok(value)
}

fn decode_len(
    decoder: &mut RangeDecoder<'_>,
    probs: &mut LenProbs,
    pos_state: usize,
) -> Result<usize, String> {
    if decoder.decode_bit(&mut probs.choice)? == 0 {
        return Ok(decode_tree(decoder, &mut probs.low[pos_state], LEN_LOW_BITS)? as usize);
    }
    if decoder.decode_bit(&mut probs.choice2)? == 0 {
        return Ok((1 << LEN_LOW_BITS)
            + decode_tree(decoder, &mut probs.mid[pos_state], LEN_MID_BITS)? as usize);
    }
    Ok((1 << LEN_LOW_BITS)
        + (1 << LEN_MID_BITS)
        + decode_tree(decoder, &mut probs.high, LEN_HIGH_BITS)? as usize)
}

struct RangeEncoder {
    low: u64,
    range: u32,
    cache: u8,
    cache_size: u64,
    out: Vec<u8>,
}

impl RangeEncoder {
    fn new() -> RangeEncoder {
        RangeEncoder { low: 0, range: 0xffff_ffff, cache: 0, cache_size: 1, out: Vec::new() }
    }

    fn shift_low(&mut self) {
        if self.low < 0xff00_0000 || (self.low >> 32) != 0 {
            let carry = (self.low >> 32) as u8;
            let mut byte = self.cache;
            loop {
                self.out.push(byte.wrapping_add(carry));
                byte = 0xff;
                self.cache_size -= 1;
                if self.cache_size == 0 {
                    break;
                }
            }
            self.cache = ((self.low >> 24) & 0xff) as u8;
        }
        self.cache_size += 1;
        self.low = (self.low & 0x00ff_ffff) << 8;
    }

    fn encode_bit(&mut self, prob: &mut u16, bit: u32) {
        let bound = (self.range >> 11) * u32::from(*prob);
        if bit == 0 {
            self.range = bound;
            *prob += (2048 - *prob) >> MOVE_BITS;
        } else {
            self.low += u64::from(bound);
            self.range -= bound;
            *prob -= *prob >> MOVE_BITS;
        }
        while self.range < TOP {
            self.range <<= 8;
            self.shift_low();
        }
    }

    fn encode_direct(&mut self, value: u32, bits: u32) {
        for i in (0..bits).rev() {
            self.range >>= 1;
            if (value >> i) & 1 != 0 {
                self.low += u64::from(self.range);
            }
            while self.range < TOP {
                self.range <<= 8;
                self.shift_low();
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        for _ in 0..5 {
            self.shift_low();
        }
        self.out
    }
}

fn encode_literal(coder: &mut RangeEncoder, probs: &mut [u16], byte: u8) {
    let symbol = usize::from(byte) | 0x100;
    for i in (0..8).rev() {
        let bit = ((symbol >> i) & 1) as u32;
        coder.encode_bit(&mut probs[symbol >> (i + 1)], bit);
    }
}

fn encode_tree(coder: &mut RangeEncoder, probs: &mut [u16], bits: u32, value: u32) {
    let mut symbol = 1usize;
    for i in (0..bits).rev() {
        let bit = (value >> i) & 1;
        coder.encode_bit(&mut probs[symbol], bit);
        symbol = (symbol << 1) | bit as usize;
    }
}

fn encode_reverse_tree(coder: &mut RangeEncoder, probs: &mut [u16], bits: u32, value: u32) {
    let mut symbol = 1usize;
    for i in 0..bits {
        let bit = (value >> i) & 1;
        coder.encode_bit(&mut probs[symbol], bit);
        symbol = (symbol << 1) | bit as usize;
    }
}

fn encode_len(
    coder: &mut RangeEncoder,
    probs: &mut LenProbs,
    pos_state: usize,
    value: usize,
) {
    if value < (1 << LEN_LOW_BITS) {
        coder.encode_bit(&mut probs.choice, 0);
        encode_tree(coder, &mut probs.low[pos_state], LEN_LOW_BITS, value as u32);
    } else if value < (1 << (LEN_LOW_BITS + LEN_MID_BITS)) {
        coder.encode_bit(&mut probs.choice, 1);
        coder.encode_bit(&mut probs.choice2, 0);
        encode_tree(
            coder,
            &mut probs.mid[pos_state],
            LEN_MID_BITS,
            (value - (1 << LEN_LOW_BITS)) as u32,
        );
    } else {
        coder.encode_bit(&mut probs.choice, 1);
        coder.encode_bit(&mut probs.choice2, 1);
        encode_tree(
            coder,
            &mut probs.high,
            LEN_HIGH_BITS,
            (value - (1 << LEN_LOW_BITS) - (1 << LEN_MID_BITS)) as u32,
        );
    }
}
