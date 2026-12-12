//! Truevision TGA, Plan 9's `jpg/tga`.

use crate::pixel::{Image, Rgba};

pub fn decode(data: &[u8]) -> Result<Image, String> {
    if data.len() < 18 {
        return Err("truncated TGA header".into());
    }
    let id_length = data[0] as usize;
    let color_map_type = data[1];
    let image_type = data[2];
    let width = u16::from_le_bytes(data[12..14].try_into().unwrap()) as u32;
    let height = u16::from_le_bytes(data[14..16].try_into().unwrap()) as u32;
    let bpp = data[16];
    let descriptor = data[17];
    if width == 0 || height == 0 {
        return Err("bad TGA dimensions".into());
    }
    if color_map_type != 0 {
        return Err("colour-mapped TGA is not supported".into());
    }
    let rle = matches!(image_type, 10 | 11);
    let grayscale = matches!(image_type, 3 | 11);
    if !matches!(image_type, 2 | 3 | 10 | 11) {
        return Err(format!("unsupported TGA type {image_type}"));
    }
    if !matches!(bpp, 8 | 24 | 32) || (grayscale && bpp != 8) || (!grayscale && bpp == 8) {
        return Err(format!("unsupported TGA depth {bpp}"));
    }
    let mut pos = 18 + id_length;
    let mut pixels = Vec::with_capacity((width * height) as usize);
    let bytes_per_pixel = (bpp / 8) as usize;
    let read_pixel = |pos: &mut usize| -> Result<Rgba, String> {
        let slice = data.get(*pos..*pos + bytes_per_pixel).ok_or("truncated TGA pixels")?;
        *pos += bytes_per_pixel;
        Ok(if grayscale {
            Rgba::new(slice[0], slice[0], slice[0])
        } else if bpp == 24 {
            Rgba::new(slice[2], slice[1], slice[0])
        } else {
            Rgba::rgba(slice[2], slice[1], slice[0], slice[3])
        })
    };
    if rle {
        while pixels.len() < (width * height) as usize {
            let packet = *data.get(pos).ok_or("truncated TGA RLE packet")?;
            pos += 1;
            let count = (packet & 0x7F) as usize + 1;
            if packet & 0x80 != 0 {
                let pixel = read_pixel(&mut pos)?;
                for _ in 0..count {
                    pixels.push(pixel);
                }
            } else {
                for _ in 0..count {
                    pixels.push(read_pixel(&mut pos)?);
                }
            }
        }
    } else {
        pixels.reserve((width * height) as usize);
        for _ in 0..width * height {
            pixels.push(read_pixel(&mut pos)?);
        }
    }
    pixels.truncate((width * height) as usize);
    let top_origin = descriptor & 0x20 != 0;
    let right_origin = descriptor & 0x10 != 0;
    let mut image = Image::new(width, height);
    for y in 0..height {
        for x in 0..width {
            let index = (y * width + x) as usize;
            let dx = if right_origin { width - 1 - x } else { x };
            let dy = if top_origin { y } else { height - 1 - y };
            image.set(dx, dy, pixels[index]);
        }
    }
    Ok(image)
}

pub fn encode(image: &Image) -> Vec<u8> {
    let mut out = Vec::with_capacity(18 + image.pixels.len() * 3);
    out.push(0);
    out.push(0);
    out.push(2);
    out.extend_from_slice(&[0; 5]);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(image.width as u16).to_le_bytes());
    out.extend_from_slice(&(image.height as u16).to_le_bytes());
    out.push(24);
    out.push(0x20);
    for pixel in &image.pixels {
        out.extend_from_slice(&[pixel.b, pixel.g, pixel.r]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    #[test]
    fn uncompressed_round_trip_is_exact() {
        let mut image = Image::new(4, 3);
        for (index, pixel) in image.pixels.iter_mut().enumerate() {
            *pixel = Rgba::new(index as u8, (index * 3) as u8, 255 - index as u8);
        }
        let decoded = decode(&encode(&image)).unwrap();
        assert_eq!(decoded, image);
        assert_eq!(encode(&image)[2], 2);
    }

    #[test]
    fn rle_and_bottom_origin_decode() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0, 0, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.push(24);
        bytes.push(0);
        bytes.push(0x01);
        bytes.extend_from_slice(&[0, 0, 255]);
        bytes.extend_from_slice(&[0, 255, 0]);
        let image = decode(&bytes).unwrap();
        assert_eq!(image.pixel(0, 0), Rgba::new(255, 0, 0));
        assert_eq!(image.pixel(1, 0), Rgba::new(0, 255, 0));
        assert!(decode(b"short").is_err());
    }

    #[test]
    fn grayscale_decodes() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.push(8);
        bytes.push(0x20);
        bytes.push(77);
        assert_eq!(decode(&bytes).unwrap().pixel(0, 0), Rgba::new(77, 77, 77));
    }
}
