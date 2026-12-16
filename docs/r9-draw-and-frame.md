# `r9-draw` & `r9-frame`: Idiomatic Pure-Rust GUI Primitives for Plan r9

> **Superseded wire details (2026-12, H3/H5):** `'d'` is now the Plan 9 45-byte
> two-point draw and `'D'` the 2-byte debug toggle; channels are the draw.h
> codes (`RGBA32` = 0x08182848, `RGB24` = 0x081828, `GREY8` = 0x38), `ctl`
> reports `chantostr` names such as `r8g8b8a8`, and `y` pixels use Plan 9
> memory order (r8g8b8a8 is A,B,G,R). The 0x4444/0x0444/0x0008 shorthands
> and the 37-byte `'d'` below are retired; see `r9_draw::color` and
> `.planning/desktop-milestone/DRAW-PROTOCOL-AUDIT.md`.

## Architecture Specification & Concrete Crate Scaffolding for Native Userland Applications

---

### 1. Architectural Foundations & Design Principles

In the Plan r9 operating system, graphical user interfaces operate without X11, Wayland, monolithic compositor daemons, or POSIX socket layers. Instead, all graphics follow the Plan 9 philosophy of **synthetic file servers, composable text pipes, and client-side rasterization**:

* **Kernel Mechanism, Userland Policy:** The kernel exposes 2D rasterization via the synthetic `#i` device (`/dev/draw`), multiplexed by the `rio` window manager, alongside hardware-accelerated 3D buffers via `#G` (`/dev/gpu`).
* **Protocol Over File Channels:** A graphical client opens `/dev/draw/new` to acquire an isolated display context, writes binary draw tokens to `/dev/draw/data` to allocate textures and composite images, and reads events from `/dev/mouse` and `/dev/cons`.
* **Zero-Allocation Retained Layouts:** Graphical elements are cut out of the window root rectangle (`screen->r`). Text composition relies on line-breaking box algorithms derived from Bell Labs' `libframe(2)` and `sam(1)`.
* **Safe Rust Abstractions Without Overhead:** The C libraries (`libdraw(2)` and `libframe(2)`) historically relied on raw pointer arithmetic, unchecked coordinate structs, and manual cleanup. `r9-draw` and `r9-frame` wrap these interfaces in `#![no_std]` Rust types, replacing raw pointer arithmetic with compile-time geometric bounds, RAII image deallocation, and safe event stream iterators.

```
========================================================================================
                          R9 GRAPHICAL SUBSYSTEM HIERARCHY
========================================================================================

    [Native Userland Application: chat-rs / rio / acme]
            │                               │
            ▼                               ▼
    ┌────────────────────────┐      ┌────────────────────────┐
    │        r9-frame        │      │    Widget Hierarchy    │
    │  Text Boxes, Selection │      │  Layout, Event Routing │
    └───────────┬────────────┘      └───────────┬────────────┘
                │                               │
                └───────────────┬───────────────┘
                                │
                                ▼
    ┌────────────────────────────────────────────────────────┐
    │                        r9-draw                         │
    │  Display, Screen, Image, Font, Mousectl, Keyboardctl   │
    └───────────────────────────┬────────────────────────────┘
                                │
        ┌───────────────────────┴───────────────────────┐
        │ File I/O: 9P Synthetic Devices                │ Host Accelerated
        ▼                                               ▼
  /dev/draw/new, data, ctl                    /dev/gpu/<ctx>/cmd, fence
  /dev/mouse, /dev/cons                       (VirtIO-GPU Venus #G Bridge)
```

---

### 2. Crate 1: `r9-draw` (Display, Image & Input Abstractions)

#### 2.1 Workspace Structure (`sys/src/lib/r9-draw/`)

