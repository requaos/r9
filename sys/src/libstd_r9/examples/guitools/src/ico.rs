//! Windows ICO, Plan 9's `jpg/ico` and `jpg/toico`, over the `image`
//! crate's multi-entry decoder (BMP DIB and PNG entries).

use crate::pixel::Image;
use crate::upstream;

pub fn decode(data: &[u8]) -> Result<Image, String> {
    upstream::decode(data, image::ImageFormat::Ico)
}

pub fn encode(image: &Image) -> Vec<u8> {
    upstream::encode(image, image::ImageFormat::Ico)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};
    use crate::pixel::{Image, Rgba};

    fn fixture() -> Image {
        let mut image = Image::new(8, 8);
        for y in 0..8 {
            for x in 0..8 {
                image.set(x, y, Rgba::rgba((x * 30) as u8, (y * 30) as u8, 90, 255));
            }
        }
        image.set(0, 0, Rgba::TRANSPARENT);
        image
    }

    #[test]
    fn round_trip_is_exact() {
        let image = fixture();
        let bytes = encode(&image);
        assert_eq!(&bytes[..4], &[0, 0, 1, 0]);
        assert_eq!(decode(&bytes).unwrap(), image);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode(b"not an ico").is_err());
    }
}
