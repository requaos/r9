//! Safe 4 KiB LZ4 raw block codec (`MEM-21`, plan 17-02 task 4).
//!
//! Operates strictly on 4,096-byte pages (`LZ4_PAGE_SIZE`). Because every
//! input offset fits in `u16` (`0..4096`), the hash table is `[u16; 4096]`
//! (8 KiB) instead of the standard 16 KiB `u32` table. Every slice access is
//! bounds-checked, and every malformed or truncated block returns
//! `Err(Lz4DecodeError)` without panicking.
//!
//! Wire format: standard LZ4 raw block format (no frame header or checksum;
//! checksum framing lives in `port/src/swap.rs`, D-12).
//!
//! Safety: mounted under `#[forbid(unsafe_code)]` in `ds/src/lib.rs`.

/// Exact uncompressed page size accepted by [`compress_4k`] and reconstructed
/// by [`decompress_4k`].
pub const LZ4_PAGE_SIZE: usize = 4096;

/// Log2 of the hash table length (`4096` `u16` entries = 8 KiB).
pub const LZ4_HASH_LOG: usize = 12;

/// Number of entries in the caller-supplied hash table (`4096`).
pub const LZ4_HASH_ENTRIES: usize = 1 << LZ4_HASH_LOG;

const MIN_MATCH: usize = 4;
/// LZ4 block spec: the final 5 bytes of a block are unconditionally literals.
const LAST_LITERALS: usize = 5;
/// LZ4 block spec: no match search starts within the final 12 bytes.
const MFLIMIT: usize = 12;
const LZ4_PRIME: u32 = 2_654_435_761;

/// Failure returned by [`decompress_4k`] on a truncated, corrupted, or
/// size-mismatched LZ4 raw block.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Lz4DecodeError {
    /// Compressed stream ended before a token, extension byte, literal run, or
    /// 16-bit match offset completed.
    UnexpectedEof,
    /// Decoded literals or match would exceed [`LZ4_PAGE_SIZE`], or a length
    /// extension overflowed `usize`.
    OutputOverflow,
    /// Match offset was zero or reached before the start of the decoded output.
    InvalidOffset,
    /// Valid end-of-block reached, but reconstructed length was not
    /// [`LZ4_PAGE_SIZE`].
    SizeMismatch,
}

#[inline(always)]
fn read_u32_le(buf: &[u8], idx: usize) -> u32 {
    u32::from_le_bytes([buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]])
}

#[inline(always)]
fn hash4(val: u32) -> usize {
    ((val.wrapping_mul(LZ4_PRIME)) >> (32 - LZ4_HASH_LOG)) as usize
}

#[inline(always)]
fn write_len_ext(dst: &mut [u8], mut op: usize, mut rem: usize) -> Option<usize> {
    while rem >= 255 {
        *dst.get_mut(op)? = 255;
        op += 1;
        rem -= 255;
    }
    *dst.get_mut(op)? = rem as u8;
    Some(op + 1)
}

