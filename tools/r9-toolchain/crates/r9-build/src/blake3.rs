//! Small, safe-Rust BLAKE3 implementation (default hash mode) for build
//! fingerprints.  Targets the 32-byte default output only.

const IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];

const MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

const BLOCK_LEN: usize = 64;
const CHUNK_LEN: usize = 1024;

const CHUNK_START: u32 = 1 << 0;
const CHUNK_END: u32 = 1 << 1;
const PARENT: u32 = 1 << 2;
const ROOT: u32 = 1 << 3;

fn g(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(mx);
    state[d] = (state[d] ^ state[a]).rotate_right(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(12);
    state[a] = state[a].wrapping_add(state[b]).wrapping_add(my);
    state[d] = (state[d] ^ state[a]).rotate_right(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] = (state[b] ^ state[c]).rotate_right(7);
}

fn round(state: &mut [u32; 16], m: &[u32; 16]) {
    g(state, 0, 4, 8, 12, m[0], m[1]);
    g(state, 1, 5, 9, 13, m[2], m[3]);
    g(state, 2, 6, 10, 14, m[4], m[5]);
    g(state, 3, 7, 11, 15, m[6], m[7]);
    g(state, 0, 5, 10, 15, m[8], m[9]);
    g(state, 1, 6, 11, 12, m[10], m[11]);
    g(state, 2, 7, 8, 13, m[12], m[13]);
    g(state, 3, 4, 9, 14, m[14], m[15]);
}

fn permute(m: &mut [u32; 16]) {
    let mut permuted = [0u32; 16];
    for i in 0..16 {
        permuted[i] = m[MSG_PERMUTATION[i]];
    }
    *m = permuted;
}

fn compress(
    cv: &[u32; 8],
    block_words: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut state = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        IV[0],
        IV[1],
        IV[2],
        IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut block = *block_words;
    for _ in 0..7 {
        round(&mut state, &block);
        permute(&mut block);
    }
    let mut out = [0u32; 16];
    for i in 0..8 {
        out[i] = state[i] ^ state[i + 8];
        out[i + 8] = state[i + 8] ^ cv[i];
    }
    out
}

fn words_from_le_bytes(bytes: &[u8; BLOCK_LEN]) -> [u32; 16] {
    let mut words = [0u32; 16];
    for (i, word) in words.iter_mut().enumerate() {
        let at = i * 4;
        *word = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    }
    words
}

fn words_to_le_bytes(words: &[u32; 16]) -> [u8; BLOCK_LEN] {
    let mut out = [0u8; BLOCK_LEN];
    for (i, word) in words.iter().enumerate() {
        let at = i * 4;
        out[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn parent_cv(left: &[u32; 8], right: &[u32; 8]) -> [u32; 8] {
    let mut block = [0u32; 16];
    block[..8].copy_from_slice(left);
    block[8..].copy_from_slice(right);
    let words = compress(&IV, &block, 0, BLOCK_LEN as u32, PARENT);
    let mut cv = [0u32; 8];
    cv.copy_from_slice(&words[..8]);
    cv
}

#[derive(Clone)]
struct Output {
    input_cv: [u32; 8],
    block_words: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl Output {
    fn chaining_value(&self) -> [u32; 8] {
        let words =
            compress(&self.input_cv, &self.block_words, self.counter, self.block_len, self.flags);
        let mut cv = [0u32; 8];
        cv.copy_from_slice(&words[..8]);
        cv
    }

    fn root_output_bytes(&self, out: &mut [u8]) {
        let mut block_counter = 0u64;
        let mut offset = 0usize;
        while offset < out.len() {
            let words = compress(
                &self.input_cv,
                &self.block_words,
                block_counter,
                self.block_len,
                self.flags | ROOT,
            );
            let bytes = words_to_le_bytes(&words);
            let take = (out.len() - offset).min(BLOCK_LEN);
            out[offset..offset + take].copy_from_slice(&bytes[..take]);
            offset += take;
            block_counter += 1;
        }
    }
}

fn parent_output(left: &[u32; 8], right: &[u32; 8]) -> Output {
    let mut block_words = [0u32; 16];
    block_words[..8].copy_from_slice(left);
    block_words[8..].copy_from_slice(right);
    Output { input_cv: IV, block_words, counter: 0, block_len: BLOCK_LEN as u32, flags: PARENT }
}

#[derive(Clone)]
struct ChunkState {
    cv: [u32; 8],
    chunk_counter: u64,
    buf: [u8; BLOCK_LEN],
    buf_len: u8,
    blocks_compressed: u8,
}

impl ChunkState {
    fn new(chunk_counter: u64) -> Self {
        ChunkState {
            cv: IV,
            chunk_counter,
            buf: [0u8; BLOCK_LEN],
            buf_len: 0,
            blocks_compressed: 0,
        }
    }

    fn len(&self) -> usize {
        self.blocks_compressed as usize * BLOCK_LEN + self.buf_len as usize
    }

    fn start_flag(&self) -> u32 {
        if self.blocks_compressed == 0 { CHUNK_START } else { 0 }
    }

    fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.buf_len as usize == BLOCK_LEN {
                let words = words_from_le_bytes(&self.buf);
                let flags = self.start_flag();
                let out = compress(&self.cv, &words, self.chunk_counter, BLOCK_LEN as u32, flags);
                self.cv.copy_from_slice(&out[..8]);
                self.blocks_compressed = self.blocks_compressed.wrapping_add(1);
                self.buf = [0u8; BLOCK_LEN];
                self.buf_len = 0;
            }
            let want = BLOCK_LEN - self.buf_len as usize;
            let take = want.min(input.len());
            let start = self.buf_len as usize;
            self.buf[start..start + take].copy_from_slice(&input[..take]);
            self.buf_len += take as u8;
            input = &input[take..];
        }
    }

    fn output(&self) -> Output {
        Output {
            input_cv: self.cv,
            block_words: words_from_le_bytes(&self.buf),
            counter: self.chunk_counter,
            block_len: self.buf_len as u32,
            flags: self.start_flag() | CHUNK_END,
        }
    }
}

/// Incremental BLAKE3 hasher (default 32-byte output).
#[derive(Clone)]
pub struct Hasher {
    chunk_state: ChunkState,
    cv_stack: Vec<[u32; 8]>,
    chunk_counter: u64,
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Hasher {
    pub fn new() -> Self {
        Hasher { chunk_state: ChunkState::new(0), cv_stack: Vec::new(), chunk_counter: 0 }
    }

    pub fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.chunk_state.len() == CHUNK_LEN {
                let chunk_cv = self.chunk_state.output().chaining_value();
                self.chunk_counter += 1;
                let total_chunks = self.chunk_counter;
                self.push_cv(chunk_cv, total_chunks);
                self.chunk_state = ChunkState::new(self.chunk_counter);
            }
            let want = CHUNK_LEN - self.chunk_state.len();
            let take = want.min(input.len());
            self.chunk_state.update(&input[..take]);
            input = &input[take..];
        }
    }

    fn push_cv(&mut self, mut cv: [u32; 8], mut total_chunks: u64) {
        while total_chunks & 1 == 0 {
            let left = self.cv_stack.pop().expect("BLAKE3 cv stack underflow");
            cv = parent_cv(&left, &cv);
            total_chunks >>= 1;
        }
        self.cv_stack.push(cv);
    }

    pub fn finalize(&self) -> [u8; 32] {
        let mut output = self.chunk_state.output();
        let mut remaining = self.cv_stack.len();
        while remaining > 0 {
            remaining -= 1;
            let left = self.cv_stack[remaining];
            output = parent_output(&left, &output.chaining_value());
        }
        let mut out = [0u8; 32];
        output.root_output_bytes(&mut out);
        out
    }

    pub fn finalize_hex(&self) -> String {
        to_hex(&self.finalize())
    }
}

pub fn hash(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Hasher::new();
    hasher.update(bytes);
    hasher.finalize()
}

pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        assert_eq!(
            to_hex(&hash(b"")),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        assert_eq!(
            to_hex(&hash(b"abc")),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        // Reference b3sum 1.8.7 vectors across chunk boundaries.
        let vectors: &[(usize, &str)] = &[
            (0, "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"),
            (1, "2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213"),
            (64, "4d006976636a8696d909a630a4081aad4d7c50f81afdee04020bf05086ab6a55"),
            (65, "a6f791da7707e3a05a7742248eefe43f9ad4626fc21b63675367c3d1d69ec91c"),
            (1024, "d6fd9de5bccf223f523b316c9cd1cf9a9d87ea42473d68e011dad13f09bf8917"),
            (1025, "d2beb49d87e59db174cb3ff1440f1899422968df670d060fd7ce759e8cc160e7"),
            (2048, "be2a8de3dcf46c94ce85cdc8e07ac308f4d8a95490d956c38d780fd610db0813"),
            (2049, "b982335435308f3f5f5f51f5d45ecae6194641975e7b0bcaa1facd48ebabb28e"),
            (3072, "aae9f164c4ba4a3f9bae88f07bc4df6042b4d7d08e079aa01bba465a7872d1a5"),
            (4096, "b6fb73fc46938c981e2b0b4b1ef282adcfc89854d01bfe3972fdc4785b41b2c7"),
            (5000, "b3fabb88259a9ec91cf4512e0feb747f05ed18effc8e1ad75feed0b6b5a9ec7f"),
        ];
        for (len, expected) in vectors {
            assert_eq!(to_hex(&hash(&vec![0u8; *len])), *expected, "zeros len {len}");
        }
    }

    #[test]
    fn incremental_matches_one_shot() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i * 37 % 251) as u8).collect();
        let expected = hash(&data);
        assert_eq!(
            to_hex(&expected),
            "836ab56c0e65c1c5c0027ddbeac2d44858a13394dafb518b07bc02fcbcc66040"
        );
        for step in [1usize, 7, 63, 64, 65, 127, 1023, 1024, 1025] {
            let mut hasher = Hasher::new();
            for chunk in data.chunks(step) {
                hasher.update(chunk);
            }
            assert_eq!(hasher.finalize(), expected, "step {step}");
        }
    }

    #[test]
    fn empty_incremental_and_chunk_boundaries_are_distinct() {
        let mut empty = Hasher::new();
        empty.update(b"");
        assert_eq!(empty.finalize_hex(), to_hex(&hash(b"")));
        let mut a = Hasher::new();
        a.update(&vec![0u8; 1024]);
        let mut b = Hasher::new();
        b.update(&vec![0u8; 1025]);
        assert_ne!(a.finalize(), b.finalize());
        assert_eq!(a.finalize(), hash(&vec![0u8; 1024]));
    }
}