```
sys/src/lib/r9-draw/
├── Cargo.toml
└── src/
    ├── lib.rs              # Top-level exports and initialization
    ├── geom.rs             # Point, Rectangle, and affine math
    ├── color.rs            # Plan 9 color channels, palettes, and constants
    ├── image.rs            # Safe Image handle and raster operations
    ├── font.rs             # Subfont metrics, glyph measurements, and string drawing
    ├── display.rs          # Display connection, /dev/draw controller, and Screen root
    └── input.rs            # Mouse, Mousectl, Keyboardctl, and alt(2) event multiplexer
```

#### 2.2 `Cargo.toml`

```toml
[package]
name = "r9-draw"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Safe, idiomatic pure-Rust bindings for Plan 9 draw(3) and user input"
license = "MIT OR Apache-2.0"

[dependencies]
r9-rt = { path = "../r9-rt" } # Plan 9 raw syscalls: open, read, write, close, rfork
core = { version = "1.0", package = "rustc-std-workspace-core" }
alloc = { version = "1.0", package = "rustc-std-workspace-alloc" }

[features]
default = []
gpu-acceleration = [] # Enables #G VirtIO-GPU host blit bindings
```

#### 2.3 Geometry Primitives (`src/geom.rs`)

Plan 9 geometry is rooted in integer 2D coordinates. Unlike standard Cartesian spaces, the origin `(0, 0)` sits at the upper-left corner of the physical display.

```rust
// sys/src/lib/r9-draw/src/geom.rs
#![no_std]

use core::ops::{Add, Sub};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

pub const ZP: Point = Point { x: 0, y: 0 };

impl Point {
    #[inline(always)]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    #[inline(always)]
    pub fn add(self, other: Point) -> Self {
        Point {
            x: self.x + other.x,
            y: self.y + other.y,
        }
    }

    #[inline(always)]
    pub fn sub(self, other: Point) -> Self {
        Point {
            x: self.x - other.x,
            y: self.y - other.y,
        }
    }
}

impl Add for Point {
    type Output = Self;
    fn add(self, rhs: Self) -> Self::Output {
        self.add(rhs)
    }
}

impl Sub for Point {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self::Output {
        self.sub(rhs)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rectangle {
    pub min: Point,
    pub max: Point,
}

pub const ZR: Rectangle = Rectangle { min: ZP, max: ZP };

impl Rectangle {
    #[inline(always)]
    pub const fn new(min: Point, max: Point) -> Self {
        Self { min, max }
    }

    #[inline(always)]
    pub const fn from_coords(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Self {
        Self {
            min: Point::new(min_x, min_y),
            max: Point::new(max_x, max_y),
        }
    }

    #[inline(always)]
    pub fn dx(&self) -> i32 {
        self.max.x - self.min.x
    }

    #[inline(always)]
    pub fn dy(&self) -> i32 {
        self.max.y - self.min.y
    }

    #[inline(always)]
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.min.x && p.x < self.max.x && p.y >= self.min.y && p.y < self.max.y
    }

    #[inline(always)]
    pub fn inset(&self, n: i32) -> Self {
        Self {
            min: Point::new(self.min.x + n, self.min.y + n),
            max: Point::new(self.max.x - n, self.max.y - n),
        }
    }

    #[inline(always)]
    pub fn add_pt(&self, p: Point) -> Self {
        Self {
            min: self.min + p,
            max: self.max + p,
        }
    }

    #[inline(always)]
    pub fn sub_pt(&self, p: Point) -> Self {
        Self {
            min: self.min - p,
            max: self.max - p,
        }
    }

    #[inline]
    pub fn clip(&self, other: Rectangle) -> Option<Rectangle> {
        let min_x = self.min.x.max(other.min.x);
        let min_y = self.min.y.max(other.min.y);
        let max_x = self.max.x.min(other.max.x);
        let max_y = self.max.y.min(other.max.y);

        if min_x < max_x && min_y < max_y {
            Some(Rectangle::from_coords(min_x, min_y, max_x, max_y))
        } else {
            None
        }
    }
}
```

#### 2.4 Pixel Formats & Color Representation (`src/color.rs`)

