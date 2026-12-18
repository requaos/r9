//! A test-side Plan 9 `image(6)` compressor emitting the block stream of
//! libdraw `writeimage`.

/// Greedy LZ77 over one block: runs never cross a row end, matches reach
/// back at most 1024 bytes into the block.
fn compress_block(rows: &[u8], bpl: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut literal: Vec<u8> = Vec::new();
    let flush = |out: &mut Vec<u8>, literal: &mut Vec<u8>| {
        for chunk in literal.chunks(128) {
            out.push(128 + chunk.len() as u8 - 1);
            out.extend_from_slice(chunk);
        }
        literal.clear();
    };
    let mut i = 0;
    while i < rows.len() {
        let row_end = (i / bpl + 1) * bpl;
        let mut best = (0, 0);
        for offs in 1..=i.min(1024) {
            let mut len = 0;
            while len < 34 && i + len < row_end && rows[i + len] == rows[i + len - offs] {
                len += 1;
            }
            if len > best.0 {
                best = (len, offs);
            }
        }
        if best.0 >= 3 {
            flush(&mut out, &mut literal);
            let (len, offs) = (best.0, best.1 - 1);
            out.push((((len - 3) << 2) | (offs >> 8)) as u8);
            out.push(offs as u8);
            i += len;
        } else {
            literal.push(rows[i]);
            i += 1;
            if i == row_end {
                flush(&mut out, &mut literal);
            }
        }
    }
    flush(&mut out, &mut literal);
    out
}

/// Re-encode an uncompressed image(6) prefix (header + `rows * bpl` bytes)
/// as `compressed\n` + header + blocks of `rows_per_block` rows.
pub fn compress_image(
    header: &[u8],
    pixels: &[u8],
    min_y: i32,
    bpl: usize,
    rows_per_block: usize,
) -> Vec<u8> {
    let mut out = b"compressed\n".to_vec();
    out.extend_from_slice(&header[..60]);
    let mut y = min_y;
    for rows in pixels.chunks(bpl * rows_per_block) {
        let block = compress_block(rows, bpl);
        y += (rows.len() / bpl) as i32;
        out.extend(format!("{y:>11} {:>11} ", block.len()).into_bytes());
        out.extend(block);
    }
    out
}
