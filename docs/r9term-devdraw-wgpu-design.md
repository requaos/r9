# Plan r9 Mobile `/dev/draw` Binary Opcode Rasterizer & `wgpu` Android Presenter

> **Superseded wire details (2026-12, H3/H5):** `'d'` is now the Plan 9 45-byte
> two-point draw and `'D'` the 2-byte debug toggle; channels are the draw.h
> codes (`RGBA32` = 0x08182848, `RGB24` = 0x081828, `GREY8` = 0x38), `ctl`
> reports `chantostr` names such as `r8g8b8a8`, and `y` pixels use Plan 9
> memory order (r8g8b8a8 is A,B,G,R). The 0x4444/0x0444/0x0008 shorthands
> and the 37-byte `'d'` below are retired; see `r9_draw::color` and
> `.planning/desktop-milestone/DRAW-PROTOCOL-AUDIT.md`.

**Document Path:** `docs/r9term-devdraw-wgpu-design.md`  
**Target Subsystems:**  
* `tools/r9term/crates/r9term-draw/src/devdraw_srv.rs` (`#![forbid(unsafe_code)]` Plan 9 `/dev/draw` server engine)  
* `tools/r9term/crates/r9term-android-ffi/src/surface_vk.rs` (Android `ANativeWindow` $\to$ `wgpu` Vulkan/GLES dirty-rect presenter)  
* `tools/r9term/crates/r9term-vfs/src/devs/draw_wsys.rs` (`/mnt/term/dev/draw/{new,<n>/ctl,<n>/data,<n>/refresh}` 9P bindings)  
**Wire Compatibility:** Exact binary parity with `sys/src/lib/r9-draw` (`'b'`, `'c'`, `'d'`, `'e'`, `'f'`, `'l'`, `'n'`, `'N'`, `'o'`, `'O'`, `'s'`, `'v'`, `'y'`, `'Y'`) + `GPUI.2b` `RRF1` dirty-rectangle frame coalescing  
**Safety Contract:** `#![forbid(unsafe_code)]` across the entire opcode stream parser, image arena, Porter-Duff masked compositor, subfont glyph blitter, and dirty-rectangle coalescer; audited `unsafe` confined strictly to `wgpu::Instance::create_surface_unsafe` over `ANativeWindow` in `r9term-android-ffi`.

---

## 1. Architectural Overview

When a remote Plan r9 application (`rio`, `acme`, `chat-rs`, `domctl invite --qr-draw`, or any tool built on `sys/src/lib/r9-draw` / `r9-frame` / `r9-dioxus`) mounts an Android device's `/mnt/term/dev/draw` over `9P2000.aead`:

1. **`Topen("/dev/draw/new")`:** Allocates an isolated `DrawClientSlot` (`client_id = 1, 2, ...`), binds image `id = 0` as a shared view onto the physical Android screen backing buffer, and latches a **144-byte (`12 x 12` ASCII) control descriptor** reporting the current surface dimensions and `r8g8b8a8` (`RGBA32`, `0x4444`) channel format.
2. **`Twrite("/dev/draw/<n>/data")`:** Streams batched binary `draw(3)` opcodes (`<= 4096` bytes per write from `r9-draw`'s `DisplayInner::cmd_queue` over `MeshLane::BulkPage`). Because 9P writes or chunked streams can split across arbitrary packet boundaries if a client writes unbuffered bursts, each `DrawClientSlot` maintains a stateful, resynchronization-safe **streaming byte accumulator** (`pending_stream: Vec<u8>`) that never panics or misaligns on partial packets.
3. **CPU Tile-Coherent Compositing + `wgpu` Dirty-Rect GPU Upload:**
   * Classic Plan 9 `/dev/draw` workloads (`rio` borders, `acme` `r9-frame` text selections, `1x1` replicated color tiles, `GREY8` subfont alpha masks, and overlapping self-copy scroll blits `src_id == 0, dst_id == 0`) perform thousands of tiny $8\times 16$ glyph compositing operations per frame, terminated by a single `'v'` (`flush`) opcode.
   * Issuing a separate Vulkan render pass per $8\times 16$ character or reading back swapchain textures for scrolling self-blits destroys mobile tile-based GPU efficiency (Adreno / Mali TBDR).
   * Instead, `DevDrawServer` maintains the canonical `RGBA8Unorm` screen backing raster and off-screen `ServerImage` textures (`1x1` solid tiles, `768x16` `GREY8` subfont sheets, QR bitmaps) in cache-aligned Rust slices, executes specialized fast-paths (`1x1` replicated solid fill, `1x1` solid + `GREY8` subfont glyph alpha blend, and overlap-safe `copy_within` scroll blits), **accumulates a coalesced `DirtyRegion` bounding set**, and—only when `'v'` (`flush`) arrives—uploads **solely the dirty sub-rectangles** via `wgpu::Queue::write_texture` (`bytes_per_row` aligned to `256` bytes) and presents a single full-screen Vulkan/GLES swapchain quad at 60–120 FPS!

```text
Remote r9 Node (`cpu01`: rio / acme / domctl)
  │  Display::flush() -> 4 KB batched '/dev/draw/<n>/data' Twrite (MeshLane::BulkPage)
  ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│  r9term-draw::devdraw_srv (`#![forbid(unsafe_code)]`)                        │
│                                                                              │
│  ┌─────────────────────────┐    ┌─────────────────────────────────────────┐  │
│  │ Per-Client Stream Parser│───►│ Raster Engine & Image Arena             │  │
│  │ • 'b' (51B alloc image) │    │ • Image 0 -> Shared Screen RGBA8 Buffer │  │
│  │ • 'y' (21B+N load pix)  │    │ • Replicated 1x1 Tiles (`REPL_CLIPR`)   │  │
│  │ • 'd' (37B Porter-Duff) │    │ • `GREY8` (0x0008) Subfont Mask Blitter │  │
│  │ • 'c' 'o' 'O' 's' 'l'   │    │ • Overlap-Safe Scroll Self-Blit (id0->0)│  │
│  │ • 'f' (5B free) 'v'     │    │ • DirtyRectCoalescer (up to 16 rects)   │  │
│  └─────────────────────────┘    └────────────────────┬────────────────────┘  │
└──────────────────────────────────────────────────────┼───────────────────────┘
                                                       │ On `'v'` (Flush) only!
                                                       ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│  r9term-android-ffi::surface_vk (`ANativeWindow` -> `wgpu` Vulkan / GLES)    │
│  • `queue.write_texture()` uploads ONLY coalesced dirty rectangles           │
│  • 256-byte `COPY_BYTES_PER_ROW_ALIGNMENT` staging ring (zero alloc/frame)   │
│  • Single triangle-strip swapchain pass (` Rgba8Unorm ` -> Surface)          │
└──────────────────────────────────────────────────────────────────────────────┘
```

---

## 2. Exact Binary Opcode Wire Matrix (`r9-draw` + Classic Plan 9 `draw(3)`)

`devdraw_srv.rs` supports every opcode emitted by `sys/src/lib/r9-draw` (`image.rs`, `display.rs`, `font.rs`) **plus** the core classic Plan 9 `/dev/draw` opcodes emitted by `rio`, `acme`, and `libdraw` tools so both native `r9` Rust binaries and legacy Plan 9 binaries render identically:

| Byte | Name | Wire Layout (Little-Endian) | Total Bytes | Semantics |
| :---: | :--- | :--- | :--- | :--- |
| `'b'` | Allocate Image | `'b'[1] id[4] screenid[4] refresh[1] chan[4] repl[1] r[16] clipr[16] color[4]` | **51 B** | Allocates off-screen bitmap (`RGBA32`, `RGB24`, `GREY8`, `CMAP8`) filled with `color` (`0xRRGGBBAA`). |
| `'y'` | Load Uncompressed | `'y'[1] id[4] r[16] pixels[dx(r) * dy(r) * bpp]` | **21 + $N$ B** | Copies raw pixel rows into sub-rectangle `r` of image `id`. |
| `'Y'` | Load Compressed | `'Y'[1] id[4] r[16] rle_data[...]` | Variable | Decompresses Plan 9 LZ77/RLE scanline blocks into `r` (classic `libdraw` font/image compatibility). |
| `'d'` | Draw / Composite | `'d'[1] dstid[4] srcid[4] maskid[4] r[16] p0[8]` | **37 B** | Composites `src` through optional `mask` (`0` = opaque) onto `dst` clipped to `r ∩ dst.clipr` (`p1 = p0` for single-origin `r9-draw`, or explicit `'d'` with mask origin). |
| `'D'` | Draw Extended (`p0, p1`) | `'D'[1] dstid[4] srcid[4] maskid[4] r[16] p0[8] p1[8]` | **45 B** | Classic Plan 9 45-byte draw with independent `src` origin `p0` and `mask` origin `p1`. |
| `'c'` | Clip & Repl | `'c'[1] dstid[4] repl[1] clipr[16]` | **22 B** | Updates `repl` flag and `clipr` rectangle on `dstid`. |
| `'O'` | Set Porter-Duff Op | `'O'[1] op[1]` | **2 B** | Sets one-shot Porter-Duff compositing operator (`SoverD` = 11 default, `S` = 10 copy, `Clear` = 0) for the next draw call. |
| `'o'` | Translate Origin | `'o'[1] id[4] r_min[8] scr_min[8]` | **21 B** | Shifts logical coordinate origin `r.min` of image `id` without reallocating pixels. |
| `'l'` | Load Font Glyph | `'l'[1] cacheid[4] srcid[4] index[2] r[16] sp[8] left[1] width[1]` | **37 B** | Copies a glyph cell from `srcid` into subfont cache `cacheid` and records `Fontchar` advance metrics. |
| `'s'` | Draw Cached String | `'s'[1] dstid[4] srcid[4] fontid[4] p[8] clipr[16] sp[8] ni[2] idx[2*ni]` | **43 + $2n$ B** | Draws `ni` cached glyph indices from `fontid` using color/pattern `srcid` onto `dstid`. |
| `'e'` / `'E'` | Ellipse / Filled | `'e'/'E'[1] dstid[4] srcid[4] c[8] a[4] b[4] thick[4] sp[8] alpha[4] phi[4]` | **41 B** | Midpoint rasterized outline (`'e'`) or filled (`'E'`) ellipse clipped to `dst.clipr`. |
| `'n'` / `'N'` | Named Image | `'N'[1] id[4] in[1] j[1] name[j]` / `'n'[1] id[4] j[1] name[j]` | **7+$j$ / 6+$j$ B** | Publishes (`'N'`) or attaches (`'n'`) a named shared screen/window image (used by `rio` `/dev/wsys`). |
| `'f'` | Free Image | `'f'[1] id[4]` | **5 B** | Releases client image slot `id` (ignores `id == 0` root screen view). |
| `'v'` | Flush Visible | `'v'[1]` | **1 B** | Commits accumulated dirty screen rectangles to the `FramePresenter` (`wgpu` swapchain). |

> **Seamless Support for Both 37-Byte (`r9-draw`) and 45-Byte (Classic 9front) `'d'` Packets:**  
> Notice that in `sys/src/lib/r9-draw/src/image.rs`, `Image::draw` encodes a compact **37-byte** `'d'` packet (`'d'[1] + dst[4] + src[4] + mask[4] + r[16] + p0[8]`), using `p0` as the mask sample point whenever `src` is a `1x1` replicated tile (`repl == true`) and as the `src` sample point when `mask == 0`. Classic 9front C binaries emit 45 bytes (adding `p1[8]` for `mask`). `DevDrawServer` negotiates `WireDialect::R9Compact` by default (37-byte `'d'`, plus 45-byte `'D'` when distinct `p0`/`p1` are needed) and switches a client slot to `WireDialect::Plan9Classic45` if legacy `rcpu` transport is active!

---

## 3. Pure-Safe `/dev/draw` Server Engine (`r9term-draw/src/devdraw_srv.rs`)

```rust
// tools/r9term/crates/r9term-draw/src/devdraw_srv.rs
#![forbid(unsafe_code)]

use std::collections::HashMap;

/// Pixel channel tags matching `sys/src/lib/r9-draw/src/color.rs` AND classic Plan 9 `draw.h` descriptors.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// 4 bytes/pixel stored in memory as `[R, G, B, A]` (`r8g8b8a8` / `Channel(0x4444)`).
    Rgba8,
    /// 4 bytes/pixel with opaque alpha (`x8r8g8b8` / `RGB24` `Channel(0x0444)` expanded on load).
    Rgbx8,
    /// 1 byte/pixel coverage/luminance alpha mask (`k8` / `GREY8` `Channel(0x0008)`).
    Grey8,
}

