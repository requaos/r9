//! Format dispatch, the Plan 9 `image(6)` container, and the raw video
//! formats `yuv` and `v210`.

use std::fmt;
use std::io::Cursor;

use crate::pixel::{Image, Rgba};
use crate::{bmp, gif, ico, jpeg, png, ppm, tga};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Format {
    Ppm,
    Bmp,
    Tga,
    Gif,
    Png,
    Ico,
    Jpeg,
    Plan9,
}

impl Format {
    pub fn from_name(name: &str) -> Option<Format> {
        let name = name.trim_start_matches('.').to_ascii_lowercase();
        Some(match name.as_str() {
            "ppm" | "pnm" | "p6" => Format::Ppm,
            "bmp" | "dib" => Format::Bmp,
            "tga" | "targa" | "vda" | "icb" | "vst" => Format::Tga,
            "gif" => Format::Gif,
            "png" => Format::Png,
            "ico" | "cur" => Format::Ico,
            "jpg" | "jpeg" | "jpe" => Format::Jpeg,
            "9" | "bit" | "image" => Format::Plan9,
            _ => return None,
        })
    }

    pub fn sniff(data: &[u8]) -> Option<Format> {
        if data.starts_with(b"\x89PNG") {
            Some(Format::Png)
        } else if data.starts_with(b"GIF8") {
            Some(Format::Gif)
        } else if data.starts_with(&[0xFF, 0xD8]) {
            Some(Format::Jpeg)
        } else if data.starts_with(b"BM") {
            Some(Format::Bmp)
        } else if data.starts_with(b"P6") || data.starts_with(b"P3") || data.starts_with(b"P7") {
            Some(Format::Ppm)
        } else if data.len() >= 6
            && (data[..4] == [0, 0, 1, 0] || data[..4] == [0, 0, 2, 0])
            && u16::from_le_bytes([data[4], data[5]]) > 0
        {
            Some(Format::Ico)
        } else if looks_like_plan9(data) {
            Some(Format::Plan9)
        } else if data.len() >= 18 && matches!(data[2], 2 | 3 | 10 | 11) {
            Some(Format::Tga)
        } else {
            None
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Ppm => "ppm",
            Format::Bmp => "bmp",
            Format::Tga => "tga",
            Format::Gif => "gif",
            Format::Png => "png",
            Format::Ico => "ico",
            Format::Jpeg => "jpg",
            Format::Plan9 => "bit",
        }
    }
}

fn looks_like_plan9(data: &[u8]) -> bool {
    plan9_header(data).is_ok_and(|(_, width, height, bpp)| {
        (width as u64 * height as u64)
            .checked_mul(bpp as u64)
            .is_some_and(|needed| needed <= (data.len() - 60) as u64)
    })
}

/// Limits enforced before any pixel buffer is allocated or data decompressed.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DecodeBounds {
    pub max_input: usize,
    pub max_axis: u32,
    pub max_pixels: u64,
}

/// Widest native layout the bounded decoders emit: 16-bit RGBA.
const NATIVE_BYTES_PER_PIXEL: u64 = 8;
/// Decoder working memory beyond its native output buffer.
const DECODER_SCRATCH: u64 = 16 << 20;

impl DecodeBounds {
    /// Peak 224 MiB: see [`DecodeBounds::peak_bytes`].
    pub const WALLPAPER: DecodeBounds =
        DecodeBounds { max_input: 16 << 20, max_axis: 8192, max_pixels: 16 << 20 };

    /// The decoder's `max_alloc`: its widest native output plus fixed scratch.
    pub const fn decoder_alloc(&self) -> u64 {
        self.max_pixels.saturating_mul(NATIVE_BYTES_PER_PIXEL).saturating_add(DECODER_SCRATCH)
    }

    /// Upper bound on bytes live in [`decode_bounded`]: the input, the decoder
    /// allocation, and the RGBA result built while the native buffer is held.
    pub const fn peak_bytes(&self) -> u64 {
        (self.max_input as u64)
            .saturating_add(self.decoder_alloc())
            .saturating_add(self.max_pixels.saturating_mul(4))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecodeError {
    OverBudget,
    Unsupported,
    Corrupt(String),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::OverBudget => f.write_str("over decode budget"),
            DecodeError::Unsupported => f.write_str("unsupported format"),
            DecodeError::Corrupt(why) => write!(f, "corrupt image: {why}"),
        }
    }
}

