//! Portable simple-framebuffer core for FDT and UEFI GOP scanouts.
//!
//! Parses a `simple-framebuffer` FDT node or UEFI GOP mode information into a
//! [`SimpleFbConfig`], and blits a [`Framebuffer2D`] (Plan 9 `0xRRGGBBAA`
//! pixels) into a linear framebuffer with pixel-format conversion, stride
//! padding, clipping and dirty-rectangle support.  The `&mut [u8]` entry points
//! are the kernel glue's direct path into mapped framebuffer memory; the
//! [`SimpleFramebuffer`] wrapper owns a host-testable backing buffer.

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

use alloc::vec;
use alloc::vec::Vec;

use crate::Result;
use crate::devdraw::{Framebuffer2D, Rect};
use crate::fdt::{DeviceTree, Node};

pub const SIMPLEFB_COMPATIBLES: [&str; 3] =
    ["simple-framebuffer", "allwinner,simple-framebuffer", "amlogic,simple-framebuffer"];

pub const GOP_VERSION: u32 = 0;
pub const GOP_PIXEL_RGBX: u32 = 0;
pub const GOP_PIXEL_BGRX: u32 = 1;
pub const GOP_PIXEL_BITMASK: u32 = 2;
pub const GOP_PIXEL_BLT_ONLY: u32 = 3;
pub const GOP_MODE_INFO_LEN: usize = 36;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    A8R8G8B8,
    X8R8G8B8,
    A8B8G8R8,
    X8B8G8R8,
    R5G6B5,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::A8R8G8B8 | Self::X8R8G8B8 | Self::A8B8G8R8 | Self::X8B8G8R8 => 4,
            Self::R5G6B5 => 2,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("a8r8g8b8") {
            Some(Self::A8R8G8B8)
        } else if name.eq_ignore_ascii_case("x8r8g8b8") {
            Some(Self::X8R8G8B8)
        } else if name.eq_ignore_ascii_case("a8b8g8r8") {
            Some(Self::A8B8G8R8)
        } else if name.eq_ignore_ascii_case("x8b8g8r8") {
            Some(Self::X8B8G8R8)
        } else if name.eq_ignore_ascii_case("r5g6b5") {
            Some(Self::R5G6B5)
        } else {
            None
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::A8R8G8B8 => "a8r8g8b8",
            Self::X8R8G8B8 => "x8r8g8b8",
            Self::A8B8G8R8 => "a8b8g8r8",
            Self::X8B8G8R8 => "x8b8g8r8",
            Self::R5G6B5 => "r5g6b5",
        }
    }

    /// Pack a Plan 9 `0xRRGGBBAA` pixel into this format's little-endian word.
    pub fn pack(self, rgba: u32) -> u32 {
        let r = (rgba >> 24) & 0xFF;
        let g = (rgba >> 16) & 0xFF;
        let b = (rgba >> 8) & 0xFF;
        let a = rgba & 0xFF;
        match self {
            Self::A8R8G8B8 => (a << 24) | (r << 16) | (g << 8) | b,
            Self::X8R8G8B8 => (r << 16) | (g << 8) | b,
            Self::A8B8G8R8 => (a << 24) | (b << 16) | (g << 8) | r,
            Self::X8B8G8R8 => (b << 16) | (g << 8) | r,
            Self::R5G6B5 => ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3),
        }
    }

    /// Decode this format's packed word to a Plan 9 `0xRRGGBBAA` pixel.
    pub fn unpack(self, raw: u32) -> u32 {
        let (r, g, b, a) = match self {
            Self::A8R8G8B8 => {
                ((raw >> 16) & 0xFF, (raw >> 8) & 0xFF, raw & 0xFF, (raw >> 24) & 0xFF)
            }
            Self::X8R8G8B8 => ((raw >> 16) & 0xFF, (raw >> 8) & 0xFF, raw & 0xFF, 0xFF),
            Self::A8B8G8R8 => {
                (raw & 0xFF, (raw >> 8) & 0xFF, (raw >> 16) & 0xFF, (raw >> 24) & 0xFF)
            }
            Self::X8B8G8R8 => (raw & 0xFF, (raw >> 8) & 0xFF, (raw >> 16) & 0xFF, 0xFF),
            Self::R5G6B5 => {
                let raw = raw & 0xFFFF;
                let r5 = (raw >> 11) & 0x1F;
                let g6 = (raw >> 5) & 0x3F;
                let b5 = raw & 0x1F;
                ((r5 << 3) | (r5 >> 2), (g6 << 2) | (g6 >> 4), (b5 << 3) | (b5 >> 2), 0xFF)
            }
        };
        (r << 24) | (g << 16) | (b << 8) | a
    }

    fn store(self, dst: &mut [u8], off: usize, rgba: u32) -> bool {
        let bpp = self.bytes_per_pixel();
        let Some(end) = off.checked_add(bpp) else {
            return false;
        };
        let Some(slot) = dst.get_mut(off..end) else {
            return false;
        };
        let raw = self.pack(rgba).to_le_bytes();
        slot.copy_from_slice(&raw[..bpp]);
        true
    }

    fn load(self, src: &[u8], off: usize) -> Option<u32> {
        let end = off.checked_add(self.bytes_per_pixel())?;
        let bytes = src.get(off..end)?;
        let mut raw = 0u32;
        for (i, &byte) in bytes.iter().enumerate() {
            raw |= u32::from(byte) << (i * 8);
        }
        Some(self.unpack(raw))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimpleFbConfig {
    pub phys_addr: u64,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
}

impl SimpleFbConfig {
    pub const fn new(
        phys_addr: u64,
        size: u64,
        width: u32,
        height: u32,
        stride: u32,
        format: PixelFormat,
    ) -> Self {
        Self { phys_addr, size, width, height, stride, format }
    }

    pub const fn bytes_per_pixel(&self) -> usize {
        self.format.bytes_per_pixel()
    }

    pub const fn row_bytes(&self) -> u64 {
        self.width as u64 * self.format.bytes_per_pixel() as u64
    }

    pub fn required_size(&self) -> Option<u64> {
        u64::from(self.stride).checked_mul(u64::from(self.height))
    }

    pub fn validate(&self) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            return Err("simplefb: zero display dimension");
        }
        if u64::from(self.stride) < self.row_bytes() {
            return Err("simplefb: stride smaller than row");
        }
        let required = self.required_size().ok_or("simplefb: framebuffer size overflows")?;
        if required == 0 || required > self.size {
            return Err("simplefb: framebuffer region too small");
        }
        Ok(())
    }

    fn pixel_offset(&self, x: u32, y: u32) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let bpp = self.format.bytes_per_pixel() as u64;
        let row = u64::from(y).checked_mul(u64::from(self.stride))?;
        let col = u64::from(x).checked_mul(bpp)?;
        usize::try_from(row.checked_add(col)?).ok()
    }

    pub fn raw_pixel(&self, mem: &[u8], x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 {
            return None;
        }
        let off = self.pixel_offset(x as u32, y as u32)?;
        let bpp = self.format.bytes_per_pixel();
        let bytes = mem.get(off..off.checked_add(bpp)?)?;
        let mut raw = 0u32;
        for (i, &byte) in bytes.iter().enumerate() {
            raw |= u32::from(byte) << (i * 8);
        }
        Some(raw)
    }

    pub fn pixel(&self, mem: &[u8], x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 {
            return None;
        }
        let off = self.pixel_offset(x as u32, y as u32)?;
        self.format.load(mem, off)
    }

    pub fn put_pixel(&self, mem: &mut [u8], x: i32, y: i32, rgba: u32) -> bool {
        if x < 0 || y < 0 {
            return false;
        }
        let Some(off) = self.pixel_offset(x as u32, y as u32) else {
            return false;
        };
        self.format.store(mem, off, rgba)
    }

    /// Clip `dirty` (or the whole frame when `None`) to both the source and
    /// destination dimensions.
    pub fn clip_dirty(&self, fb: &Framebuffer2D, dirty: Option<Rect>) -> Option<Rect> {
        let width = i64::from(self.width.min(fb.width()));
        let height = i64::from(self.height.min(fb.height()));
        if width == 0 || height == 0 {
            return None;
        }
        let (x0, y0, x1, y1) = match dirty {
            Some(r) => (
                i64::from(r.min.x).max(0),
                i64::from(r.min.y).max(0),
                i64::from(r.max.x).min(width),
                i64::from(r.max.y).min(height),
            ),
            None => (0, 0, width, height),
        };
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        let clamp = |v: i64| v.min(i64::from(i32::MAX)) as i32;
        Some(Rect::from_coords(clamp(x0), clamp(y0), clamp(x1), clamp(y1)))
    }

    pub fn blit(&self, dst: &mut [u8], fb: &Framebuffer2D, dirty: Option<Rect>) -> Result<()> {
        self.validate()?;
        let required = self.required_size().ok_or("simplefb: framebuffer size overflows")?;
        let required =
            usize::try_from(required).map_err(|_| "simplefb: framebuffer exceeds address space")?;
        if dst.len() < required {
            return Err("simplefb: destination buffer too small");
        }
        let Some(area) = self.clip_dirty(fb, dirty) else {
            return Ok(());
        };
        let stride = self.stride as usize;
        let bpp = self.format.bytes_per_pixel();
        let src_stride = fb.width() as usize;
        let pixels = fb.pixels();
        for y in area.min.y..area.max.y {
            let row = y as usize;
            let src_base = row * src_stride + area.min.x as usize;
            let dst_base = row * stride + area.min.x as usize * bpp;
            for column in 0..(area.max.x - area.min.x) as usize {
                let rgba = pixels.get(src_base + column).copied().unwrap_or(0);
                let off = dst_base + column * bpp;
                if !self.format.store(dst, off, rgba) {
                    return Err("simplefb: destination buffer too small");
                }
            }
        }
        Ok(())
    }

    pub fn present(&self, dst: &mut [u8], fb: &Framebuffer2D, dirty: Option<Rect>) -> Result<()> {
        self.blit(dst, fb, dirty)
    }

    pub fn scanout_flush(
        &self,
        dst: &mut [u8],
        fb: &Framebuffer2D,
        dirty: Option<Rect>,
    ) -> Result<()> {
        self.present(dst, fb, dirty)
    }

    pub fn from_fdt(dt: &DeviceTree<'_>) -> Result<Self> {
        let node = find_fdt_node(dt).ok_or("simplefb: no simple-framebuffer node")?;
        Self::from_fdt_node(dt, node)
    }

    pub fn from_fdt_node(dt: &DeviceTree<'_>, node: Node) -> Result<Self> {
        let (phys_addr, size) = fdt_reg(dt, node)?;
        let width = fdt_u32(dt, node, "width").ok_or("simplefb: missing or invalid width")?;
        let height = fdt_u32(dt, node, "height").ok_or("simplefb: missing or invalid height")?;
        let stride = fdt_u32(dt, node, "stride").ok_or("simplefb: missing or invalid stride")?;
        let format_name = fdt_string(dt, node, "format").ok_or("simplefb: missing format")?;
        let format =
            PixelFormat::from_name(format_name).ok_or("simplefb: unsupported pixel format")?;
        let config = Self { phys_addr, size, width, height, stride, format };
        config.validate()?;
        Ok(config)
    }

    pub fn from_gop(
        info: &GopModeInfo,
        frame_buffer_base: u64,
        frame_buffer_size: u64,
    ) -> Result<Self> {
        info.to_config(frame_buffer_base, frame_buffer_size)
    }
}