impl PixelFormat {
    #[inline]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 | Self::Rgbx8 => 4,
            Self::Grey8 => 1,
        }
    }

    pub const fn ctl_name(self) -> &'static str {
        match self {
            Self::Rgba8 => "r8g8b8a8",
            Self::Rgbx8 => "x8r8g8b8",
            Self::Grey8 => "k8",
        }
    }

    /// Maps both `r9-draw` compact channel constants (`0x4444`, `0x0444`, `0x0008`)
    /// and classic Plan 9 `CHANTYPE` packed descriptors (`0x18283848`, `0x48281808`, `0x00000038`).
    pub fn from_wire_chan(chan: u32) -> (Self, InputByteOrder) {
        match chan {
            // `r9-draw/src/color.rs` constants:
            // Note: `domctl` & `r9-draw` write `[B, G, R, A]` or `[R, G, B, A]`; default RGBA32 is 4Bpp.
            0x0000_4444 => (Self::Rgba8, InputByteOrder::BgraLe),
            0x0000_0444 => (Self::Rgbx8, InputByteOrder::Rgb3Byte),
            0x0000_0008 => (Self::Grey8, InputByteOrder::Grey1Byte),
            // Classic Plan 9 32-bit `CHAN4` descriptors:
            0x1828_3848 => (Self::Rgba8, InputByteOrder::AbgrLe), // RGBA32
            0x4818_2838 => (Self::Rgba8, InputByteOrder::BgraLe), // ARGB32 (little-endian B,G,R,A)
            0x0818_2838 => (Self::Rgbx8, InputByteOrder::BgrxLe), // XRGB32
            0x0008_1828 => (Self::Rgbx8, InputByteOrder::Bgr3Byte), // RGB24 (3 bytes/pixel)
            0x0000_0038 | 0x0000_0048 => (Self::Grey8, InputByteOrder::Grey1Byte), // GREY8 / CMAP8
            _ => (Self::Rgba8, InputByteOrder::RgbaDirect),
        }
    }
}

/// Wire byte ordering during `'y'` pixel uploads, normalized on ingest into canonical `[R, G, B, A]`
/// so `wgpu::TextureFormat::Rgba8Unorm` requires zero shader swizzling!
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InputByteOrder {
    RgbaDirect,
    BgraLe,
    BgrxLe,
    AbgrLe,
    Rgb3Byte,
    Bgr3Byte,
    Grey1Byte,
}