fn bounded_error(err: image::ImageError) -> DecodeError {
    match err {
        image::ImageError::Limits(_) => DecodeError::OverBudget,
        image::ImageError::Unsupported(_) => DecodeError::Unsupported,
        other => DecodeError::Corrupt(other.to_string()),
    }
}

/// Decode PNG, JPEG, BMP, GIF (first frame), PNM or TGA within `bounds`,
/// probing the header under dimension and allocation limits first.
pub fn decode_bounded(
    data: &[u8],
    format: Format,
    bounds: DecodeBounds,
) -> Result<Image, DecodeError> {
    let format = match format {
        Format::Png => image::ImageFormat::Png,
        Format::Jpeg => image::ImageFormat::Jpeg,
        Format::Bmp => image::ImageFormat::Bmp,
        Format::Gif => image::ImageFormat::Gif,
        Format::Ppm => image::ImageFormat::Pnm,
        Format::Tga => image::ImageFormat::Tga,
        Format::Ico | Format::Plan9 => return Err(DecodeError::Unsupported),
    };
    if data.len() > bounds.max_input {
        return Err(DecodeError::OverBudget);
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(bounds.max_axis);
    limits.max_image_height = Some(bounds.max_axis);
    limits.max_alloc = Some(bounds.decoder_alloc());
    let reader = |limits: image::Limits| {
        let mut reader = image::ImageReader::with_format(Cursor::new(data), format);
        reader.limits(limits);
        reader
    };
    let (width, height) = reader(limits.clone()).into_dimensions().map_err(bounded_error)?;
    if width == 0 || height == 0 {
        return Err(DecodeError::Corrupt("empty image".into()));
    }
    if width > bounds.max_axis
        || height > bounds.max_axis
        || width as u64 * height as u64 > bounds.max_pixels
    {
        return Err(DecodeError::OverBudget);
    }
    let decoded = reader(limits).decode().map_err(bounded_error)?;
    if (decoded.width(), decoded.height()) != (width, height) {
        return Err(DecodeError::Corrupt("dimensions changed while decoding".into()));
    }
    Ok(into_image(decoded))
}

/// Convert straight into the result so no intermediate RGBA8 copy is live.
fn into_image(decoded: image::DynamicImage) -> Image {
    use image::GenericImageView;
    if let image::DynamicImage::ImageRgba8(buffer) = decoded {
        return Image::from_rgba_image(buffer);
    }
    let (width, height) = decoded.dimensions();
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for y in 0..height {
        for x in 0..width {
            let [r, g, b, a] = decoded.get_pixel(x, y).0;
            pixels.push(Rgba::rgba(r, g, b, a));
        }
    }
    Image { width, height, pixels }
}

pub fn decode(data: &[u8], format: Option<Format>) -> Result<Image, String> {
    let format = format.or_else(|| Format::sniff(data)).ok_or("unknown image format")?;
    match format {
        Format::Ppm => ppm::decode(data),
        Format::Bmp => bmp::decode(data),
        Format::Tga => tga::decode(data),
        Format::Gif => gif::decode(data),
        Format::Png => png::decode(data),
        Format::Ico => ico::decode(data),
        Format::Jpeg => jpeg::decode(data),
        Format::Plan9 => decode_plan9(data),
    }
}

pub fn encode(image: &Image, format: Format) -> Vec<u8> {
    match format {
        Format::Ppm => ppm::encode(image),
        Format::Bmp => bmp::encode(image),
        Format::Tga => tga::encode(image),
        Format::Gif => gif::encode(image),
        Format::Png => png::encode(image),
        Format::Ico => ico::encode(image),
        Format::Jpeg => jpeg::encode(image),
        Format::Plan9 => encode_plan9(image),
    }
}

fn fixed_field(value: &str) -> [u8; 12] {
    let mut field = [b' '; 12];
    let bytes = value.as_bytes();
    let take = bytes.len().min(11);
    field[11 - take..11].copy_from_slice(&bytes[bytes.len() - take..]);
    field
}

/// Uncompressed Plan 9 `image(6)`: five 11-character fields and BGR rows.
pub fn encode_plan9(image: &Image) -> Vec<u8> {
    let mut out = Vec::with_capacity(60 + image.pixels.len() * 3);
    out.extend_from_slice(&fixed_field("r8g8b8"));
    out.extend_from_slice(&fixed_field("0"));
    out.extend_from_slice(&fixed_field("0"));
    out.extend_from_slice(&fixed_field(&image.width.to_string()));
    out.extend_from_slice(&fixed_field(&image.height.to_string()));
    for y in 0..image.height {
        for x in 0..image.width {
            let pixel = image.pixel(x, y);
            out.extend_from_slice(&[pixel.b, pixel.g, pixel.r]);
        }
    }
    out
}

/// Channel string, width, height and bytes per pixel, without allocating pixels.
fn plan9_header(data: &[u8]) -> Result<(String, u32, u32, usize), String> {
    if data.starts_with(b"compressed\n") {
        return Err("compressed Plan 9 images are not supported".into());
    }
    if data.len() < 60 {
        return Err("short Plan 9 image header".into());
    }
    let field = |index: usize| -> String {
        String::from_utf8_lossy(&data[index * 12..index * 12 + 11]).trim().to_string()
    };
    let chan = field(0);
    let min_x = i64::from(field(1).parse::<i32>().unwrap_or(0));
    let min_y = i64::from(field(2).parse::<i32>().unwrap_or(0));
    let max_x = i64::from(field(3).parse::<i32>().map_err(|_| "bad Plan 9 image width")?);
    let max_y = i64::from(field(4).parse::<i32>().map_err(|_| "bad Plan 9 image height")?);
    let width = u32::try_from((max_x - min_x).max(0)).map_err(|_| "Plan 9 image too wide")?;
    let height = u32::try_from((max_y - min_y).max(0)).map_err(|_| "Plan 9 image too tall")?;
    if width == 0 || height == 0 {
        return Err("empty Plan 9 image".into());
    }
    let bytes_per_pixel = match chan.as_str() {
        "r8g8b8" | "bgr8" => 3,
        "r8g8b8a8" => 4,
        "k8" => 1,
        other => return Err(format!("unsupported Plan 9 channel string {other}")),
    };
    Ok((chan, width, height, bytes_per_pixel))
}

pub fn decode_plan9(data: &[u8]) -> Result<Image, String> {
    let (chan, width, height, bytes_per_pixel) = plan9_header(data)?;
    let body = &data[60..];
    let needed = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(bytes_per_pixel))
        .ok_or("Plan 9 image too large")?;
    if body.len() < needed {
        return Err("truncated Plan 9 image pixels".into());
    }
    let mut image = Image::new(width, height);
    for y in 0..height as usize {
        for x in 0..width as usize {
            let at = (y * width as usize + x) * bytes_per_pixel;
            let pixel = match chan.as_str() {
                "r8g8b8" | "bgr8" => Rgba::new(body[at + 2], body[at + 1], body[at]),
                "r8g8b8a8" => Rgba::rgba(body[at + 2], body[at + 1], body[at], body[at + 3]),
                _ => {
                    let value = body[at];
                    Rgba::new(value, value, value)
                }
            };
            image.set(x as u32, y as u32, pixel);
        }
    }
    Ok(image)
}