pub fn parse_fdt(dt: &DeviceTree<'_>) -> Result<SimpleFbConfig> {
    SimpleFbConfig::from_fdt(dt)
}

pub fn parse_fdt_node(dt: &DeviceTree<'_>, node: Node) -> Result<SimpleFbConfig> {
    SimpleFbConfig::from_fdt_node(dt, node)
}

fn ancestor_cells(dt: &DeviceTree<'_>, node: Node, name: &str) -> Option<usize> {
    let mut cursor = dt.parent(&node);
    while let Some(current) = cursor {
        if let Some(value) =
            dt.property(&current, name).and_then(|prop| dt.property_value_as_u32(&prop))
        {
            return usize::try_from(value).ok();
        }
        cursor = dt.parent(&current);
    }
    None
}

fn fdt_reg(dt: &DeviceTree<'_>, node: Node) -> Result<(u64, u64)> {
    let prop = dt.property(&node, "reg").ok_or("simplefb: node has no reg property")?;
    let bytes = dt.property_value_bytes(&prop).ok_or("simplefb: invalid reg property")?;
    if !bytes.len().is_multiple_of(4) {
        return Err("simplefb: reg is not cell aligned");
    }
    let words = bytes.len() / 4;
    if words < 2 {
        return Err("simplefb: reg property is too short");
    }
    let addr_cells = ancestor_cells(dt, node, "#address-cells");
    let size_cells = ancestor_cells(dt, node, "#size-cells");
    let (addr_cells, size_cells) = match (addr_cells, size_cells) {
        (Some(addr), Some(size)) => (addr, size),
        (Some(addr), None) => {
            (addr, words.checked_sub(addr).ok_or("simplefb: invalid reg cell layout")?)
        }
        (None, Some(size)) => {
            (words.checked_sub(size).ok_or("simplefb: invalid reg cell layout")?, size)
        }
        (None, None) => match words {
            2 => (1, 1),
            3 => (2, 1),
            4 => (2, 2),
            _ => return Err("simplefb: invalid reg cell layout"),
        },
    };
    if !(1..=2).contains(&addr_cells) || !(1..=2).contains(&size_cells) {
        return Err("simplefb: unsupported reg cell count");
    }
    let needed = addr_cells.checked_add(size_cells).ok_or("simplefb: invalid reg cell layout")?;
    if words < needed {
        return Err("simplefb: reg property is too short");
    }
    let read_cells = |start: usize, count: usize| -> Option<u64> {
        let mut value = 0u64;
        for index in 0..count {
            let at = (start + index).checked_mul(4)?;
            let word = bytes.get(at..at + 4)?;
            let cell = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
            value = (value << 32) | u64::from(cell);
        }
        Some(value)
    };
    let addr = read_cells(0, addr_cells).ok_or("simplefb: reg property is too short")?;
    let len = read_cells(addr_cells, size_cells).ok_or("simplefb: reg property is too short")?;
    if len == 0 {
        return Err("simplefb: reg has zero size");
    }
    Ok((addr, len))
}