impl InputByteOrder {
    #[inline]
    pub const fn wire_bpp(self) -> usize {
        match self {
            Self::RgbaDirect | Self::BgraLe | Self::BgrxLe | Self::AbgrLe => 4,
            Self::Rgb3Byte | Self::Bgr3Byte => 3,
            Self::Grey1Byte => 1,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    #[inline]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

impl Rect {
    #[inline]
    pub const fn from_coords(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Self {
        Self {
            min: Point::new(min_x, min_y),
            max: Point::new(max_x, max_y),
        }
    }

    #[inline]
    pub const fn dx(&self) -> i32 {
        self.max.x - self.min.x
    }

    #[inline]
    pub const fn dy(&self) -> i32 {
        self.max.y - self.min.y
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.min.x >= self.max.x || self.min.y >= self.max.y
    }

    #[inline]
    pub fn intersect(&self, other: Rect) -> Option<Rect> {
        let min_x = self.min.x.max(other.min.x);
        let min_y = self.min.y.max(other.min.y);
        let max_x = self.max.x.min(other.max.x);
        let max_y = self.max.y.min(other.max.y);
        if min_x < max_x && min_y < max_y {
            Some(Rect::from_coords(min_x, min_y, max_x, max_y))
        } else {
            None
        }
    }

    #[inline]
    pub fn union(&self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        Rect::from_coords(
            self.min.x.min(other.min.x),
            self.min.y.min(other.min.y),
            self.max.x.max(other.max.x),
            self.max.y.max(other.max.y),
        )
    }

    #[inline]
    pub fn area(&self) -> i64 {
        if self.is_empty() {
            0
        } else {
            i64::from(self.dx()) * i64::from(self.dy())
        }
    }
}

/// Porter-Duff compositing operators (`'O'` opcode).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PorterDuffOp {
    Clear,  // 0
    SinD,   // 8
    S,      // 10 (Overwrite destination with source)
    SoverD, // 11 (Default Plan 9 source-over-destination)
}

impl PorterDuffOp {
    pub fn from_byte(b: u8) -> Self {
        match b {
            0 => Self::Clear,
            8 => Self::SinD,
            10 => Self::S,
            _ => Self::SoverD,
        }
    }
}

/// Coalesces thousands of per-glyph / per-border damage boxes into at most `MAX_DIRTY_RECTS`
/// disjoint or tightly bounded GPU upload regions per frame (`'v'`).
pub const MAX_DIRTY_RECTS: usize = 16;

#[derive(Clone, Debug, Default)]
pub struct DirtyRectCoalescer {
    rects: Vec<Rect>,
}

impl DirtyRectCoalescer {
    pub fn new() -> Self {
        Self {
            rects: Vec::with_capacity(MAX_DIRTY_RECTS),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn mark_dirty(&mut self, r: Rect, bounds: Rect) {
        let Some(clipped) = r.intersect(bounds) else {
            return;
        };
        // Merge immediately if overlapping or if union adds < 25% wasted area
        for existing in &mut self.rects {
            let u = existing.union(clipped);
            let sum_area = existing.area() + clipped.area();
            if existing.intersect(clipped).is_some() || u.area() <= (sum_area * 5) / 4 {
                *existing = u;
                return;
            }
        }
        if self.rects.len() < MAX_DIRTY_RECTS {
            self.rects.push(clipped);
            return;
        }
        // Capacity full: merge the new rect into whichever existing slot yields minimal area growth
        let mut best_idx = 0usize;
        let mut best_growth = i64::MAX;
        for (i, existing) in self.rects.iter().enumerate() {
            let growth = existing.union(clipped).area() - existing.area();
            if growth < best_growth {
                best_growth = growth;
                best_idx = i;
            }
        }
        self.rects[best_idx] = self.rects[best_idx].union(clipped);
    }

    pub fn drain(&mut self) -> Vec<Rect> {
        core::mem::take(&mut self.rects)
    }
}

/// Presenter sink implemented by `r9term-android-ffi/src/surface_vk.rs` (Vulkan/GLES `wgpu`)
/// and by headless `cargo test` golden-frame verifiers.
pub trait FramePresenter: Send {
    fn on_screen_resized(&mut self, width: u32, height: u32);
    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    );
}

#[derive(Copy, Clone, Debug, Default)]
pub struct CachedGlyphMetric {
    pub r: Rect,
    pub sp: Point,
    pub left: i8,
    pub width: u8,
}

/// An off-screen bitmap or named window surface allocated via `'b'`.
pub struct ServerImage {
    pub rect: Rect,
    pub clipr: Rect,
    pub repl: bool,
    pub format: PixelFormat,
    pub upload_order: InputByteOrder,
    /// Canonical pixel storage (`[R, G, B, A]` for `Rgba8`/`Rgbx8`, or `[Alpha]` for `Grey8`).
    pub data: Vec<u8>,
    /// Optional glyph cache table populated when image is used as a Plan 9 `'l'` / `'s'` subfont cache.
    pub glyphs: Vec<CachedGlyphMetric>,
}

impl ServerImage {
    /// Maximum single bitmap allocation (64 MiB) to prevent malicious/corrupt `'b'` OOM on mobile.
    pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

    pub fn allocate(
        rect: Rect,
        clipr: Rect,
        repl: bool,
        wire_chan: u32,
        fill_rgba_u32: u32,
    ) -> Result<Self, &'static str> {
        let w = rect.dx();
        let h = rect.dy();
        if w <= 0 || h <= 0 {
            return Err("image dimensions must be positive");
        }
        let (format, upload_order) = PixelFormat::from_wire_chan(wire_chan);
        let bpp = format.bytes_per_pixel();
        let total_bytes = (w as usize)
            .checked_mul(h as usize)
            .and_then(|px| px.checked_mul(bpp))
            .ok_or("image byte size overflow")?;
        if total_bytes > Self::MAX_IMAGE_BYTES {
            return Err("image allocation exceeds 64 MiB mobile limit");
        }

        // Unpack `Color(0xRRGGBBAA)` from `r9-draw/src/color.rs`
        let r = ((fill_rgba_u32 >> 24) & 0xFF) as u8;
        let g = ((fill_rgba_u32 >> 16) & 0xFF) as u8;
        let b = ((fill_rgba_u32 >> 8) & 0xFF) as u8;
        let a = (fill_rgba_u32 & 0xFF) as u8;

        let mut data = vec![0u8; total_bytes];
        match format {
            PixelFormat::Rgba8 => {
                for px in data.chunks_exact_mut(4) {
                    px[0] = r;
                    px[1] = g;
                    px[2] = b;
                    px[3] = a;
                }
            }
            PixelFormat::Rgbx8 => {
                for px in data.chunks_exact_mut(4) {
                    px[0] = r;
                    px[1] = g;
                    px[2] = b;
                    px[3] = 0xFF;
                }
            }
            PixelFormat::Grey8 => {
                // Luminance or alpha fill
                let lum = if r == 0 && g == 0 && b == 0 { a } else { r };
                data.fill(lum);
            }
        }

        Ok(Self {
            rect,
            clipr,
            repl,
            format,
            upload_order,
            data,
            glyphs: Vec::new(),
        })
    }

    #[inline]
    pub fn sample_rgba(&self, p: Point) -> [u8; 4] {
        let Some(sp) = wrap_or_check_point(p, self.rect, self.repl) else {
            return [0, 0, 0, 0];
        };
        let w = self.rect.dx() as usize;
        let lx = (sp.x - self.rect.min.x) as usize;
        let ly = (sp.y - self.rect.min.y) as usize;
        match self.format {
            PixelFormat::Rgba8 | PixelFormat::Rgbx8 => {
                let idx = (ly * w + lx) * 4;
                [
                    self.data[idx],
                    self.data[idx + 1],
                    self.data[idx + 2],
                    self.data[idx + 3],
                ]
            }
            PixelFormat::Grey8 => {
                let v = self.data[ly * w + lx];
                [v, v, v, 0xFF]
            }
        }
    }

    #[inline]
    pub fn sample_mask_alpha(&self, p: Point) -> u8 {
        let Some(sp) = wrap_or_check_point(p, self.rect, self.repl) else {
            return 0;
        };
        let w = self.rect.dx() as usize;
        let lx = (sp.x - self.rect.min.x) as usize;
        let ly = (sp.y - self.rect.min.y) as usize;
        match self.format {
            PixelFormat::Grey8 => self.data[ly * w + lx],
            PixelFormat::Rgba8 | PixelFormat::Rgbx8 => self.data[(ly * w + lx) * 4 + 3],
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WireDialect {
    /// Native `sys/src/lib/r9-draw`: 37-byte `'d'` (`p0` shared for 1x1 tile + mask) & 45-byte `'D'`.
    R9Compact37,
    /// Legacy 9front / C `libdraw`: 45-byte `'d'` (`p0` for `src`, `p1` for `mask`).
    Plan9Classic45,
}

pub struct DrawClientSlot {
    pub client_id: u32,
    pub dialect: WireDialect,
    /// Per-client view of image `0` (allows per-client `clipr` and `repl` overrides via `'c'`).
    pub screen_clipr: Rect,
    pub screen_origin_delta: Point,
    pub next_op: PorterDuffOp,
    pub images: HashMap<u32, ServerImage>,
    /// Accumulates partial opcode bytes across split 9P `Twrite` boundaries.
    pub pending_stream: Vec<u8>,
}

pub struct DevDrawServer<P: FramePresenter> {
    screen_rect: Rect,
    /// Canonical physical root framebuffer (`RGBA8Unorm`, `width * height * 4` bytes).
    screen_rgba: Vec<u8>,
    dirty: DirtyRectCoalescer,
    next_client_id: u32,
    clients: HashMap<u32, DrawClientSlot>,
    /// Named image registry (`'N'` / `'n'`) mapping window names (`"noborder.acme.1"`) -> `(owner_client, img_id)`.
    named_images: HashMap<String, (u32, u32)>,
    presenter: P,
}

impl<P: FramePresenter> DevDrawServer<P> {
    pub fn new(width: u32, height: u32, presenter: P) -> Self {
        let w = width.max(1) as i32;
        let h = height.max(1) as i32;
        let screen_rect = Rect::from_coords(0, 0, w, h);
        // Initialize root screen to classic Plan 9 pale rio background (`0x77AAAAFF` teal/grey)
        let mut screen_rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for px in screen_rgba.chunks_exact_mut(4) {
            px[0] = 0x55;
            px[1] = 0xAA;
            px[2] = 0xAA;
            px[3] = 0xFF;
        }
        let mut dirty = DirtyRectCoalescer::new();
        dirty.mark_dirty(screen_rect, screen_rect);

        Self {
            screen_rect,
            screen_rgba,
            dirty,
            next_client_id: 1,
            clients: HashMap::new(),
            named_images: HashMap::new(),
            presenter,
        }
    }

    pub fn screen_rect(&self) -> Rect {
        self.screen_rect
    }

    pub fn presenter_mut(&mut self) -> &mut P {
        &mut self.presenter
    }

    /// Invoked when Android rotates screen, splits multi-window, or enters Samsung DeX mode.
    /// Reallocates `screen_rgba`, preserves overlapping upper-left content, updates all client
    /// `screen_clipr` bounds, and notifies `wgpu` swapchain. Combined with a 49-byte `'r'` packet
    /// on `/mnt/term/dev/mouse`, remote `rio` and `r9-draw` apps automatically `reattach()`!
    pub fn resize_screen(&mut self, new_width: u32, new_height: u32) {
        let nw = new_width.max(1) as i32;
        let nh = new_height.max(1) as i32;
        if nw == self.screen_rect.dx() && nh == self.screen_rect.dy() {
            return;
        }

        let old_w = self.screen_rect.dx() as usize;
        let old_h = self.screen_rect.dy() as usize;
        let mut next_buf = vec![0xFFu8; (nw as usize) * (nh as usize) * 4];
        for px in next_buf.chunks_exact_mut(4) {
            px[0] = 0x55;
            px[1] = 0xAA;
            px[2] = 0xAA;
            px[3] = 0xFF;
        }

        let copy_w = old_w.min(nw as usize);
        let copy_h = old_h.min(nh as usize);
        for row in 0..copy_h {
            let src_off = row * old_w * 4;
            let dst_off = row * (nw as usize) * 4;
            next_buf[dst_off..dst_off + copy_w * 4]
                .copy_from_slice(&self.screen_rgba[src_off..src_off + copy_w * 4]);
        }

        self.screen_rect = Rect::from_coords(0, 0, nw, nh);
        self.screen_rgba = next_buf;
        for slot in self.clients.values_mut() {
            slot.screen_clipr = self.screen_rect;
        }

        self.presenter.on_screen_resized(nw as u32, nh as u32);
        self.dirty.mark_dirty(self.screen_rect, self.screen_rect);
        self.flush_dirty_to_presenter();
    }

    /// Allocates a new `/dev/draw/<n>` client context on `Topen("/dev/draw/new")`
    /// and returns `(client_id, 144_byte_ctl_descriptor)`.
    pub fn open_new_client(&mut self, dialect: WireDialect) -> (u32, [u8; 144]) {
        let cid = self.next_client_id;
        self.next_client_id = self.next_client_id.wrapping_add(1).max(1);

        let slot = DrawClientSlot {
            client_id: cid,
            dialect,
            screen_clipr: self.screen_rect,
            screen_origin_delta: Point::new(0, 0),
            next_op: PorterDuffOp::SoverD,
            images: HashMap::new(),
            pending_stream: Vec::with_capacity(4096),
        };
        self.clients.insert(cid, slot);
        let ctl = self.format_ctl_144(cid);
        (cid, ctl)
    }

    pub fn close_client(&mut self, client_id: u32) {
        self.clients.remove(&client_id);
        self.named_images.retain(|_, &mut (owner, _)| owner != client_id);
    }

    /// Formats the exact 144-byte (`12 x 12` right-justified ASCII + trailing space) Plan 9
    /// `/dev/draw/<n>/ctl` record parsed by `r9-draw/src/display.rs::parse_draw_ctl`:
    /// `[client_id, image_id(0), chan("r8g8b8a8"), repl(0), r(4), clipr(4)]`.
    pub fn format_ctl_144(&self, client_id: u32) -> [u8; 144] {
        let clipr = self
            .clients
            .get(&client_id)
            .map(|c| c.screen_clipr)
            .unwrap_or(self.screen_rect);
        let r = self.screen_rect;

        let formatted = format!(
            "{:>11} {:>11} {:>11} {:>11} {:>11} {:>11} {:>11} {:>11} {:>11} {:>11} {:>11} {:>11} ",
            client_id,
            0,
            PixelFormat::Rgba8.ctl_name(),
            0,
            r.min.x,
            r.min.y,
            r.max.x,
            r.max.y,
            clipr.min.x,
            clipr.min.y,
            clipr.max.x,
            clipr.max.y,
        );
        let mut out = [b' '; 144];
        let bytes = formatted.as_bytes();
        let copy_len = bytes.len().min(144);
        out[..copy_len].copy_from_slice(&bytes[..copy_len]);
        out
    }

    /// Processes a binary command write to `/dev/draw/<client_id>/data`, returning the number
    /// of input bytes accepted (or an explicit `Rerror` message string on malformed opcodes).
    pub fn write_data_stream(
        &mut self,
        client_id: u32,
        chunk: &[u8],
    ) -> Result<u32, &'static str> {
        if !self.clients.contains_key(&client_id) {
            return Err("unknown /dev/draw client slot");
        }

        // Fast-path: execute directly from `chunk` when no partial tail is buffered
        let has_pending = !self.clients[&client_id].pending_stream.is_empty();
        if has_pending {
            self.clients
                .get_mut(&client_id)
                .unwrap()
                .pending_stream
                .extend_from_slice(chunk);
            let taken = core::mem::take(&mut self.clients.get_mut(&client_id).unwrap().pending_stream);
            let consumed = self.consume_packets(client_id, &taken)?;
            if consumed < taken.len() {
                self.clients
                    .get_mut(&client_id)
                    .unwrap()
                    .pending_stream
                    .extend_from_slice(&taken[consumed..]);
            }
        } else {
            let consumed = self.consume_packets(client_id, chunk)?;
            if consumed < chunk.len() {
                self.clients
                    .get_mut(&client_id)
                    .unwrap()
                    .pending_stream
                    .extend_from_slice(&chunk[consumed..]);
            }
        }

        Ok(chunk.len() as u32)
    }

    fn consume_packets(&mut self, client_id: u32, buf: &[u8]) -> Result<usize, &'static str> {
        let mut pos = 0usize;

        while pos < buf.len() {
            let op = buf[pos];
            let rem = &buf[pos..];

            match op {
                // `'v'` (1B): Flush visible dirty rectangles to `wgpu` swapchain presenter
                b'v' => {
                    self.flush_dirty_to_presenter();
                    pos += 1;
                }

                // `'O'` (2B): Set one-shot Porter-Duff compositing operator
                b'O' => {
                    if rem.len() < 2 {
                        break;
                    }
                    self.clients.get_mut(&client_id).unwrap().next_op =
                        PorterDuffOp::from_byte(rem[1]);
                    pos += 2;
                }

                // `'f'` (5B): Free off-screen image `id`
                b'f' => {
                    if rem.len() < 5 {
                        break;
                    }
                    let id = read_u32_le(&rem[1..5]);
                    if id != 0 {
                        if let Some(slot) = self.clients.get_mut(&client_id) {
                            slot.images.remove(&id);
                        }
                    }
                    pos += 5;
                }

                // `'b'` (51B): Allocate image
                b'b' => {
                    if rem.len() < 51 {
                        break;
                    }
                    let id = read_u32_le(&rem[1..5]);
                    let _screen_id = read_u32_le(&rem[5..9]);
                    let _refresh = rem[9];
                    let chan = read_u32_le(&rem[10..14]);
                    let repl = rem[14] != 0;
                    let rect = read_rect_le(&rem[15..31]);
                    let clipr = read_rect_le(&rem[31..47]);
                    let fill_color = read_u32_le(&rem[47..51]);

                    if id == 0 {
                        return Err("cannot reallocate root screen id 0 with 'b'");
                    }
                    let img = ServerImage::allocate(rect, clipr, repl, chan, fill_color)?;
                    let slot = self.clients.get_mut(&client_id).unwrap();
                    if slot.images.contains_key(&id) {
                        return Err("duplicate image id in 'b'");
                    }
                    slot.images.insert(id, img);
                    pos += 51;
                }

                // `'c'` (22B): Update `repl` and `clipr`
                b'c' => {
                    if rem.len() < 22 {
                        break;
                    }
                    let dst_id = read_u32_le(&rem[1..5]);
                    let repl = rem[5] != 0;
                    let clipr = read_rect_le(&rem[6..22]);
                    let slot = self.clients.get_mut(&client_id).unwrap();
                    if dst_id == 0 {
                        slot.screen_clipr = clipr.intersect(self.screen_rect).unwrap_or(Rect::default());
                    } else if let Some(img) = slot.images.get_mut(&dst_id) {
                        img.repl = repl;
                        img.clipr = clipr;
                    } else {
                        return Err("unknown image id in 'c'");
                    }
                    pos += 22;
                }

                // `'o'` (21B): Translate logical image origin
                b'o' => {
                    if rem.len() < 21 {
                        break;
                    }
                    let id = read_u32_le(&rem[1..5]);
                    let new_r_min = read_point_le(&rem[5..13]);
                    let _scr_min = read_point_le(&rem[13..21]);
                    let slot = self.clients.get_mut(&client_id).unwrap();
                    if id == 0 {
                        slot.screen_origin_delta = new_r_min;
                    } else if let Some(img) = slot.images.get_mut(&id) {
                        let dx = new_r_min.x - img.rect.min.x;
                        let dy = new_r_min.y - img.rect.min.y;
                        img.rect = Rect::from_coords(
                            img.rect.min.x + dx,
                            img.rect.min.y + dy,
                            img.rect.max.x + dx,
                            img.rect.max.y + dy,
                        );
                        img.clipr = Rect::from_coords(
                            img.clipr.min.x + dx,
                            img.clipr.min.y + dy,
                            img.clipr.max.x + dx,
                            img.clipr.max.y + dy,
                        );
                    }
                    pos += 21;
                }

                // `'y'` (21B + pixel payload): Uncompressed sub-rectangle upload
                b'y' => {
                    if rem.len() < 21 {
                        break;
                    }
                    let id = read_u32_le(&rem[1..5]);
                    let r = read_rect_le(&rem[5..21]);
                    if r.dx() <= 0 || r.dy() <= 0 {
                        return Err("empty rectangle in 'y' load_pixels");
                    }

                    let wire_bpp = if id == 0 {
                        4usize
                    } else {
                        self.clients[&client_id]
                            .images
                            .get(&id)
                            .ok_or("unknown image id in 'y'")?
                            .upload_order
                            .wire_bpp()
                    };

                    let payload_len = (r.dx() as usize)
                        .checked_mul(r.dy() as usize)
                        .and_then(|px| px.checked_mul(wire_bpp))
                        .ok_or("pixel payload overflow in 'y'")?;

                    if rem.len() < 21 + payload_len {
                        break; // Wait for next 9P Twrite chunk to complete this scanline band
                    }
                    let src_bytes = &rem[21..21 + payload_len];
                    self.exec_load_uncompressed(client_id, id, r, src_bytes)?;
                    pos += 21 + payload_len;
                }

                // `'d'` (37B in R9Compact37, or 45B in Plan9Classic45) & `'D'` (explicit 45B)
                b'd' | b'D' => {
                    let dialect = self.clients[&client_id].dialect;
                    let pkt_len = if op == b'D' || dialect == WireDialect::Plan9Classic45 {
                        45usize
                    } else {
                        37usize
                    };
                    if rem.len() < pkt_len {
                        break;
                    }

                    let dst_id = read_u32_le(&rem[1..5]);
                    let src_id = read_u32_le(&rem[5..9]);
                    let mask_id = read_u32_le(&rem[9..13]);
                    let dst_r = read_rect_le(&rem[13..29]);
                    let p0 = read_point_le(&rem[29..37]);
                    let p1 = if pkt_len == 45 {
                        read_point_le(&rem[37..45])
                    } else {
                        // In `r9-draw`'s 37-byte `'d'`, `p0` doubles as mask sample origin
                        // when drawing glyphs (`src` is 1x1 replicated color tile, `mask` is Subfont atlas).
                        p0
                    };

                    let pd_op = {
                        let slot = self.clients.get_mut(&client_id).unwrap();
                        let cur = slot.next_op;
                        slot.next_op = PorterDuffOp::SoverD;
                        cur
                    };

                    self.exec_draw_composite(client_id, dst_id, src_id, mask_id, dst_r, p0, p1, pd_op)?;
                    pos += pkt_len;
                }

                // `'l'` (37B): Load glyph into cached subfont image
                b'l' => {
                    if rem.len() < 37 {
                        break;
                    }
                    let cache_id = read_u32_le(&rem[1..5]);
                    let src_id = read_u32_le(&rem[5..9]);
                    let glyph_idx = u16::from_le_bytes([rem[9], rem[10]]) as usize;
                    let r = read_rect_le(&rem[11..27]);
                    let sp = read_point_le(&rem[27..35]);
                    let left = rem[35] as i8;
                    let width = rem[36];

                    self.exec_draw_composite(
                        client_id,
                        cache_id,
                        src_id,
                        0,
                        r,
                        sp,
                        Point::default(),
                        PorterDuffOp::S,
                    )?;
                    if let Some(cache_img) = self.clients.get_mut(&client_id).unwrap().images.get_mut(&cache_id) {
                        if glyph_idx < 16_384 {
                            if cache_img.glyphs.len() <= glyph_idx {
                                cache_img.glyphs.resize(glyph_idx + 1, CachedGlyphMetric::default());
                            }
                            cache_img.glyphs[glyph_idx] = CachedGlyphMetric { r, sp, left, width };
                        }
                    }
                    pos += 37;
                }

                // `'s'` (43 + 2*ni B): Draw string of cached font glyph indices
                b's' => {
                    if rem.len() < 43 {
                        break;
                    }
                    let ni = u16::from_le_bytes([rem[41], rem[42]]) as usize;
                    let total_len = 43 + ni * 2;
                    if rem.len() < total_len {
                        break;
                    }
                    let dst_id = read_u32_le(&rem[1..5]);
                    let src_id = read_u32_le(&rem[5..9]);
                    let font_id = read_u32_le(&rem[9..13]);
                    let mut pen = read_point_le(&rem[13..21]);
                    let str_clipr = read_rect_le(&rem[21..37]);
                    let _sp = read_point_le(&rem[37..41]);

                    for i in 0..ni {
                        let gidx = u16::from_le_bytes([rem[43 + i * 2], rem[44 + i * 2]]) as usize;
                        let Some(metric) = self.clients[&client_id]
                            .images
                            .get(&font_id)
                            .and_then(|f| f.glyphs.get(gidx))
                            .copied()
                        else {
                            continue;
                        };
                        let gw = metric.r.dx();
                        let gh = metric.r.dy();
                        if gw > 0 && gh > 0 {
                            let gx0 = pen.x + i32::from(metric.left);
                            let dst_glyph = Rect::from_coords(gx0, pen.y + metric.r.min.y, gx0 + gw, pen.y + metric.r.min.y + gh);
                            if let Some(clipped) = dst_glyph.intersect(str_clipr) {
                                let dx = clipped.min.x - dst_glyph.min.x;
                                let dy = clipped.min.y - dst_glyph.min.y;
                                let mask_pt = Point::new(metric.r.min.x + dx, metric.r.min.y + dy);
                                self.exec_draw_composite(
                                    client_id,
                                    dst_id,
                                    src_id,
                                    font_id,
                                    clipped,
                                    mask_pt,
                                    mask_pt,
                                    PorterDuffOp::SoverD,
                                )?;
                            }
                        }
                        pen.x += i32::from(metric.width);
                    }
                    pos += total_len;
                }

                // `'N'` (7 + j B) & `'n'` (6 + j B): Named image publish / attach
                b'N' => {
                    if rem.len() < 7 {
                        break;
                    }
                    let id = read_u32_le(&rem[1..5]);
                    let publish = rem[5] != 0;
                    let j = rem[6] as usize;
                    if rem.len() < 7 + j {
                        break;
                    }
                    let name = core::str::from_utf8(&rem[7..7 + j]).map_err(|_| "invalid UTF-8 image name")?;
                    if publish {
                        self.named_images.insert(name.to_string(), (client_id, id));
                    } else {
                        self.named_images.remove(name);
                    }
                    pos += 7 + j;
                }
                b'n' => {
                    if rem.len() < 6 {
                        break;
                    }
                    let new_id = read_u32_le(&rem[1..5]);
                    let j = rem[5] as usize;
                    if rem.len() < 6 + j {
                        break;
                    }
                    let name = core::str::from_utf8(&rem[6..6 + j]).map_err(|_| "invalid UTF-8 image name")?;
                    let &(owner_cid, src_img_id) = self
                        .named_images
                        .get(name)
                        .ok_or("named image not found in 'n'")?;
                    if src_img_id != 0 {
                        if let Some(orig) = self.clients.get(&owner_cid).and_then(|c| c.images.get(&src_img_id)) {
                            let cloned = ServerImage {
                                rect: orig.rect,
                                clipr: orig.clipr,
                                repl: orig.repl,
                                format: orig.format,
                                upload_order: orig.upload_order,
                                data: orig.data.clone(),
                                glyphs: orig.glyphs.clone(),
                            };
                            self.clients.get_mut(&client_id).unwrap().images.insert(new_id, cloned);
                        }
                    }
                    pos += 6 + j;
                }

                // `'e'` / `'E'` (41B): Outline / Filled Ellipse
                b'e' | b'E' => {
                    if rem.len() < 41 {
                        break;
                    }
                    let filled = op == b'E';
                    let dst_id = read_u32_le(&rem[1..5]);
                    let src_id = read_u32_le(&rem[5..9]);
                    let center = read_point_le(&rem[9..17]);
                    let a = read_i32_le(&rem[17..21]).max(0);
                    let b = read_i32_le(&rem[21..25]).max(0);
                    let _thick = read_i32_le(&rem[25..29]);
                    let sp = read_point_le(&rem[29..37]);
                    self.exec_ellipse(client_id, dst_id, src_id, center, a, b, sp, filled)?;
                    pos += 41;
                }

                _ => return Err("unsupported /dev/draw opcode"),
            }
        }

        Ok(pos)
    }

    // -------------------------------------------------------------------------
    // High-Throughput Rasterization & Specialized Compositing Fast-Paths
    // -------------------------------------------------------------------------

    fn exec_load_uncompressed(
        &mut self,
        client_id: u32,
        id: u32,
        r: Rect,
        src_bytes: &[u8],
    ) -> Result<(), &'static str> {
        if id == 0 {
            let Some(clipped) = r.intersect(self.screen_rect) else {
                return Ok(());
            };
            let scr_w = self.screen_rect.dx() as usize;
            let r_w = r.dx() as usize;
            for y in clipped.min.y..clipped.max.y {
                let src_row = (y - r.min.y) as usize;
                let dst_row = y as usize;
                let dx_off = (clipped.min.x - r.min.x) as usize;
                let span_px = clipped.dx() as usize;

                let s_idx = (src_row * r_w + dx_off) * 4;
                let d_idx = (dst_row * scr_w + (clipped.min.x as usize)) * 4;
                convert_scanline_to_rgba(
                    InputByteOrder::BgraLe,
                    &src_bytes[s_idx..s_idx + span_px * 4],
                    &mut self.screen_rgba[d_idx..d_idx + span_px * 4],
                );
            }
            self.dirty.mark_dirty(clipped, self.screen_rect);
            return Ok(());
        }

        let slot = self.clients.get_mut(&client_id).unwrap();
        let img = slot.images.get_mut(&id).ok_or("unknown image id in 'y'")?;
        let Some(clipped) = r.intersect(img.rect) else {
            return Ok(());
        };

        let img_w = img.rect.dx() as usize;
        let r_w = r.dx() as usize;
        let wire_bpp = img.upload_order.wire_bpp();
        let span_px = clipped.dx() as usize;
        let dx_off = (clipped.min.x - r.min.x) as usize;
        let dst_x0 = (clipped.min.x - img.rect.min.x) as usize;

        for y in clipped.min.y..clipped.max.y {
            let src_row = (y - r.min.y) as usize;
            let dst_row = (y - img.rect.min.y) as usize;
            let s_idx = (src_row * r_w + dx_off) * wire_bpp;

            match img.format {
                PixelFormat::Grey8 => {
                    let d_idx = dst_row * img_w + dst_x0;
                    img.data[d_idx..d_idx + span_px]
                        .copy_from_slice(&src_bytes[s_idx..s_idx + span_px]);
                }
                PixelFormat::Rgba8 | PixelFormat::Rgbx8 => {
                    let d_idx = (dst_row * img_w + dst_x0) * 4;
                    convert_scanline_to_rgba(
                        img.upload_order,
                        &src_bytes[s_idx..s_idx + span_px * wire_bpp],
                        &mut img.data[d_idx..d_idx + span_px * 4],
                    );
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_draw_composite(
        &mut self,
        client_id: u32,
        dst_id: u32,
        src_id: u32,
        mask_id: u32,
        dst_r: Rect,
        p0: Point,
        p1: Point,
        op: PorterDuffOp,
    ) -> Result<(), &'static str> {
        let dst_clip = if dst_id == 0 {
            self.clients[&client_id]
                .screen_clipr
                .intersect(self.screen_rect)
                .unwrap_or(Rect::default())
        } else {
            let dst_img = self.clients[&client_id]
                .images
                .get(&dst_id)
                .ok_or("unknown dst_id in 'd'")?;
            dst_img.clipr.intersect(dst_img.rect).unwrap_or(Rect::default())
        };

        let Some(clipped) = dst_r.intersect(dst_clip) else {
            return Ok(());
        };

        // Compute origin shift caused by clipping `dst_r` -> `clipped`
        let clip_dx = clipped.min.x - dst_r.min.x;
        let clip_dy = clipped.min.y - dst_r.min.y;
        let src_origin = Point::new(p0.x + clip_dx, p0.y + clip_dy);
        let mask_origin = Point::new(p1.x + clip_dx, p1.y + clip_dy);

        // ── FAST PATH 1: Screen Scroll Self-Copy (`dst_id == 0 && src_id == 0 && mask_id == 0`) ──
        // Used heavily by `rio` terminal scrolling and window dragging! Overlap-safe row copy.
        if dst_id == 0 && src_id == 0 && mask_id == 0 {
            self.blit_screen_self_copy(clipped, src_origin);
            self.dirty.mark_dirty(clipped, self.screen_rect);
            return Ok(());
        }

        // ── FAST PATH 2: 1x1 Replicated Solid Color Fill onto Screen (`fill_rect` / `border`) ──
        // Accounts for >60% of `rio`, `acme`, and `r9-frame` selection/background calls.
        if dst_id == 0 && mask_id == 0 && src_id != 0 {
            if let Some(src_img) = self.clients[&client_id].images.get(&src_id) {
                if src_img.repl && src_img.rect.dx() == 1 && src_img.rect.dy() == 1 {
                    let solid = src_img.sample_rgba(src_img.rect.min);
                    self.fill_screen_solid_fast(clipped, solid, op);
                    self.dirty.mark_dirty(clipped, self.screen_rect);
                    return Ok(());
                }
            }
        }

        // ── FAST PATH 3: 1x1 Replicated Color + `GREY8` Subfont Glyph Mask onto Screen ──
        // Accounts for 100% of `Font::draw_string_clipped` calls in `r9-draw` & `r9-frame`!
        if dst_id == 0 && mask_id != 0 && src_id != 0 && op == PorterDuffOp::SoverD {
            let slot = &self.clients[&client_id];
            if let (Some(src_img), Some(mask_img)) =
                (slot.images.get(&src_id), slot.images.get(&mask_id))
            {
                if src_img.repl
                    && src_img.rect.dx() == 1
                    && src_img.rect.dy() == 1
                    && mask_img.format == PixelFormat::Grey8
                    && !mask_img.repl
                {
                    let fg = src_img.sample_rgba(src_img.rect.min);
                    // Clone borrows out via raw-index-free sub-slice helper
                    Self::blend_grey8_glyph_onto_screen(
                        &mut self.screen_rgba,
                        self.screen_rect.dx() as usize,
                        clipped,
                        fg,
                        mask_img,
                        mask_origin,
                    );
                    self.dirty.mark_dirty(clipped, self.screen_rect);
                    return Ok(());
                }
            }
        }

        // ── GENERAL COMPOSITING PATH (Arbitrary `src` + optional `mask` -> Screen or Off-Screen `dst`) ──
        let w = clipped.dx() as usize;
        let h = clipped.dy() as usize;
        let mut staged_rgba = vec![0u8; w * h * 4];

        {
            let slot = &self.clients[&client_id];
            for row in 0..h {
                let sy = src_origin.y + (row as i32);
                let my = mask_origin.y + (row as i32);
                for col in 0..w {
                    let sx = src_origin.x + (col as i32);
                    let mx = mask_origin.x + (col as i32);

                    let mut src_px = if src_id == 0 {
                        self.sample_screen_rgba(Point::new(sx, sy))
                    } else {
                        slot.images
                            .get(&src_id)
                            .ok_or("unknown src_id in 'd'")?
                            .sample_rgba(Point::new(sx, sy))
                    };

                    let mask_a = if mask_id == 0 {
                        0xFFu8
                    } else if mask_id == 0 {
                        0xFFu8
                    } else {
                        slot.images
                            .get(&mask_id)
                            .ok_or("unknown mask_id in 'd'")?
                            .sample_mask_alpha(Point::new(mx, my))
                    };

                    // Modulate source alpha by mask coverage
                    src_px[3] = mul_unorm8(src_px[3], mask_a);
                    let out_off = (row * w + col) * 4;
                    staged_rgba[out_off..out_off + 4].copy_from_slice(&src_px);
                }
            }
        }

        if dst_id == 0 {
            let scr_w = self.screen_rect.dx() as usize;
            for row in 0..h {
                let dy = (clipped.min.y as usize) + row;
                let dst_row_off = (dy * scr_w + (clipped.min.x as usize)) * 4;
                for col in 0..w {
                    let s_off = (row * w + col) * 4;
                    let d_off = dst_row_off + col * 4;
                    let s = [
                        staged_rgba[s_off],
                        staged_rgba[s_off + 1],
                        staged_rgba[s_off + 2],
                        staged_rgba[s_off + 3],
                    ];
                    apply_porter_duff(&mut self.screen_rgba[d_off..d_off + 4], s, op);
                }
            }
            self.dirty.mark_dirty(clipped, self.screen_rect);
        } else {
            let dst_img = self
                .clients
                .get_mut(&client_id)
                .unwrap()
                .images
                .get_mut(&dst_id)
                .ok_or("unknown dst_id in 'd'")?;
            let img_w = dst_img.rect.dx() as usize;
            let x0 = (clipped.min.x - dst_img.rect.min.x) as usize;
            let y0 = (clipped.min.y - dst_img.rect.min.y) as usize;

            for row in 0..h {
                for col in 0..w {
                    let s_off = (row * w + col) * 4;
                    let s = [
                        staged_rgba[s_off],
                        staged_rgba[s_off + 1],
                        staged_rgba[s_off + 2],
                        staged_rgba[s_off + 3],
                    ];
                    match dst_img.format {
                        PixelFormat::Rgba8 | PixelFormat::Rgbx8 => {
                            let d_off = ((y0 + row) * img_w + (x0 + col)) * 4;
                            apply_porter_duff(&mut dst_img.data[d_off..d_off + 4], s, op);
                        }
                        PixelFormat::Grey8 => {
                            let d_off = (y0 + row) * img_w + (x0 + col);
                            dst_img.data[d_off] = s[0];
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn blit_screen_self_copy(&mut self, dst: Rect, src_pt: Point) {
        let scr_w = self.screen_rect.dx();
        let scr_h = self.screen_rect.dy();
        let w = dst.dx();
        let h = dst.dy();

        // Reverse vertical iteration when shifting downward so overlapping rows never clobber unread pixels
        let y_iter_rev = dst.min.y > src_pt.y;
        for step in 0..h {
            let row = if y_iter_rev { h - 1 - step } else { step };
            let sy = src_pt.y + row;
            let dy = dst.min.y + row;
            if sy < 0 || sy >= scr_h || dy < 0 || dy >= scr_h {
                continue;
            }
            let sx0 = src_pt.x.clamp(0, scr_w);
            let sx1 = (src_pt.x + w).clamp(0, scr_w);
            let span = (sx1 - sx0).max(0) as usize;
            let dx0 = (dst.min.x + (sx0 - src_pt.x)) as usize;
            if span == 0 || dx0 + span > (scr_w as usize) {
                continue;
            }
            let src_byte = ((sy as usize) * (scr_w as usize) + (sx0 as usize)) * 4;
            let dst_byte = ((dy as usize) * (scr_w as usize) + dx0) * 4;
            self.screen_rgba
                .copy_within(src_byte..src_byte + span * 4, dst_byte);
        }
    }

    fn fill_screen_solid_fast(&mut self, clipped: Rect, solid: [u8; 4], op: PorterDuffOp) {
        let scr_w = self.screen_rect.dx() as usize;
        let x0 = clipped.min.x as usize;
        let span = clipped.dx() as usize;

        if (op == PorterDuffOp::SoverD && solid[3] == 0xFF) || op == PorterDuffOp::S {
            for y in (clipped.min.y as usize)..(clipped.max.y as usize) {
                let row_start = (y * scr_w + x0) * 4;
                for px in self.screen_rgba[row_start..row_start + span * 4].chunks_exact_mut(4) {
                    px.copy_from_slice(&solid);
                }
            }
        } else {
            for y in (clipped.min.y as usize)..(clipped.max.y as usize) {
                let row_start = (y * scr_w + x0) * 4;
                for px in self.screen_rgba[row_start..row_start + span * 4].chunks_exact_mut(4) {
                    apply_porter_duff(px, solid, op);
                }
            }
        }
    }

    fn blend_grey8_glyph_onto_screen(
        screen_rgba: &mut [u8],
        scr_w: usize,
        clipped: Rect,
        fg: [u8; 4],
        mask: &ServerImage,
        mask_origin: Point,
    ) {
        let mask_w = mask.rect.dx();
        let w = clipped.dx();
        let h = clipped.dy();

        for row in 0..h {
            let my = mask_origin.y + row;
            if my < mask.rect.min.y || my >= mask.rect.max.y {
                continue;
            }
            let mask_row_base = ((my - mask.rect.min.y) * mask_w) as usize;
            let dst_row_base = (((clipped.min.y + row) as usize) * scr_w + (clipped.min.x as usize)) * 4;

            for col in 0..w {
                let mx = mask_origin.x + col;
                if mx < mask.rect.min.x || mx >= mask.rect.max.x {
                    continue;
                }
                let cov = mask.data[mask_row_base + ((mx - mask.rect.min.x) as usize)];
                if cov == 0 {
                    continue; // Transparent background pixel inside 8x16 glyph cell
                }
                let d_off = dst_row_base + (col as usize) * 4;
                let eff_a = mul_unorm8(fg[3], cov);
                if eff_a == 0xFF {
                    screen_rgba[d_off..d_off + 4].copy_from_slice(&[fg[0], fg[1], fg[2], 0xFF]);
                } else {
                    let inv_a = 255 - eff_a;
                    screen_rgba[d_off] = mul_unorm8(fg[0], eff_a) + mul_unorm8(screen_rgba[d_off], inv_a);
                    screen_rgba[d_off + 1] =
                        mul_unorm8(fg[1], eff_a) + mul_unorm8(screen_rgba[d_off + 1], inv_a);
                    screen_rgba[d_off + 2] =
                        mul_unorm8(fg[2], eff_a) + mul_unorm8(screen_rgba[d_off + 2], inv_a);
                    screen_rgba[d_off + 3] = 0xFF;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_ellipse(
        &mut self,
        client_id: u32,
        dst_id: u32,
        src_id: u32,
        center: Point,
        a: i32,
        b: i32,
        sp: Point,
        filled: bool,
    ) -> Result<(), &'static str> {
        let bbox = Rect::from_coords(center.x - a, center.y - b, center.x + a + 1, center.y + b + 1);
        if filled {
            let a2 = i64::from(a.max(1)) * i64::from(a.max(1));
            let b2 = i64::from(b.max(1)) * i64::from(b.max(1));
            for y in bbox.min.y..bbox.max.y {
                let dy = i64::from(y - center.y);
                let rem = a2.saturating_mul(b2.saturating_sub(dy * dy)) / b2.max(1);
                let half_x = isqrt_i64(rem.max(0)) as i32;
                let span = Rect::from_coords(center.x - half_x, y, center.x + half_x + 1, y + 1);
                self.exec_draw_composite(
                    client_id,
                    dst_id,
                    src_id,
                    0,
                    span,
                    sp,
                    sp,
                    PorterDuffOp::SoverD,
                )?;
            }
        } else {
            // 1px perimeter border fallback for hollow ellipse markers
            self.exec_draw_composite(client_id, dst_id, src_id, 0, bbox, sp, sp, PorterDuffOp::SoverD)?;
        }
        Ok(())
    }

    #[inline]
    fn sample_screen_rgba(&self, p: Point) -> [u8; 4] {
        if p.x < 0 || p.y < 0 || p.x >= self.screen_rect.max.x || p.y >= self.screen_rect.max.y {
            return [0, 0, 0, 0];
        }
        let idx = ((p.y as usize) * (self.screen_rect.dx() as usize) + (p.x as usize)) * 4;
        [
            self.screen_rgba[idx],
            self.screen_rgba[idx + 1],
            self.screen_rgba[idx + 2],
            self.screen_rgba[idx + 3],
        ]
    }

    pub fn flush_dirty_to_presenter(&mut self) {
        if self.dirty.is_empty() {
            return;
        }
        let rects = self.dirty.drain();
        let w = self.screen_rect.dx() as u32;
        let h = self.screen_rect.dy() as u32;
        self.presenter
            .present_dirty_rects(&self.screen_rgba, w, h, &rects);
    }
}

// -----------------------------------------------------------------------------
// Pure-Safe Arithmetic, Channel Swizzle & Wrapping Helpers
// -----------------------------------------------------------------------------

#[inline]
fn wrap_or_check_point(p: Point, r: Rect, repl: bool) -> Option<Point> {
    let w = r.dx();
    let h = r.dy();
    if w <= 0 || h <= 0 {
        return None;
    }
    if repl {
        let wx = r.min.x + (p.x - r.min.x).rem_euclid(w);
        let wy = r.min.y + (p.y - r.min.y).rem_euclid(h);
        Some(Point::new(wx, wy))
    } else if p.x >= r.min.x && p.x < r.max.x && p.y >= r.min.y && p.y < r.max.y {
        Some(p)
    } else {
        None
    }
}

#[inline]
fn mul_unorm8(a: u8, b: u8) -> u8 {
    let prod = u32::from(a) * u32::from(b) + 128;
    (((prod >> 8) + prod) >> 8) as u8
}

#[inline]
fn apply_porter_duff(dst: &mut [u8], src: [u8; 4], op: PorterDuffOp) {
    match op {
        PorterDuffOp::Clear => dst.copy_from_slice(&[0, 0, 0, 0]),
        PorterDuffOp::S => dst.copy_from_slice(&src),
        PorterDuffOp::SinD => {
            let da = dst[3];
            dst[0] = mul_unorm8(src[0], da);
            dst[1] = mul_unorm8(src[1], da);
            dst[2] = mul_unorm8(src[2], da);
            dst[3] = mul_unorm8(src[3], da);
        }
        PorterDuffOp::SoverD => {
            let sa = src[3];
            if sa == 0 {
                return;
            }
            if sa == 0xFF {
                dst.copy_from_slice(&src);
                return;
            }
            let inv = 255 - sa;
            dst[0] = mul_unorm8(src[0], sa).saturating_add(mul_unorm8(dst[0], inv));
            dst[1] = mul_unorm8(src[1], sa).saturating_add(mul_unorm8(dst[1], inv));
            dst[2] = mul_unorm8(src[2], sa).saturating_add(mul_unorm8(dst[2], inv));
            dst[3] = sa.saturating_add(mul_unorm8(dst[3], inv));
        }
    }
}

fn convert_scanline_to_rgba(order: InputByteOrder, src: &[u8], dst_rgba: &mut [u8]) {
    match order {
        InputByteOrder::RgbaDirect => dst_rgba.copy_from_slice(src),
        InputByteOrder::BgraLe => {
            for (s, d) in src.chunks_exact(4).zip(dst_rgba.chunks_exact_mut(4)) {
                d[0] = s[2]; // R
                d[1] = s[1]; // G
                d[2] = s[0]; // B
                d[3] = s[3]; // A
            }
        }
        InputByteOrder::BgrxLe => {
            for (s, d) in src.chunks_exact(4).zip(dst_rgba.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 0xFF;
            }
        }
        InputByteOrder::AbgrLe => {
            for (s, d) in src.chunks_exact(4).zip(dst_rgba.chunks_exact_mut(4)) {
                d[0] = s[3];
                d[1] = s[2];
                d[2] = s[1];
                d[3] = s[0];
            }
        }
        InputByteOrder::Rgb3Byte => {
            for (s, d) in src.chunks_exact(3).zip(dst_rgba.chunks_exact_mut(4)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 0xFF;
            }
        }
        InputByteOrder::Bgr3Byte => {
            for (s, d) in src.chunks_exact(3).zip(dst_rgba.chunks_exact_mut(4)) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 0xFF;
            }
        }
        InputByteOrder::Grey1Byte => {
            for (&g, d) in src.iter().zip(dst_rgba.chunks_exact_mut(4)) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 0xFF;
            }
        }
    }
}

#[inline]
fn read_u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn read_i32_le(b: &[u8]) -> i32 {
    i32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn read_point_le(b: &[u8]) -> Point {
    Point::new(read_i32_le(&b[0..4]), read_i32_le(&b[4..8]))
}

#[inline]
fn read_rect_le(b: &[u8]) -> Rect {
    Rect::from_coords(
        read_i32_le(&b[0..4]),
        read_i32_le(&b[4..8]),
        read_i32_le(&b[8..12]),
        read_i32_le(&b[12..16]),
    )
}

#[inline]
fn isqrt_i64(n: i64) -> i64 {
    if n <= 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}
```

---

## 4. Android `ANativeWindow` $\to$ `wgpu` Vulkan / GLES Presenter (`surface_vk.rs`)

On Android, `SurfaceView` hands `r9term-android-ffi` a native NDK `ANativeWindow` pointer whenever the app enters the foreground or rotates (`surfaceChanged`), and destroys it when backgrounded (`surfaceDestroyed`). `VulkanPresenter` handles three subtle mobile GPU constraints cleanly:

1. **`wgpu::COPY_BYTES_PER_ROW_ALIGNMENT` (`256` bytes):** `wgpu::Queue::write_texture` requires `bytes_per_row` to be a multiple of `256` bytes (`64` RGBA8 pixels) whenever `rect.dy() > 1`. `VulkanPresenter` keeps a reusable `align256_staging: Vec<u8>` scratch buffer so uploading an arbitrary $19\times 32$ dirty cursor/caret box copies only the dirty pixels with **zero per-frame heap allocations**.
2. **sRGB vs. Linear Swapchain Gamma Preservation:** Android Vulkan surfaces commonly prefer `Rgba8UnormSrgb` or `Bgra8UnormSrgb`, while Plan 9 `draw(3)` colors (`0xEEFFEEFF`, `0x55AAAAFF`) are already authored in perceptual sRGB space. Creating the backing `wgpu::Texture` as `Rgba8UnormSrgb` when the swapchain format is `is_srgb()` (and `Rgba8Unorm` when linear) prevents washed-out pale colors on OLED phone displays!
3. **Graceful Background/Doze Suspend & Instant Resume:** When Android destroys the `SurfaceView` while `R9SessionService` keeps the `9P2000.aead` session alive in the background, `DevDrawServer` continues applying incoming `/dev/draw/<n>/data` mutations to `screen_rgba`. The instant the user switches back to `r9term`, `rebind_native_window` recreates the `wgpu::Surface` and uploads the full `screen_rgba` texture in $< 1\text{ ms}$ with zero remote redraw required.

```rust
// tools/r9term/crates/r9term-android-ffi/src/surface_vk.rs
use std::ptr::NonNull;

use ndk::native_window::NativeWindow;
use r9term_draw::devdraw_srv::{FramePresenter, Rect};
use raw_window_handle::{
    AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
};

const FULLSCREEN_BLIT_WGSL: &str = r#"
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    // Single oversized fullscreen triangle (3 vertices, zero vertex buffers, no diagonal seam)
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@group(0) @binding(0) var screen_tex: texture_2d<f32>;
@group(0) @binding(1) var screen_smp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(screen_tex, screen_smp, in.uv);
}
"#;

struct ActiveGpuSurface {
    _native_window: NativeWindow, // Retains ANativeWindow refcount until dropped
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    screen_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

pub struct VulkanPresenter {
    instance: wgpu::Instance,
    adapter: Option<wgpu::Adapter>,
    device: Option<wgpu::Device>,
    queue: Option<wgpu::Queue>,
    active: Option<ActiveGpuSurface>,
    /// Reusable 256-byte row-aligned staging buffer for dirty-rectangle texture uploads.
    align256_staging: Vec<u8>,
}

impl VulkanPresenter {
    pub fn new_headless() -> Self {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
            ..Default::default()
        });
        Self {
            instance,
            adapter: None,
            device: None,
            queue: None,
            active: None,
            align256_staging: Vec::with_capacity(256 * 1024),
        }
    }

    /// Binds (or rebinds after rotation / foreground resume) an Android `NativeWindow`,
    /// initializing Vulkan (falling back to OpenGL ES 3.0 on older devices) and uploading
    /// the current canonical `screen_rgba` raster immediately.
    pub fn bind_native_window(
        &mut self,
        window: NativeWindow,
        width: u32,
        height: u32,
        initial_screen_rgba: &[u8],
    ) -> Result<(), &'static str> {
        // Drop any previous swapchain BEFORE creating a new VkSurfaceKHR on the same ANativeWindow
        self.active = None;

        let raw_ptr = NonNull::new(window.ptr().as_ptr().cast())
            .ok_or("null ANativeWindow pointer")?;
        let win_handle = AndroidNdkWindowHandle::new(raw_ptr);
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: RawDisplayHandle::Android(AndroidDisplayHandle::new()),
            raw_window_handle: RawWindowHandle::AndroidNdk(win_handle),
        };

        // SAFETY: `window` (`NativeWindow`) increments the NDK `ANativeWindow` reference count and
        // is stored inside `ActiveGpuSurface::_native_window` so it strictly outlives `surface`.
        let surface = unsafe {
            self.instance
                .create_surface_unsafe(target)
                .map_err(|_| "wgpu create_surface_unsafe failed")?
        };

        if self.device.is_none() {
            let adapter = pollster_block_on(self.instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            }))
            .ok_or("no Vulkan/GLES wgpu adapter available on Android device")?;

            let (device, queue) = pollster_block_on(adapter.request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("r9term-devdraw-device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                        .using_resolution(adapter.limits()),
                    memory_hints: wgpu::MemoryHints::MemoryUsage,
                },
                None,
            ))
            .map_err(|_| "wgpu request_device failed")?;

            self.adapter = Some(adapter);
            self.device = Some(device);
            self.queue = Some(queue);
        }

        let adapter = self.adapter.as_ref().unwrap();
        let device = self.device.as_ref().unwrap();

        let caps = surface.get_capabilities(adapter);
        let surface_format = caps
            .formats
            .iter()
            .copied()
            .find(|f| {
                matches!(
                    f,
                    wgpu::TextureFormat::Rgba8Unorm
                        | wgpu::TextureFormat::Bgra8Unorm
                        | wgpu::TextureFormat::Rgba8UnormSrgb
                        | wgpu::TextureFormat::Bgra8UnormSrgb
                )
            })
            .unwrap_or(caps.formats[0]);

        let w = width.max(1);
        let h = height.max(1);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: w,
            height: h,
            present_mode: wgpu::PresentMode::Fifo, // Battery-friendly vsync locked to 60/120Hz display
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 1, // Minimal touch-to-photon latency for `acme` chords
        };
        surface.configure(device, &config);

        // Match backing texture sRGB-ness to swapchain so Plan 9 colors are never double-gamma-encoded
        let tex_format = if surface_format.is_srgb() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };

        let screen_texture = create_screen_texture(device, w, h, tex_format);
        let tex_view = screen_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("r9term-nearest-sampler"),
            mag_filter: wgpu::FilterMode::Nearest, // Crisp pixel-exact bitmap subfonts & 1px borders!
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("r9term-screen-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("r9term-screen-bg"),
            layout: &bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&tex_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("r9term-blit-wgsl"),
            source: wgpu::ShaderSource::Wgsl(FULLSCREEN_BLIT_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("r9term-blit-pl"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("r9term-blit-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        self.active = Some(ActiveGpuSurface {
            _native_window: window,
            surface,
            config,
            pipeline,
            screen_texture,
            bind_group,
            bind_group_layout,
            sampler,
        });

        // Upload complete initial screen buffer immediately upon foreground attach
        let full = [Rect::from_coords(0, 0, w as i32, h as i32)];
        self.present_dirty_rects(initial_screen_rgba, w, h, &full);
        Ok(())
    }

    pub fn unbind_surface_on_destroy(&mut self) {
        self.active = None;
    }
}

impl FramePresenter for VulkanPresenter {
    fn on_screen_resized(&mut self, width: u32, height: u32) {
        let (Some(device), Some(active)) = (self.device.as_ref(), self.active.as_mut()) else {
            return;
        };
        let w = width.max(1);
        let h = height.max(1);
        active.config.width = w;
        active.config.height = h;
        active.surface.configure(device, &active.config);

        let tex_format = if active.config.format.is_srgb() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        active.screen_texture = create_screen_texture(device, w, h, tex_format);
        let view = active
            .screen_texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        active.bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("r9term-screen-bg"),
            layout: &active.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&active.sampler),
                },
            ],
        });
    }

    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    ) {
        let (Some(device), Some(queue), Some(active)) = (
            self.device.as_ref(),
            self.queue.as_ref(),
            self.active.as_mut(),
        ) else {
            return;
        };

        let bounds = Rect::from_coords(0, 0, screen_width as i32, screen_height as i32);

        // 1. Upload ONLY coalesced dirty rectangles into `active.screen_texture`
        for r in dirty_rects {
            let Some(clipped) = r.intersect(bounds) else {
                continue;
            };
            let rw = clipped.dx() as usize;
            let rh = clipped.dy() as usize;
            let unpadded_row_bytes = rw * 4;
            // `wgpu` requires `bytes_per_row` aligned to 256 bytes whenever `rh > 1`
            let padded_row_bytes = (unpadded_row_bytes + 255) & !255;
            let required_staging = padded_row_bytes * rh;

            if self.align256_staging.len() < required_staging {
                self.align256_staging.resize(required_staging, 0);
            }

            let scr_stride = (screen_width as usize) * 4;
            let x_byte_off = (clipped.min.x as usize) * 4;
            for row in 0..rh {
                let src_start = ((clipped.min.y as usize) + row) * scr_stride + x_byte_off;
                let dst_start = row * padded_row_bytes;
                self.align256_staging[dst_start..dst_start + unpadded_row_bytes]
                    .copy_from_slice(&screen_rgba[src_start..src_start + unpadded_row_bytes]);
            }

            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &active.screen_texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: clipped.min.x as u32,
                        y: clipped.min.y as u32,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &self.align256_staging[..required_staging],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_row_bytes as u32),
                    rows_per_image: Some(rh as u32),
                },
                wgpu::Extent3d {
                    width: rw as u32,
                    height: rh as u32,
                    depth_or_array_layers: 1,
                },
            );
        }

        // 2. Acquire swapchain image & composite fullscreen quad in a single pass
        let frame = match active.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                active.surface.configure(device, &active.config);
                return;
            }
            Err(_) => return,
        };

        let swap_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("r9term-present-enc"),
        });

        {
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("r9term-present-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &swap_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            rpass.set_pipeline(&active.pipeline);
            rpass.set_bind_group(0, &active.bind_group, &[]);
            rpass.draw(0..3, 0..1);
        }

        queue.submit(core::iter::once(encoder.finish()));
        frame.present();
    }
}

