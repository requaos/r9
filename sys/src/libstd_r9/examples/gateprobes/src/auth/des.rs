//! Plan 9 DES, 7-byte-stride overlapping `encrypt`/`decrypt`, `des56to64`,
//! and `passtokey` — pinned against Harvey's `sys/src/libsec/port/des.c`,
//! `sys/src/libc/port/crypt.c`, and `sys/src/libauthsrv/passtokey.c`.
//!
//! Plan 9's `p9sk1` ticket and authenticator encryption does NOT use
//! standard DES-ECB or DES-CBC.  `crypt.c` steps an 8-byte DES block
//! cipher across the buffer in **7-byte** overlapping strides, followed by
//! one trailing 8-byte block aligned to the end of the buffer when
//! `(len - 1) % 7 != 0`.  `decrypt` applies the exact reverse sequence.

#![forbid(unsafe_code)]
#![allow(clippy::needless_range_loop)]

/// Length of a Plan 9 compressed 56-bit DES key (`DESKEYLEN`).
pub const DES_KEY_LEN: usize = 7;

/// Length of an expanded 64-bit odd-parity DES key (`DESbsize`).
pub const DES_BLOCK_LEN: usize = 8;

/// Maximum user/password buffer size in `passtokey` (`ANAMELEN`).
const ANAMELEN: usize = 28;

// Initial Permutation (FIPS 46-3, 1-based bit positions MSB-first).
const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];

// Final Permutation (IP^-1, 1-based bit positions MSB-first).
const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30,
    37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];

// Expansion table E (32 -> 48 bits, 1-based).
const E: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18,
    19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];

// Permutation P (32 -> 32 bits, 1-based).
const P: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];

// Permuted Choice 1 (64 -> 56 bits, 1-based).
const PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60,
    52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29,
    21, 13, 5, 28, 20, 12, 4,
];

// Permuted Choice 2 (56 -> 48 bits, 1-based).
const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52,
    31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];

const SHIFTS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

// The eight FIPS 46-3 S-boxes (4 rows x 16 columns each).
const SBOX: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12,
        11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9,
        1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1,
        10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15,
        4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5,
        14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6,
        9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2,
        12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1,
        13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15,
        10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14,
        2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13,
        14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5,
        15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5,
        12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4,
        10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6,
        11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10,
        8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

/// Odd-parity byte for a 7-bit value `x` (`0..128`): `(x << 1) | odd_parity`.
#[inline]
fn odd_parity_byte(x: u8) -> u8 {
    let shifted = (x & 0x7f) << 1;
    let ones = shifted.count_ones();
    shifted | if ones.is_multiple_of(2) { 1 } else { 0 }
}

/// Convert a 7-byte Plan 9 DES key to an 8-byte odd-parity DES key
/// (`des56to64`, `sys/src/libsec/port/des.c:434-449`).
pub fn des56to64(k56: &[u8; DES_KEY_LEN]) -> [u8; DES_BLOCK_LEN] {
    let hi = u32::from_be_bytes([k56[0], k56[1], k56[2], k56[3]]);
    let lo = u32::from_be_bytes([k56[4], k56[5], k56[6], 0]);
    [
        odd_parity_byte(((hi >> 25) & 0x7f) as u8),
        odd_parity_byte(((hi >> 18) & 0x7f) as u8),
        odd_parity_byte(((hi >> 11) & 0x7f) as u8),
        odd_parity_byte(((hi >> 4) & 0x7f) as u8),
        odd_parity_byte((((hi << 3) | (lo >> 29)) & 0x7f) as u8),
        odd_parity_byte(((lo >> 22) & 0x7f) as u8),
        odd_parity_byte(((lo >> 15) & 0x7f) as u8),
        odd_parity_byte(((lo >> 8) & 0x7f) as u8),
    ]
}

/// Convert an 8-byte DES key back to a 7-byte Plan 9 key
/// (`des64to56`, `sys/src/libsec/port/des.c:455-471`).
pub fn des64to56(k64: &[u8; DES_BLOCK_LEN]) -> [u8; DES_KEY_LEN] {
    let hi = (((k64[0] & 0xfe) as u32) << 24)
        | (((k64[1] & 0xfe) as u32) << 17)
        | (((k64[2] & 0xfe) as u32) << 10)
        | (((k64[3] & 0xfe) as u32) << 3)
        | ((k64[4] as u32) >> 4);
    let lo = (((k64[4] & 0xfe) as u32) << 28)
        | (((k64[5] & 0xfe) as u32) << 21)
        | (((k64[6] & 0xfe) as u32) << 14)
        | (((k64[7] & 0xfe) as u32) << 7);
    [
        (hi >> 24) as u8,
        (hi >> 16) as u8,
        (hi >> 8) as u8,
        hi as u8,
        (lo >> 24) as u8,
        (lo >> 16) as u8,
        (lo >> 8) as u8,
    ]
}

