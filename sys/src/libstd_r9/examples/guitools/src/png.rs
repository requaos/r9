//! PNG with a complete DEFLATE inflater, Plan 9's `jpg/png` and
//! `jpg/topng`.  Encoded images are 8-bit RGBA with stored DEFLATE
//! blocks, which every decoder accepts.

use crate::pixel::{Image, Rgba};

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

pub fn decode(data: &[u8]) -> Result<Image, String> {
    if data.len() < 8 || &data[..8] != SIGNATURE {
        return Err("not a PNG file".into());
    }
    let mut pos = 8;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut depth = 8u8;
    let mut color_type = 6u8;
    let mut interlace = 0u8;
    let mut palette: Vec<Rgba> = Vec::new();
    let mut transparency: Vec<u8> = Vec::new();
    let mut compressed = Vec::new();
    while pos + 8 <= data.len() {
        let length = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &data[pos + 4..pos + 8];
        let body = data.get(pos + 8..pos + 8 + length).ok_or("truncated PNG chunk")?;
        match kind {
            b"IHDR" => {
                if length < 13 {
                    return Err("short IHDR".into());
                }
                width = u32::from_be_bytes(body[0..4].try_into().unwrap());
                height = u32::from_be_bytes(body[4..8].try_into().unwrap());
                depth = body[8];
                color_type = body[9];
                interlace = body[12];
                if width == 0 || height == 0 || body[10] != 0 || body[11] != 0 {
                    return Err("unsupported PNG header".into());
                }
            }
            b"PLTE" => {
                palette = body
                    .chunks_exact(3)
                    .map(|chunk| Rgba::new(chunk[0], chunk[1], chunk[2]))
                    .collect();
            }
            b"tRNS" => transparency = body.to_vec(),
            b"IDAT" => compressed.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + length;
    }
    if width == 0 || height == 0 {
        return Err("PNG has no IHDR".into());
    }
    let samples = match color_type {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        other => return Err(format!("unsupported PNG colour type {other}")),
    };
    if color_type == 3 && palette.is_empty() {
        return Err("palette PNG without PLTE".into());
    }
    let raw = inflate(&compressed)?;
    let mut image = Image::new(width, height);
    if interlace == 1 {
        decode_passes(
            &raw, width, height, depth, color_type, samples, &palette, &transparency, &mut image,
        )?;
    } else {
        decode_pass(
            &raw,
            0,
            width,
            height,
            0,
            0,
            1,
            1,
            depth,
            color_type,
            samples,
            &palette,
            &transparency,
            &mut image,
        )?;
    }
    Ok(image)
}

#[allow(clippy::too_many_arguments)]
fn decode_passes(
    raw: &[u8],
    width: u32,
    height: u32,
    depth: u8,
    color_type: u8,
    samples: usize,
    palette: &[Rgba],
    transparency: &[u8],
    image: &mut Image,
) -> Result<(), String> {
    let passes = [
        (0u32, 0u32, 8u32, 8u32),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];
    let mut offset = 0usize;
    for (x0, y0, dx, dy) in passes {
        let pass_w = if width > x0 { (width - x0).div_ceil(dx) } else { 0 };
        let pass_h = if height > y0 { (height - y0).div_ceil(dy) } else { 0 };
        if pass_w == 0 || pass_h == 0 {
            continue;
        }
        let used = decode_pass(
            raw,
            offset,
            pass_w,
            pass_h,
            x0,
            y0,
            dx,
            dy,
            depth,
            color_type,
            samples,
            palette,
            transparency,
            image,
        )?;
        offset += used;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn decode_pass(
    raw: &[u8],
    offset: usize,
    pass_w: u32,
    pass_h: u32,
    x0: u32,
    y0: u32,
    step_x: u32,
    step_y: u32,
    depth: u8,
    color_type: u8,
    samples: usize,
    palette: &[Rgba],
    transparency: &[u8],
    image: &mut Image,
) -> Result<usize, String> {
    let bits_per_pixel = samples as u32 * depth as u32;
    let bytes_per_pixel = bits_per_pixel.div_ceil(8) as usize;
    let row_bytes = (pass_w as usize * bits_per_pixel as usize).div_ceil(8);
    let stride = row_bytes + 1;
    let needed = stride * pass_h as usize;
    let block = raw.get(offset..offset + needed).ok_or("truncated PNG scanlines")?;
    let mut previous = vec![0u8; row_bytes];
    let mut current = vec![0u8; row_bytes];
    let mut samples_row = Vec::new();
    for row in 0..pass_h as usize {
        let base = row * stride;
        let filter = block[base];
        current.copy_from_slice(&block[base + 1..base + 1 + row_bytes]);
        unfilter(filter, &mut current, &previous, bytes_per_pixel)?;
        samples_row.clear();
        unpack(&current, pass_w as usize * samples, depth, &mut samples_row)?;
        for x in 0..pass_w as usize {
            let pixel = pixel_from_samples(
                &samples_row[x * samples..(x + 1) * samples],
                color_type,
                depth,
                palette,
                transparency,
            );
            let dx = x0 + x as u32 * step_x;
            let dy = y0 + row as u32 * step_y;
            if dx < image.width && dy < image.height {
                image.set(dx, dy, pixel);
            }
        }
        std::mem::swap(&mut previous, &mut current);
    }
    Ok(needed)
}

fn unfilter(filter: u8, row: &mut [u8], previous: &[u8], bpp: usize) -> Result<(), String> {
    match filter {
        0 => {}
        1 => {
            for i in bpp..row.len() {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
        2 => {
            for i in 0..row.len() {
                row[i] = row[i].wrapping_add(previous[i]);
            }
        }
        3 => {
            for i in 0..row.len() {
                let left = if i >= bpp { row[i - bpp] as u16 } else { 0 };
                let up = previous[i] as u16;
                row[i] = row[i].wrapping_add(((left + up) / 2) as u8);
            }
        }
        4 => {
            for i in 0..row.len() {
                let left = if i >= bpp { row[i - bpp] } else { 0 };
                let up = previous[i];
                let up_left = if i >= bpp { previous[i - bpp] } else { 0 };
                row[i] = row[i].wrapping_add(paeth(left, up, up_left));
            }
        }
        other => return Err(format!("bad PNG filter {other}")),
    }
    Ok(())
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i32 + b as i32 - c as i32;
    let pa = (p - a as i32).abs();
    let pb = (p - b as i32).abs();
    let pc = (p - c as i32).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn unpack(row: &[u8], count: usize, depth: u8, out: &mut Vec<u16>) -> Result<(), String> {
    match depth {
        8 => out.extend(row.iter().take(count).map(|byte| *byte as u16)),
        16 => {
            for chunk in row.chunks_exact(2).take(count) {
                out.push(u16::from_be_bytes([chunk[0], chunk[1]]));
            }
        }
        1 | 2 | 4 => {
            let mask = (1u16 << depth) - 1;
            for index in 0..count {
                let bit = index * depth as usize;
                let byte = *row.get(bit / 8).ok_or("short PNG row")?;
                let shift = 8 - depth as usize - bit % 8;
                out.push(((byte as u16) >> shift) & mask);
            }
        }
        other => return Err(format!("unsupported PNG bit depth {other}")),
    }
    Ok(())
}

fn pixel_from_samples(
    samples: &[u16],
    color_type: u8,
    depth: u8,
    palette: &[Rgba],
    transparency: &[u8],
) -> Rgba {
    let scale = |value: u16| -> u8 {
        match depth {
            16 => (value >> 8) as u8,
            8 => value as u8,
            4 => value as u8 * 17,
            2 => value as u8 * 85,
            _ => value as u8 * 255,
        }
    };
    match color_type {
        0 => {
            let value = scale(samples[0]);
            Rgba::new(value, value, value)
        }
        2 => Rgba::new(scale(samples[0]), scale(samples[1]), scale(samples[2])),
        3 => {
            let index = samples[0] as usize;
            let mut color = *palette.get(index).unwrap_or(&Rgba::BLACK);
            if let Some(alpha) = transparency.get(index) {
                color.a = *alpha;
            }
            color
        }
        4 => {
            let value = scale(samples[0]);
            Rgba::rgba(value, value, value, scale(samples[1]))
        }
        _ => Rgba::rgba(scale(samples[0]), scale(samples[1]), scale(samples[2]), scale(samples[3])),
    }
}

pub fn encode(image: &Image) -> Vec<u8> {
    let mut raw = Vec::with_capacity((image.width as usize * 4 + 1) * image.height as usize);
    for y in 0..image.height {
        raw.push(0);
        for x in 0..image.width {
            let pixel = image.pixel(x, y);
            raw.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
        }
    }
    let compressed = deflate_stored(&raw);
    let mut out = Vec::new();
    out.extend_from_slice(SIGNATURE);
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&image.width.to_be_bytes());
    ihdr.extend_from_slice(&image.height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_chunk(&mut out, b"IHDR", &ihdr);
    write_chunk(&mut out, b"IDAT", &compressed);
    write_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    let mut crc_input = Vec::with_capacity(4 + body.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(body);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// zlib with stored (uncompressed) DEFLATE blocks.
pub fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(65535).peekable();
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    }
    while let Some(chunk) = chunks.next() {
        let last = chunks.peek().is_none();
        out.push(if last { 0x01 } else { 0x00 });
        out.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        out.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

pub fn inflate(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 2 {
        return Err("short zlib stream".into());
    }
    let cmf = data[0];
    let flg = data[1];
    if cmf & 0x0F != 8 || !((cmf as u16) << 8 | flg as u16).is_multiple_of(31) {
        return Err("bad zlib header".into());
    }
    let mut bits = BitReader { data: &data[2..], bit: 0 };
    let mut out = Vec::new();
    loop {
        let final_block = bits.read(1)? == 1;
        let kind = bits.read(2)?;
        match kind {
            0 => {
                bits.align();
                let len = bits.read(16)? as usize;
                let nlen = bits.read(16)? as usize;
                if len != (!nlen & 0xFFFF) {
                    return Err("bad stored block length".into());
                }
                for _ in 0..len {
                    out.push(bits.read(8)? as u8);
                }
            }
            1 => {
                let lit = fixed_literal_tree();
                let dist = fixed_distance_tree();
                inflate_block(&mut bits, &lit, &dist, &mut out)?;
            }
            2 => {
                let (lit, dist) = dynamic_trees(&mut bits)?;
                inflate_block(&mut bits, &lit, &dist, &mut out)?;
            }
            _ => return Err("bad DEFLATE block type".into()),
        }
        if final_block {
            break;
        }
    }
    Ok(out)
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    fn read(&mut self, width: u8) -> Result<u32, String> {
        let mut value = 0u32;
        for index in 0..width {
            let byte = *self.data.get(self.bit / 8).ok_or("truncated DEFLATE stream")?;
            value |= (((byte >> (self.bit % 8)) & 1) as u32) << index;
            self.bit += 1;
        }
        Ok(value)
    }

    fn align(&mut self) {
        self.bit = self.bit.div_ceil(8) * 8;
    }
}

struct Huffman {
    entries: Vec<(u16, u8, u16)>,
    max_length: u8,
}

fn build_huffman(lengths: &[u8]) -> Result<Huffman, String> {
    let max_length = lengths.iter().copied().max().unwrap_or(0);
    if max_length == 0 {
        return Ok(Huffman { entries: Vec::new(), max_length: 0 });
    }
    let mut counts = [0u32; 16];
    for length in lengths {
        if *length > 15 {
            return Err("bad Huffman code length".into());
        }
        if *length > 0 {
            counts[*length as usize] += 1;
        }
    }
    let mut next_code = [0u32; 16];
    let mut code = 0u32;
    for bits in 1..=15 {
        code = (code + counts[bits - 1]) << 1;
        next_code[bits] = code;
    }
    let mut entries = Vec::new();
    for (symbol, length) in lengths.iter().enumerate() {
        if *length == 0 {
            continue;
        }
        let value = next_code[*length as usize];
        next_code[*length as usize] += 1;
        entries.push((value as u16, *length, symbol as u16));
    }
    Ok(Huffman { entries, max_length })
}

fn decode_symbol(bits: &mut BitReader<'_>, tree: &Huffman) -> Result<u16, String> {
    let mut code = 0u16;
    for length in 1..=tree.max_length {
        code = (code << 1) | bits.read(1)? as u16;
        if let Some((_, _, symbol)) =
            tree.entries.iter().find(|(value, len, _)| *len == length && *value == code)
        {
            return Ok(*symbol);
        }
    }
    Err("bad Huffman code".into())
}

fn fixed_literal_tree() -> Huffman {
    let mut lengths = vec![0u8; 288];
    lengths[..144].fill(8);
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    lengths[280..].fill(8);
    build_huffman(&lengths).expect("fixed tree")
}

fn fixed_distance_tree() -> Huffman {
    build_huffman(&[5u8; 32]).expect("fixed distance tree")
}

fn dynamic_trees(bits: &mut BitReader<'_>) -> Result<(Huffman, Huffman), String> {
    let hlit = bits.read(5)? as usize + 257;
    let hdist = bits.read(5)? as usize + 1;
    let hclen = bits.read(4)? as usize + 4;
    const ORDER: [usize; 19] =
        [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
    let mut code_lengths = [0u8; 19];
    for index in 0..hclen {
        code_lengths[ORDER[index]] = bits.read(3)? as u8;
    }
    let code_tree = build_huffman(&code_lengths)?;
    let mut lengths = Vec::with_capacity(hlit + hdist);
    while lengths.len() < hlit + hdist {
        let symbol = decode_symbol(bits, &code_tree)?;
        match symbol {
            0..=15 => lengths.push(symbol as u8),
            16 => {
                let previous = *lengths.last().ok_or("DEFLATE repeat with no previous code")?;
                let repeat = bits.read(2)? + 3;
                for _ in 0..repeat {
                    lengths.push(previous);
                }
            }
            17 => {
                let repeat = bits.read(3)? + 3;
                lengths.extend(std::iter::repeat_n(0u8, repeat as usize));
            }
            18 => {
                let repeat = bits.read(7)? + 11;
                lengths.extend(std::iter::repeat_n(0u8, repeat as usize));
            }
            _ => return Err("bad code-length symbol".into()),
        }
    }
    lengths.truncate(hlit + hdist);
    let lit = build_huffman(&lengths[..hlit])?;
    let dist = build_huffman(&lengths[hlit..])?;
    Ok((lit, dist))
}

fn inflate_block(
    bits: &mut BitReader<'_>,
    lit: &Huffman,
    dist: &Huffman,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    const LENGTH_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LENGTH_EXTRA: [u8; 29] =
        [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] =
        [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
    loop {
        let symbol = decode_symbol(bits, lit)?;
        match symbol {
            0..=255 => out.push(symbol as u8),
            256 => return Ok(()),
            257..=285 => {
                let index = symbol as usize - 257;
                let length = LENGTH_BASE[index] as usize + bits.read(LENGTH_EXTRA[index])? as usize;
                let dist_symbol = decode_symbol(bits, dist)? as usize;
                if dist_symbol >= DIST_BASE.len() {
                    return Err("bad DEFLATE distance".into());
                }
                let distance =
                    DIST_BASE[dist_symbol] as usize + bits.read(DIST_EXTRA[dist_symbol])? as usize;
                if distance == 0 || distance > out.len() {
                    return Err("DEFLATE distance past output".into());
                }
                let start = out.len() - distance;
                for offset in 0..length {
                    let byte = out[start + offset];
                    out.push(byte);
                }
            }
            _ => return Err("bad DEFLATE literal".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{crc32, decode, deflate_stored, encode, inflate};
    use crate::pixel::{Image, Rgba};

    fn fixture() -> Image {
        let mut image = Image::new(5, 5);
        for y in 0..5 {
            for x in 0..5 {
                image.set(x, y, Rgba::rgba((x * 40) as u8, (y * 40) as u8, 128, 255));
            }
        }
        image.set(0, 0, Rgba::TRANSPARENT);
        image
    }

    #[test]
    fn rgba_round_trip_is_exact() {
        let image = fixture();
        let png = encode(&image);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let decoded = decode(&png).unwrap();
        assert_eq!(decoded, image);
    }

    #[test]
    fn inflate_reads_fixed_and_dynamic_blocks() {
        let text = b"hello hello hello hello hello";
        let zlib = deflate_stored(text);
        assert_eq!(inflate(&zlib).unwrap(), text);
        let dynamic = [
            0x78, 0x9c, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00, 0x3a, 0x2e,
            0x06, 0x7d,
        ];
        assert_eq!(inflate(&dynamic).unwrap(), b"hello hello hello");
        assert!(inflate(b"x").is_err());
    }

    #[test]
    fn crc_matches_the_standard_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn palette_png_decodes() {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 3, 0, 0, 0]);
        write_chunk_test(&mut png, b"IHDR", &ihdr);
        write_chunk_test(&mut png, b"PLTE", &[255, 0, 0, 0, 0, 255]);
        let raw = [0u8, 0, 1];
        write_chunk_test(&mut png, b"IDAT", &deflate_stored(&raw));
        write_chunk_test(&mut png, b"IEND", &[]);
        let image = decode(&png).unwrap();
        assert_eq!(image.pixel(0, 0), Rgba::new(255, 0, 0));
        assert_eq!(image.pixel(1, 0), Rgba::new(0, 0, 255));
    }

    fn write_chunk_test(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        let mut input = Vec::new();
        input.extend_from_slice(kind);
        input.extend_from_slice(body);
        out.extend_from_slice(&crc32(&input).to_be_bytes());
    }
}