/// ITU-R BT.601 YUV 4:2:0.
pub fn decode_yuv420(data: &[u8], width: u32, height: u32) -> Result<Image, String> {
    let w = width as usize;
    let h = height as usize;
    let luma_size = w * h;
    let chroma_w = w.div_ceil(2);
    let chroma_h = h.div_ceil(2);
    let needed = luma_size + chroma_w * chroma_h * 2;
    if data.len() < needed {
        return Err("truncated YUV420 image".into());
    }
    let y_plane = &data[..luma_size];
    let u_plane = &data[luma_size..luma_size + chroma_w * chroma_h];
    let v_plane = &data[luma_size + chroma_w * chroma_h..needed];
    let mut image = Image::new(width, height);
    for y in 0..h {
        for x in 0..w {
            let luma = y_plane[y * w + x] as f32;
            let u = u_plane[(y / 2) * chroma_w + x / 2] as f32 - 128.0;
            let v = v_plane[(y / 2) * chroma_w + x / 2] as f32 - 128.0;
            image.set(
                x as u32,
                y as u32,
                Rgba::new(
                    clamp(luma + 1.402 * v),
                    clamp(luma - 0.344_136 * u - 0.714_136 * v),
                    clamp(luma + 1.772 * u),
                ),
            );
        }
    }
    Ok(image)
}