/// Compress a 4,096-byte page into `dst` in standard LZ4 raw block format.
///
/// Returns `Some(compressed_len)` if the compressed block fits in `dst`, or
/// `None` if it exceeds `dst.len()` (incompressible for the caller's budget,
/// e.g. 3,580 bytes inside a 3,584-byte zram slot with a 4-byte CRC32C).
///
/// The caller supplies the 8 KiB `dict` scratch buffer so compression performs
/// zero heap allocation.
pub fn compress_4k(
    src: &[u8; LZ4_PAGE_SIZE],
    dst: &mut [u8],
    dict: &mut [u16; LZ4_HASH_ENTRIES],
) -> Option<usize> {
    dict.fill(0);

    let mut ip: usize = 0;
    let mut anchor: usize = 0;
    let mut op: usize = 0;
    let ip_limit = LZ4_PAGE_SIZE - MFLIMIT;
    let match_limit = LZ4_PAGE_SIZE - LAST_LITERALS;

    // Seed byte 0 and begin scanning at byte 1 so `cand == 0` is a valid match
    // target whenever `src[0..4]` matches `src[ip..ip+4]`.
    dict[hash4(read_u32_le(src, 0))] = 0;
    ip += 1;

    while ip <= ip_limit {
        let mut step = 1usize;
        let mut search_match_nb = 1usize << 6;
        let mut match_pos: usize;

        // 1. Find a 4-byte match via step-accelerated skipping on
        //    incompressible runs.
        'find_match: loop {
            let h = hash4(read_u32_le(src, ip));
            let cand = dict[h] as usize;
            dict[h] = ip as u16;

            if cand < ip && read_u32_le(src, cand) == read_u32_le(src, ip) {
                match_pos = cand;
                break 'find_match;
            }

            ip += step;
            if ip > ip_limit {
                return emit_trailing_literals(src, anchor, dst, op);
            }
            search_match_nb += 1;
            step = search_match_nb >> 6;
        }

        // Extend match backward if preceding bytes also match.
        while ip > anchor && match_pos > 0 && src[ip - 1] == src[match_pos - 1] {
            ip -= 1;
            match_pos -= 1;
        }

        // 2. Encode literal length + match token.
        let lit_len = ip - anchor;
        let token_idx = op;
        op += 1;
        if op > dst.len() {
            return None;
        }

        let mut token = if lit_len >= 15 {
            op = write_len_ext(dst, op, lit_len - 15)?;
            0xF0u8
        } else {
            (lit_len as u8) << 4
        };

        // Copy literals.
        let lit_end = op.checked_add(lit_len)?;
        dst.get_mut(op..lit_end)?.copy_from_slice(&src[anchor..anchor + lit_len]);
        op = lit_end;

        // 3. Encode 16-bit little-endian match offset (`1..=4095`).
        let offset = (ip - match_pos) as u16;
        let off_bytes = offset.to_le_bytes();
        dst.get_mut(op..op + 2)?.copy_from_slice(&off_bytes);
        op += 2;

        // 4. Count forward match length beyond `MIN_MATCH`.
        ip += MIN_MATCH;
        let mut mp = match_pos + MIN_MATCH;
        let match_start = ip;
        while ip < match_limit && src[ip] == src[mp] {
            ip += 1;
            mp += 1;
        }
        let match_extra = ip - match_start;

        if match_extra >= 15 {
            token |= 0x0F;
            op = write_len_ext(dst, op, match_extra - 15)?;
        } else {
            token |= match_extra as u8;
        }
        dst[token_idx] = token;

        anchor = ip;
        if ip > ip_limit {
            break;
        }

        // Seed recent positions before resuming match search.
        dict[hash4(read_u32_le(src, ip - 2))] = (ip - 2) as u16;
        let h = hash4(read_u32_le(src, ip));
        dict[h] = ip as u16;
        ip += 1;
    }

    emit_trailing_literals(src, anchor, dst, op)
}

#[inline]
fn emit_trailing_literals(
    src: &[u8; LZ4_PAGE_SIZE],
    anchor: usize,
    dst: &mut [u8],
    mut op: usize,
) -> Option<usize> {
    let lit_len = LZ4_PAGE_SIZE - anchor;
    let token_idx = op;
    op += 1;
    if op > dst.len() {
        return None;
    }

    if lit_len >= 15 {
        dst[token_idx] = 0xF0;
        op = write_len_ext(dst, op, lit_len - 15)?;
    } else {
        dst[token_idx] = (lit_len as u8) << 4;
    }

    let lit_end = op.checked_add(lit_len)?;
    dst.get_mut(op..lit_end)?.copy_from_slice(&src[anchor..]);
    Some(lit_end)
}