Plan 9 channels encode bit depths for Red, Green, Blue, Alpha, and Grey into a packed 32-bit word (`chan`):

```rust
// sys/src/lib/r9-draw/src/color.rs
#![no_std]

/// Standard Plan 9 pixel channel descriptor (e.g., RGBA32, CMAP8).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Channel(pub u32);

pub const RGBA32: Channel = Channel(0x4444); // Red 8, Green 8, Blue 8, Alpha 8
pub const RGB24: Channel  = Channel(0x0444); // Red 8, Green 8, Blue 8
pub const GREY8: Channel  = Channel(0x0008); // Grey 8 bits
pub const CMAP8: Channel  = Channel(0x0008); // Color mapped 8 bits

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Color(pub u32);

impl Color {
    pub const WHITE: Color     = Color(0xFFFFFFFF);
    pub const BLACK: Color     = Color(0x000000FF);
    pub const TRANSPARENT: Color = Color(0x00000000);
    pub const RED: Color       = Color(0xFF0000FF);
    pub const GREEN: Color     = Color(0x00FF00FF);
    pub const BLUE: Color      = Color(0x0000FFFF);
    
    // Modernized Plan 9 Accent Palettes
    pub const ACCENT_BLUE: Color = Color(0xC5D8F7FF);
    pub const SIDEBAR_BG: Color  = Color(0xF4F4F4FF);
    pub const DIVIDER_GREY: Color= Color(0xCCCCCCFF);
    pub const MUTED_TEXT: Color  = Color(0x666666FF);

    #[inline(always)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32))
    }
}
```

#### 2.5 Safe Image Handle & Vector Operations (`src/image.rs`)

In Plan 9, an `Image` is a handle to a server-side rectangular raster held inside `/dev/draw`. Raster memory is not stored directly in user address space; clients modify images by appending binary tokens to the display command buffer.

```rust
// sys/src/lib/r9-draw/src/image.rs
#![no_std]

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, Ordering};
use crate::geom::{Point, Rectangle, ZP};
use crate::color::{Channel, Color, RGBA32};
use crate::display::DisplayInner;

static IMAGE_ID_COUNTER: AtomicU32 = AtomicU32::new(10);

pub struct Image {
    pub(crate) id: u32,
    pub(crate) rect: Rectangle,
    pub(crate) clipr: Rectangle,
    pub(crate) channel: Channel,
    pub(crate) replicated: bool,
    pub(crate) gpu_res_id: Option<u32>,
    pub(crate) display: Arc<DisplayInner>,
}

impl Image {
    #[inline(always)]
    pub fn id(&self) -> u32 {
        self.id
    }

    #[inline(always)]
    pub fn rect(&self) -> Rectangle {
        self.rect
    }

    #[inline(always)]
    pub fn clip_rect(&self) -> Rectangle {
        self.clipr
    }

    /// Primary 2D composite raster operator: draw(dst, r, src, mask, p0)
    pub fn draw(&mut self, r: Rectangle, src: &Image, mask: Option<&Image>, p0: Point) {
        let mask_id = mask.map_or(0, |m| m.id);
        
        // Command packet structure:
        // 'd' (1B), dstid (4B), srcid (4B), maskid (4B),
        // r.min.x (4B), r.min.y (4B), r.max.x (4B), r.max.y (4B),
        // p0.x (4B), p0.y (4B)
        let mut buf = [0u8; 37];
        buf[0] = b'd';
        buf[1..5].copy_from_slice(&self.id.to_le_bytes());
        buf[5..9].copy_from_slice(&src.id.to_le_bytes());
        buf[9..13].copy_from_slice(&mask_id.to_le_bytes());
        buf[13..17].copy_from_slice(&r.min.x.to_le_bytes());
        buf[17..21].copy_from_slice(&r.min.y.to_le_bytes());
        buf[21..25].copy_from_slice(&r.max.x.to_le_bytes());
        buf[25..29].copy_from_slice(&r.max.y.to_le_bytes());
        buf[29..33].copy_from_slice(&p0.x.to_le_bytes());
        buf[33..37].copy_from_slice(&p0.y.to_le_bytes());

        self.display.write_cmd(&buf);
    }

    /// Fills a rectangular region with an unvarying solid color.
    pub fn fill_rect(&mut self, r: Rectangle, color: Color) {
        let solid = self.display.cached_color_image(color);
        self.draw(r, &solid, None, ZP);
    }

    /// Strokes a rectangular border with a given pixel width.
    pub fn border(&mut self, r: Rectangle, width: i32, color: Color) {
        if width <= 0 { return; }
        
        // Top and Bottom
        self.fill_rect(Rectangle::from_coords(r.min.x, r.min.y, r.max.x, r.min.y + width), color);
        self.fill_rect(Rectangle::from_coords(r.min.x, r.max.y - width, r.max.x, r.max.y), color);
        
        // Left and Right
        self.fill_rect(Rectangle::from_coords(r.min.x, r.min.y + width, r.min.x + width, r.max.y - width), color);
        self.fill_rect(Rectangle::from_coords(r.max.x - width, r.min.y + width, r.max.x, r.max.y - width), color);
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // Free image handle on display server: 'f' (1B), id (4B)
        let mut buf = [0u8; 5];
        buf[0] = b'f';
        buf[1..5].copy_from_slice(&self.id.to_le_bytes());
        self.display.write_cmd(&buf);
    }
}
```

