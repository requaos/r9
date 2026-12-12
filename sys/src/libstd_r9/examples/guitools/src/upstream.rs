//! Thin adapters over the maintained `image` crate: every raster codec in
//! this crate speaks `pixel::Image`, and these two calls are the bridge.

use std::io::Cursor;

use image::{DynamicImage, ImageFormat};

use crate::pixel::Image;

pub fn decode(data: &[u8], format: ImageFormat) -> Result<Image, String> {
    let decoded =
        image::load_from_memory_with_format(data, format).map_err(|err| err.to_string())?;
    Ok(Image::from_rgba_image(decoded.to_rgba8()))
}

pub fn encode(image: &Image, format: ImageFormat) -> Vec<u8> {
    let dynamic = DynamicImage::ImageRgba8(image.to_rgba_image());
    let mut out = Cursor::new(Vec::new());
    dynamic.write_to(&mut out, format).expect("encode an in-memory image");
    out.into_inner()
}