/// Decompress an LZ4 raw block into `dst`, requiring exact 4,096-byte
/// reconstruction.
pub fn decompress_4k(src: &[u8], dst: &mut [u8; LZ4_PAGE_SIZE]) -> Result<(), Lz4DecodeError> {
    let mut ip = 0usize;
    let mut op = 0usize;

    while ip < src.len() {
        let token = src[ip];
        ip += 1;

        // 1. Decode literal length and copy literals.
        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                let s = *src.get(ip).ok_or(Lz4DecodeError::UnexpectedEof)? as usize;
                ip += 1;
                lit_len = lit_len.checked_add(s).ok_or(Lz4DecodeError::OutputOverflow)?;
                if s != 255 {
                    break;
                }
            }
        }

        let src_lit_end = ip.checked_add(lit_len).ok_or(Lz4DecodeError::UnexpectedEof)?;
        let dst_lit_end = op.checked_add(lit_len).ok_or(Lz4DecodeError::OutputOverflow)?;
        let lit_slice = src.get(ip..src_lit_end).ok_or(Lz4DecodeError::UnexpectedEof)?;
        dst.get_mut(op..dst_lit_end)
            .ok_or(Lz4DecodeError::OutputOverflow)?
            .copy_from_slice(lit_slice);
        ip = src_lit_end;
        op = dst_lit_end;

        // End of block occurs strictly right after the final literal run.
        if ip == src.len() {
            break;
        }

        // 2. Decode 16-bit little-endian match offset.
        let off_lo = *src.get(ip).ok_or(Lz4DecodeError::UnexpectedEof)? as usize;
        let off_hi = *src.get(ip + 1).ok_or(Lz4DecodeError::UnexpectedEof)? as usize;
        ip += 2;
        let offset = off_lo | (off_hi << 8);
        if offset == 0 || offset > op {
            return Err(Lz4DecodeError::InvalidOffset);
        }

        // 3. Decode match length.
        let mut match_len = ((token & 0x0F) as usize) + MIN_MATCH;
        if (token & 0x0F) == 15 {
            loop {
                let s = *src.get(ip).ok_or(Lz4DecodeError::UnexpectedEof)? as usize;
                ip += 1;
                match_len = match_len.checked_add(s).ok_or(Lz4DecodeError::OutputOverflow)?;
                if s != 255 {
                    break;
                }
            }
        }

        let match_end = op.checked_add(match_len).ok_or(Lz4DecodeError::OutputOverflow)?;
        if match_end > LZ4_PAGE_SIZE {
            return Err(Lz4DecodeError::OutputOverflow);
        }

        // Fast non-overlapping copy when `offset >= match_len`, else byte-wise
        // RLE overlap (e.g. offset 1 repeating one byte).
        let match_src = op - offset;
        if offset >= match_len {
            dst.copy_within(match_src..match_src + match_len, op);
        } else {
            for i in 0..match_len {
                dst[op + i] = dst[match_src + i];
            }
        }
        op = match_end;
    }

    if op == LZ4_PAGE_SIZE {
        Ok(())
    } else {
        Err(Lz4DecodeError::SizeMismatch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn miri_scaled(full: usize, under_miri: usize) -> usize {
        if cfg!(miri) {
            under_miri
        } else {
            full
        }
    }

    /// Deterministic SplitMix64 generator for reproducible test pages.
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
    }

    /// Independent reference LZ4 raw block decoder (per the official LZ4 block
    /// format specification) to verify wire compatibility of `compress_4k`.
    fn reference_lz4_block_decode(src: &[u8]) -> Result<Vec<u8>, &'static str> {
        let mut out = Vec::with_capacity(LZ4_PAGE_SIZE);
        let mut i = 0usize;
        while i < src.len() {
            let tok = src[i];
            i += 1;
            let mut lit = (tok >> 4) as usize;
            if lit == 15 {
                loop {
                    let b = *src.get(i).ok_or("eof in lit ext")? as usize;
                    i += 1;
                    lit += b;
                    if b != 255 {
                        break;
                    }
                }
            }
            if i + lit > src.len() {
                return Err("eof in literals");
            }
            out.extend_from_slice(&src[i..i + lit]);
            i += lit;
            if i == src.len() {
                break;
            }
            if i + 2 > src.len() {
                return Err("eof in offset");
            }
            let off = u16::from_le_bytes([src[i], src[i + 1]]) as usize;
            i += 2;
            if off == 0 || off > out.len() {
                return Err("bad offset");
            }
            let mut mlen = ((tok & 0x0F) as usize) + 4;
            if (tok & 0x0F) == 15 {
                loop {
                    let b = *src.get(i).ok_or("eof in match ext")? as usize;
                    i += 1;
                    mlen += b;
                    if b != 255 {
                        break;
                    }
                }
            }
            let start = out.len() - off;
            for j in 0..mlen {
                let b = out[start + j];
                out.push(b);
            }
        }
        Ok(out)
    }

    fn make_synthetic_page(index: usize, rng: &mut SplitMix64) -> [u8; LZ4_PAGE_SIZE] {
        let mut page = [0u8; LZ4_PAGE_SIZE];
        match index % 7 {
            // 0: all-zero page
            0 => {}
            // 1: constant fill
            1 => page.fill((rng.next() & 0xFF) as u8),
            // 2: long runs of varying bytes
            2 => {
                let mut pos = 0;
                while pos < LZ4_PAGE_SIZE {
                    let val = (rng.next() & 0xFF) as u8;
                    let run = ((rng.next() as usize) % 256 + 1).min(LZ4_PAGE_SIZE - pos);
                    page[pos..pos + run].fill(val);
                    pos += run;
                }
            }
            // 3: sparse struct-like page (mostly zeroes with small non-zero fields)
            3 => {
                for slot in (0..LZ4_PAGE_SIZE).step_by(64) {
                    if rng.next() & 3 == 0 {
                        let w = rng.next().to_le_bytes();
                        page[slot..slot + 8].copy_from_slice(&w);
                    }
                }
            }
            // 4: repeated ASCII text phrases
            4 => {
                let phrases: [&[u8]; 4] = [
                    b"plan9 r9 kernel anonymous swap page text ",
                    b"/srv/factotum /net/tcp/0/data #c/swap ",
                    b"0123456789abcdef0123456789abcdef ",
                    b"evictor clock sweep quarantine epoch\n",
                ];
                let mut pos = 0;
                while pos < LZ4_PAGE_SIZE {
                    let phrase = phrases[(rng.next() as usize) % phrases.len()];
                    let n = phrase.len().min(LZ4_PAGE_SIZE - pos);
                    page[pos..pos + n].copy_from_slice(&phrase[..n]);
                    pos += n;
                }
            }
            // 5: short-period repeating pattern (exercises overlapping RLE matches)
            5 => {
                let period = (rng.next() as usize) % 15 + 1;
                let mut pat = [0u8; 16];
                for b in &mut pat[..period] {
                    *b = (rng.next() & 0xFF) as u8;
                }
                for (i, b) in page.iter_mut().enumerate() {
                    *b = pat[i % period];
                }
            }
            // 6: high-entropy incompressible noise
            _ => {
                for chunk in page.chunks_exact_mut(8) {
                    chunk.copy_from_slice(&rng.next().to_le_bytes());
                }
            }
        }
        page
    }

    #[test]
    fn synthetic_ten_thousand_pages_round_trip_bit_for_bit() {
        let count = miri_scaled(10_000, 64);
        let mut rng = SplitMix64(0x1702_0004_A5A5_5A5A);
        let mut dict = [0u16; LZ4_HASH_ENTRIES];
        let mut comp = [0u8; 4352];
        let mut out = [0u8; LZ4_PAGE_SIZE];

        for i in 0..count {
            let page = make_synthetic_page(i, &mut rng);
            let n = compress_4k(&page, &mut comp, &mut dict)
                .expect("4352-byte buffer holds worst-case 4 KiB LZ4 block");
            out.fill(0xA5);
            decompress_4k(&comp[..n], &mut out).expect("compressed page must decode");
            assert_eq!(out, page, "round-trip mismatch on page {i} (class {})", i % 7);

            // Spot-check wire compatibility against the independent spec decoder.
            if i < 64 || i % 197 == 0 {
                let decoded = reference_lz4_block_decode(&comp[..n])
                    .expect("independent LZ4 block decoder must accept our output");
                assert_eq!(decoded.as_slice(), &page[..], "wire mismatch on page {i}");
            }
        }
    }

    #[test]
    fn hand_encoded_standard_lz4_vectors_decode_exactly() {
        // Vector 1: literal-only 4096-byte block:
        // token = 0xF0, extension bytes for (4096 - 15) = 4081 = 16 * 255 + 1.
        let mut raw = vec![0xF0u8];
        raw.extend(core::iter::repeat_n(255u8, 16));
        raw.push(1);
        let mut expected = [0u8; LZ4_PAGE_SIZE];
        for (i, b) in expected.iter_mut().enumerate() {
            *b = (i.wrapping_mul(37) & 0xFF) as u8;
        }
        raw.extend_from_slice(&expected);
        let mut out = [0u8; LZ4_PAGE_SIZE];
        decompress_4k(&raw, &mut out).expect("literal-only standard block");
        assert_eq!(out, expected);

        // Vector 2: 1 literal (0x42) + offset-1 RLE match of 4090 bytes + 5 trailing literals.
        // match_extra = 4090 - 4 = 4086; 4086 - 15 = 4071 = 15 * 255 + 246.
        let mut rle = vec![0x1Fu8, 0x42, 0x01, 0x00];
        rle.extend(core::iter::repeat_n(255u8, 15));
        rle.push(246);
        rle.push(0x50); // 5 trailing literals
        rle.extend_from_slice(&[1, 2, 3, 4, 5]);
        let mut expected_rle = [0x42u8; LZ4_PAGE_SIZE];
        expected_rle[4091..4096].copy_from_slice(&[1, 2, 3, 4, 5]);
        out.fill(0);
        decompress_4k(&rle, &mut out).expect("RLE overlap standard block");
        assert_eq!(out, expected_rle);
    }

    #[test]
    fn incompressible_noise_returns_none_under_zram_budget() {
        let mut rng = SplitMix64(0xDEAD_BEEF_CAFE_BABE);
        let mut page = [0u8; LZ4_PAGE_SIZE];
        for chunk in page.chunks_exact_mut(8) {
            chunk.copy_from_slice(&rng.next().to_le_bytes());
        }
        let mut dict = [0u16; LZ4_HASH_ENTRIES];
        let mut tight = [0u8; 3580];
        assert_eq!(compress_4k(&page, &mut tight, &mut dict), None);

        // Zero-length and tiny destination buffers also return None cleanly.
        assert_eq!(compress_4k(&page, &mut [], &mut dict), None);
        assert_eq!(compress_4k(&page, &mut tight[..1], &mut dict), None);
        assert_eq!(compress_4k(&[0u8; LZ4_PAGE_SIZE], &mut tight[..4], &mut dict), None);
    }

    #[test]
    fn truncated_and_forged_streams_never_panic() {
        let mut rng = SplitMix64(0x1122_3344_5566_7788);
        let mut dict = [0u16; LZ4_HASH_ENTRIES];
        let mut comp = [0u8; 4352];
        let mut out = [0u8; LZ4_PAGE_SIZE];

        // Every truncated prefix of a real compressed block must return Err.
        let page = make_synthetic_page(4, &mut rng);
        let n = compress_4k(&page, &mut comp, &mut dict).expect("text compresses");
        for len in 0..n {
            assert!(
                decompress_4k(&comp[..len], &mut out).is_err(),
                "truncated prefix len={len} of {n} must not succeed"
            );
        }

        // Empty input -> SizeMismatch.
        assert_eq!(decompress_4k(&[], &mut out), Err(Lz4DecodeError::SizeMismatch));
        // Short valid literal block -> SizeMismatch.
        assert_eq!(decompress_4k(&[0x30, 1, 2, 3], &mut out), Err(Lz4DecodeError::SizeMismatch));
        // Offset 0 -> InvalidOffset.
        assert_eq!(decompress_4k(&[0x10, 0xAA, 0x00, 0x00], &mut out), Err(Lz4DecodeError::InvalidOffset));
        // Offset > op -> InvalidOffset.
        assert_eq!(decompress_4k(&[0x10, 0xAA, 0x02, 0x00], &mut out), Err(Lz4DecodeError::InvalidOffset));
        // Truncated 1-byte offset -> UnexpectedEof.
        assert_eq!(decompress_4k(&[0x10, 0xAA, 0x01], &mut out), Err(Lz4DecodeError::UnexpectedEof));
        // Unterminated literal length extension -> UnexpectedEof.
        assert_eq!(decompress_4k(&[0xF0, 255, 255], &mut out), Err(Lz4DecodeError::UnexpectedEof));
        // Unterminated match length extension -> UnexpectedEof.
        assert_eq!(
            decompress_4k(&[0x1F, 0xAA, 0x01, 0x00, 255], &mut out),
            Err(Lz4DecodeError::UnexpectedEof)
        );
        // Literal run longer than src -> UnexpectedEof.
        assert_eq!(decompress_4k(&[0x50, 1, 2], &mut out), Err(Lz4DecodeError::UnexpectedEof));
        // Output overflow via match (> 4096 bytes) -> OutputOverflow.
        let mut overflow = vec![0x1Fu8, 0x42, 0x01, 0x00];
        overflow.extend(core::iter::repeat_n(255u8, 17));
        overflow.push(0);
        assert_eq!(decompress_4k(&overflow, &mut out), Err(Lz4DecodeError::OutputOverflow));
        // Output overflow via literals (> 4096 bytes) -> OutputOverflow.
        let mut lit_overflow = vec![0xF0u8];
        lit_overflow.extend(core::iter::repeat_n(255u8, 16));
        lit_overflow.push(2); // 15 + 16*255 + 2 = 4097
        lit_overflow.extend(core::iter::repeat_n(0x11u8, 4097));
        assert_eq!(decompress_4k(&lit_overflow, &mut out), Err(Lz4DecodeError::OutputOverflow));

        // Deterministic fuzz of random malformed streams: never panics.
        let fuzz_iters = miri_scaled(5_000, 64);
        let mut fuzz = [0u8; 128];
        for _ in 0..fuzz_iters {
            let len = (rng.next() as usize) % fuzz.len();
            for b in &mut fuzz[..len] {
                *b = (rng.next() & 0xFF) as u8;
            }
            let _ = decompress_4k(&fuzz[..len], &mut out);
        }
    }

    #[test]
    #[ignore = "host throughput measurement for 17-02 summary; run with --release -- --ignored --nocapture"]
    fn measure_lz4_encode_decode_rates() {
        extern crate std;
        let mut rng = SplitMix64(0xBADC_0FFE_E0DD_F00D);
        // Representative mix of compressible pages (sparse + text + runs).
        let pages: Vec<[u8; LZ4_PAGE_SIZE]> = (0..256)
            .map(|i| make_synthetic_page(2 + (i % 4), &mut rng))
            .collect();
        let mut dict = [0u16; LZ4_HASH_ENTRIES];
        let mut scratch = [0u8; 4352];
        let mut compressed: Vec<Vec<u8>> = Vec::with_capacity(pages.len());
        for p in &pages {
            let n = compress_4k(p, &mut scratch, &mut dict).expect("fits");
            compressed.push(scratch[..n].to_vec());
        }

        let rounds = 200usize;
        let total_bytes = (pages.len() * rounds * LZ4_PAGE_SIZE) as f64;

        let t0 = std::time::Instant::now();
        let mut enc_total = 0usize;
        for _ in 0..rounds {
            for p in &pages {
                enc_total += compress_4k(p, &mut scratch, &mut dict).unwrap_or(0);
            }
        }
        let enc_s = t0.elapsed().as_secs_f64();

        let mut out = [0u8; LZ4_PAGE_SIZE];
        let t1 = std::time::Instant::now();
        let mut dec_check = 0u64;
        for _ in 0..rounds {
            for c in &compressed {
                decompress_4k(c, &mut out).unwrap();
                dec_check = dec_check.wrapping_add(u64::from(out[0]));
            }
        }
        let dec_s = t1.elapsed().as_secs_f64();

        std::println!(
            "lz4-4k host bench: encode={:.1} MiB/s decode={:.1} MiB/s (enc_bytes={enc_total} dec_check={dec_check})",
            total_bytes / (1024.0 * 1024.0) / enc_s,
            total_bytes / (1024.0 * 1024.0) / dec_s,
        );
    }
}