pub fn encode_yuv420(image: &Image) -> Vec<u8> {
    let w = image.width as usize;
    let h = image.height as usize;
    let chroma_w = w.div_ceil(2);
    let chroma_h = h.div_ceil(2);
    let mut y_plane = vec![0u8; w * h];
    let mut u_plane = vec![128u8; chroma_w * chroma_h];
    let mut v_plane = vec![128u8; chroma_w * chroma_h];
    for y in 0..h {
        for x in 0..w {
            let pixel = image.pixel(x as u32, y as u32);
            let (r, g, b) = (pixel.r as f32, pixel.g as f32, pixel.b as f32);
            y_plane[y * w + x] =
                (0.299 * r + 0.587 * g + 0.114 * b).round().clamp(0.0, 255.0) as u8;
            if x % 2 == 0 && y % 2 == 0 {
                let index = (y / 2) * chroma_w + x / 2;
                u_plane[index] = (-0.168_736 * r - 0.331_264 * g + 0.5 * b + 128.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                v_plane[index] = (0.5 * r - 0.418_688 * g - 0.081_312 * b + 128.0)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }
    let mut out = y_plane;
    out.extend_from_slice(&u_plane);
    out.extend_from_slice(&v_plane);
    out
}

fn clamp(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

/// v210 4:2:2 10-bit samples: four little-endian words carry six pixels.
pub fn decode_v210(data: &[u8], width: u32, height: u32) -> Result<Image, String> {
    let stride = (width as usize).div_ceil(6) * 16;
    if data.len() < stride * height as usize {
        return Err("truncated v210 image".into());
    }
    let mut image = Image::new(width, height);
    for y in 0..height as usize {
        let row = &data[y * stride..(y + 1) * stride];
        for group in 0..width.div_ceil(6) as usize {
            let base = group * 16;
            let word = |offset: usize| -> u32 {
                u32::from_le_bytes(row[base + offset..base + offset + 4].try_into().unwrap())
            };
            let (w0, w1, w2, w3) = (word(0), word(4), word(8), word(12));
            let u0 = w0 & 0x3FF;
            let y0 = (w0 >> 10) & 0x3FF;
            let v0 = (w0 >> 20) & 0x3FF;
            let y1 = w1 & 0x3FF;
            let u2 = (w1 >> 10) & 0x3FF;
            let y2 = (w1 >> 20) & 0x3FF;
            let v2 = w2 & 0x3FF;
            let y3 = (w2 >> 10) & 0x3FF;
            let u4 = (w2 >> 20) & 0x3FF;
            let y4 = w3 & 0x3FF;
            let v4 = (w3 >> 10) & 0x3FF;
            let y5 = (w3 >> 20) & 0x3FF;
            let samples = [
                (y0, u0, v0),
                (y1, u0, v0),
                (y2, u2, v2),
                (y3, u2, v2),
                (y4, u4, v4),
                (y5, u4, v4),
            ];
            for (pixel_index, (luma, u, v)) in samples.iter().enumerate() {
                let x = group * 6 + pixel_index;
                if x >= width as usize {
                    break;
                }
                let luma = *luma as f32 * 255.0 / 1023.0;
                let u = *u as f32 * 255.0 / 1023.0 - 128.0;
                let v = *v as f32 * 255.0 / 1023.0 - 128.0;
                image.set(
                    x as u32,
                    y as u32,
                    Rgba::new(
                        clamp(luma + 1.402 * v),
                        clamp(luma - 0.344_136 * u - 0.714_136 * v),
                        clamp(luma + 1.772 * u),
                    ),
                );
            }
        }
    }
    Ok(image)
}

pub fn encode_v210(image: &Image) -> Vec<u8> {
    let width = image.width as usize;
    let height = image.height as usize;
    let stride = width.div_ceil(6) * 16;
    let mut out = vec![0u8; stride * height];
    let sample = |x: usize, y: usize| -> (u32, u32, u32) {
        let x = x.min(width - 1);
        let pixel = image.pixel(x as u32, y as u32);
        let (r, g, b) = (pixel.r as f32, pixel.g as f32, pixel.b as f32);
        let luma = ((0.299 * r + 0.587 * g + 0.114 * b) * 1023.0 / 255.0).round() as u32;
        let u = ((-0.168_736 * r - 0.331_264 * g + 0.5 * b + 128.0) * 1023.0 / 255.0)
            .round()
            .clamp(0.0, 1023.0) as u32;
        let v = ((0.5 * r - 0.418_688 * g - 0.081_312 * b + 128.0) * 1023.0 / 255.0)
            .round()
            .clamp(0.0, 1023.0) as u32;
        (luma, u, v)
    };
    for y in 0..height {
        for group in 0..width.div_ceil(6) {
            let base = y * stride + group * 16;
            let (y0, u0, v0) = sample(group * 6, y);
            let (y1, _, _) = sample(group * 6 + 1, y);
            let (y2, u2, v2) = sample(group * 6 + 2, y);
            let (y3, _, _) = sample(group * 6 + 3, y);
            let (y4, u4, v4) = sample(group * 6 + 4, y);
            let (y5, _, _) = sample(group * 6 + 5, y);
            let w0 = u0 | (y0 << 10) | (v0 << 20);
            let w1 = y1 | (u2 << 10) | (y2 << 20);
            let w2 = v2 | (y3 << 10) | (u4 << 20);
            let w3 = y4 | (v4 << 10) | (y5 << 20);
            put_word(&mut out[base..], w0);
            put_word(&mut out[base + 4..], w1);
            put_word(&mut out[base + 8..], w2);
            put_word(&mut out[base + 12..], w3);
        }
    }
    out
}

fn put_word(dst: &mut [u8], word: u32) {
    if dst.len() >= 4 {
        dst[..4].copy_from_slice(&word.to_le_bytes());
    }
}

pub fn palette(image: &Image) -> Vec<Rgba> {
    let mut colors: Vec<Rgba> = Vec::new();
    for pixel in &image.pixels {
        if !colors.contains(pixel) {
            colors.push(*pixel);
            if colors.len() >= 256 {
                break;
            }
        }
    }
    colors
}

#[cfg(test)]
mod tests {
    use super::{
        DecodeBounds, DecodeError, Format, decode, decode_bounded, decode_plan9, decode_v210,
        decode_yuv420, encode, encode_plan9, encode_v210, encode_yuv420, palette,
    };
    use crate::pixel::{Image, Rgba};

    fn gradient(w: u32, h: u32) -> Image {
        let mut image = Image::new(w, h);
        for y in 0..h {
            for x in 0..w {
                image.set(x, y, Rgba::new((x * 8) as u8, (y * 8) as u8, 100));
            }
        }
        image
    }

    #[test]
    fn every_format_dispatches_and_round_trips() {
        let image = gradient(8, 8);
        for format in [Format::Ppm, Format::Bmp, Format::Tga, Format::Png, Format::Ico] {
            let encoded = encode(&image, format);
            let decoded = decode(&encoded, Some(format)).unwrap();
            assert_eq!(decoded, image, "{format:?}");
        }
        let gif_decoded = decode(&encode(&image, Format::Gif), Some(Format::Gif)).unwrap();
        assert_eq!(gif_decoded, image);
        let jpeg_decoded = decode(&encode(&image, Format::Jpeg), Some(Format::Jpeg)).unwrap();
        assert_eq!((jpeg_decoded.width, jpeg_decoded.height), (8, 8));
    }

    #[test]
    fn sniffing_identifies_the_wire_formats() {
        for format in [Format::Ppm, Format::Bmp, Format::Tga, Format::Gif, Format::Png, Format::Ico]
        {
            let bytes = encode(&gradient(3, 3), format);
            assert_eq!(Format::sniff(&bytes), Some(format), "{format:?}");
        }
        assert_eq!(Format::from_name(".JPEG"), Some(Format::Jpeg));
        assert_eq!(Format::from_name("nope"), None);
    }

    #[test]
    fn plan9_images_use_fixed_fields_and_bgr_rows() {
        let image = gradient(4, 2);
        let encoded = encode_plan9(&image);
        assert_eq!(encoded.len(), 60 + 4 * 2 * 3);
        assert_eq!(&encoded[5..11], b"r8g8b8");
        let decoded = decode_plan9(&encoded).unwrap();
        assert_eq!(decoded, image);
        assert!(decode_plan9(b"compressed\n").is_err());
    }

    #[test]
    fn yuv420_round_trip_is_close() {
        let image = gradient(16, 8);
        let encoded = encode_yuv420(&image);
        let decoded = decode_yuv420(&encoded, 16, 8).unwrap();
        let mut error = 0i32;
        for (a, b) in image.pixels.iter().zip(&decoded.pixels) {
            error += (a.r as i32 - b.r as i32).abs() + (a.g as i32 - b.g as i32).abs();
        }
        assert!(error < 800, "error {error}");
        assert!(decode_yuv420(&encoded, 32, 8).is_err());
    }

    #[test]
    fn v210_round_trip_and_palette() {
        let image = gradient(12, 4);
        let encoded = encode_v210(&image);
        let decoded = decode_v210(&encoded, 12, 4).unwrap();
        assert_eq!((decoded.width, decoded.height), (12, 4));
        assert!(palette(&image).len() > 2);
    }

    #[test]
    fn bounded_decode_checks_input_axes_and_pixels_before_decoding() {
        let bounds = DecodeBounds { max_input: 4096, max_axis: 16, max_pixels: 64 };
        let image = gradient(8, 8);
        for format in [Format::Ppm, Format::Bmp, Format::Tga, Format::Gif, Format::Png] {
            let bytes = encode(&image, format);
            assert_eq!(decode_bounded(&bytes, format, bounds).unwrap(), image, "{format:?}");
        }
        let jpeg = encode(&image, Format::Jpeg);
        assert_eq!(decode_bounded(&jpeg, Format::Jpeg, bounds).unwrap().width, 8);
        let tight = DecodeBounds { max_input: 4096, max_axis: 16, max_pixels: 63 };
        for format in
            [Format::Ppm, Format::Bmp, Format::Tga, Format::Gif, Format::Png, Format::Jpeg]
        {
            let bytes = encode(&image, format);
            assert_eq!(
                decode_bounded(&bytes, format, tight),
                Err(DecodeError::OverBudget),
                "{format:?}"
            );
            let narrow = DecodeBounds { max_axis: 7, ..bounds };
            assert_eq!(decode_bounded(&bytes, format, narrow), Err(DecodeError::OverBudget));
            let short = DecodeBounds { max_input: bytes.len() - 1, ..bounds };
            assert_eq!(decode_bounded(&bytes, format, short), Err(DecodeError::OverBudget));
        }
        assert!(matches!(
            decode_bounded(b"P6\n2 2\n255\n\0", Format::Ppm, bounds),
            Err(DecodeError::Corrupt(_))
        ));
        assert_eq!(
            decode_bounded(b"P6\n100000 100000\n255\n", Format::Ppm, bounds),
            Err(DecodeError::OverBudget)
        );
        assert_eq!(
            decode_bounded(&encode(&image, Format::Ico), Format::Ico, bounds),
            Err(DecodeError::Unsupported)
        );
    }

    #[test]
    fn wallpaper_peak_memory_is_bounded_for_the_largest_image() {
        let bounds = DecodeBounds::WALLPAPER;
        let (width, height) = (8192u64, 2048u64);
        assert_eq!(width * height, bounds.max_pixels);
        let native16 = width * height * 8;
        let result = width * height * 4;
        assert!(bounds.decoder_alloc() >= native16, "16-bit RGBA must fit the decoder");
        assert_eq!(bounds.peak_bytes(), (16 << 20) + native16 + (16 << 20) + result);
        assert_eq!(bounds.peak_bytes(), 224 << 20);
        assert!(bounds.peak_bytes() <= 256 << 20);
    }

    #[test]
    fn sixteen_bit_png_converts_like_rgba8() {
        let mut wide = image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(8, 8);
        for (x, y, p) in wide.enumerate_pixels_mut() {
            *p = image::Rgba([(x * 8000) as u16, (y * 9000) as u16, 0x8080, 0xFFFF - x as u16]);
        }
        let dynamic = image::DynamicImage::ImageRgba16(wide);
        let mut png = std::io::Cursor::new(Vec::new());
        dynamic.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let want = Image::from_rgba_image(dynamic.into_rgba8());
        let bounds = DecodeBounds { max_input: 4096, max_axis: 8, max_pixels: 64 };
        assert_eq!(decode_bounded(png.get_ref(), Format::Png, bounds).unwrap(), want);
    }

    #[test]
    fn plan9_probe_survives_hostile_headers() {
        let mut header = Vec::new();
        for field in ["r8g8b8", "-2147483648", "-2147483648", "2147483647", "2147483647"] {
            header.extend_from_slice(&super::fixed_field(field));
        }
        assert!(decode_plan9(&header).is_err());
        assert_eq!(Format::sniff(&header), None);
    }
}
