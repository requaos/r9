//! Format dispatch, the Plan 9 `image(6)` container, and the raw video
//! formats `yuv` and `v210`.

use std::fmt;
use std::io::Cursor;

use r9_draw::imagefile;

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
    imagefile::read_header(data).is_ok_and(|header| {
        !header.rect.is_empty()
            && (header.compressed || header.pixel_len <= data.len() - imagefile::IMAGE_HEADER_LEN)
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

/// Largest decoded `image(6)` pixel buffer, refused before allocation.
const MAX_PLAN9_PIXEL_BYTES: usize = 256 << 20;

/// Plan 9 `image(6)`, raw or compressed.  Channels are packed from the most
/// significant bit down and stored little-endian, so `r8g8b8a8` is A,B,G,R.
pub fn decode_plan9(data: &[u8]) -> Result<Image, String> {
    let header = imagefile::read_header(data).map_err(|err| err.to_string())?;
    if header.rect.is_empty() {
        return Err("empty Plan 9 image".into());
    }
    let has = |t: u8| header.channels.iter().any(|&(c, _)| c == t);
    if has(b'm') || !(has(b'k') || (has(b'r') && has(b'g') && has(b'b'))) {
        return Err(format!("unsupported Plan 9 channel string {}", header.chan));
    }
    let (rows, _) =
        header.read_pixels(data, MAX_PLAN9_PIXEL_BYTES).map_err(|err| err.to_string())?;
    let (width, height) = (header.rect.dx() as u32, header.rect.dy() as u32);
    let depth = u64::from(header.depth);
    let min_x = i64::from(header.rect.min.x);
    let first_bit = (min_x * depth as i64).div_euclid(8) * 8;
    let mut image = Image::new(width, height);
    for y in 0..height {
        let row = &rows[y as usize * header.bytes_per_line..];
        for x in 0..width {
            let bit = ((min_x + i64::from(x)) * depth as i64 - first_bit) as usize;
            let value = if depth >= 8 {
                row[bit / 8..bit / 8 + depth as usize / 8]
                    .iter()
                    .rev()
                    .fold(0u64, |acc, &byte| (acc << 8) | u64::from(byte))
            } else {
                u64::from(row[bit / 8] >> (8 - depth as usize - bit % 8)) & ((1 << depth) - 1)
            };
            image.set(x, y, plan9_pixel(&header.channels, depth, value));
        }
    }
    Ok(image)
}

fn plan9_pixel(channels: &[(u8, u32)], depth: u64, value: u64) -> Rgba {
    let (mut r, mut g, mut b, mut a, mut k) = (0, 0, 0, 255, None);
    let mut shift = depth;
    for &(letter, bits) in channels {
        shift -= u64::from(bits);
        let max = (1u64 << bits) - 1;
        let sample = (((value >> shift) & max) * 255 / max) as u8;
        match letter {
            b'r' => r = sample,
            b'g' => g = sample,
            b'b' => b = sample,
            b'a' => a = sample,
            b'k' => k = Some(sample),
            _ => {}
        }
    }
    match k {
        Some(grey) => Rgba::rgba(grey, grey, grey, a),
        None => Rgba::rgba(r, g, b, a),
    }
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

    fn plan9_file(chan: &str, w: i32, h: i32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for field in [chan, "0", "0", &w.to_string(), &h.to_string()] {
            out.extend_from_slice(&super::fixed_field(field));
        }
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn plan9_channels_decode_in_plan9_byte_order() {
        let px =
            |chan, body: &[u8]| decode_plan9(&plan9_file(chan, 1, 1, body)).unwrap().pixel(0, 0);
        assert_eq!(px("r8g8b8a8", &[0x40, 0x30, 0x20, 0x10]), Rgba::rgba(0x10, 0x20, 0x30, 0x40));
        assert_eq!(px("a8r8g8b8", &[0x30, 0x20, 0x10, 0x40]), Rgba::rgba(0x10, 0x20, 0x30, 0x40));
        assert_eq!(px("x8r8g8b8", &[0x30, 0x20, 0x10, 0x99]), Rgba::new(0x10, 0x20, 0x30));
        assert_eq!(px("r8g8b8", &[0x30, 0x20, 0x10]), Rgba::new(0x10, 0x20, 0x30));
        assert_eq!(px("k8", &[0x77]), Rgba::new(0x77, 0x77, 0x77));
        let k1 = decode_plan9(&plan9_file("k1", 3, 1, &[0b1010_0000])).unwrap();
        assert_eq!(
            k1.pixels,
            [Rgba::new(255, 255, 255), Rgba::new(0, 0, 0), Rgba::new(255, 255, 255)]
        );
        assert!(decode_plan9(&plan9_file("bgr8", 1, 1, &[0; 3])).is_err());
        assert!(decode_plan9(&plan9_file("m8", 1, 1, &[0])).is_err());
    }

    #[test]
    fn compressed_plan9_images_decode() {
        // Two r8g8b8 rows of two pixels: row 0 is a literal, row 1 a 6-byte match at distance 6.
        let block = [0x85, 0x30, 0x20, 0x10, 0x60, 0x50, 0x40, 0x0C, 0x05];
        let mut file = b"compressed\n".to_vec();
        file.extend(plan9_file("r8g8b8", 2, 2, &[]));
        file.extend_from_slice(&super::fixed_field("2"));
        file.extend_from_slice(&super::fixed_field(&block.len().to_string()));
        file.extend_from_slice(&block);
        assert_eq!(Format::sniff(&file), Some(Format::Plan9));
        let image = decode(&file, None).unwrap();
        let (a, b) = (Rgba::new(0x10, 0x20, 0x30), Rgba::new(0x40, 0x50, 0x60));
        assert_eq!(image.pixels, [a, b, a, b]);
        assert!(decode_plan9(&file[..file.len() - 1]).is_err());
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
