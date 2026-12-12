//! Windows BMP, Plan 9's `jpg/bmp`.

use crate::pixel::{Image, Rgba};

pub fn decode(data: &[u8]) -> Result<Image, String> {
    if data.len() < 54 || &data[..2] != b"BM" {
        return Err("not a BMP file".into());
    }
    let offset = u32::from_le_bytes(data[10..14].try_into().unwrap()) as usize;
    let dib_size = u32::from_le_bytes(data[14..18].try_into().unwrap());
    if dib_size < 40 {
        return Err("unsupported BMP header".into());
    }
    let width = i32::from_le_bytes(data[18..22].try_into().unwrap());
    let raw_height = i32::from_le_bytes(data[22..26].try_into().unwrap());
    let planes = u16::from_le_bytes(data[26..28].try_into().unwrap());
    let bpp = u16::from_le_bytes(data[28..30].try_into().unwrap());
    let compression = u32::from_le_bytes(data[30..34].try_into().unwrap());
    if width <= 0 || raw_height == 0 || planes != 1 || compression != 0 {
        return Err("unsupported BMP geometry or compression".into());
    }
    if !matches!(bpp, 8 | 24 | 32) {
        return Err(format!("unsupported BMP depth {bpp}"));
    }
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs();
    let mut palette = Vec::new();
    if bpp == 8 {
        let count = u32::from_le_bytes(data[46..50].try_into().unwrap()).max(1) as usize;
        let palette_start = 14 + dib_size as usize;
        for index in 0..count.min(256) {
            let base = palette_start + index * 4;
            if base + 4 > data.len() {
                break;
            }
            palette.push(Rgba::new(data[base + 2], data[base + 1], data[base]));
        }
    }
    let row_bytes = (width as usize * bpp as usize).div_ceil(32) * 4;
    let needed = row_bytes * height as usize;
    if offset + needed > data.len() {
        return Err("truncated BMP pixels".into());
    }
    let mut image = Image::new(width as u32, height);
    for row in 0..height as usize {
        let y = if top_down { row as u32 } else { height - 1 - row as u32 };
        for x in 0..width as usize {
            let base = offset + row * row_bytes;
            let color = match bpp {
                8 => *palette.get(data[base + x] as usize).unwrap_or(&Rgba::BLACK),
                24 => {
                    let at = base + x * 3;
                    Rgba::new(data[at + 2], data[at + 1], data[at])
                }
                _ => {
                    let at = base + x * 4;
                    let alpha = data[at + 3];
                    Rgba::rgba(
                        data[at + 2],
                        data[at + 1],
                        data[at],
                        if alpha == 0 { 255 } else { alpha },
                    )
                }
            };
            image.set(x as u32, y, color);
        }
    }
    Ok(image)
}

pub fn encode(image: &Image) -> Vec<u8> {
    let row_bytes = (image.width as usize * 3).div_ceil(4) * 4;
    let pixel_bytes = row_bytes * image.height as usize;
    let file_size = 54 + pixel_bytes;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(image.width as i32).to_le_bytes());
    out.extend_from_slice(&(image.height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let padding = row_bytes - image.width as usize * 3;
    for y in (0..image.height).rev() {
        for x in 0..image.width {
            let pixel = image.pixel(x, y);
            out.extend_from_slice(&[pixel.b, pixel.g, pixel.r]);
        }
        out.extend(std::iter::repeat_n(0u8, padding));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    fn fixture() -> Image {
        let mut image = Image::new(3, 2);
        image.set(0, 0, Rgba::new(1, 2, 3));
        image.set(2, 1, Rgba::new(250, 128, 0));
        image
    }

    #[test]
    fn truecolor_round_trip() {
        let image = fixture();
        let decoded = decode(&encode(&image)).unwrap();
        assert_eq!(decoded, image);
        let bytes = encode(&image);
        assert_eq!(&bytes[..2], b"BM");
        assert_eq!(bytes.len() % 4, 2);
    }

    #[test]
    fn top_down_and_palette_bmps_decode() {
        let mut image = Image::new(2, 2);
        image.set(0, 0, Rgba::new(255, 0, 0));
        image.set(1, 1, Rgba::new(0, 0, 255));
        let mut bytes = encode(&image);
        let height = i32::from_le_bytes(bytes[22..26].try_into().unwrap());
        bytes[22..26].copy_from_slice(&(-height).to_le_bytes());
        let row_bytes = (image.width as usize * 3).div_ceil(4) * 4;
        let top = bytes[54..].to_vec();
        let mut flipped = top.clone();
        flipped[..row_bytes].copy_from_slice(&top[row_bytes..row_bytes * 2]);
        flipped[row_bytes..row_bytes * 2].copy_from_slice(&top[..row_bytes]);
        bytes[54..].copy_from_slice(&flipped);
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded.pixel(0, 0), Rgba::new(255, 0, 0));
        assert_eq!(decoded.pixel(1, 1), Rgba::new(0, 0, 255));

        let mut palette_bytes = Vec::new();
        palette_bytes.extend_from_slice(b"BM");
        palette_bytes.extend_from_slice(&70u32.to_le_bytes());
        palette_bytes.extend_from_slice(&0u32.to_le_bytes());
        palette_bytes.extend_from_slice(&62u32.to_le_bytes());
        palette_bytes.extend_from_slice(&40u32.to_le_bytes());
        palette_bytes.extend_from_slice(&2i32.to_le_bytes());
        palette_bytes.extend_from_slice(&1i32.to_le_bytes());
        palette_bytes.extend_from_slice(&1u16.to_le_bytes());
        palette_bytes.extend_from_slice(&8u16.to_le_bytes());
        palette_bytes.extend_from_slice(&0u32.to_le_bytes());
        palette_bytes.extend_from_slice(&8u32.to_le_bytes());
        palette_bytes.extend_from_slice(&2835u32.to_le_bytes());
        palette_bytes.extend_from_slice(&2835u32.to_le_bytes());
        palette_bytes.extend_from_slice(&2u32.to_le_bytes());
        palette_bytes.extend_from_slice(&0u32.to_le_bytes());
        palette_bytes.extend_from_slice(&[0, 0, 255, 0]);
        palette_bytes.extend_from_slice(&[0, 255, 0, 0]);
        palette_bytes.extend_from_slice(&[0, 1, 0, 0]);
        let decoded = decode(&palette_bytes).unwrap();
        assert_eq!(decoded.pixel(0, 0), Rgba::new(255, 0, 0));
        assert_eq!(decoded.pixel(1, 0), Rgba::new(0, 255, 0));
    }

    #[test]
    fn rejects_non_bmp() {
        assert!(decode(b"nope").is_err());
    }
}
