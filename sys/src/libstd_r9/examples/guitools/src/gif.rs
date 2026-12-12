//! GIF87a/89a, Plan 9's `jpg/gif` and `jpg/togif`, over the `image`
//! crate's LZW decoder, transparency and full animation compositing.

use std::io::Cursor;

use image::AnimationDecoder;

use crate::pixel::Image;
use crate::upstream;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GifFrame {
    pub image: Image,
    pub delay_ms: u32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Animation {
    pub frames: Vec<GifFrame>,
}

impl Animation {
    pub fn width(&self) -> u32 {
        self.frames.first().map_or(0, |frame| frame.image.width)
    }

    pub fn height(&self) -> u32 {
        self.frames.first().map_or(0, |frame| frame.image.height)
    }
}

pub fn decode(data: &[u8]) -> Result<Image, String> {
    upstream::decode(data, image::ImageFormat::Gif)
}

pub fn encode(image: &Image) -> Vec<u8> {
    upstream::encode(image, image::ImageFormat::Gif)
}

/// Every composited frame of an animated GIF, with its delay.
pub fn decode_animation(data: &[u8]) -> Result<Animation, String> {
    let decoder =
        image::codecs::gif::GifDecoder::new(Cursor::new(data)).map_err(|err| err.to_string())?;
    let frames = decoder.into_frames().collect_frames().map_err(|err| err.to_string())?;
    let frames = frames
        .into_iter()
        .map(|frame| {
            let (numer, denom) = frame.delay().numer_denom_ms();
            GifFrame {
                image: Image::from_rgba_image(frame.into_buffer()),
                delay_ms: u64::from(numer).checked_div(u64::from(denom)).unwrap_or(0) as u32,
            }
        })
        .collect();
    Ok(Animation { frames })
}

#[cfg(test)]
mod tests {
    use super::{decode, decode_animation, encode};
    use crate::pixel::{Image, Rgba};

    fn fixture() -> Image {
        let mut image = Image::new(4, 4);
        for y in 0..4 {
            for x in 0..4 {
                image.set(x, y, Rgba::new((x * 60) as u8, (y * 60) as u8, 40));
            }
        }
        image
    }

    #[test]
    fn encoded_gif_decodes_to_the_same_geometry() {
        let image = fixture();
        let gif = encode(&image);
        assert_eq!(&gif[..6], b"GIF89a");
        let decoded = decode(&gif).unwrap();
        assert_eq!((decoded.width, decoded.height), (4, 4));
        assert_eq!(decoded.pixel(0, 0), Rgba::new(0, 0, 40));
    }

    #[test]
    fn transparent_gif_keeps_its_alpha() {
        let image = decode(include_bytes!("../tests/data/transparent.gif")).unwrap();
        assert_eq!((image.width, image.height), (8, 8));
        assert_eq!(image.pixel(0, 0).a, 0);
        assert_eq!(image.pixel(3, 3), Rgba::new(250, 30, 60));
    }

    #[test]
    fn animated_gif_yields_every_composited_frame() {
        let animation = decode_animation(include_bytes!("../tests/data/animated.gif")).unwrap();
        assert_eq!(animation.frames.len(), 4);
        assert_eq!((animation.width(), animation.height()), (10, 10));
        assert!(animation.frames.iter().all(|frame| frame.image.width == 10));
        assert!(animation.frames.iter().all(|frame| frame.delay_ms == 80));
        let positions: Vec<(u32, u32)> = animation
            .frames
            .iter()
            .map(|frame| {
                let mut found = (0, 0);
                for y in 0..10 {
                    for x in 0..10 {
                        let pixel = frame.image.pixel(x, y);
                        if pixel.r > 180 && pixel.g < 160 {
                            found = (x, y);
                        }
                    }
                }
                found
            })
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] != pair[1]));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode(b"not a gif").is_err());
    }
}