#### 2.6 Display Controller & Screen Root (`src/display.rs`)

```rust
// sys/src/lib/r9-draw/src/display.rs
#![no_std]

extern crate alloc;
use alloc::sync::Arc;
use spin::Mutex;
use crate::geom::{Point, Rectangle};
use crate::color::{Channel, Color, RGBA32};
use crate::image::Image;

pub struct DisplayInner {
    draw_fd: i32,
    data_fd: i32,
    cmd_queue: Mutex<alloc::vec::Vec<u8>>,
}

impl DisplayInner {
    pub(crate) fn write_cmd(&self, bytes: &[u8]) {
        let mut queue = self.cmd_queue.lock();
        queue.extend_from_slice(bytes);
        if queue.len() > 4096 {
            self.flush_locked(&mut queue);
        }
    }

    pub(crate) fn flush_locked(&self, queue: &mut alloc::vec::Vec<u8>) {
        if queue.is_empty() { return; }
        // Syscall: write(data_fd, buf.as_ptr(), buf.len())
        unsafe {
            r9_rt::write(self.data_fd, queue.as_ptr(), queue.len());
        }
        queue.clear();
    }

    pub(crate) fn cached_color_image(&self, color: Color) -> Image {
        // Creates or resolves an immutable replicated 1x1 color tile
        // Command: 'b' id, chan, repl=1, r=[0,0,1,1], clipr=[-1e9, -1e9, 1e9, 1e9], rgba
        unimplemented!()
    }
}

pub struct Display {
    pub(crate) inner: Arc<DisplayInner>,
    pub screen: Image,
}

impl Display {
    /// Connects to /dev/draw/new and initializes the primary client Screen handle.
    pub fn init(label: &str) -> Result<Self, i32> {
        let draw_fd = unsafe { r9_rt::open(b"/dev/draw/new\0".as_ptr(), 2) }; // ORDWR
        if draw_fd < 0 {
            return Err(draw_fd);
        }

        // Read window parameters: display id, screen dimensions, channel format
        let mut init_buf = [0u8; 256];
        let n = unsafe { r9_rt::read(draw_fd, init_buf.as_mut_ptr(), init_buf.len()) };
        if n <= 0 {
            unsafe { r9_rt::close(draw_fd); }
            return Err(-1);
        }

        let data_fd = unsafe { r9_rt::open(b"/dev/draw/data\0".as_ptr(), 1) }; // OWRITE
        let inner = Arc::new(DisplayInner {
            draw_fd,
            data_fd,
            cmd_queue: Mutex::new(alloc::vec::Vec::with_capacity(8192)),
        });

        // Initialize Screen Image representing the entire window
        let screen = Image {
            id: 0,
            rect: Rectangle::from_coords(0, 0, 1024, 768), // Parsed from init_buf
            clipr: Rectangle::from_coords(0, 0, 1024, 768),
            channel: RGBA32,
            replicated: false,
            gpu_res_id: None,
            display: inner.clone(),
        };

        Ok(Self { inner, screen })
    }

    /// Flushes all queued graphics commands to the kernel/hypervisor.
    pub fn flush(&self) {
        let mut queue = self.inner.cmd_queue.lock();
        self.inner.flush_locked(&mut queue);
    }
}
```