/// Expanded 16-round DES key schedule (48-bit round subkeys in the low 48 bits).
#[derive(Clone, Copy)]
pub struct DesSchedule {
    subkeys: [u64; 16],
}

impl DesSchedule {
    /// Build a DES key schedule from a 7-byte Plan 9 key (`key_setup`).
    pub fn from_key7(key: &[u8; DES_KEY_LEN]) -> Self {
        Self::from_key8(&des56to64(key))
    }

    /// Build a DES key schedule from an 8-byte DES key (`des_key_setup`).
    pub fn from_key8(key: &[u8; DES_BLOCK_LEN]) -> Self {
        let k64 = u64::from_be_bytes(*key);
        let k56 = permute(k64, 64, &PC1);
        let mut c = ((k56 >> 28) & 0x0fff_ffff) as u32;
        let mut d = (k56 & 0x0fff_ffff) as u32;
        let mut subkeys = [0u64; 16];
        for (round, &shift) in SHIFTS.iter().enumerate() {
            c = ((c << shift) | (c >> (28 - shift))) & 0x0fff_ffff;
            d = ((d << shift) | (d >> (28 - shift))) & 0x0fff_ffff;
            let cd = ((c as u64) << 28) | (d as u64);
            subkeys[round] = permute(cd, 56, &PC2);
        }
        Self { subkeys }
    }

    /// Encrypt or decrypt one 8-byte block in place (`block_cipher`).
    pub fn block_cipher(&self, block: &mut [u8; DES_BLOCK_LEN], decrypting: bool) {
        let input = u64::from_be_bytes(*block);
        let permuted = permute(input, 64, &IP);
        let mut l = (permuted >> 32) as u32;
        let mut r = permuted as u32;
        for i in 0..16 {
            let k = if decrypting { self.subkeys[15 - i] } else { self.subkeys[i] };
            let next_r = l ^ feistel(r, k);
            l = r;
            r = next_r;
        }
        let pre = ((r as u64) << 32) | (l as u64);
        let out = permute(pre, 64, &FP);
        *block = out.to_be_bytes();
    }
}

#[inline]
fn permute(val: u64, in_bits: u32, table: &[u8]) -> u64 {
    let mut out = 0u64;
    for &pos in table {
        let bit = (val >> (in_bits - pos as u32)) & 1;
        out = (out << 1) | bit;
    }
    out
}

#[inline]
fn feistel(r: u32, subkey: u64) -> u32 {
    let expanded = permute(r as u64, 32, &E) ^ subkey;
    let mut s_out = 0u32;
    for box_idx in 0..8 {
        let six = ((expanded >> (42 - 6 * box_idx)) & 0x3f) as usize;
        let row = ((six & 0x20) >> 4) | (six & 0x01);
        let col = (six >> 1) & 0x0f;
        let nibble = SBOX[box_idx][row * 16 + col] as u32;
        s_out = (s_out << 4) | nibble;
    }
    permute(s_out as u64, 32, &P) as u32
}

/// Plan 9's 7-byte-stride overlapping DES encryption (`crypt.c:20-40`).
/// Returns `false` if `buf.len() < 8`.
pub fn encrypt(key: &[u8; DES_KEY_LEN], buf: &mut [u8]) -> bool {
    let len = buf.len();
    if len < DES_BLOCK_LEN {
        return false;
    }
    let sched = DesSchedule::from_key7(key);
    let m = len - 1;
    let r = m % 7;
    let steps = m / 7;
    let mut off = 0;
    for _ in 0..steps {
        let mut blk = [0u8; 8];
        blk.copy_from_slice(&buf[off..off + 8]);
        sched.block_cipher(&mut blk, false);
        buf[off..off + 8].copy_from_slice(&blk);
        off += 7;
    }
    if r != 0 {
        let tail = off - 7 + r;
        let mut blk = [0u8; 8];
        blk.copy_from_slice(&buf[tail..tail + 8]);
        sched.block_cipher(&mut blk, false);
        buf[tail..tail + 8].copy_from_slice(&blk);
    }
    true
}