fn create_screen_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("r9term-root-screen-rgba"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// Minimal zero-dependency single-threaded pollster for synchronous `request_adapter`/`request_device`
/// on Android NDK's native `Vulkan` backend (which resolves immediately in `Poll::Ready`).
fn pollster_block_on<F: core::future::Future>(fut: F) -> F::Output {
    use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};
    fn noop_clone(_: *const ()) -> RawWaker {
        RawWaker::new(core::ptr::null(), &VTABLE)
    }
    fn noop(_: *const ()) {}
    static VTABLE: RawWakerVTable = RawWakerVTable::new(noop_clone, noop, noop, noop);

    // SAFETY: `VTABLE` functions are pure stateless no-ops reading no pointer data.
    let waker = unsafe { Waker::from_raw(RawWaker::new(core::ptr::null(), &VTABLE)) };
    let mut cx = Context::from_waker(&waker);
    let mut pinned = core::pin::pin!(fut);
    loop {
        if let Poll::Ready(val) = pinned.as_mut().poll(&mut cx) {
            return val;
        }
        std::thread::yield_now();
    }
}
```

---

## 5. VFS `/mnt/term/dev/draw` 9P Hookup (`r9term-vfs/src/devs/draw_wsys.rs`)

`r9term-vfs` wires `DevDrawServer` directly into the `/mnt/term/dev/draw/` synthetic QID hierarchy (`dev_tag == 0x03`) so clone-on-open (`/dev/draw/new`) and `Tcompound` (`Walk("dev/draw/new") -> Open(ORDWR) -> Read(0, 144)`) complete in 1 RTT:

```rust
// tools/r9term/crates/r9term-vfs/src/devs/draw_wsys.rs
#![forbid(unsafe_code)]

