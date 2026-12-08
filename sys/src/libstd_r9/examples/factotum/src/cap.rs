//! Capabilities: SHA-1 (RFC 3174), HMAC-SHA1 (RFC 2104), Base64 (`enc64` /
//! `dec64`, `sys/src/libc/port/u64.c`), and `mkcap` (`factotum/util.c:592`).
//!
//! Matches r9's kernel capability device (`port/src/devcap.rs` and
//! `port/src/hmacsha1.rs`): `mkcap(from, to)` builds `"<from>@<to>"`,
//! Base64-encodes 20 random bytes as `key`, computes
//! `hash = hmac_sha1(data = "<from>@<to>", key = key)` (20 raw bytes for
//! `#¤/caphash`), and returns `"<from>@<to>@<key>"` in `AuthInfo.cap`.

/// Length of a SHA-1 / HMAC-SHA1 digest (`SHA1dlen`).
pub const SHA1_LEN: usize = 20;

const BLOCK: usize = 64;
const K: [u32; 4] = [0x5A82_7999, 0x6ED9_EBA1, 0x8F1B_BCDC, 0xCA62_C1D6];
const B64_ENC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn sha1_block(state: &mut [u32; 5], block: &[u8; BLOCK]) {
    let mut w = [0u32; 80];
    for (i, chunk) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (i, &wi) in w.iter().enumerate() {
        let (f, k) = match i / 20 {
            0 => ((b & c) | (!b & d), K[0]),
            1 => (b ^ c ^ d, K[1]),
            2 => ((b & c) | (b & d) | (c & d), K[2]),
            _ => (b ^ c ^ d, K[3]),
        };
        let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(wi);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
}

struct Sha1 {
    state: [u32; 5],
    buf: [u8; BLOCK],
    blen: usize,
    total_len: u64,
}

impl Sha1 {
    fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0],
            buf: [0u8; BLOCK],
            blen: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.blen > 0 {
            let take = (BLOCK - self.blen).min(data.len());
            self.buf[self.blen..self.blen + take].copy_from_slice(&data[..take]);
            self.blen += take;
            data = &data[take..];
            if self.blen == BLOCK {
                let block = self.buf;
                sha1_block(&mut self.state, &block);
                self.blen = 0;
            }
        }
        while data.len() >= BLOCK {
            let mut block = [0u8; BLOCK];
            block.copy_from_slice(&data[..BLOCK]);
            sha1_block(&mut self.state, &block);
            data = &data[BLOCK..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.blen = data.len();
        }
    }

    fn finalize(mut self) -> [u8; SHA1_LEN] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.blen] = 0x80;
        self.blen += 1;
        if self.blen > BLOCK - 8 {
            self.buf[self.blen..BLOCK].fill(0);
            let block = self.buf;
            sha1_block(&mut self.state, &block);
            self.blen = 0;
        }
        self.buf[self.blen..BLOCK - 8].fill(0);
        self.buf[BLOCK - 8..BLOCK].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        sha1_block(&mut self.state, &block);

        let mut out = [0u8; SHA1_LEN];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

/// SHA-1 digest of `data` (RFC 3174).
pub fn sha1(data: &[u8]) -> [u8; SHA1_LEN] {
    let mut h = Sha1::new();
    h.update(data);
    h.finalize()
}

/// HMAC-SHA1(data, key) (RFC 2104), matching Harvey's
/// `hmac_sha1(data, dlen, key, klen, digest, nil)` and r9's `port/src/hmacsha1.rs`.
pub fn hmac_sha1(data: &[u8], key: &[u8]) -> [u8; SHA1_LEN] {
    let mut kpad = [0u8; BLOCK];
    if key.len() > BLOCK {
        let hashed = sha1(key);
        kpad[..SHA1_LEN].copy_from_slice(&hashed);
    } else {
        kpad[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0u8; BLOCK];
    let mut opad = [0u8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] = kpad[i] ^ 0x36;
        opad[i] = kpad[i] ^ 0x5c;
    }

    let mut inner = Sha1::new();
    inner.update(&ipad);
    inner.update(data);
    let inner_digest = inner.finalize();

    let mut outer = Sha1::new();
    outer.update(&opad);
    outer.update(&inner_digest);
    outer.finalize()
}

