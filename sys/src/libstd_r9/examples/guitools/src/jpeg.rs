//! JPEG, Plan 9's `jpg/jpg`, over the `image` crate's baseline and
//! progressive Huffman decoders (4:4:4, 4:2:2 and 4:2:0).

use crate::pixel::Image;
use crate::upstream;

pub fn decode(data: &[u8]) -> Result<Image, String> {
    upstream::decode(data, image::ImageFormat::Jpeg)
}

pub fn encode(image: &Image) -> Vec<u8> {
    upstream::encode(image, image::ImageFormat::Jpeg)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    fn gradient() -> Image {
        let mut image = Image::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                image.set(x, y, Rgba::new((x * 15) as u8, (y * 15) as u8, 120));
            }
        }
        image
    }

    #[test]
    fn encoded_jpeg_decodes_close_to_the_source() {
        let image = gradient();
        let jpeg = encode(&image);
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let decoded = decode(&jpeg).unwrap();
        assert_eq!((decoded.width, decoded.height), (16, 16));
        let mut error = 0u64;
        for (a, b) in image.pixels.iter().zip(&decoded.pixels) {
            error += a.r.abs_diff(b.r) as u64 + a.g.abs_diff(b.g) as u64 + a.b.abs_diff(b.b) as u64;
        }
        assert!(error / (16 * 16) < 30, "mean error {}", error / (16 * 16));
    }

    #[test]
    fn progressive_four_two_zero_jpeg_decodes() {
        let image = decode(include_bytes!("../tests/data/progressive_420.jpg")).unwrap();
        assert_eq!((image.width, image.height), (32, 24));
        let red = image.pixel(8, 8);
        assert!(red.r > 180 && red.g < 100, "{red:?}");
        let green = image.pixel(24, 17);
        assert!(green.g > 140 && green.r < 120, "{green:?}");
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode(b"not a jpeg").is_err());
    }
}
