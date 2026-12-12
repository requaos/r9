//! Truevision TGA, Plan 9's `jpg/tga`, over the `image` crate's decoder.

use crate::pixel::Image;
use crate::upstream;

pub fn decode(data: &[u8]) -> Result<Image, String> {
    upstream::decode(data, image::ImageFormat::Tga)
}

pub fn encode(image: &Image) -> Vec<u8> {
    upstream::encode(image, image::ImageFormat::Tga)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    fn fixture() -> Image {
        let mut image = Image::new(4, 3);
        for y in 0..3 {
            for x in 0..4 {
                image.set(x, y, Rgba::rgba((x * 50) as u8, (y * 80) as u8, 33, 200));
            }
        }
        image
    }

    #[test]
    fn round_trip_is_exact() {
        let image = fixture();
        let bytes = encode(&image);
        assert!(matches!(bytes[2], 2 | 3 | 10 | 11), "type {}", bytes[2]);
        assert_eq!(decode(&bytes).unwrap(), image);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode(b"not a tga").is_err());
    }
}