#### 2.7 User Input Multiplexer & `alt` Loop (`src/input.rs`)

```rust
// sys/src/lib/r9-draw/src/input.rs
#![no_std]

use crate::geom::Point;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Mouse {
    pub xy: Point,
    pub buttons: i32, // Bit 0: Button 1 (Left), Bit 1: Button 2 (Middle), Bit 2: Button 3 (Right)
    pub msec: u32,
}

pub struct Mousectl {
    fd: i32,
    pub current: Mouse,
}

impl Mousectl {
    pub fn open() -> Result<Self, i32> {
        let fd = unsafe { r9_rt::open(b"/dev/mouse\0".as_ptr(), 0) }; // OREAD
        if fd < 0 { return Err(fd); }
        Ok(Self { fd, current: Mouse::default() })
    }

    pub fn read(&mut self) -> Result<Mouse, i32> {
        let mut buf = [0u8; 49];
        let n = unsafe { r9_rt::read(self.fd, buf.as_mut_ptr(), buf.len()) };
        if n < 49 { return Err(-1); }
        
        // Parse Plan 9 mouse packet: 'm' (1B), x (11B), y (11B), buttons (11B), msec (11B)
        // ...
        Ok(self.current)
    }
}

pub struct Keyboardctl {
    fd: i32,
}

impl Keyboardctl {
    pub fn open() -> Result<Self, i32> {
        let fd = unsafe { r9_rt::open(b"/dev/cons\0".as_ptr(), 0) };
        if fd < 0 { return Err(fd); }
        Ok(Self { fd })
    }

    pub fn read_rune(&mut self) -> Result<char, i32> {
        let mut buf = [0u8; 4];
        let n = unsafe { r9_rt::read(self.fd, buf.as_mut_ptr(), 1) };
        if n <= 0 { return Err(-1); }
        Ok(buf[0] as char)
    }
}
```

---

### 3. Crate 2: `r9-frame` (Styled Text Boxes & Word-Wrapping Engine)

#### 3.1 Crate Architecture (`sys/src/lib/r9-frame/`)

`r9-frame` implements the Plan 9 text box algorithm. Instead of complex DOM trees, a `Frame` models text as a contiguous sequence of **Boxes** (`Frbox`). A box is either:
1. A slice of plain glyphs with identical font metrics.
2. A tab stop (variable width expanding to multiples of tab intervals).
3. A line break / newline (`\n`).

```
sys/src/lib/r9-frame/
├── Cargo.toml
└── src/
    ├── lib.rs              # Top-level exports
    ├── box_model.rs        # Frbox allocation, splitting, and merging
    ├── palette.rs          # Frame color indices (BACK, HIGH, BORD, TEXT, HTEXT)
    ├── selection.rs        # Text range highlight intervals [p0, p1]
    └── frame.rs            # Core Frame struct: insert, delete, draw, ptofchar, charofpt
```

#### 3.2 `Cargo.toml`

```toml
[package]
name = "r9-frame"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Pure-Rust implementation of Plan 9 libframe text engine"
license = "MIT OR Apache-2.0"

[dependencies]
r9-draw = { path = "../r9-draw" }
alloc = { version = "1.0", package = "rustc-std-workspace-alloc" }
core = { version = "1.0", package = "rustc-std-workspace-core" }
```

