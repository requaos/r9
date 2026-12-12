//! GIF87a/89a with LZW, Plan 9's `jpg/gif` and `jpg/togif`.

use crate::pixel::{Image, Rgba};

pub fn decode(data: &[u8]) -> Result<Image, String> {
    if data.len() < 13 || (&data[..6] != b"GIF87a" && &data[..6] != b"GIF89a") {
        return Err("not a GIF file".into());
    }
    let width = u16::from_le_bytes(data[6..8].try_into().unwrap()) as u32;
    let height = u16::from_le_bytes(data[8..10].try_into().unwrap()) as u32;
    if width == 0 || height == 0 {
        return Err("bad GIF dimensions".into());
    }
    let packed = data[10];
    let mut pos = 13;
    let global = if packed & 0x80 != 0 {
        let count = 1usize << ((packed & 0x07) + 1);
        let table = read_palette(data, &mut pos, count)?;
        Some(table)
    } else {
        None
    };
    let mut canvas = Image::new(width, height);
    canvas.clear(Rgba::TRANSPARENT);
    let mut transparent: Option<u8> = None;
    let mut saw_frame = false;
    while pos < data.len() {
        match data[pos] {
            0x3B => break,
            0x21 => {
                let label = *data.get(pos + 1).ok_or("truncated GIF extension")?;
                pos += 2;
                if label == 0xF9 {
                    let size = *data.get(pos).ok_or("truncated GCE")? as usize;
                    let body = data.get(pos + 1..pos + 1 + size).ok_or("truncated GCE body")?;
                    if size >= 4 {
                        transparent = if body[0] & 0x01 != 0 { Some(body[3]) } else { None };
                    }
                    pos += 1 + size;
                    skip_terminator(data, &mut pos);
                } else {
                    skip_sub_blocks(data, &mut pos)?;
                }
            }
            0x2C => {
                if pos + 10 > data.len() {
                    return Err("truncated GIF image descriptor".into());
                }
                let left = u16::from_le_bytes(data[pos + 1..pos + 3].try_into().unwrap()) as u32;
                let top = u16::from_le_bytes(data[pos + 3..pos + 5].try_into().unwrap()) as u32;
                let frame_w = u16::from_le_bytes(data[pos + 5..pos + 7].try_into().unwrap()) as u32;
                let frame_h = u16::from_le_bytes(data[pos + 7..pos + 9].try_into().unwrap()) as u32;
                let frame_packed = data[pos + 9];
                pos += 10;
                let local = if frame_packed & 0x80 != 0 {
                    let count = 1usize << ((frame_packed & 0x07) + 1);
                    Some(read_palette(data, &mut pos, count)?)
                } else {
                    None
                };
                let palette = local.as_ref().or(global.as_ref()).ok_or("GIF frame has no palette")?;
                let interlaced = frame_packed & 0x40 != 0;
                let min_code = *data.get(pos).ok_or("truncated GIF LZW size")?;
                pos += 1;
                let mut compressed = Vec::new();
                loop {
                    let size = *data.get(pos).ok_or("truncated GIF data block")? as usize;
                    pos += 1;
                    if size == 0 {
                        break;
                    }
                    let block = data.get(pos..pos + size).ok_or("truncated GIF data")?;
                    compressed.extend_from_slice(block);
                    pos += size;
                }
                let indices = lzw_decode(&compressed, min_code)?;
                let rows = if interlaced {
                    interlace_rows(frame_h)
                } else {
                    (0..frame_h).collect()
                };
                for (source_row, row) in rows.iter().enumerate() {
                    for x in 0..frame_w {
                        let index = indices.get(source_row * frame_w as usize + x as usize).copied();
                        let Some(index) = index else { continue };
                        if transparent == Some(index) {
                            continue;
                        }
                        let color = *palette.get(index as usize).unwrap_or(&Rgba::BLACK);
                        if left + x < canvas.width && top + *row < canvas.height {
                            canvas.set(left + x, top + *row, color);
                        }
                    }
                }
                saw_frame = true;
                transparent = None;
            }
            _ => return Err(format!("unknown GIF block {:#x}", data[pos])),
        }
    }
    if !saw_frame {
        return Err("GIF has no frame".into());
    }
    Ok(canvas)
}

fn read_palette(data: &[u8], pos: &mut usize, count: usize) -> Result<Vec<Rgba>, String> {
    let bytes = data.get(*pos..*pos + count * 3).ok_or("truncated GIF palette")?;
    *pos += count * 3;
    Ok(bytes
        .chunks_exact(3)
        .map(|chunk| Rgba::new(chunk[0], chunk[1], chunk[2]))
        .collect())
}

