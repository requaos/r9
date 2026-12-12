//! Windows BMP, Plan 9's `jpg/bmp`, over the `image` crate's decoder.

use crate::pixel::Image;
use crate::upstream;

pub fn decode(data: &[u8]) -> Result<Image, String> {
    upstream::decode(data, image::ImageFormat::Bmp)
}

pub fn encode(image: &Image) -> Vec<u8> {
    upstream::encode(image, image::ImageFormat::Bmp)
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
    fn round_trip_is_exact() {
        let image = fixture();
        let bytes = encode(&image);
        assert_eq!(&bytes[..2], b"BM");
        assert_eq!(decode(&bytes).unwrap(), image);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode(b"not a bmp").is_err());
    }
}
