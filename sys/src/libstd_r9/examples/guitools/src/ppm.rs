//! Netpbm PPM/PGM/PBM, Plan 9's `jpg/ppm` and `jpg/toppm`, over the
//! `image` crate's PNM reader; output is binary `P6` as Plan 9's did.

use std::io::Cursor;

use image::ImageEncoder;

use crate::pixel::Image;
use crate::upstream;

pub fn decode(data: &[u8]) -> Result<Image, String> {
    upstream::decode(data, image::ImageFormat::Pnm)
}

pub fn encode(image: &Image) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::codecs::pnm::PnmEncoder::new(&mut out)
        .with_subtype(image::codecs::pnm::PnmSubtype::Pixmap(
            image::codecs::pnm::SampleEncoding::Binary,
        ))
        .write_image(&image.rgb_bytes(), image.width, image.height, image::ExtendedColorType::Rgb8)
        .expect("encode an in-memory PPM");
    out.into_inner()
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    fn fixture() -> Image {
        let mut image = Image::new(3, 2);
        image.set(0, 0, Rgba::new(255, 1, 2));
        image.set(1, 0, Rgba::new(3, 254, 5));
        image.set(2, 1, Rgba::new(7, 8, 9));
        image
    }

    #[test]
    fn binary_round_trip_is_exact() {
        let image = fixture();
        let bytes = encode(&image);
        assert!(bytes.starts_with(b"P6\n"), "{:?}", &bytes[..16]);
        assert!(bytes.windows(5).any(|window| window == b"3 2 2"));
        assert_eq!(decode(&bytes).unwrap(), image);
    }

    #[test]
    fn plain_ppm_and_gray_decode() {
        let image = decode(b"P3\n# comment\n2 1\n15\n15 0 7\n1 2 3\n").unwrap();
        assert_eq!(image.pixel(0, 0), Rgba::new(255, 0, 119));
        assert_eq!(image.pixel(1, 0), Rgba::new(17, 34, 51));
        let grey = decode(b"P5\n2 1\n255\n\x00\xff").unwrap();
        assert_eq!(grey.pixel(0, 0), Rgba::new(0, 0, 0));
        assert_eq!(grey.pixel(1, 0), Rgba::new(255, 255, 255));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode(b"P6\n1 1\n255\n\x00").is_err());
    }
}