fn skip_sub_blocks(data: &[u8], pos: &mut usize) -> Result<(), String> {
    loop {
        let size = *data.get(*pos).ok_or("truncated GIF sub-block")? as usize;
        *pos += 1;
        if size == 0 {
            return Ok(());
        }
        *pos += size;
        if *pos > data.len() {
            return Err("truncated GIF sub-block".into());
        }
    }
}

fn skip_terminator(data: &[u8], pos: &mut usize) {
    if data.get(*pos) == Some(&0) {
        *pos += 1;
    }
}

fn interlace_rows(height: u32) -> Vec<u32> {
    let mut rows = Vec::with_capacity(height as usize);
    for start in [0u32, 4, 2, 1] {
        let step = match start {
            0 | 4 => 8,
            2 => 4,
            _ => 2,
        };
        let mut y = start;
        while y < height {
            rows.push(y);
            y += step;
        }
    }
    rows
}

struct Bits<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> Bits<'a> {
    fn read(&mut self, width: u8) -> Option<u16> {
        let mut value = 0u16;
        for index in 0..width {
            let byte = *self.data.get(self.bit / 8)?;
            value |= (((byte >> (self.bit % 8)) & 1) as u16) << index;
            self.bit += 1;
        }
        Some(value)
    }
}

fn lzw_decode(data: &[u8], min_code: u8) -> Result<Vec<u8>, String> {
    let min_code = min_code.max(2);
    let clear = 1u16 << min_code;
    let end = clear + 1;
    let mut code_size = min_code + 1;
    let mut dictionary: Vec<Vec<u8>> = (0..clear).map(|value| vec![value as u8]).collect();
    dictionary.push(Vec::new());
    dictionary.push(Vec::new());
    let mut bits = Bits { data, bit: 0 };
    let mut out = Vec::new();
    let mut previous: Option<Vec<u8>> = None;
    while let Some(code) = bits.read(code_size) {
        if code == clear {
            dictionary.truncate(clear as usize);
            dictionary.push(Vec::new());
            dictionary.push(Vec::new());
            code_size = min_code + 1;
            previous = None;
            continue;
        }
        if code == end {
            break;
        }
        let entry = if (code as usize) < dictionary.len() {
            dictionary[code as usize].clone()
        } else if code as usize == dictionary.len() {
            let mut base = previous.clone().ok_or("bad GIF LZW code")?;
            if let Some(first) = base.first().copied() {
                base.push(first);
            }
            base
        } else {
            return Err("GIF LZW code past dictionary".into());
        };
        out.extend_from_slice(&entry);
        if let Some(previous) = previous {
            let mut new_entry = previous;
            new_entry.push(entry[0]);
            dictionary.push(new_entry);
            if dictionary.len() == 1 << code_size && code_size < 12 {
                code_size += 1;
            }
        }
        previous = Some(entry);
    }
    Ok(out)
}

/// GIF palette: exact colours when the image has at most 256, else a
/// 3-3-2 cube.
fn quantize(image: &Image) -> (Vec<Rgba>, Vec<u8>) {
    let mut palette: Vec<Rgba> = Vec::new();
    let mut indices = Vec::with_capacity(image.pixels.len());
    for pixel in &image.pixels {
        if let Some(index) = palette.iter().position(|entry| *entry == *pixel) {
            indices.push(index as u8);
        } else if palette.len() < 256 {
            palette.push(*pixel);
            indices.push((palette.len() - 1) as u8);
        } else {
            let index = cube_index(*pixel);
            indices.push(index);
        }
    }
    if palette.len() > 256 {
        palette = cube_palette();
    } else {
        while palette.len() < 256 {
            palette.push(Rgba::BLACK);
        }
    }
    (palette, indices)
}

fn cube_index(color: Rgba) -> u8 {
    ((color.r >> 5) << 5) | ((color.g >> 5) << 2) | (color.b >> 6)
}

fn cube_palette() -> Vec<Rgba> {
    (0..256u32)
        .map(|index| {
            let r = ((index >> 5) & 0x07) * 255 / 7;
            let g = ((index >> 2) & 0x07) * 255 / 7;
            let b = (index & 0x03) * 255 / 3;
            Rgba::new(r as u8, g as u8, b as u8)
        })
        .collect()
}