/// Standard Base64 encoding matching Harvey's `enc64` (`libc/port/u64.c:84`).
pub fn enc64(input: &[u8]) -> String {
    let mut out = Vec::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);
    for c in &mut chunks {
        let b24 = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        out.push(B64_ENC[((b24 >> 18) & 0x3f) as usize]);
        out.push(B64_ENC[((b24 >> 12) & 0x3f) as usize]);
        out.push(B64_ENC[((b24 >> 6) & 0x3f) as usize]);
        out.push(B64_ENC[(b24 & 0x3f) as usize]);
    }
    match chunks.remainder() {
        [a, b] => {
            let b24 = ((*a as u32) << 16) | ((*b as u32) << 8);
            out.push(B64_ENC[((b24 >> 18) & 0x3f) as usize]);
            out.push(B64_ENC[((b24 >> 12) & 0x3f) as usize]);
            out.push(B64_ENC[((b24 >> 6) & 0x3f) as usize]);
            out.push(b'=');
        }
        [a] => {
            let b24 = (*a as u32) << 16;
            out.push(B64_ENC[((b24 >> 18) & 0x3f) as usize]);
            out.push(B64_ENC[((b24 >> 12) & 0x3f) as usize]);
            out.push(b'=');
            out.push(b'=');
        }
        _ => {}
    }
    String::from_utf8(out).expect("base64 is ASCII")
}

/// Build a kernel capability string `"<from>@<to>@<b64(rand20)>"` and its
/// 20-byte HMAC-SHA1 hash for `#¤/caphash` (`factotum/util.c:592-624`).
pub fn mkcap_with_random(from: &str, to: &str, rand20: &[u8; 20]) -> (String, [u8; SHA1_LEN]) {
    let from_to = format!("{from}@{to}");
    let key = enc64(rand20);
    let hash = hmac_sha1(from_to.as_bytes(), key.as_bytes());
    let cap = format!("{from_to}@{key}");
    (cap, hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_and_hmac_match_rfc_vectors() {
        // FIPS 180-4 "abc"
        assert_eq!(
            sha1(b"abc"),
            [
                0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e, 0x25, 0x71, 0x78, 0x50,
                0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d,
            ]
        );
        // RFC 2202 case 2
        assert_eq!(
            hmac_sha1(b"what do ya want for nothing?", b"Jefe"),
            [
                0xef, 0xfc, 0xdf, 0x6a, 0xe5, 0xeb, 0x2f, 0xa2, 0xd2, 0x74, 0x16, 0xd5, 0xf1, 0x84,
                0xdf, 0x9c, 0x25, 0x9a, 0x7c, 0x79,
            ]
        );
        // Donor oracle vector: hmac_sha1("abc", "key")
        assert_eq!(
            hmac_sha1(b"abc", b"key"),
            [
                0x4f, 0xd0, 0xb2, 0x15, 0x27, 0x6e, 0xf1, 0x2f, 0x2b, 0x3e, 0x4c, 0x8e, 0xca, 0xc2,
                0x81, 0x14, 0x98, 0xb6, 0x56, 0xfc,
            ]
        );
    }

    #[test]
    fn enc64_and_mkcap_match_devcap_contract() {
        assert_eq!(enc64(&[0, 1, 2, 3]), "AAECAw==");
        assert_eq!(enc64(&[]), "");
        let (cap, hash) = mkcap_with_random("glenda", "norbert", &[0x42; 20]);
        let (from_to, key) = cap.rsplit_once('@').unwrap();
        assert_eq!(from_to, "glenda@norbert");
        assert_eq!(key.len(), 28);
        assert_eq!(hash, hmac_sha1(from_to.as_bytes(), key.as_bytes()));
        assert_ne!(hash, hmac_sha1(key.as_bytes(), from_to.as_bytes()));
    }
}