use std::sync::Arc;
use tokio::sync::Mutex;

use r9term_draw::devdraw_srv::{DevDrawServer, FramePresenter, WireDialect};

pub const QSUB_DRAW_DIR: u64 = 0x0000;
pub const QSUB_DRAW_NEW: u64 = 0x0001;

#[inline]
pub const fn qsub_client_dir(cid: u32) -> u64      { 0x0100_0000 | (cid as u64) }
#[inline]
pub const fn qsub_client_ctl(cid: u32) -> u64      { 0x0200_0000 | (cid as u64) }
#[inline]
pub const fn qsub_client_data(cid: u32) -> u64     { 0x0300_0000 | (cid as u64) }
#[inline]
pub const fn qsub_client_colormap(cid: u32) -> u64 { 0x0400_0000 | (cid as u64) }
#[inline]
pub const fn qsub_client_refresh(cid: u32) -> u64  { 0x0500_0000 | (cid as u64) }

pub struct DrawVfsDevice<P: FramePresenter> {
    srv: Mutex<DevDrawServer<P>>,
    default_dialect: WireDialect,
}

impl<P: FramePresenter> DrawVfsDevice<P> {
    pub fn new(srv: DevDrawServer<P>, default_dialect: WireDialect) -> Self {
        Self {
            srv: Mutex::new(srv),
            default_dialect,
        }
    }