fn fdt_u32(dt: &DeviceTree<'_>, node: Node, name: &str) -> Option<u32> {
    let prop = dt.property(&node, name)?;
    let bytes = dt.property_value_bytes(&prop)?;
    if bytes.len() != 4 {
        return None;
    }
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn fdt_string<'a>(dt: &'a DeviceTree<'_>, node: Node, name: &str) -> Option<&'a str> {
    let prop = dt.property(&node, name)?;
    let bytes = dt.property_value_bytes(&prop)?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    core::str::from_utf8(bytes.get(..end)?).ok()
}

fn node_disabled(dt: &DeviceTree<'_>, node: Node) -> bool {
    fdt_string(dt, node, "status").is_some_and(|status| status.eq_ignore_ascii_case("disabled"))
}

pub fn find_fdt_node(dt: &DeviceTree<'_>) -> Option<Node> {
    for compatible in SIMPLEFB_COMPATIBLES {
        let found = dt.find_compatible(compatible).find(|&node| !node_disabled(dt, node));
        if let Some(node) = found {
            return Some(node);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GopModeInfo {
    pub version: u32,
    pub horizontal_resolution: u32,
    pub vertical_resolution: u32,
    pub pixel_format: u32,
    pub pixel_information: [u32; 4],
    pub pixels_per_scan_line: u32,
}

impl GopModeInfo {
    pub const fn new(
        horizontal_resolution: u32,
        vertical_resolution: u32,
        pixel_format: u32,
        pixel_information: [u32; 4],
        pixels_per_scan_line: u32,
    ) -> Self {
        Self {
            version: GOP_VERSION,
            horizontal_resolution,
            vertical_resolution,
            pixel_format,
            pixel_information,
            pixels_per_scan_line,
        }
    }

    /// Parse the 36-byte little-endian `EFI_GRAPHICS_OUTPUT_MODE_INFORMATION`.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < GOP_MODE_INFO_LEN {
            return Err("simplefb: truncated GOP mode info");
        }
        let word = |off: usize| -> u32 {
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
        };
        Ok(Self {
            version: word(0),
            horizontal_resolution: word(4),
            vertical_resolution: word(8),
            pixel_format: word(12),
            pixel_information: [word(16), word(20), word(24), word(28)],
            pixels_per_scan_line: word(32),
        })
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::parse(bytes)
    }

    pub fn pixel_format(&self) -> Result<PixelFormat> {
        match self.pixel_format {
            GOP_PIXEL_RGBX => Ok(PixelFormat::X8B8G8R8),
            GOP_PIXEL_BGRX => Ok(PixelFormat::X8R8G8B8),
            GOP_PIXEL_BITMASK => {
                let [red, green, blue, reserved] = self.pixel_information;
                match (red, green, blue) {
                    (0x00FF_0000, 0x0000_FF00, 0x0000_00FF) if reserved == 0xFF00_0000 => {
                        Ok(PixelFormat::A8R8G8B8)
                    }
                    (0x00FF_0000, 0x0000_FF00, 0x0000_00FF) => Ok(PixelFormat::X8R8G8B8),
                    (0x0000_00FF, 0x0000_FF00, 0x00FF_0000) if reserved == 0xFF00_0000 => {
                        Ok(PixelFormat::A8B8G8R8)
                    }
                    (0x0000_00FF, 0x0000_FF00, 0x00FF_0000) => Ok(PixelFormat::X8B8G8R8),
                    (0x0000_F800, 0x0000_07E0, 0x0000_001F) => Ok(PixelFormat::R5G6B5),
                    _ => Err("simplefb: unsupported GOP bitmask format"),
                }
            }
            GOP_PIXEL_BLT_ONLY => Err("simplefb: GOP has no linear framebuffer"),
            _ => Err("simplefb: unknown GOP pixel format"),
        }
    }

    pub fn stride_bytes(&self) -> Result<u32> {
        let format = self.pixel_format()?;
        if self.horizontal_resolution == 0 || self.vertical_resolution == 0 {
            return Err("simplefb: GOP mode has zero dimension");
        }
        if self.pixels_per_scan_line < self.horizontal_resolution {
            return Err("simplefb: GOP pixels_per_scan_line smaller than width");
        }
        self.pixels_per_scan_line
            .checked_mul(format.bytes_per_pixel() as u32)
            .ok_or("simplefb: GOP stride overflows")
    }

    pub fn to_config(
        &self,
        frame_buffer_base: u64,
        frame_buffer_size: u64,
    ) -> Result<SimpleFbConfig> {
        let config = SimpleFbConfig {
            phys_addr: frame_buffer_base,
            size: frame_buffer_size,
            width: self.horizontal_resolution,
            height: self.vertical_resolution,
            stride: self.stride_bytes()?,
            format: self.pixel_format()?,
        };
        config.validate()?;
        Ok(config)
    }
}

pub fn parse_gop_mode_info(bytes: &[u8]) -> Result<GopModeInfo> {
    GopModeInfo::parse(bytes)
}

/// Host-testable framebuffer core owning its backing bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimpleFramebuffer {
    config: SimpleFbConfig,
    bytes: Vec<u8>,
}

impl SimpleFramebuffer {
    pub fn new(config: SimpleFbConfig) -> Result<Self> {
        config.validate()?;
        let required = config.required_size().ok_or("simplefb: framebuffer size overflows")?;
        let len =
            usize::try_from(required).map_err(|_| "simplefb: framebuffer exceeds address space")?;
        Ok(Self { config, bytes: vec![0u8; len] })
    }

    pub fn from_fdt(dt: &DeviceTree<'_>) -> Result<Self> {
        Self::new(SimpleFbConfig::from_fdt(dt)?)
    }

    pub fn from_gop(
        info: &GopModeInfo,
        frame_buffer_base: u64,
        frame_buffer_size: u64,
    ) -> Result<Self> {
        Self::new(SimpleFbConfig::from_gop(info, frame_buffer_base, frame_buffer_size)?)
    }

    pub fn config(&self) -> &SimpleFbConfig {
        &self.config
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn present(&mut self, fb: &Framebuffer2D, dirty: Option<Rect>) -> Result<()> {
        self.config.blit(&mut self.bytes, fb, dirty)
    }

    pub fn blit(&mut self, fb: &Framebuffer2D, dirty: Option<Rect>) -> Result<()> {
        self.present(fb, dirty)
    }

    pub fn raw_pixel(&self, x: i32, y: i32) -> Option<u32> {
        self.config.raw_pixel(&self.bytes, x, y)
    }

    pub fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        self.config.pixel(&self.bytes, x, y)
    }

    pub fn put_pixel(&mut self, x: i32, y: i32, rgba: u32) -> bool {
        self.config.put_pixel(&mut self.bytes, x, y, rgba)
    }
}