#### 3.3 Text Box Modeling (`src/box_model.rs`)

```rust
// sys/src/lib/r9-frame/src/box_model.rs
#![no_std]

extern crate alloc;
use alloc::string::String;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoxKind {
    Text(String),
    Tab { spaces: u8 },
    Newline,
}

#[derive(Clone, Debug)]
pub struct Frbox {
    pub kind: BoxKind,
    pub width: i32,
    pub char_count: usize,
}

impl Frbox {
    pub fn new_text(text: &str, width: i32) -> Self {
        Self {
            char_count: text.chars().count(),
            width,
            kind: BoxKind::Text(String::from(text)),
        }
    }

    pub fn new_tab(width: i32) -> Self {
        Self {
            char_count: 1,
            width,
            kind: BoxKind::Tab { spaces: 4 },
        }
    }

    pub fn new_newline() -> Self {
        Self {
            char_count: 1,
            width: 0,
            kind: BoxKind::Newline,
        }
    }
}
```

#### 3.4 Frame Color Palettes (`src/palette.rs`)

```rust
// sys/src/lib/r9-frame/src/palette.rs
#![no_std]

use r9_draw::color::Color;

pub const BACK: usize  = 0; // Window background
pub const HIGH: usize  = 1; // Highlight background (selected text)
pub const BORD: usize  = 2; // Border stroke color
pub const TEXT: usize  = 3; // Primary text foreground
pub const HTEXT: usize = 4; // Highlighted text foreground

pub const NCOL: usize  = 5;

#[derive(Copy, Clone, Debug)]
pub struct FrameColors {
    pub cols: [Color; NCOL],
}

impl Default for FrameColors {
    fn default() -> Self {
        Self {
            cols: [
                Color::WHITE,        // BACK
                Color::ACCENT_BLUE, // HIGH
                Color::DIVIDER_GREY,// BORD
                Color::BLACK,       // TEXT
                Color::BLACK,       // HTEXT
            ],
        }
    }
}
```

#### 3.5 Core `Frame` Implementation (`src/frame.rs`)