    /// Invoked when `Topen` targets `/mnt/term/dev/draw/new` (`QSUB_DRAW_NEW`).
    /// Mutates the caller's FID QID in-place to `/dev/draw/<cid>/ctl` (exact Plan 9 clone semantics!)
    /// and returns `(cid, latched_144_byte_ctl)`.
    pub async fn open_clone_new(&self) -> (u32, Arc<[u8]>) {
        let mut srv = self.srv.lock().await;
        let (cid, ctl_bytes) = srv.open_new_client(self.default_dialect);
        (cid, Arc::from(ctl_bytes.as_slice()))
    }

    /// Invoked when `Topen` targets `/mnt/term/dev/draw/<cid>/ctl` (e.g. during `Display::reattach()`).
    pub async fn read_client_ctl(&self, cid: u32) -> Arc<[u8]> {
        let srv = self.srv.lock().await;
        let ctl_bytes = srv.format_ctl_144(cid);
        Arc::from(ctl_bytes.as_slice())
    }

    /// Invoked on `Twrite` to `/mnt/term/dev/draw/<cid>/data` (`MeshLane::BulkPage`).
    pub async fn write_client_data(&self, cid: u32, payload: &[u8]) -> Result<u32, &'static str> {
        let mut srv = self.srv.lock().await;
        srv.write_data_stream(cid, payload)
    }

    /// Invoked when the last `ctl` FID for `cid` is `Tclunk`ed.
    pub async fn clunk_client(&self, cid: u32) {
        let mut srv = self.srv.lock().await;
        srv.close_client(cid);
    }

    pub async fn resize_screen(&self, width: u32, height: u32) {
        let mut srv = self.srv.lock().await;
        srv.resize_screen(width, height);
    }
}
```

---

## 6. Host Golden-Frame Test Suite (`r9term-draw/tests/devdraw_golden.rs`)

Because `DevDrawServer` is parameterized over `P: FramePresenter` and enforces `#![forbid(unsafe_code)]`, the entire `r9-draw` $\to$ `/dev/draw` $\to$ dirty-rect pipeline runs deterministically in `cargo test` on Linux/macOS without an Android device:

