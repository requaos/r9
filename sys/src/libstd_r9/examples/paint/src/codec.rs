//! PPM (P6) and PNG save/load for the paint canvas.

use std::path::Path;

use crate::canvas::{Canvas, Rgba};

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Format {
    Ppm,
    Png,
}

pub fn encode_ppm(canvas: &Canvas) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(format!("P6\n{} {}\n255\n", canvas.width(), canvas.height()).as_bytes());
    out.reserve(canvas.pixels().len() * 3);
    for p in canvas.pixels() {
        out.extend_from_slice(&[p.r, p.g, p.b]);
    }
    out
}

fn ppm_token<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    loop {
        while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos < bytes.len() && bytes[*pos] == b'#' {
            while *pos < bytes.len() && bytes[*pos] != b'\n' {
                *pos += 1;
            }
            continue;
        }
        break;
    }
    if *pos >= bytes.len() {
        return None;
    }
    let start = *pos;
    while *pos < bytes.len() && !bytes[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
    Some(&bytes[start..*pos])
}

pub fn decode_ppm(bytes: &[u8]) -> Result<Canvas, String> {
    let mut pos = 0usize;
    let magic = ppm_token(bytes, &mut pos).ok_or_else(|| "empty PPM".to_string())?;
    if magic != b"P6" {
        return Err("not a binary PPM (P6)".into());
    }
    let parse_dim = |token: Option<&[u8]>, name: &str| -> Result<u32, String> {
        let token = token.ok_or_else(|| format!("missing PPM {name}"))?;
        let text = std::str::from_utf8(token).map_err(|_| format!("bad PPM {name}"))?;
        let value = text.parse::<u32>().map_err(|_| format!("bad PPM {name}"))?;
        if value == 0 {
            return Err(format!("PPM {name} must be non-zero"));
        }
        Ok(value)
    };
    let width = parse_dim(ppm_token(bytes, &mut pos), "width")?;
    let height = parse_dim(ppm_token(bytes, &mut pos), "height")?;
    let maxval = parse_dim(ppm_token(bytes, &mut pos), "maxval")?;
    if maxval != 255 {
        return Err("only 8-bit PPM (maxval 255) is supported".into());
    }
    if pos >= bytes.len() || !bytes[pos].is_ascii_whitespace() {
        return Err("PPM header is not followed by raster data".into());
    }
    if bytes[pos] == b'\r' && pos + 1 < bytes.len() && bytes[pos + 1] == b'\n' {
        pos += 2;
    } else {
        pos += 1;
    }
    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "PPM dimensions overflow".to_string())?;
    let needed = count.checked_mul(3).ok_or_else(|| "PPM raster size overflow".to_string())?;
    let raster = bytes.get(pos..pos + needed).ok_or_else(|| "truncated PPM raster".to_string())?;
    let mut pixels = Vec::with_capacity(count);
    for chunk in raster.chunks_exact(3) {
        pixels.push(Rgba::new(chunk[0], chunk[1], chunk[2]));
    }
    Canvas::from_pixels(width, height, pixels)
}

pub fn encode_png(canvas: &Canvas) -> Result<Vec<u8>, String> {
    let raw = canvas.rgba_bytes();
    let image = image::RgbaImage::from_raw(canvas.width(), canvas.height(), raw)
        .ok_or_else(|| "invalid PNG raster dimensions".to_string())?;
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(cursor.into_inner())
}

pub fn decode_png(bytes: &[u8]) -> Result<Canvas, String> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .map_err(|e| format!("PNG decode failed: {e}"))?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    let pixels = rgba
        .pixels()
        .map(|p| {
            let c = p.0;
            Rgba::rgba(c[0], c[1], c[2], c[3])
        })
        .collect::<Vec<_>>();
    Canvas::from_pixels(width, height, pixels)
}

pub fn encode(format: Format, canvas: &Canvas) -> Result<Vec<u8>, String> {
    match format {
        Format::Ppm => Ok(encode_ppm(canvas)),
        Format::Png => encode_png(canvas),
    }
}

pub fn decode(bytes: &[u8]) -> Result<Canvas, String> {
    if bytes.starts_with(PNG_SIGNATURE) {
        decode_png(bytes)
    } else if bytes.starts_with(b"P6") {
        decode_ppm(bytes)
    } else {
        Err("unrecognised image format".into())
    }
}

pub fn load(path: impl AsRef<Path>) -> Result<Canvas, String> {
    let bytes = std::fs::read(path.as_ref())
        .map_err(|e| format!("reading {}: {e}", path.as_ref().display()))?;
    decode(&bytes)
}

fn format_for_path(path: &Path) -> Format {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("png") => Format::Png,
        _ => Format::Ppm,
    }
}

pub fn save(path: impl AsRef<Path>, canvas: &Canvas) -> Result<(), String> {
    let path = path.as_ref();
    let bytes = encode(format_for_path(path), canvas)?;
    std::fs::write(path, bytes).map_err(|e| format!("writing {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Rgba;

    fn sample() -> Canvas {
        let mut canvas = Canvas::new(7, 5);
        for y in 0..5u32 {
            for x in 0..7u32 {
                let p = Rgba::new((x * 37) as u8, (y * 51) as u8, ((x + y) * 29) as u8);
                canvas.set_pixel(x as i32, y as i32, p);
            }
        }
        canvas
    }

    fn temp_path(name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("r9-paint-{}-{nanos}-{name}", std::process::id()))
    }

    #[test]
    fn ppm_save_and_reload_are_byte_equal() {
        let canvas = sample();
        let encoded = encode_ppm(&canvas);
        assert!(encoded.starts_with(b"P6\n7 5\n255\n"));
        let decoded = decode_ppm(&encoded).unwrap();
        assert_eq!(decoded.width(), 7);
        assert_eq!(decoded.height(), 5);
        assert_eq!(decoded.rgba_bytes(), canvas.rgba_bytes());
        assert_eq!(decoded.pixels(), canvas.pixels());

        let path = temp_path("roundtrip.ppm");
        save(&path, &canvas).unwrap();
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk, encoded);
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.rgba_bytes(), canvas.rgba_bytes());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn png_save_and_reload_are_byte_equal() {
        let canvas = sample();
        let encoded = encode_png(&canvas).unwrap();
        let decoded = decode_png(&encoded).unwrap();
        assert_eq!(decoded.width(), 7);
        assert_eq!(decoded.height(), 5);
        assert_eq!(decoded.rgba_bytes(), canvas.rgba_bytes());

        let path = temp_path("roundtrip.png");
        save(&path, &canvas).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.rgba_bytes(), canvas.rgba_bytes());
        let on_disk = std::fs::read(&path).unwrap();
        assert_eq!(on_disk, encoded);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn format_detection_and_invalid_input_are_rejected() {
        let canvas = sample();
        let ppm = encode(Format::Ppm, &canvas).unwrap();
        let png = encode(Format::Png, &canvas).unwrap();
        assert_eq!(decode(&ppm).unwrap().rgba_bytes(), canvas.rgba_bytes());
        assert_eq!(decode(&png).unwrap().rgba_bytes(), canvas.rgba_bytes());
        assert!(decode_ppm(b"P3\n1 1\n255\n0 0 0\n").is_err());
        assert!(decode_ppm(b"P6\n7 5\n255\nshort").is_err());
        assert!(decode(b"not an image").is_err());
        assert!(decode_png(&ppm).is_err());
    }
}