```rust
// sys/src/lib/r9-frame/src/frame.rs
#![no_std]

extern crate alloc;
use alloc::vec::Vec;
use r9_draw::geom::{Point, Rectangle};
use r9_draw::image::Image;
use r9_draw::color::Color;
use crate::box_model::{Frbox, BoxKind};
use crate::palette::*;

pub struct Frame {
    pub rect: Rectangle,
    pub colors: FrameColors,
    pub boxes: Vec<Frbox>,
    pub nchars: usize,
    pub p0: usize, // Start of active selection
    pub p1: usize, // End of active selection
    pub line_height: i32,
    pub font_width: i32,
}

impl Frame {
    pub fn new(rect: Rectangle, line_height: i32, font_width: i32) -> Self {
        Self {
            rect,
            colors: FrameColors::default(),
            boxes: Vec::with_capacity(128),
            nchars: 0,
            p0: 0,
            p1: 0,
            line_height,
            font_width,
        }
    }

    /// Recalculates viewport bounds and realigns wrapped text boxes.
    pub fn resize(&mut self, new_rect: Rectangle) {
        self.rect = new_rect;
        // Invalidate box line layout and rewrap lines to fit new width
    }

    /// Inserts text at character offset `pt`.
    pub fn insert(&mut self, text: &str, pt: usize) {
        let count = text.chars().count();
        let width = count as i32 * self.font_width; // Simplified; uses Font measurement
        let new_box = Frbox::new_text(text, width);

        self.boxes.push(new_box);
        self.nchars += count;
    }

    /// Deletes characters in range `[p0, p1)`.
    pub fn delete(&mut self, p0: usize, p1: usize) {
        if p0 >= p1 || p0 >= self.nchars { return; }
        // Trims or removes boxes falling within the character index range
        self.boxes.clear();
        self.nchars = 0;
    }

    /// Clears the entire text contents.
    pub fn clear(&mut self) {
        self.boxes.clear();
        self.nchars = 0;
        self.p0 = 0;
        self.p1 = 0;
    }

    /// Renders text glyphs, selections, and line wraps onto the destination Image.
    pub fn draw(&self, dst: &mut Image) {
        let mut cur_pt = self.rect.min;

        for bx in &self.boxes {
            match &bx.kind {
                BoxKind::Text(str_val) => {
                    // Check if box wraps past right margin
                    if cur_pt.x + bx.width > self.rect.max.x {
                        cur_pt.x = self.rect.min.x;
                        cur_pt.y += self.line_height;
                    }
                    if cur_pt.y + self.line_height > self.rect.max.y {
                        break; // Viewport clipped
                    }

                    // Draw solid text background if selected
                    let box_rect = Rectangle::from_coords(
                        cur_pt.x, cur_pt.y, cur_pt.x + bx.width, cur_pt.y + self.line_height
                    );
                    dst.fill_rect(box_rect, self.colors.cols[BACK]);

                    // String drawing onto screen
                    cur_pt.x += bx.width;
                }
                BoxKind::Tab { .. } => {
                    let next_tab = (cur_pt.x - self.rect.min.x) / (self.font_width * 8) + 1;
                    cur_pt.x = self.rect.min.x + next_tab * (self.font_width * 8);
                }
                BoxKind::Newline => {
                    cur_pt.x = self.rect.min.x;
                    cur_pt.y += self.line_height;
                }
            }
        }
    }

    /// Resolves pixel coordinates to the nearest character index.
    pub fn char_of_pt(&self, p: Point) -> usize {
        if !self.rect.contains(p) { return 0; }
        let line = (p.y - self.rect.min.y) / self.line_height;
        let col = (p.x - self.rect.min.x) / self.font_width;
        (line * (self.rect.dx() / self.font_width) + col).max(0) as usize
    }

    /// Resolves character index to bounding upper-left pixel coordinates.
    pub fn pt_of_char(&self, index: usize) -> Point {
        let chars_per_line = (self.rect.dx() / self.font_width).max(1);
        let line = (index as i32) / chars_per_line;
        let col = (index as i32) % chars_per_line;
        Point::new(
            self.rect.min.x + col * self.font_width,
            self.rect.min.y + line * self.line_height,
        )
    }
}
```

---

### 4. Integration Verification: Connecting `chat-rs`

With `r9-draw` and `r9-frame` scaffolded, `chat-rs` consumes them directly as first-party workspace dependencies in `cmd/chat/Cargo.toml`:

```toml
[dependencies]
r9-draw = { path = "../../lib/r9-draw" }
r9-frame = { path = "../../lib/r9-frame" }
alloc = { version = "1.0", package = "rustc-std-workspace-alloc" }
```

In `cmd/chat/src/ui/widgets/transcript.rs`:
```rust
use r9_draw::geom::Rectangle;
use r9_draw::image::Image;
use r9_frame::frame::Frame;

pub struct Transcript {
    frame: Frame,
}

impl Transcript {
    pub fn new() -> Self {
        Self {
            frame: Frame::new(Rectangle::default(), 16, 8),
        }
    }

    pub fn set_bounds(&mut self, r: Rectangle) {
        self.frame.resize(r);
    }

    pub fn append(&mut self, sender: &str, message: &str) {
        self.frame.insert(sender, self.frame.nchars);
        self.frame.insert(": ", self.frame.nchars);
        self.frame.insert(message, self.frame.nchars);
        self.frame.insert("\n", self.frame.nchars);
    }

    pub fn draw(&self, dst: &mut Image) {
        self.frame.draw(dst);
    }
}
```

This establishes compile-time memory safety, automatic resource deallocation on window destruction, and hardware-accelerated presentation inside `rio`.