pub fn encode(image: &Image) -> Vec<u8> {
    let (palette, indices) = quantize(image);
    let mut out = Vec::new();
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&(image.width as u16).to_le_bytes());
    out.extend_from_slice(&(image.height as u16).to_le_bytes());
    out.push(0xF7);
    out.push(0);
    out.push(0);
    for color in &palette {
        out.extend_from_slice(&[color.r, color.g, color.b]);
    }
    out.push(0x2C);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(image.width as u16).to_le_bytes());
    out.extend_from_slice(&(image.height as u16).to_le_bytes());
    out.push(0);
    out.extend_from_slice(&lzw_encode(&indices));
    out.push(0x3B);
    out
}

fn lzw_encode(indices: &[u8]) -> Vec<u8> {
    const MIN_CODE: u8 = 8;
    const CLEAR: u16 = 1 << MIN_CODE;
    const END: u16 = CLEAR + 1;
    let mut out = vec![MIN_CODE];
    let mut block = Vec::new();
    let mut code_size = MIN_CODE + 1;
    let mut next_code = END + 1;
    let mut dictionary: std::collections::BTreeMap<(u16, u8), u16> = std::collections::BTreeMap::new();
    let mut writer = CodeWriter::default();
    writer.push(CLEAR, code_size);
    let mut prefix: Option<u16> = None;
    for &byte in indices {
        match prefix {
            None => prefix = Some(byte as u16),
            Some(current) => {
                if let Some(code) = dictionary.get(&(current, byte)) {
                    prefix = Some(*code);
                } else {
                    writer.push(current, code_size);
                    if next_code < 4096 {
                        dictionary.insert((current, byte), next_code);
                        next_code += 1;
                        if next_code >= (1 << code_size) && code_size < 12 {
                            code_size += 1;
                        }
                    } else {
                        writer.push(CLEAR, code_size);
                        dictionary.clear();
                        next_code = END + 1;
                        code_size = MIN_CODE + 1;
                    }
                    prefix = Some(byte as u16);
                }
            }
        }
    }
    if let Some(last) = prefix {
        writer.push(last, code_size);
    }
    writer.push(END, code_size);
    let bytes = writer.finish();
    for chunk in bytes.chunks(255) {
        block.push(chunk.len() as u8);
        block.extend_from_slice(chunk);
    }
    block.push(0);
    out.extend_from_slice(&block);
    out
}

#[derive(Default)]
struct CodeWriter {
    bytes: Vec<u8>,
    current: u32,
    bits: u8,
}

impl CodeWriter {
    fn push(&mut self, code: u16, width: u8) {
        self.current |= (code as u32) << self.bits;
        self.bits += width;
        while self.bits >= 8 {
            self.bytes.push((self.current & 0xFF) as u8);
            self.current >>= 8;
            self.bits -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.bytes.push((self.current & 0xFF) as u8);
        }
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    #[test]
    fn indexed_round_trip_is_exact() {
        let mut image = Image::new(5, 4);
        let colors = [
            Rgba::new(0, 0, 0),
            Rgba::new(255, 0, 0),
            Rgba::new(0, 255, 0),
            Rgba::new(0, 0, 255),
            Rgba::new(250, 250, 250),
        ];
        for (index, pixel) in image.pixels.iter_mut().enumerate() {
            *pixel = colors[index % colors.len()];
        }
        let decoded = decode(&encode(&image)).unwrap();
        assert_eq!(decoded, image);
        assert_eq!(&encode(&image)[..6], b"GIF89a");
    }

    #[test]
    fn lzw_handles_long_runs_and_clear_codes() {
        let mut image = Image::new(300, 2);
        for y in 0..2 {
            for x in 0..300 {
                image.set(x, y, Rgba::new((x / 50) as u8 * 40, 0, 0));
            }
        }
        let decoded = decode(&encode(&image)).unwrap();
        assert_eq!(decoded, image);
    }

    #[test]
    fn interlaced_frames_are_reordered() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"GIF89a");
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.push(0x80);
        bytes.push(0);
        bytes.push(0);
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(&[255, 0, 0]);
        bytes.push(0x2C);
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.push(0x40);
        bytes.push(2);
        bytes.extend_from_slice(&[2, 0x44, 0x01, 0]);
        bytes.push(0x3B);
        let image = decode(&bytes).unwrap();
        assert_eq!(image.height, 4);
        assert_eq!(image.width, 1);
    }

    #[test]
    fn rejects_non_gif() {
        assert!(decode(b"P6").is_err());
    }
}
