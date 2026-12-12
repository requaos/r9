//! PNG, Plan 9's `jpg/png` and `jpg/topng`, over the `image` crate's
//! complete decoder (palette, transparency, 16-bit and Adam7) and its
//! real DEFLATE encoder.

use crate::pixel::Image;
use crate::upstream;

pub fn decode(data: &[u8]) -> Result<Image, String> {
    upstream::decode(data, image::ImageFormat::Png)
}

pub fn encode(image: &Image) -> Vec<u8> {
    upstream::encode(image, image::ImageFormat::Png)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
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

    fn idat(png: &[u8]) -> Vec<u8> {
        let mut pos = 8;
        let mut out = Vec::new();
        while pos + 12 <= png.len() {
            let length = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            if &png[pos + 4..pos + 8] == b"IDAT" {
                out.extend_from_slice(&png[pos + 8..pos + 8 + length]);
            }
            pos += 12 + length;
        }
        out
    }

    #[test]
    fn rgba_round_trip_is_exact() {
        let image = fixture();
        let png = encode(&image);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(decode(&png).unwrap(), image);
    }

    #[test]
    fn encoded_png_uses_real_deflate() {
        let image = Image::filled(64, 64, Rgba::new(30, 90, 150));
        let png = encode(&image);
        let compressed = idat(&png);
        assert!(compressed.len() < 64 * 64 * 4 / 4, "{} bytes", compressed.len());
        assert_eq!(compressed[0] & 0x0F, 8, "zlib DEFLATE");
        assert_ne!(compressed[2] & 0b110, 0, "stored DEFLATE blocks");
        assert_eq!(decode(&png).unwrap(), image);
    }

    #[test]
    fn palette_png_with_transparency_decodes() {
        let image = decode(include_bytes!("../tests/data/palette.png")).unwrap();
        assert_eq!((image.width, image.height), (4, 3));
        assert_eq!(image.pixel(0, 0), Rgba::new(255, 0, 0));
        assert_eq!(image.pixel(1, 0), Rgba::new(0, 255, 0));
        assert_eq!(image.pixel(3, 0).a, 0);
    }

    #[test]
    fn interlaced_png_decodes() {
        let image = decode(include_bytes!("../tests/data/interlaced.png")).unwrap();
        assert_eq!((image.width, image.height), (9, 7));
        assert_eq!(image.pixel(0, 0), Rgba::new(0, 0, 0));
        assert_eq!(
            image.pixel(8, 6),
            Rgba::new((8 * 29) as u8, (6 * 37) as u8, (8 * 6 * 11) as u8)
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode(b"not a png").is_err());
    }
}
