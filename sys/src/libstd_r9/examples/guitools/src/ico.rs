//! Windows ICO, Plan 9's `jpg/ico` and `jpg/toico`.  Entries may hold
//! either a BMP DIB or a PNG, as Windows writes them.

use crate::pixel::{Image, Rgba};
use crate::png;

pub fn decode(data: &[u8]) -> Result<Image, String> {
    if data.len() < 6 {
        return Err("short ICO header".into());
    }
    let reserved = u16::from_le_bytes(data[0..2].try_into().unwrap());
    let kind = u16::from_le_bytes(data[2..4].try_into().unwrap());
    let count = u16::from_le_bytes(data[4..6].try_into().unwrap());
    if reserved != 0 || !matches!(kind, 1 | 2) || count == 0 {
        return Err("not an ICO file".into());
    }
    let mut best: Option<Image> = None;
    for index in 0..count as usize {
        let base = 6 + index * 16;
        let entry = data.get(base..base + 16).ok_or("truncated ICO directory")?;
        let width = if entry[0] == 0 { 256 } else { entry[0] as u32 };
        let height = if entry[1] == 0 { 256 } else { entry[1] as u32 };
        let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        let body = data.get(offset..offset + size).ok_or("truncated ICO image")?;
        let image = if body.starts_with(b"\x89PNG") {
            png::decode(body)?
        } else {
            decode_dib(body, width, height)?
        };
        if best.as_ref().is_none_or(|current| image.width * image.height > current.width * current.height) {
            best = Some(image);
        }
    }
    best.ok_or_else(|| "ICO has no images".into())
}

fn decode_dib(data: &[u8], width: u32, height: u32) -> Result<Image, String> {
    if data.len() < 40 {
        return Err("short ICO DIB".into());
    }
    let header = u32::from_le_bytes(data[..4].try_into().unwrap());
    if header < 40 {
        return Err("unsupported ICO DIB header".into());
    }
    let bpp = u16::from_le_bytes(data[14..16].try_into().unwrap());
    if !matches!(bpp, 1 | 4 | 8 | 24 | 32) {
        return Err(format!("unsupported ICO depth {bpp}"));
    }
    let mut palette = Vec::new();
    if bpp <= 8 {
        let count = u32::from_le_bytes(data[32..36].try_into().unwrap()).max(1) as usize;
        let start = 40;
        for index in 0..count.min(256) {
            let at = start + index * 4;
            if at + 4 > data.len() {
                break;
            }
            palette.push(Rgba::new(data[at + 2], data[at + 1], data[at]));
        }
    }
    let xor_stride = ((width as usize * bpp as usize).div_ceil(32)) * 4;
    let mask_stride = (width as usize).div_ceil(32) * 4;
    let xor_start = 40 + palette.len() * 4;
    let mask_start = xor_start + xor_stride * height as usize;
    let mut image = Image::new(width, height);
    for row in 0..height as usize {
        let y = height - 1 - row as u32;
        for x in 0..width as usize {
            let color = match bpp {
                32 => {
                    let at = xor_start + row * xor_stride + x * 4;
                    let alpha = data.get(at + 3).copied().unwrap_or(255);
                    Rgba::rgba(
                        data.get(at + 2).copied().unwrap_or(0),
                        data.get(at + 1).copied().unwrap_or(0),
                        data.get(at).copied().unwrap_or(0),
                        alpha,
                    )
                }
                24 => {
                    let at = xor_start + row * xor_stride + x * 3;
                    Rgba::new(
                        data.get(at + 2).copied().unwrap_or(0),
                        data.get(at + 1).copied().unwrap_or(0),
                        data.get(at).copied().unwrap_or(0),
                    )
                }
                _ => {
                    let at = xor_start + row * xor_stride;
                    let bit = x * bpp as usize;
                    let byte = data.get(at + bit / 8).copied().unwrap_or(0);
                    let shift = 8 - bpp as usize - bit % 8;
                    let index = ((byte as usize) >> shift) & ((1 << bpp) - 1);
                    *palette.get(index).unwrap_or(&Rgba::BLACK)
                }
            };
            let masked = if mask_start + row * mask_stride + x / 8 < data.len() {
                let byte = data[mask_start + row * mask_stride + x / 8];
                byte & (0x80 >> (x % 8)) != 0
            } else {
                false
            };
            let color = if masked && bpp != 32 { Rgba::TRANSPARENT } else { color };
            image.set(x as u32, y, color);
        }
    }
    Ok(image)
}

pub fn encode(image: &Image) -> Vec<u8> {
    let width = image.width.min(256);
    let height = image.height.min(256);
    let xor_stride = width as usize * 4;
    let mask_stride = (width as usize).div_ceil(32) * 4;
    let dib_size = 40 + xor_stride * height as usize + mask_stride * height as usize;
    let mut out = Vec::with_capacity(22 + dib_size);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.push(if width == 256 { 0 } else { width as u8 });
    out.push(if height == 256 { 0 } else { height as u8 });
    out.push(0);
    out.push(0);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&(dib_size as u32).to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&((height * 2) as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(dib_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..height).rev() {
        for x in 0..width {
            let pixel = image.pixel(x, y);
            out.extend_from_slice(&[pixel.b, pixel.g, pixel.r, pixel.a]);
        }
    }
    out.extend(std::iter::repeat_n(0u8, mask_stride * height as usize));
    out
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    #[test]
    fn dib_round_trip_preserves_alpha() {
        let mut image = Image::new(7, 5);
        image.set(0, 0, Rgba::rgba(255, 0, 0, 255));
        image.set(6, 4, Rgba::rgba(0, 255, 0, 128));
        image.set(3, 2, Rgba::rgba(0, 0, 255, 0));
        let decoded = decode(&encode(&image)).unwrap();
        assert_eq!(decoded, image);
        assert_eq!(&encode(&image)[..4], &[0, 0, 1, 0]);
    }

    #[test]
    fn png_entry_decodes() {
        let image = Image::filled(2, 2, Rgba::new(9, 8, 7));
        let png_bytes = crate::png::encode(&image);
        let mut ico = Vec::new();
        ico.extend_from_slice(&0u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&[2, 2, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(png_bytes.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes());
        ico.extend_from_slice(&png_bytes);
        let decoded = decode(&ico).unwrap();
        assert_eq!(decoded, image);
    }

    #[test]
    fn rejects_non_ico() {
        assert!(decode(b"nope").is_err());
    }
}