/// Plan 9's 7-byte-stride overlapping DES decryption (`crypt.c:47-68`).
/// Returns `false` if `buf.len() < 8`.
pub fn decrypt(key: &[u8; DES_KEY_LEN], buf: &mut [u8]) -> bool {
    let len = buf.len();
    if len < DES_BLOCK_LEN {
        return false;
    }
    let sched = DesSchedule::from_key7(key);
    let m = len - 1;
    let r = m % 7;
    let steps = m / 7;
    let mut off = steps * 7;
    if r != 0 {
        let tail = off - 7 + r;
        let mut blk = [0u8; 8];
        blk.copy_from_slice(&buf[tail..tail + 8]);
        sched.block_cipher(&mut blk, true);
        buf[tail..tail + 8].copy_from_slice(&blk);
    }
    for _ in 0..steps {
        off -= 7;
        let mut blk = [0u8; 8];
        blk.copy_from_slice(&buf[off..off + 8]);
        sched.block_cipher(&mut blk, true);
        buf[off..off + 8].copy_from_slice(&blk);
    }
    true
}

/// Derive a 7-byte Plan 9 DES key from a password string
/// (`libauthsrv/passtokey.c:6-32`).
///
/// Stops at the first NUL byte if any (matching C `strlen`), caps at
/// `ANAMELEN - 1` (27) bytes, space-pads the first 8 bytes before copying
/// and NUL-terminating, then folds overlapping 8-byte blocks through DES.
pub fn passtokey(password: &[u8]) -> [u8; DES_KEY_LEN] {
    let nul_pos = password.iter().position(|&b| b == 0).unwrap_or(password.len());
    let mut n = nul_pos.min(ANAMELEN - 1);
    let mut buf = [0u8; ANAMELEN];
    buf[..8].fill(b' ');
    buf[..n].copy_from_slice(&password[..n]);
    buf[n] = 0;

    let mut key = [0u8; DES_KEY_LEN];
    let mut t = 0usize;
    loop {
        for i in 0..DES_KEY_LEN {
            key[i] = (buf[t + i] >> i).wrapping_add(buf[t + i + 1].wrapping_shl(7 - i as u32));
        }
        if n <= 8 {
            return key;
        }
        n -= 8;
        t += 8;
        if n < 8 {
            t -= 8 - n;
            n = 8;
        }
        encrypt(&key, &mut buf[t..t + 8]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_passtokey_and_des56to64_match_donor() {
        assert_eq!(passtokey(b"glenda"), [0x67, 0x76, 0xd9, 0x4d, 0x0e, 0x03, 0x40]);
        let k56 = [1, 2, 3, 4, 5, 6, 7];
        let k64 = des56to64(&k56);
        assert_eq!(k64, [0x01, 0x80, 0x80, 0x61, 0x40, 0x29, 0x19, 0x0e]);
        assert_eq!(des64to56(&k64), k56);
        for b in k64 {
            assert_eq!(b.count_ones() % 2, 1, "odd parity on {b:#04x}");
        }
    }

    #[test]
    fn seven_byte_stride_round_trips_and_matches_donor() {
        let key = [1, 2, 3, 4, 5, 6, 7];
        let mut msg = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        assert!(encrypt(&key, &mut msg));
        assert_eq!(
            msg,
            [0x24, 0x60, 0x7e, 0x3d, 0xcc, 0xce, 0xe5, 0x0c, 0x5a, 0xb2, 0x06, 0x6e, 0x31]
        );
        assert!(decrypt(&key, &mut msg));
        assert_eq!(msg, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);
        let mut short = [1, 2, 3, 4, 5, 6, 7];
        assert!(!encrypt(&key, &mut short));
        assert!(!decrypt(&key, &mut short));
    }

    #[test]
    fn passtokey_handles_empty_short_exact_and_long_passwords() {
        // Space-padding differentiates "" from "\x00"-free 8 spaces.
        assert_ne!(passtokey(b""), passtokey(b"        "));
        // Passwords over 27 bytes truncate at 27.
        assert_eq!(passtokey(&[b'a'; 27]), passtokey(&[b'a'; 40]));
        // Different trailing chars past 8 bytes change the folded key.
        assert_ne!(passtokey(b"12345678a"), passtokey(b"12345678b"));
    }
}
