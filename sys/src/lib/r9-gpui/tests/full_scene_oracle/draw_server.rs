//! Minimal `/dev/draw` server emulator for MockDraw packet streams.
//!
//! It executes enough of the draw(3) wire protocol (`b` alloc, `y` load,
//! `d` draw, `v` flush) to reconstruct what SharedDisplay actually uploaded
//! and displayed, and to measure whether every screen pixel was covered by the
//! latest frame's upload.

use std::collections::HashMap;

use r9_draw::{Channel, RGBA32, Rectangle};

use super::{Framebuffer, SENTINEL};

#[derive(Clone)]
struct ServerImage {
    rect: Rectangle,
    channel: Channel,
    /// Canonical RGBA for RGBA32 images; raw bytes otherwise.
    pixels: Vec<u8>,
}

pub struct FrameUpload {
    pub touched: usize,
    pub total: usize,
    pub complete: bool,
    pub flushes: usize,
}

pub struct DrawServer {
    pub width: u32,
    pub height: u32,
    pub screen: Framebuffer,
    pub flushes: usize,
    images: HashMap<u32, ServerImage>,
    touched: Vec<bool>,
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_i32(bytes: &[u8], offset: usize) -> i32 {
    i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn read_rect(bytes: &[u8], offset: usize) -> Rectangle {
    Rectangle::from_coords(
        read_i32(bytes, offset),
        read_i32(bytes, offset + 4),
        read_i32(bytes, offset + 8),
        read_i32(bytes, offset + 12),
    )
}

impl DrawServer {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            screen: Framebuffer::new(width, height, SENTINEL),
            flushes: 0,
            images: HashMap::new(),
            touched: vec![false; (width as usize) * (height as usize)],
        }
    }

    pub fn apply(&mut self, bytes: &[u8]) -> FrameUpload {
        self.touched.fill(false);
        let flushes_before = self.flushes;
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            let op = bytes[cursor];
            match op {
                b'b' => {
                    assert!(cursor + 51 <= bytes.len(), "truncated 'b' packet");
                    let packet = &bytes[cursor..cursor + 51];
                    let id = read_u32(packet, 1);
                    let channel = Channel(read_u32(packet, 10));
                    let rect = read_rect(packet, 15);
                    let bpp = channel.bytes_per_pixel().max(1);
                    let pixels = vec![0u8; rect.dx().max(0) as usize * rect.dy().max(0) as usize * bpp];
                    self.images.insert(id, ServerImage { rect, channel, pixels });
                    cursor += 51;
                }
                b'c' => {
                    assert!(cursor + 22 <= bytes.len(), "truncated 'c' packet");
                    cursor += 22;
                }
                b'd' => {
                    assert!(cursor + 45 <= bytes.len(), "truncated 'd' packet");
                    let packet = &bytes[cursor..cursor + 45];
                    let dst = read_u32(packet, 1);
                    let src = read_u32(packet, 5);
                    let rect = read_rect(packet, 13);
                    let spx = read_i32(packet, 29);
                    let spy = read_i32(packet, 33);
                    assert_eq!(dst, 0, "test draw server only supports drawing to screen id 0");
                    if let Some(image) = self.images.get(&src).cloned() {
                        if image.channel == RGBA32 {
                            let img_w = image.rect.dx().max(0) as usize;
                            let img_h = image.rect.dy().max(0) as usize;
                            let screen = self.screen.screen_rect();
                            if let Some(clip) = rect.canonical().intersect(screen) {
                                for y in clip.min.y..clip.max.y {
                                    for x in clip.min.x..clip.max.x {
                                        let sx = spx + (x - rect.min.x) - image.rect.min.x;
                                        let sy = spy + (y - rect.min.y) - image.rect.min.y;
                                        if sx < 0 || sy < 0 || sx as usize >= img_w || sy as usize >= img_h {
                                            continue;
                                        }
                                        let off = (sy as usize * img_w + sx as usize) * 4;
                                        let pixel = [
                                            image.pixels[off],
                                            image.pixels[off + 1],
                                            image.pixels[off + 2],
                                            image.pixels[off + 3],
                                        ];
                                        self.screen.set_pixel(x, y, pixel);
                                        let index = y as usize * self.width as usize + x as usize;
                                        self.touched[index] = true;
                                    }
                                }
                            }
                        }
                    }
                    cursor += 45;
                }
                b'v' => {
                    self.flushes += 1;
                    cursor += 1;
                }
                b'f' => {
                    assert!(cursor + 5 <= bytes.len(), "truncated 'f' packet");
                    let id = read_u32(&bytes[cursor..cursor + 5], 1);
                    self.images.remove(&id);
                    cursor += 5;
                }
                b'o' => {
                    assert!(cursor + 21 <= bytes.len(), "truncated 'o' packet");
                    cursor += 21;
                }
                b'O' | b'D' => {
                    assert!(cursor + 2 <= bytes.len(), "truncated 2-byte packet");
                    cursor += 2;
                }
                b'y' => {
                    assert!(cursor + 21 <= bytes.len(), "truncated 'y' header");
                    let id = read_u32(bytes, cursor + 1);
                    let rect = read_rect(bytes, cursor + 5);
                    let Some(image) = self.images.get_mut(&id) else {
                        panic!("'y' load for unknown image {id}");
                    };
                    let bpp = image.channel.bytes_per_pixel().max(1);
                    let len = rect.dx().max(0) as usize * rect.dy().max(0) as usize * bpp;
                    let payload_start = cursor + 21;
                    let payload_end = payload_start + len;
                    assert!(
                        payload_end <= bytes.len(),
                        "'y' payload truncated for image {id}: need {len} bytes"
                    );
                    let payload = &bytes[payload_start..payload_end];
                    let img_w = image.rect.dx().max(0) as usize;
                    let img_h = image.rect.dy().max(0) as usize;
                    let rw = rect.dx().max(0) as usize;
                    let rh = rect.dy().max(0) as usize;
                    for row in 0..rh {
                        let ly = rect.min.y as usize + row;
                        if ly >= img_h {
                            break;
                        }
                        for col in 0..rw {
                            let lx = rect.min.x as usize + col;
                            if lx >= img_w {
                                break;
                            }
                            let src = (row * rw + col) * bpp;
                            if image.channel == RGBA32 {
                                let dst = (ly * img_w + lx) * 4;
                                let wire = &payload[src..src + 4];
                                // RGBA32 Plan 9 memory order is A,B,G,R.
                                image.pixels[dst] = wire[3];
                                image.pixels[dst + 1] = wire[2];
                                image.pixels[dst + 2] = wire[1];
                                image.pixels[dst + 3] = wire[0];
                            } else {
                                let dst = (ly * img_w + lx) * bpp;
                                image.pixels[dst..dst + bpp].copy_from_slice(&payload[src..src + bpp]);
                            }
                        }
                    }
                    cursor = payload_end;
                }
                other => panic!("unsupported draw packet opcode {other:#?} at {cursor}"),
            }
        }
        let touched = self.touched.iter().filter(|&&flag| flag).count();
        let total = self.width as usize * self.height as usize;
        FrameUpload {
            touched,
            total,
            complete: touched == total,
            flushes: self.flushes - flushes_before,
        }
    }
}
