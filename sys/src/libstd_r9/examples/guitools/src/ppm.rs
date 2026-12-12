//! Netpbm PPM (`P6` binary and `P3` plain), Plan 9's `jpg/ppm` and
//! `jpg/toppm`.

use crate::pixel::{Image, Rgba};

pub fn decode(data: &[u8]) -> Result<Image, String> {
    let mut reader = Reader { data, pos: 0 };
    let magic = reader.token()?;
    if magic != "P6" && magic != "P3" {
        return Err(format!("not a PPM file (magic {magic})"));
    }
    let width: u32 = reader.token()?.parse().map_err(|_| "bad width")?;
    let height: u32 = reader.token()?.parse().map_err(|_| "bad height")?;
    let maxval: u32 = reader.token()?.parse().map_err(|_| "bad maxval")?;
    if width == 0 || height == 0 || maxval == 0 || maxval > 65535 {
        return Err("bad PPM dimensions or maxval".into());
    }
    let mut image = Image::new(width, height);
    if magic == "P6" {
        reader.skip_space();
        let bytes_per_sample = if maxval > 255 { 2 } else { 1 };
        let needed = width as usize * height as usize * 3 * bytes_per_sample;
        let body = reader.data.get(reader.pos..reader.pos + needed).ok_or("truncated PPM data")?;
        let mut offset = 0;
        for y in 0..height {
            for x in 0..width {
                let sample = |offset: &mut usize| -> u8 {
                    let value = if bytes_per_sample == 1 {
                        body[*offset] as u32
                    } else {
                        u16::from_be_bytes([body[*offset], body[*offset + 1]]) as u32
                    };
                    *offset += bytes_per_sample;
                    ((value * 255 + maxval / 2) / maxval) as u8
                };
                let r = sample(&mut offset);
                let g = sample(&mut offset);
                let b = sample(&mut offset);
                image.set(x, y, Rgba::new(r, g, b));
            }
        }
    } else {
        for y in 0..height {
            for x in 0..width {
                let r = reader.sample(maxval)?;
                let g = reader.sample(maxval)?;
                let b = reader.sample(maxval)?;
                image.set(x, y, Rgba::new(r, g, b));
            }
        }
    }
    Ok(image)
}

pub fn encode(image: &Image) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + image.pixels.len() * 3);
    out.extend_from_slice(format!("P6\n{} {}\n255\n", image.width, image.height).as_bytes());
    out.extend_from_slice(&image.rgb_bytes());
    out
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn skip_space(&mut self) {
        while self.pos < self.data.len() {
            let byte = self.data[self.pos];
            if byte == b'#' {
                while self.pos < self.data.len() && self.data[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else if byte.is_ascii_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn token(&mut self) -> Result<String, String> {
        self.skip_space();
        let start = self.pos;
        while self.pos < self.data.len() && !self.data[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
        if start == self.pos {
            return Err("unexpected end of PPM".into());
        }
        String::from_utf8(self.data[start..self.pos].to_vec()).map_err(|_| "non-UTF-8 PPM header".into())
    }

    fn sample(&mut self, maxval: u32) -> Result<u8, String> {
        let token = self.token()?;
        let value: u32 = token.parse().map_err(|_| format!("bad sample {token:?}"))?;
        if value > maxval {
            return Err("sample over maxval".into());
        }
        Ok(((value * 255 + maxval / 2) / maxval) as u8)
    }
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
        let decoded = decode(&encode(&image)).unwrap();
        assert_eq!(decoded, image);
        assert!(encode(&image).starts_with(b"P6\n3 2\n255\n"));
    }

    #[test]
    fn plain_ppm_and_comments_decode() {
        let data = b"P3\n# comment\n2 1\n15\n15 0 7\n1 2 3\n";
        let image = decode(data).unwrap();
        assert_eq!(image.pixel(0, 0), Rgba::new(255, 0, 119));
        assert_eq!(image.pixel(1, 0), Rgba::new(17, 34, 51));
    }

    #[test]
    fn sixteen_bit_samples_and_errors() {
        let data = b"P6\n1 1\n65535\n\xff\xff\x00\x00\x80\x00";
        let image = decode(data).unwrap();
        assert_eq!(image.pixel(0, 0), Rgba::new(255, 0, 128));
        assert!(decode(b"P5\n1 1\n255\n\x00").is_err());
        assert!(decode(b"P6\n1 1\n255\n\x00").is_err());
    }
}