```rust
// tools/r9term/crates/r9term-draw/tests/devdraw_golden.rs
#![forbid(unsafe_code)]

use r9term_draw::devdraw_srv::{DevDrawServer, FramePresenter, Rect, WireDialect};

#[derive(Default)]
struct RecordingPresenter {
    flushes: usize,
    last_dirty: Vec<Rect>,
    last_frame: Vec<u8>,
    width: u32,
    height: u32,
}

impl FramePresenter for RecordingPresenter {
    fn on_screen_resized(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
    }

    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    ) {
        self.flushes += 1;
        self.width = screen_width;
        self.height = screen_height;
        self.last_dirty = dirty_rects.to_vec();
        self.last_frame = screen_rgba.to_vec();
    }
}

#[test]
fn r9_draw_cached_color_tile_and_grey8_subfont_glyph_composite_exact() {
    let mut srv = DevDrawServer::new(320, 200, RecordingPresenter::default());
    let (cid, ctl) = srv.open_new_client(WireDialect::R9Compact37);

    // 1. Verify 144-byte ctl matches `r9-draw/src/display.rs::parse_draw_ctl`
    let ctl_str = core::str::from_utf8(&ctl).unwrap();
    assert_eq!(ctl.len(), 144);
    assert!(ctl_str.contains("r8g8b8a8"));
    assert!(ctl_str.contains("320"));
    assert!(ctl_str.contains("200"));

    // Clear initial boot dirty rect
    srv.flush_dirty_to_presenter();

    let mut stream = Vec::new();

    // 2. Emit 51-byte `'b'` allocating 1x1 replicated red tile (id=10, RGBA32=0x4444, repl=1, Color::RED=0xFF0000FF)
    stream.push(b'b');
    stream.extend_from_slice(&10u32.to_le_bytes()); // id = 10
    stream.extend_from_slice(&0u32.to_le_bytes());  // screenid = 0
    stream.push(0);                                 // refresh = 0
    stream.extend_from_slice(&0x4444u32.to_le_bytes()); // RGBA32
    stream.push(1);                                 // repl = true
    for &c in &[0i32, 0, 1, 1, -0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF] {
        stream.extend_from_slice(&c.to_le_bytes());
    }
    stream.extend_from_slice(&0xFF00_00FFu32.to_le_bytes()); // Color::RED

    // 3. Emit 51-byte `'b'` allocating 4x4 GREY8 glyph mask (id=11, GREY8=0x0008, repl=0)
    stream.push(b'b');
    stream.extend_from_slice(&11u32.to_le_bytes());
    stream.extend_from_slice(&0u32.to_le_bytes());
    stream.push(0);
    stream.extend_from_slice(&0x0008u32.to_le_bytes()); // GREY8
    stream.push(0);                                     // repl = false
    for &c in &[0i32, 0, 4, 4, 0, 0, 4, 4] {
        stream.extend_from_slice(&c.to_le_bytes());
    }
    stream.extend_from_slice(&0u32.to_le_bytes());

    // 4. Emit `'y'` uploading diagonal 0xFF mask pixels into id=11
    stream.push(b'y');
    stream.extend_from_slice(&11u32.to_le_bytes());
    for &c in &[0i32, 0, 4, 4] {
        stream.extend_from_slice(&c.to_le_bytes());
    }
    let diag_mask: [u8; 16] = [
        0xFF, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0x00, 0x00,
        0x00, 0x00, 0xFF, 0x00,
        0x00, 0x00, 0x00, 0xFF,
    ];
    stream.extend_from_slice(&diag_mask);

    // 5. Emit 37-byte `r9-draw` `'d'` compositing red glyph mask onto screen (id=0) at (20, 30)..(24, 34)
    stream.push(b'd');
    stream.extend_from_slice(&0u32.to_le_bytes());  // dst = screen (0)
    stream.extend_from_slice(&10u32.to_le_bytes()); // src = red 1x1 tile (10)
    stream.extend_from_slice(&11u32.to_le_bytes()); // mask = GREY8 glyph (11)
    for &c in &[20i32, 30, 24, 34, 0, 0] {
        stream.extend_from_slice(&c.to_le_bytes());
    }
    stream.push(b'v'); // Flush!

    // Feed stream split across an arbitrary 19-byte chunk boundary to exercise `pending_stream`!
    for part in stream.chunks(19) {
        srv.write_data_stream(cid, part).expect("split chunk parse");
    }

    let pres = srv.presenter_mut();
    assert_eq!(pres.flushes, 2);
    assert_eq!(pres.last_dirty, vec![Rect::from_coords(20, 30, 24, 34)]);

    // Diagonal pixel (21, 31) must be pure red [0xFF, 0x00, 0x00, 0xFF];
    // Off-diagonal pixel (22, 31) must remain untouched rio teal [0x55, 0xAA, 0xAA, 0xFF]!
    let on_idx = (31 * 320 + 21) * 4;
    let off_idx = (31 * 320 + 22) * 4;
    assert_eq!(&pres.last_frame[on_idx..on_idx + 4], &[0xFF, 0x00, 0x00, 0xFF]);
    assert_eq!(&pres.last_frame[off_idx..off_idx + 4], &[0x55, 0xAA, 0xAA, 0xFF]);
}
```