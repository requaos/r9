//! RFB 3.8 wire protocol for `vncs` and `vncv`: version/security
//! handshake, ServerInit, pixel formats, client messages, and Raw and
//! Hextile framebuffer updates.

use crate::pixel::{Image, Rgba};

pub const VERSION: &[u8; 12] = b"RFB 003.008\n";

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PixelFormat {
    pub bits_per_pixel: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub true_color: bool,
    pub red_max: u16,
    pub green_max: u16,
    pub blue_max: u16,
    pub red_shift: u8,
    pub green_shift: u8,
    pub blue_shift: u8,
}

impl Default for PixelFormat {
    fn default() -> Self {
        Self {
            bits_per_pixel: 32,
            depth: 24,
            big_endian: false,
            true_color: true,
            red_max: 255,
            green_max: 255,
            blue_max: 255,
            red_shift: 16,
            green_shift: 8,
            blue_shift: 0,
        }
    }
}

impl PixelFormat {
    pub fn encode(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0] = self.bits_per_pixel;
        out[1] = self.depth;
        out[2] = u8::from(self.big_endian);
        out[3] = u8::from(self.true_color);
        out[4..6].copy_from_slice(&self.red_max.to_be_bytes());
        out[6..8].copy_from_slice(&self.green_max.to_be_bytes());
        out[8..10].copy_from_slice(&self.blue_max.to_be_bytes());
        out[10] = self.red_shift;
        out[11] = self.green_shift;
        out[12] = self.blue_shift;
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 16 {
            return None;
        }
        Some(Self {
            bits_per_pixel: bytes[0],
            depth: bytes[1],
            big_endian: bytes[2] != 0,
            true_color: bytes[3] != 0,
            red_max: u16::from_be_bytes([bytes[4], bytes[5]]),
            green_max: u16::from_be_bytes([bytes[6], bytes[7]]),
            blue_max: u16::from_be_bytes([bytes[8], bytes[9]]),
            red_shift: bytes[10],
            green_shift: bytes[11],
            blue_shift: bytes[12],
        })
    }

    pub fn bits(self) -> u32 {
        (self.bits_per_pixel / 8).max(1) as u32
    }

    pub fn encode_pixel(self, color: Rgba) -> u32 {
        let scale = |value: u8, max: u16| -> u32 {
            if max == 0 { 0 } else { value as u32 * max as u32 / 255 }
        };
        (scale(color.r, self.red_max) << self.red_shift)
            | (scale(color.g, self.green_max) << self.green_shift)
            | (scale(color.b, self.blue_max) << self.blue_shift)
    }

    pub fn decode_pixel(self, value: u32) -> Rgba {
        let scale = |raw: u32, max: u16| -> u8 {
            if max == 0 { 0 } else { (raw.min(max as u32) * 255 / max as u32) as u8 }
        };
        Rgba::new(
            scale((value >> self.red_shift) & self.red_max as u32, self.red_max),
            scale((value >> self.green_shift) & self.green_max as u32, self.green_max),
            scale((value >> self.blue_shift) & self.blue_max as u32, self.blue_max),
        )
    }

    fn put(self, out: &mut Vec<u8>, color: Rgba) {
        let value = self.encode_pixel(color);
        let bytes = self.bits() as usize;
        if self.big_endian {
            out.extend_from_slice(&value.to_be_bytes()[4 - bytes..]);
        } else {
            out.extend_from_slice(&value.to_le_bytes()[..bytes]);
        }
    }

    fn get(self, data: &[u8]) -> u32 {
        let bytes = self.bits() as usize;
        if data.len() < bytes {
            return 0;
        }
        let mut padded = [0u8; 4];
        if self.big_endian {
            padded[4 - bytes..].copy_from_slice(&data[..bytes]);
            u32::from_be_bytes(padded)
        } else {
            padded[..bytes].copy_from_slice(&data[..bytes]);
            u32::from_le_bytes(padded)
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    pub pixel_format: PixelFormat,
    pub name: String,
}

impl ServerInit {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.pixel_format.encode());
        out.extend_from_slice(&(self.name.len() as u32).to_be_bytes());
        out.extend_from_slice(self.name.as_bytes());
        out
    }

    pub fn decode(data: &[u8]) -> Option<(Self, usize)> {
        if data.len() < 24 {
            return None;
        }
        let width = u16::from_be_bytes([data[0], data[1]]);
        let height = u16::from_be_bytes([data[2], data[3]]);
        let pixel_format = PixelFormat::decode(&data[4..20])?;
        let name_len = u32::from_be_bytes(data[20..24].try_into().ok()?) as usize;
        let name = data.get(24..24 + name_len)?;
        Some((
            Self {
                width,
                height,
                pixel_format,
                name: String::from_utf8_lossy(name).to_string(),
            },
            24 + name_len,
        ))
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Encoding {
    Raw,
    Hextile,
}

impl Encoding {
    pub fn wire(self) -> i32 {
        match self {
            Encoding::Raw => 0,
            Encoding::Hextile => 5,
        }
    }

    pub fn from_wire(value: i32) -> Option<Self> {
        match value {
            0 => Some(Encoding::Raw),
            5 => Some(Encoding::Hextile),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientMessage {
    SetPixelFormat(PixelFormat),
    SetEncodings(Vec<i32>),
    UpdateRequest { incremental: bool, x: u16, y: u16, width: u16, height: u16 },
    Key { down: bool, key: u32 },
    Pointer { mask: u8, x: u16, y: u16 },
    CutText(Vec<u8>),
}

pub fn parse_client_message(data: &[u8]) -> Option<(ClientMessage, usize)> {
    let kind = *data.first()?;
    match kind {
        0 => {
            if data.len() < 20 {
                return None;
            }
            let format = PixelFormat::decode(&data[4..20])?;
            Some((ClientMessage::SetPixelFormat(format), 20))
        }
        2 => {
            if data.len() < 4 {
                return None;
            }
            let count = u16::from_be_bytes([data[2], data[3]]) as usize;
            let needed = 4 + count * 4;
            if data.len() < needed {
                return None;
            }
            let encodings = (0..count)
                .map(|index| {
                    let at = 4 + index * 4;
                    i32::from_be_bytes(data[at..at + 4].try_into().unwrap())
                })
                .collect();
            Some((ClientMessage::SetEncodings(encodings), needed))
        }
        3 => {
            if data.len() < 10 {
                return None;
            }
            Some((
                ClientMessage::UpdateRequest {
                    incremental: data[1] != 0,
                    x: u16::from_be_bytes([data[2], data[3]]),
                    y: u16::from_be_bytes([data[4], data[5]]),
                    width: u16::from_be_bytes([data[6], data[7]]),
                    height: u16::from_be_bytes([data[8], data[9]]),
                },
                10,
            ))
        }
        4 => {
            if data.len() < 8 {
                return None;
            }
            Some((
                ClientMessage::Key {
                    down: data[1] != 0,
                    key: u32::from_be_bytes(data[4..8].try_into().unwrap()),
                },
                8,
            ))
        }
        5 => {
            if data.len() < 6 {
                return None;
            }
            Some((
                ClientMessage::Pointer {
                    mask: data[1],
                    x: u16::from_be_bytes([data[2], data[3]]),
                    y: u16::from_be_bytes([data[4], data[5]]),
                },
                6,
            ))
        }
        6 => {
            if data.len() < 8 {
                return None;
            }
            let length = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
            let text = data.get(8..8 + length)?;
            Some((ClientMessage::CutText(text.to_vec()), 8 + length))
        }
        _ => None,
    }
}

pub fn encode_update_request(x: u16, y: u16, width: u16, height: u16, incremental: bool) -> Vec<u8> {
    let mut out = vec![3, u8::from(incremental)];
    out.extend_from_slice(&x.to_be_bytes());
    out.extend_from_slice(&y.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out
}

pub fn encode_key_event(down: bool, key: u32) -> Vec<u8> {
    let mut out = vec![4, u8::from(down), 0, 0];
    out.extend_from_slice(&key.to_be_bytes());
    out
}

pub fn encode_pointer_event(mask: u8, x: u16, y: u16) -> Vec<u8> {
    let mut out = vec![5, mask];
    out.extend_from_slice(&x.to_be_bytes());
    out.extend_from_slice(&y.to_be_bytes());
    out
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub image: Image,
}

/// A FramebufferUpdate (server message type 0) carrying `rects`.
pub fn encode_framebuffer_update(
    rects: &[UpdateRect],
    encoding: Encoding,
    format: PixelFormat,
) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend_from_slice(&(rects.len() as u16).to_be_bytes());
    for rect in rects {
        out.extend_from_slice(&rect.x.to_be_bytes());
        out.extend_from_slice(&rect.y.to_be_bytes());
        out.extend_from_slice(&rect.width.to_be_bytes());
        out.extend_from_slice(&rect.height.to_be_bytes());
        out.extend_from_slice(&encoding.wire().to_be_bytes());
        match encoding {
            Encoding::Raw => encode_raw(&mut out, &rect.image, format),
            Encoding::Hextile => encode_hextile(&mut out, &rect.image, format),
        }
    }
    out
}

fn encode_raw(out: &mut Vec<u8>, image: &Image, format: PixelFormat) {
    for y in 0..image.height {
        for x in 0..image.width {
            format.put(out, image.pixel(x, y));
        }
    }
}

fn encode_hextile(out: &mut Vec<u8>, image: &Image, format: PixelFormat) {
    for tile_y in (0..image.height).step_by(16) {
        for tile_x in (0..image.width).step_by(16) {
            let tile_w = (image.width - tile_x).min(16);
            let tile_h = (image.height - tile_y).min(16);
            let first = image.pixel(tile_x, tile_y);
            let uniform = (0..tile_h).all(|y| {
                (0..tile_w).all(|x| image.pixel(tile_x + x, tile_y + y) == first)
            });
            if uniform {
                out.push(2);
                format.put(out, first);
            } else {
                out.push(1);
                for y in 0..tile_h {
                    for x in 0..tile_w {
                        format.put(out, image.pixel(tile_x + x, tile_y + y));
                    }
                }
            }
        }
    }
}

pub fn decode_framebuffer_update(
    data: &[u8],
    format: PixelFormat,
) -> Option<(Vec<UpdateRect>, usize)> {
    if data.len() < 4 || data[0] != 0 {
        return None;
    }
    let count = u16::from_be_bytes([data[2], data[3]]) as usize;
    let mut pos = 4;
    let mut rects = Vec::with_capacity(count);
    for _ in 0..count {
        if data.len() < pos + 12 {
            return None;
        }
        let x = u16::from_be_bytes([data[pos], data[pos + 1]]);
        let y = u16::from_be_bytes([data[pos + 2], data[pos + 3]]);
        let width = u16::from_be_bytes([data[pos + 4], data[pos + 5]]);
        let height = u16::from_be_bytes([data[pos + 6], data[pos + 7]]);
        let encoding = i32::from_be_bytes(data[pos + 8..pos + 12].try_into().ok()?);
        pos += 12;
        let encoding = Encoding::from_wire(encoding)?;
        let mut image = Image::new(width as u32, height as u32);
        match encoding {
            Encoding::Raw => {
                let bpp = format.bits() as usize;
                let needed = width as usize * height as usize * bpp;
                let body = data.get(pos..pos + needed)?;
                pos += needed;
                for row in 0..height as usize {
                    for col in 0..width as usize {
                        let at = (row * width as usize + col) * bpp;
                        image.set(
                            col as u32,
                            row as u32,
                            format.decode_pixel(format.get(&body[at..])),
                        );
                    }
                }
            }
            Encoding::Hextile => {
                let bpp = format.bits() as usize;
                for tile_y in (0..height as usize).step_by(16) {
                    for tile_x in (0..width as usize).step_by(16) {
                        let subencoding = *data.get(pos)?;
                        pos += 1;
                        let tile_w = (width as usize - tile_x).min(16);
                        let tile_h = (height as usize - tile_y).min(16);
                        let mut background = Rgba::BLACK;
                        let mut foreground = Rgba::WHITE;
                        if subencoding & 2 != 0 {
                            background = format.decode_pixel(format.get(data.get(pos..)?));
                            pos += bpp;
                        }
                        if subencoding & 1 != 0 {
                            for row in 0..tile_h {
                                for col in 0..tile_w {
                                    let color = format.decode_pixel(format.get(data.get(pos..)?));
                                    pos += bpp;
                                    image.set((tile_x + col) as u32, (tile_y + row) as u32, color);
                                }
                            }
                        } else {
                            for row in 0..tile_h {
                                for col in 0..tile_w {
                                    image.set((tile_x + col) as u32, (tile_y + row) as u32, background);
                                }
                            }
                            if subencoding & 4 != 0 {
                                foreground = format.decode_pixel(format.get(data.get(pos..)?));
                                pos += bpp;
                            }
                            if subencoding & 8 != 0 {
                                let count = *data.get(pos)? as usize;
                                pos += 1;
                                for _ in 0..count {
                                    let sub = *data.get(pos)?;
                                    pos += 1;
                                    let col = (sub >> 4) as usize;
                                    let row = (sub & 0x0F) as usize;
                                    let color = if subencoding & 16 != 0 {
                                        let color = format.decode_pixel(format.get(data.get(pos..)?));
                                        pos += bpp;
                                        color
                                    } else {
                                        foreground
                                    };
                                    if col < tile_w && row < tile_h {
                                        image.set((tile_x + col) as u32, (tile_y + row) as u32, color);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        rects.push(UpdateRect { x, y, width, height, image });
    }
    Some((rects, pos))
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum HandshakeStage {
    ServerVersion,
    Security,
    SecurityResult,
    ClientInit,
    Ready,
}

/// The client side of RFB 3.8 with the None security type.
#[derive(Clone, Debug)]
pub struct Client {
    pub stage: HandshakeStage,
    pub pixel_format: PixelFormat,
    pub width: u16,
    pub height: u16,
    pub name: String,
    pub framebuffer: Option<Image>,
    buffer: Vec<u8>,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub fn new() -> Self {
        Self {
            stage: HandshakeStage::ServerVersion,
            pixel_format: PixelFormat::default(),
            width: 0,
            height: 0,
            name: String::new(),
            framebuffer: None,
            buffer: Vec::new(),
        }
    }

    pub fn start(&self) -> Vec<u8> {
        VERSION.to_vec()
    }

    /// Feed server bytes; returns the bytes the client must send next.
    pub fn receive(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        self.buffer.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            match self.stage {
                HandshakeStage::ServerVersion => {
                    if self.buffer.len() < 12 {
                        break;
                    }
                    let version: Vec<u8> = self.buffer.drain(..12).collect();
                    if version.as_slice() != VERSION.as_slice() && !version.starts_with(b"RFB ") {
                        return Err("bad RFB version".into());
                    }
                    self.stage = HandshakeStage::Security;
                }
                HandshakeStage::Security => {
                    let Some(&count) = self.buffer.first() else { break };
                    if self.buffer.len() < 1 + count as usize {
                        break;
                    }
                    let types: Vec<u8> = self.buffer.drain(..1 + count as usize).skip(1).collect();
                    if !types.contains(&1) {
                        return Err("server offers no None security".into());
                    }
                    out.push(1);
                    self.stage = HandshakeStage::SecurityResult;
                }
                HandshakeStage::SecurityResult => {
                    if self.buffer.len() < 4 {
                        break;
                    }
                    let result = u32::from_be_bytes(self.buffer[..4].try_into().unwrap());
                    self.buffer.drain(..4);
                    if result != 0 {
                        return Err("RFB security failed".into());
                    }
                    out.push(1);
                    self.stage = HandshakeStage::ClientInit;
                }
                HandshakeStage::ClientInit => {
                    if self.buffer.len() < 24 {
                        break;
                    }
                    let (init, consumed) =
                        ServerInit::decode(&self.buffer).ok_or("bad ServerInit")?;
                    self.buffer.drain(..consumed);
                    self.width = init.width;
                    self.height = init.height;
                    self.pixel_format = init.pixel_format;
                    self.name = init.name;
                    self.framebuffer = Some(Image::new(init.width as u32, init.height as u32));
                    self.stage = HandshakeStage::Ready;
                }
                HandshakeStage::Ready => break,
            }
        }
        Ok(out)
    }

    pub fn request_update(&mut self, incremental: bool) -> Vec<u8> {
        encode_update_request(0, 0, self.width, self.height, incremental)
    }

    /// Apply a complete FramebufferUpdate message.
    pub fn apply_update(&mut self, data: &[u8]) -> Result<(), String> {
        let format = self.pixel_format;
        let (rects, _) = decode_framebuffer_update(data, format).ok_or("bad framebuffer update")?;
        let framebuffer = self.framebuffer.get_or_insert_with(|| Image::new(self.width as u32, self.height as u32));
        for rect in rects {
            for y in 0..rect.height {
                for x in 0..rect.width {
                    let color = rect.image.pixel(x as u32, y as u32);
                    let target_x = rect.x as u32 + x as u32;
                    let target_y = rect.y as u32 + y as u32;
                    if target_x < framebuffer.width && target_y < framebuffer.height {
                        framebuffer.set(target_x, target_y, color);
                    }
                }
            }
        }
        Ok(())
    }
}

/// A minimal server: answers the handshake and full-update requests from
/// its framebuffer.
#[derive(Clone, Debug)]
pub struct Server {
    pub framebuffer: Image,
    pub name: String,
    pub pixel_format: PixelFormat,
    pub stage: HandshakeStage,
    pub encoding: Encoding,
    buffer: Vec<u8>,
}

impl Server {
    pub fn new(framebuffer: Image, name: &str) -> Self {
        Self {
            framebuffer,
            name: name.to_string(),
            pixel_format: PixelFormat::default(),
            stage: HandshakeStage::ServerVersion,
            encoding: Encoding::Raw,
            buffer: Vec::new(),
        }
    }

    pub fn hello(&self) -> Vec<u8> {
        VERSION.to_vec()
    }

    /// Feed client bytes; returns the bytes the server must send.
    pub fn receive(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        self.buffer.extend_from_slice(data);
        let mut out = Vec::new();
        loop {
            match self.stage {
                HandshakeStage::ServerVersion => {
                    if self.buffer.len() < 12 {
                        break;
                    }
                    self.buffer.drain(..12);
                    out.extend_from_slice(&[1, 1]);
                    self.stage = HandshakeStage::Security;
                }
                HandshakeStage::Security => {
                    if self.buffer.is_empty() {
                        break;
                    }
                    let choice = self.buffer.remove(0);
                    if choice != 1 {
                        return Err("unsupported security type".into());
                    }
                    out.extend_from_slice(&0u32.to_be_bytes());
                    self.stage = HandshakeStage::SecurityResult;
                }
                HandshakeStage::SecurityResult | HandshakeStage::ClientInit => {
                    if self.buffer.is_empty() {
                        break;
                    }
                    self.buffer.remove(0);
                    let init = ServerInit {
                        width: self.framebuffer.width as u16,
                        height: self.framebuffer.height as u16,
                        pixel_format: self.pixel_format,
                        name: self.name.clone(),
                    };
                    out.extend_from_slice(&init.encode());
                    self.stage = HandshakeStage::Ready;
                }
                HandshakeStage::Ready => {
                    if self.buffer.is_empty() {
                        break;
                    }
                    let (message, consumed) =
                        parse_client_message(&self.buffer).ok_or("bad client message")?;
                    self.buffer.drain(..consumed);
                    match message {
                        ClientMessage::SetPixelFormat(format) => self.pixel_format = format,
                        ClientMessage::SetEncodings(encodings) => {
                            for encoding in encodings {
                                if let Some(found) = Encoding::from_wire(encoding) {
                                    self.encoding = found;
                                }
                            }
                        }
                        ClientMessage::UpdateRequest { x, y, width, height, .. } => {
                            let width = width.min(self.framebuffer.width as u16).max(1);
                            let height = height.min(self.framebuffer.height as u16).max(1);
                            let rect = UpdateRect {
                                x,
                                y,
                                width,
                                height,
                                image: self.framebuffer.crop(
                                    x as u32,
                                    y as u32,
                                    width as u32,
                                    height as u32,
                                ),
                            };
                            out.extend_from_slice(&encode_framebuffer_update(
                                &[rect],
                                self.encoding,
                                self.pixel_format,
                            ));
                        }
                        ClientMessage::Key { .. } | ClientMessage::Pointer { .. } => {}
                        ClientMessage::CutText(text) => {
                            out.push(3);
                            out.extend_from_slice(&[0, 0, 0]);
                            out.extend_from_slice(&(text.len() as u32).to_be_bytes());
                            out.extend_from_slice(&text);
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Client, ClientMessage, Encoding, HandshakeStage, PixelFormat, Server,
        UpdateRect, VERSION, decode_framebuffer_update, encode_framebuffer_update,
        encode_key_event, encode_pointer_event, parse_client_message,
    };
    use crate::pixel::{Image, Rgba};

    #[test]
    fn pixel_formats_convert_both_ways() {
        let format = PixelFormat::default();
        let color = Rgba::new(12, 34, 56);
        let value = format.encode_pixel(color);
        assert_eq!(format.decode_pixel(value), color);
        assert_eq!(format.bits(), 4);
        let rgb565 = PixelFormat {
            bits_per_pixel: 16,
            depth: 16,
            red_max: 31,
            green_max: 63,
            blue_max: 31,
            red_shift: 11,
            green_shift: 5,
            blue_shift: 0,
            ..PixelFormat::default()
        };
        let red = rgb565.decode_pixel(rgb565.encode_pixel(Rgba::new(255, 0, 0)));
        assert_eq!(red, Rgba::new(255, 0, 0));
        assert_eq!(PixelFormat::decode(&format.encode()), Some(format));
    }

    #[test]
    fn client_messages_parse() {
        let (key, consumed) = parse_client_message(&encode_key_event(true, 0x41)).unwrap();
        assert_eq!(consumed, 8);
        assert_eq!(key, ClientMessage::Key { down: true, key: 0x41 });
        let (pointer, _) = parse_client_message(&encode_pointer_event(1, 7, 9)).unwrap();
        assert_eq!(pointer, ClientMessage::Pointer { mask: 1, x: 7, y: 9 });
        let (request, _) = parse_client_message(&super::encode_update_request(1, 2, 3, 4, true)).unwrap();
        assert_eq!(
            request,
            ClientMessage::UpdateRequest { incremental: true, x: 1, y: 2, width: 3, height: 4 }
        );
        assert!(parse_client_message(&[99]).is_none());
    }

    #[test]
    fn raw_and_hextile_updates_round_trip() {
        let mut image = Image::new(20, 18);
        for y in 0..18 {
            for x in 0..20 {
                image.set(x, y, Rgba::new((x * 12) as u8, (y * 12) as u8, 90));
            }
        }
        image.fill_rect(0, 0, 8, 8, Rgba::new(1, 2, 3));
        let rect = UpdateRect { x: 0, y: 0, width: 20, height: 18, image };
        for encoding in [Encoding::Raw, Encoding::Hextile] {
            let message = encode_framebuffer_update(std::slice::from_ref(&rect), encoding, PixelFormat::default());
            let (decoded, _) = decode_framebuffer_update(&message, PixelFormat::default()).unwrap();
            assert_eq!(decoded.len(), 1);
            assert_eq!(decoded[0].width, 20);
            for (a, b) in rect.image.pixels.iter().zip(&decoded[0].image.pixels) {
                let close = a.r.abs_diff(b.r) <= 1 && a.g.abs_diff(b.g) <= 1;
                assert!(close, "{a:?} != {b:?}");
            }
        }
    }

    #[test]
    fn full_handshake_reaches_ready() {
        let framebuffer = Image::filled(8, 6, Rgba::new(10, 20, 30));
        let mut server = Server::new(framebuffer, "r9 test");
        let mut client = Client::new();
        let client_version = client.start();
        assert_eq!(client_version.as_slice(), VERSION.as_slice());
        assert_eq!(server.stage, HandshakeStage::ServerVersion);
        let security_types = server.receive(&client_version).unwrap();
        assert_eq!(security_types, vec![1, 1]);
        let server_version = server.hello();
        let empty = client.receive(&server_version).unwrap();
        assert!(empty.is_empty());
        assert_eq!(client.stage, HandshakeStage::Security);
        let selection = client.receive(&security_types).unwrap();
        assert_eq!(selection, vec![1]);
        let security = server.receive(&selection).unwrap();
        assert_eq!(security, 0u32.to_be_bytes().to_vec());
        let init = client.receive(&security).unwrap();
        assert_eq!(init, vec![1]);
        assert_eq!(client.stage, HandshakeStage::ClientInit);
        let server_init = server.receive(&init).unwrap();
        let requests = client.receive(&server_init).unwrap();
        assert!(requests.is_empty());
        assert_eq!(client.stage, HandshakeStage::Ready);
        assert_eq!((client.width, client.height), (8, 6));
        assert_eq!(client.name, "r9 test");
        assert_eq!(client.pixel_format, PixelFormat::default());
    }

    #[test]
    fn update_request_serves_the_framebuffer() {
        let framebuffer = Image::filled(4, 4, Rgba::new(200, 100, 50));
        let mut server = Server::new(framebuffer, "update");
        server.stage = HandshakeStage::Ready;
        let request = super::encode_update_request(0, 0, 4, 4, false);
        let update = server.receive(&request).unwrap();
        assert_eq!(update[0], 0);
        let (rects, _) = decode_framebuffer_update(&update, server.pixel_format).unwrap();
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].image.pixel(0, 0), Rgba::new(200, 100, 50));
    }

    #[test]
    fn client_applies_an_update_to_its_framebuffer() {
        let mut client = Client::new();
        client.width = 2;
        client.height = 2;
        client.stage = HandshakeStage::Ready;
        client.framebuffer = Some(Image::new(2, 2));
        let rect = UpdateRect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            image: Image::filled(2, 2, Rgba::new(9, 8, 7)),
        };
        let message = encode_framebuffer_update(&[rect], Encoding::Raw, PixelFormat::default());
        client.apply_update(&message).unwrap();
        assert_eq!(client.framebuffer.unwrap().pixel(1, 1), Rgba::new(9, 8, 7));
    }
}
