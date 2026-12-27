# Plan r9 `rio` Living Window Ornaments — Original Reference Prototype

* **Status:** Archived design reference; not implementation-ready and not an execution contract
* **Authoritative implementation plan:** [rio-living-window-ornaments-plan.md](rio-living-window-ornaments-plan.md)
* **Original Target Path (superseded):** `sys/src/cmd/rio/src/ornament.rs`; the actual target is `sys/src/libstd_r9/examples/rio/src/ornament/`
* **Original Dependencies (superseded where unavailable):** `r9-draw`, optional `#G` Venus / `r9-gpui` `PaintedPath`, `r9-nixcfg`
* **Preserved Safety Goal:** `#![forbid(unsafe_code)]`; the integrated rio crate is std-based and needs no standalone type mirror

> This document preserves the original procedural generators and design rationale. Its direct `Display::screen` drawing, damage-clipped painting, fixed four-pixel geometry, nonexistent GPUI path API, standalone build commands, absolute zero-process-wakeup wording, and mixed tick/elapsed timing are superseded. Use the authoritative plan's retained manager, elapsed-time semantics, canonical clipped quads, Layout → Prepaint → Paint integration, and full-scene verification gates.

---

## 1\. Architectural Motivation & Design Invariants

Classic `rio` window frames are intentionally austere—flat 4-pixel borders around client content rectangles. By restricting procedural ornament growth strictly to **stationary windows** that have remained untouched past a stillness threshold (`dwell_delay_ms`), `rio` turns border decoration into an ambient visual clock of workspace stillness:

* **Active windows stay crisp and bare:** Sweeping, dragging, or resizing a window via Button-1/2/3—or mutating its geometry via `/dev/wsys/<id>/wctl`—immediately sheds its ornament art and restarts its stillness dwell timer once settled.
* **Exterior-only margin compositing:** Every pixel and curve grows strictly *outward* from `win.outer_rect` (the 4-pixel border perimeter) and renders in `rio`'s back-to-front Z-order pass immediately *before* the window's own 4-pixel border and client surface. Foreground windows naturally occlude background ornaments, and client `/dev/draw` coordinate spaces never shift.
* **Zero input capture:** Ornaments are completely transparent to mouse hit-testing (`hit_test_window` checks only `outer_rect`), so clicks pass cleanly through vines, pillars, serifs, and filigree to whatever desktop surface or window lies underneath.
* **Zero-idle timer wakeup cost (`0 Hz` at maturity):** While actively growing, `rio` steps settled windows at a gentle ambient rate (\~8 Hz, flushing only compact exterior damage rectangles). Once all stationary windows reach `OrnamentPhase::Mature`, `next_wakeup_ms()` returns `None` so `rio` blocks quietly on `/dev/mouse`, `/dev/cons`, and `/dev/wsys` with zero background CPU wakeups.

---

## 2\. Procedural Grammar of the Four Border Themes

Each stationary window's procedural generator is deterministically seeded by `(win_id, resting_outer_rect)` via SplitMix64 so moving a window to a new location produces a fresh organic or architectural variation.

| Theme | Rendering Primitive | Procedural Growth Grammar |
| :---- | :---- | :---- |
| **1\. Moss, Mushrooms & Hanging Vines** (`MossTheme`) | Pixel Art (`fill_pixel_rect`) | **Stage 1 (\~10–40s):** Nucleates 2–4 spore clusters on the top border that spread laterally via a 1D cellular step in 3 muted greens (`MOSS_SHADOW`, `MOSS_MID`, `LICHEN_TIP`) with a subtle upper-left sun bias.<br>**Stage 2 (\~40s–2m):** Spills around upper corners to creep down left/right vertical borders; moss cushions $\ge 3\text{ px}$ thick unlock pixel-art `Pinhead` ($3\times 3$), `SpottedCap` ($7\times 6$), and `Shelf` ($5\times 4$) fungi.<br>**Stage 3 (\~2m+):** Drops meandering 1 px braided vines from the underside with alternating $2\times 1$ leaf pixels and optional slow $\pm 1\text{ px}$ sine sway. |
| **2\. Supporting Columns & Pillars** (`PillarsTheme`) | Pixel Art (`fill_pixel_rect` \+ $4\times 4$ Bayer dither or RGBA alpha) | **Span-aware layout:** Places corner pilasters plus evenly spaced intermediate shafts every `~190 px` along `win.outer_rect.max.y`.<br>**Two-stage crystallization:** Fades in the capital (abacus, echinus, necking) and Attic base plinth first ($0.0\rightarrow 0.40$), then materializes the 10 px fluted vertical shaft ($0.25\rightarrow 1.00$).<br>**Stacked window arcades:** Supports both `PillarLedgeMode::ScreenBottom` and `PillarLedgeMode::WindowLedges` (pillars land on stationary lower windows and automatically dematerialize/re-drop if a supporting window moves). |
| **3\. Architectural Font-Serif Sketches** (`SerifSketchTheme`) | Smooth Vector Curves (`stroke_tapered_path`) | **Renaissance glyph-plate drafting:** Treats the window frame like a constructed Roman capital stem across three overlapping parametric passes:<br>**Pass 1 ($0.00\rightarrow 0.32$):** Faint `GUIDE_GRAPHITE` construction hairlines overshoot all four corners alongside serif slab limit ticks.<br>**Pass 2 ($0.22\rightarrow 0.62$):** `COMPASS_BLUE` tangent fillet circles and quadrant sweep arcs animate radially with $5\text{ px}$ center `+` pin crosshairs.<br>**Pass 3 ($0.52\rightarrow 1.00$):** Tapered `SERIF_INK` cubic Bézier strokes trace concave bracketed fillets and slightly cupped ($1.4\text{ px}$ bow) Roman serif terminals. |
| **4\. Growing Clothoid Filigree** (`FiligreeTheme`) | Smooth Vector Curves (`stroke_tapered_path`) | **Euler-spiral (clothoid) engraving:** Integrates curvature linearly with arc length ($\kappa (s)={\kappa }_{0}+\sigma s$, $\theta (s)={\theta }_{0}+{\kappa }_{0}s+\frac{1}{2}\sigma {s}^{2}$) so tendrils curl smoothly into logarithmic volutes rather than wandering splines.<br>**Tangential border peel & budding:** Seeds 6 primary stems tangent to the 4-pixel `rio` frame using outward-normal cross-products, budding counter-curling ($-\sigma$) C/S-scrolls off convex spines.<br>**Kissing without crossing:** Tracks a coarse $3\text{ px}$ exterior occupancy grid; tendrils approaching the window guard or a neighboring scroll tighten curvature ($2.6\times \sigma$) into a 3-step volute finial instead of intersecting, rendered with copperplate sine-swell stroke widths. |

---

## 3\. Declarative Configuration (`r9-nixcfg` Schema Hook)

To fit cleanly into `/cfg/r9/configuration.nix` alongside `services.desktop`, expose an optional `services.desktop.ornaments` attribute set parsed by `sys/src/lib/r9-nixcfg`:

```nix
services.desktop = {
  enable = true;
  ornaments = {
    enable = true;
    dwellDelayMs = 10000;        # 10s stillness before growth begins
    growthTickMs = 125;          # 8 Hz ambient tick while growing (0 Hz once mature)
    defaultTheme = "by-label";   # "moss" | "pillars" | "serifs" | "filigree" | "by-label"
    pillarLedges = "windows";    # "windows" | "screen-bottom"
    pillarFade = "bayer-dither"; # "bayer-dither" | "smooth-alpha"
    vineSway = false;            # Keep false for strict 0 Hz idle once mature
  };
};
```

&nbsp;

When `defaultTheme = "by-label"`, `RioOrnamentManager::theme_for_label` maps `/dev/wsys/<id>/label` automatically:

* `acme`, `sam` $\rightarrow$ `ThemeKind::ArchitecturalSerifs`
* `stats`, `winwatch`, `faces` $\rightarrow$ `ThemeKind::SupportingPillars`
* `page`, `proof` $\rightarrow$ `ThemeKind::GrowingFiligree`
* `rc` and general shells $\rightarrow$ `ThemeKind::MossAndVines`

---

## 4\. Reference Implementation (`sys/src/cmd/rio/src/ornament.rs`)

The module below compiles directly inside `sys/src/cmd/rio/` with `--features r9-draw` (binding to `r9_draw::geom::{Point, Rectangle}` and `r9_draw::color::Color`), and also includes an inline standalone type mirror so `rustc --test sys/src/cmd/rio/src/ornament.rs` executes host-side unit tests out of the box.

```rust
// sys/src/cmd/rio/src/ornament.rs
#![cfg_attr(not(any(test, feature = "std")), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(feature = "r9-draw")]
use r9_draw::{
    color::Color,
    geom::{Point, Rectangle},
};

// Standalone mirror of `r9_draw::geom` and `r9_draw::color` for host-side testing.
#[cfg(not(feature = "r9-draw"))]
pub use standalone_r9_types::{Color, Point, Rectangle};

#[cfg(not(feature = "r9-draw"))]
mod standalone_r9_types {
    #[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }

    impl Point {
        #[inline(always)]
        pub const fn new(x: i32, y: i32) -> Self {
            Self { x, y }
        }
    }

    #[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
    pub struct Rectangle {
        pub min: Point,
        pub max: Point,
    }

    impl Rectangle {
        #[inline(always)]
        pub const fn from_coords(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Self {
            Self {
                min: Point::new(min_x, min_y),
                max: Point::new(max_x, max_y),
            }
        }

        #[inline(always)]
        pub const fn dx(&self) -> i32 {
            self.max.x - self.min.x
        }

        #[inline(always)]
        pub const fn dy(&self) -> i32 {
            self.max.y - self.min.y
        }

        #[inline(always)]
        pub const fn contains(&self, p: Point) -> bool {
            p.x >= self.min.x && p.x < self.max.x && p.y >= self.min.y && p.y < self.max.y
        }

        #[inline(always)]
        pub const fn inset(&self, n: i32) -> Self {
            Self::from_coords(
                self.min.x + n,
                self.min.y + n,
                self.max.x - n,
                self.max.y - n,
            )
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

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub struct Color(pub u32);

    impl Color {
        pub const TRANSPARENT: Color = Color(0x0000_0000);

        #[inline(always)]
        pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
            Self(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32))
        }
    }
}

// =============================================================================
// 1. Deterministic `no_std` Math, PRNG, & Geometry Helpers
// =============================================================================

const PI: f32 = core::f32::consts::PI;
const TAU: f32 = core::f32::consts::TAU;
const FRAC_PI_2: f32 = core::f32::consts::FRAC_PI_2;

/// Sub-pixel 2D vector used by the two smooth vector-curve generators.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    #[inline(always)]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    #[inline(always)]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            x: self.x + (other.x - self.x) * t,
            y: self.y + (other.y - self.y) * t,
        }
    }
}

/// Pure-safe `no_std` sine approximation accurate to ~3.5e-6 across all quadrants.
#[inline]
fn sin_f32(mut x: f32) -> f32 {
    let turns = (x * (1.0 / TAU)) as i32;
    x -= (turns as f32) * TAU;
    if x > PI {
        x -= TAU;
    } else if x < -PI {
        x += TAU;
    }
    if x > FRAC_PI_2 {
        x = PI - x;
    } else if x < -FRAC_PI_2 {
        x = -PI - x;
    }
    let x2 = x * x;
    x * (1.0
        + x2 * (-1.0 / 6.0
            + x2 * (1.0 / 120.0 + x2 * (-1.0 / 5040.0 + x2 * (1.0 / 362_880.0)))))
}

#[inline]
fn sin_cos_f32(theta: f32) -> (f32, f32) {
    (sin_f32(theta), sin_f32(theta + FRAC_PI_2))
}

#[inline]
fn floor_i32(x: f32) -> i32 {
    let xi = x as i32;
    xi - i32::from(x < (xi as f32))
}

#[inline]
fn ceil_i32(x: f32) -> i32 {
    let xi = x as i32;
    xi + i32::from(x > (xi as f32))
}

#[inline]
fn union_rect(a: Option<Rectangle>, b: Rectangle) -> Option<Rectangle> {
    if b.dx() <= 0 || b.dy() <= 0 {
        return a;
    }
    match a {
        None => Some(b),
        Some(r) => Some(Rectangle::from_coords(
            r.min.x.min(b.min.x),
            r.min.y.min(b.min.y),
            r.max.x.max(b.max.x),
            r.max.y.max(b.max.y),
        )),
    }
}

#[inline]
fn with_alpha(c: Color, alpha_scale: f32) -> Color {
    let base_a = (c.0 & 0xFF) as f32;
    let a = (base_a * alpha_scale.clamp(0.0, 1.0)) as u8;
    Color((c.0 & 0xFFFF_FF00) | (a as u32))
}

/// Compact deterministic SplitMix64 PRNG seeded by `(win_id, resting_rect)`.
#[derive(Copy, Clone, Debug)]
struct Rng64(u64);

impl Rng64 {
    fn seeded(win_id: u32, rect: Rectangle, salt: u64) -> Self {
        let mut h = (win_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt;
        h ^= (rect.min.x as i64 as u64).rotate_left(17);
        h ^= (rect.min.y as i64 as u64).rotate_left(33);
        h ^= (rect.dx() as i64 as u64).rotate_left(45);
        h ^= (rect.dy() as i64 as u64).rotate_left(9);
        Self(h | 1)
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    #[inline]
    fn next_f32(&mut self) -> f32 {
        ((self.next_u32() >> 8) as f32) * (1.0 / 16_777_216.0)
    }

    #[inline]
    fn range_i32(&mut self, lo: i32, hi_inclusive: i32) -> i32 {
        if hi_inclusive <= lo {
            return lo;
        }
        let span = (hi_inclusive - lo + 1) as u32;
        lo + ((self.next_u32() % span) as i32)
    }
}

// =============================================================================
// 2. Rendering Abstraction (`r9-draw` Tiles + `#G` Venus / GPUI Vector Paths)
// =============================================================================

pub trait OrnamentBackend {
    /// Fills a crisp integer pixel rectangle (maps to `Image::fill_rect` or GPUI `Quad`).
    fn fill_pixel_rect(&mut self, rect: Rectangle, color: Color);

    /// Strokes a variable-width smooth vector polyline (maps to `#G` Venus `PaintedPath`).
    fn stroke_tapered_path(&mut self, points: &[Vec2], widths: &[f32], color: Color);
}

// =============================================================================
// 3. Theme 1: Pixel-Art Moss, Fruiting Mushrooms, & Hanging Vines
// =============================================================================

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum MushroomKind {
    Pinhead,     // 3x3 young sprout
    SpottedCap,  // 7x6 toadstool on top ridge
    ShelfLeft,   // 5x4 bracket fungus on left border
    ShelfRight,  // 5x4 bracket fungus on right border
}

#[derive(Copy, Clone, Debug)]
struct MushroomInstance {
    anchor: Point, // Outer border contact pixel
    kind: MushroomKind,
    maturity: u8,  // 0..=100; upgrades Pinhead -> SpottedCap at 60
    warm_tint: bool,
}

#[derive(Clone, Debug)]
struct VineStrand {
    root_x: i32,
    dx_offsets: Vec<i8>, // Cumulative horizontal meander per vertical pixel
    target_len: usize,
    sway_phase: f32,
}

pub struct MossTheme {
    win_rect: Rectangle,
    rng: Rng64,
    top_moss: Vec<u8>,   // Thickness 0..=5 along top edge [0..w]
    left_moss: Vec<u8>,  // Thickness 0..=4 along left edge [0..h]
    right_moss: Vec<u8>, // Thickness 0..=4 along right edge [0..h]
    left_reach: usize,
    right_reach: usize,
    mushrooms: Vec<MushroomInstance>,
    vines: Vec<VineStrand>,
    ticks: u32,
    sway_clock: f32,
    structural_mature: bool,
    bounds: Option<Rectangle>,
}

// Compact pixel-art sprite codes: 0=empty, 1=stem, 2=cap_main, 3=cap_spot/highlight
const SPRITE_PINHEAD: [[u8; 3]; 3] = [
    [0, 2, 0],
    [2, 3, 2],
    [0, 1, 0],
];

const SPRITE_SPOTTED_CAP: [[u8; 7]; 6] = [
    [0, 0, 2, 2, 2, 0, 0],
    [0, 2, 3, 2, 2, 3, 0],
    [2, 2, 2, 2, 3, 2, 2],
    [0, 0, 1, 1, 1, 0, 0],
    [0, 0, 1, 1, 1, 0, 0],
    [0, 0, 1, 1, 1, 0, 0],
];

const SPRITE_SHELF_LEFT: [[u8; 5]; 4] = [
    [0, 3, 3, 2, 0],
    [3, 2, 2, 2, 2],
    [0, 0, 1, 2, 2],
    [0, 0, 0, 1, 1],
];

impl MossTheme {
    const MOSS_SHADOW: Color = Color::rgba(0x27, 0x46, 0x26, 0xFF);
    const MOSS_MID: Color = Color::rgba(0x46, 0x74, 0x39, 0xFF);
    const LICHEN_TIP: Color = Color::rgba(0x7B, 0xA8, 0x58, 0xFF);
    const STEM_CREAM: Color = Color::rgba(0xE8, 0xDF, 0xC8, 0xFF);
    const CAP_RUST: Color = Color::rgba(0xB9, 0x47, 0x34, 0xFF);
    const CAP_OCHRE: Color = Color::rgba(0xC6, 0x86, 0x36, 0xFF);
    const SPOT_IVORY: Color = Color::rgba(0xFA, 0xF5, 0xE6, 0xFF);

    pub fn new(win_id: u32, win_rect: Rectangle) -> Self {
        let mut rng = Rng64::seeded(win_id, win_rect, 0x4D4F_5353);
        let w = win_rect.dx().max(0) as usize;
        let h = win_rect.dy().max(0) as usize;
        let mut top_moss = vec![0u8; w];

        // Nucleate 2..=4 initial spore patches along the top edge
        if w >= 8 {
            let spores = rng.range_i32(2, 4) as usize;
            for _ in 0..spores {
                let idx = (rng.next_u32() as usize) % w;
                top_moss[idx] = 1;
            }
        }

        // Pre-plan 2..=4 underside vine roots biased toward corners and golden-ratio joints
        let mut vines = Vec::new();
        if w >= 24 {
            let vine_count = rng.range_i32(2, 4) as usize;
            for i in 0..vine_count {
                let margin = 4.min((w as i32) / 4);
                let rx = if i == 0 {
                    win_rect.min.x + rng.range_i32(margin, margin + 10)
                } else if i == 1 {
                    win_rect.max.x - rng.range_i32(margin + 1, margin + 12)
                } else {
                    rng.range_i32(win_rect.min.x + margin, win_rect.max.x - margin - 1)
                };
                let target_len = rng.range_i32(18, 48) as usize;
                vines.push(VineStrand {
                    root_x: rx.clamp(win_rect.min.x, win_rect.max.x - 1),
                    dx_offsets: Vec::with_capacity(target_len),
                    target_len,
                    sway_phase: rng.next_f32() * TAU,
                });
            }
        }

        Self {
            win_rect,
            rng,
            top_moss,
            left_moss: vec![0u8; h],
            right_moss: vec![0u8; h],
            left_reach: 0,
            right_reach: 0,
            mushrooms: Vec::new(),
            vines,
            ticks: 0,
            sway_clock: 0.0,
            structural_mature: w < 8,
            bounds: None,
        }
    }

    pub fn step(&mut self, dt_ms: u32, enable_vine_sway: bool) -> bool {
        if self.win_rect.dx() < 8 || self.win_rect.dy() < 8 {
            self.structural_mature = true;
            return false;
        }

        self.sway_clock += (dt_ms as f32) * 0.0012;
        if self.structural_mature {
            return enable_vine_sway && self.vines.iter().any(|v| v.dx_offsets.len() > 8);
        }

        self.ticks += 1;
        let w = self.top_moss.len();
        let h = self.left_moss.len();
        let mut changed = false;

        // 1. Lateral cellular spread & thickening along the top border
        let snapshot = self.top_moss.clone();
        let attempts = (w / 10).clamp(3, 18);
        for _ in 0..attempts {
            let idx = (self.rng.next_u32() as usize) % w;
            let cur = snapshot[idx];
            let left_n = if idx > 0 { snapshot[idx - 1] } else { 0 };
            let right_n = if idx + 1 < w { snapshot[idx + 1] } else { 0 };

            if cur == 0 && (left_n > 0 || right_n > 0) {
                self.top_moss[idx] = 1;
                changed = true;
            } else if cur > 0
                && cur < 4
                && (left_n >= cur || right_n >= cur || self.rng.next_f32() < 0.25)
            {
                // Slight upper-left light bias: thicker toward the left half
                let cap = if idx < (w * 3) / 5 { 5 } else { 4 };
                if cur < cap && self.rng.next_f32() < 0.45 {
                    self.top_moss[idx] = cur + 1;
                    changed = true;
                }
            }
        }

        // 2. Spill over upper corners and creep down vertical sides
        if self.top_moss[0] >= 2 && self.left_reach < (h * 4) / 5 {
            if self.rng.next_f32() < 0.65 {
                self.left_moss[self.left_reach] = 1;
                self.left_reach += 1;
                changed = true;
            }
            if self.left_reach > 2 {
                let k = (self.rng.next_u32() as usize) % self.left_reach;
                if self.left_moss[k] < 4 && self.rng.next_f32() < 0.45 {
                    self.left_moss[k] += 1;
                    changed = true;
                }
            }
        }
        if self.top_moss[w - 1] >= 2 && self.right_reach < (h * 3) / 4 {
            if self.rng.next_f32() < 0.55 {
                self.right_moss[self.right_reach] = 1;
                self.right_reach += 1;
                changed = true;
            }
            if self.right_reach > 2 {
                let k = (self.rng.next_u32() as usize) % self.right_reach;
                if self.right_moss[k] < 3 && self.rng.next_f32() < 0.40 {
                    self.right_moss[k] += 1;
                    changed = true;
                }
            }
        }

        // 3. Fruit pixel-art mushrooms on thick moss cushions
        for m in &mut self.mushrooms {
            if m.maturity < 100 {
                m.maturity = (m.maturity + 8).min(100);
                if m.kind == MushroomKind::Pinhead && m.maturity >= 60 {
                    m.kind = MushroomKind::SpottedCap;
                }
                changed = true;
            }
        }
        if self.mushrooms.len() < 7 && self.ticks % 6 == 0 {
            self.try_spawn_mushroom();
        }

        // 4. Extend hanging underside vines once moss is established
        if self.ticks >= 16 {
            for vine in &mut self.vines {
                if vine.dx_offsets.len() < vine.target_len && self.rng.next_f32() < 0.55 {
                    let prev_dx = vine.dx_offsets.last().copied().unwrap_or(0);
                    let step_dx = (self.rng.range_i32(-1, 1) as i8 + prev_dx).clamp(-3, 3);
                    vine.dx_offsets.push(step_dx);
                    changed = true;
                }
            }
        }

        self.recompute_bounds();

        let top_cov = self.top_moss.iter().filter(|&&t| t > 0).count();
        let vines_done = self.vines.iter().all(|v| v.dx_offsets.len() >= v.target_len);
        let fungi_done = self.mushrooms.iter().all(|m| m.maturity >= 100);
        if top_cov >= (w * 9) / 10 && vines_done && fungi_done && self.ticks > 80 {
            self.structural_mature = true;
        }

        changed
    }

    fn try_spawn_mushroom(&mut self) {
        let w = self.top_moss.len();
        if self.rng.next_f32() < 0.65 && w > 12 {
            let idx = self.rng.range_i32(4, (w as i32) - 5) as usize;
            if self.top_moss[idx] >= 3 {
                let px = self.win_rect.min.x + (idx as i32);
                let py = self.win_rect.min.y - (self.top_moss[idx] as i32);
                let too_close = self
                    .mushrooms
                    .iter()
                    .any(|m| (m.anchor.x - px).abs() < 12 && (m.anchor.y - py).abs() < 10);
                if !too_close {
                    self.mushrooms.push(MushroomInstance {
                        anchor: Point::new(px, py),
                        kind: MushroomKind::Pinhead,
                        maturity: 10,
                        warm_tint: self.rng.next_f32() < 0.45,
                    });
                }
            }
        } else if self.left_reach > 14 {
            let ry = self.rng.range_i32(6, (self.left_reach as i32) - 5) as usize;
            if self.left_moss[ry] >= 2 {
                let py = self.win_rect.min.y + (ry as i32);
                let px = self.win_rect.min.x - (self.left_moss[ry] as i32);
                let too_close = self.mushrooms.iter().any(|m| (m.anchor.y - py).abs() < 10);
                if !too_close {
                    self.mushrooms.push(MushroomInstance {
                        anchor: Point::new(px, py),
                        kind: MushroomKind::ShelfLeft,
                        maturity: 25,
                        warm_tint: true,
                    });
                }
            }
        } else if self.right_reach > 14 {
            let ry = self.rng.range_i32(6, (self.right_reach as i32) - 5) as usize;
            if self.right_moss[ry] >= 2 {
                let py = self.win_rect.min.y + (ry as i32);
                let px = self.win_rect.max.x + (self.right_moss[ry] as i32);
                let too_close = self.mushrooms.iter().any(|m| (m.anchor.y - py).abs() < 10);
                if !too_close {
                    self.mushrooms.push(MushroomInstance {
                        anchor: Point::new(px, py),
                        kind: MushroomKind::ShelfRight,
                        maturity: 25,
                        warm_tint: true,
                    });
                }
            }
        }
    }

    fn recompute_bounds(&mut self) {
        let max_vine = self
            .vines
            .iter()
            .map(|v| v.dx_offsets.len() as i32)
            .max()
            .unwrap_or(0);
        self.bounds = Some(Rectangle::from_coords(
            self.win_rect.min.x - 10,
            self.win_rect.min.y - 12,
            self.win_rect.max.x + 10,
            self.win_rect.max.y + max_vine + 4,
        ));
    }

    pub fn paint<B: OrnamentBackend>(&self, clip: Rectangle, backend: &mut B) {
        let emit = |r: Rectangle, col: Color, b: &mut B| {
            if let Some(c) = r.clip(clip) {
                b.fill_pixel_rect(c, col);
            }
        };

        // 1. Top moss cushion (coalesced horizontal runs per vertical layer)
        for layer in 0..5u8 {
            let y = self.win_rect.min.y - 1 - (layer as i32);
            let mut run_start: Option<usize> = None;
            for (i, &h) in self.top_moss.iter().enumerate() {
                let present = h > layer;
                let is_tip = h == layer + 1;
                if present && !is_tip {
                    if run_start.is_none() {
                        run_start = Some(i);
                    }
                } else {
                    if let Some(s) = run_start.take() {
                        let col = if layer == 0 { Self::MOSS_SHADOW } else { Self::MOSS_MID };
                        emit(
                            Rectangle::from_coords(
                                self.win_rect.min.x + (s as i32),
                                y,
                                self.win_rect.min.x + (i as i32),
                                y + 1,
                            ),
                            col,
                            backend,
                        );
                    }
                    if present && is_tip {
                        emit(
                            Rectangle::from_coords(
                                self.win_rect.min.x + (i as i32),
                                y,
                                self.win_rect.min.x + (i as i32) + 1,
                                y + 1,
                            ),
                            Self::LICHEN_TIP,
                            backend,
                        );
                    }
                }
            }
            if let Some(s) = run_start {
                let col = if layer == 0 { Self::MOSS_SHADOW } else { Self::MOSS_MID };
                emit(
                    Rectangle::from_coords(
                        self.win_rect.min.x + (s as i32),
                        y,
                        self.win_rect.min.x + (self.top_moss.len() as i32),
                        y + 1,
                    ),
                    col,
                    backend,
                );
            }
        }

        // 2. Left & right creeping vertical moss
        for (ry, &th) in self.left_moss.iter().take(self.left_reach).enumerate() {
            if th == 0 {
                continue;
            }
            let y = self.win_rect.min.y + (ry as i32);
            let t = th as i32;
            if t > 1 {
                emit(
                    Rectangle::from_coords(self.win_rect.min.x - t + 1, y, self.win_rect.min.x, y + 1),
                    Self::MOSS_MID,
                    backend,
                );
            }
            emit(
                Rectangle::from_coords(self.win_rect.min.x - t, y, self.win_rect.min.x - t + 1, y + 1),
                Self::LICHEN_TIP,
                backend,
            );
        }

        for (ry, &th) in self.right_moss.iter().take(self.right_reach).enumerate() {
            if th == 0 {
                continue;
            }
            let y = self.win_rect.min.y + (ry as i32);
            let t = th as i32;
            if t > 1 {
                emit(
                    Rectangle::from_coords(self.win_rect.max.x, y, self.win_rect.max.x + t - 1, y + 1),
                    Self::MOSS_SHADOW,
                    backend,
                );
            }
            emit(
                Rectangle::from_coords(self.win_rect.max.x + t - 1, y, self.win_rect.max.x + t, y + 1),
                Self::MOSS_MID,
                backend,
            );
        }

        // 3. Pixel-art mushrooms
        for m in &self.mushrooms {
            let cap_col = if m.warm_tint { Self::CAP_OCHRE } else { Self::CAP_RUST };
            match m.kind {
                MushroomKind::Pinhead => {
                    for (r, row) in SPRITE_PINHEAD.iter().enumerate() {
                        for (c, &code) in row.iter().enumerate() {
                            if let Some(col) = Self::decode_sprite_color(code, cap_col) {
                                let px = m.anchor.x - 1 + (c as i32);
                                let py = m.anchor.y - 3 + (r as i32);
                                if py < self.win_rect.min.y {
                                    emit(Rectangle::from_coords(px, py, px + 1, py + 1), col, backend);
                                }
                            }
                        }
                    }
                }
                MushroomKind::SpottedCap => {
                    for (r, row) in SPRITE_SPOTTED_CAP.iter().enumerate() {
                        for (c, &code) in row.iter().enumerate() {
                            if let Some(col) = Self::decode_sprite_color(code, cap_col) {
                                let px = m.anchor.x - 3 + (c as i32);
                                let py = m.anchor.y - 6 + (r as i32);
                                if py < self.win_rect.min.y {
                                    emit(Rectangle::from_coords(px, py, px + 1, py + 1), col, backend);
                                }
                            }
                        }
                    }
                }
                MushroomKind::ShelfLeft => {
                    for (r, row) in SPRITE_SHELF_LEFT.iter().enumerate() {
                        for (c, &code) in row.iter().enumerate() {
                            if let Some(col) = Self::decode_sprite_color(code, cap_col) {
                                let px = m.anchor.x - 5 + (c as i32);
                                let py = m.anchor.y - 1 + (r as i32);
                                if px < self.win_rect.min.x {
                                    emit(Rectangle::from_coords(px, py, px + 1, py + 1), col, backend);
                                }
                            }
                        }
                    }
                }
                MushroomKind::ShelfRight => {
                    for (r, row) in SPRITE_SHELF_LEFT.iter().enumerate() {
                        for (c, &code) in row.iter().enumerate() {
                            if let Some(col) = Self::decode_sprite_color(code, cap_col) {
                                let mirror_c = 4 - (c as i32);
                                let px = m.anchor.x + mirror_c;
                                let py = m.anchor.y - 1 + (r as i32);
                                if px >= self.win_rect.max.x {
                                    emit(Rectangle::from_coords(px, py, px + 1, py + 1), col, backend);
                                }
                            }
                        }
                    }
                }
            }
        }

        // 4. Hanging underside vines with alternating 2x1 leaves & subtle 1px sway
        for vine in &self.vines {
            for (dy, &dx) in vine.dx_offsets.iter().enumerate() {
                let sway = if dy > 10 {
                    let s = sin_f32(self.sway_clock + vine.sway_phase + (dy as f32) * 0.08);
                    if s > 0.55 { 1 } else if s < -0.55 { -1 } else { 0 }
                } else {
                    0
                };
                let vx = vine.root_x + (dx as i32) + sway;
                let vy = self.win_rect.max.y + (dy as i32);
                let stem_col = if dy + 2 >= vine.dx_offsets.len() {
                    Self::LICHEN_TIP
                } else {
                    Self::MOSS_SHADOW
                };
                emit(Rectangle::from_coords(vx, vy, vx + 1, vy + 1), stem_col, backend);

                // Sprout alternating 2x1 leaf pixels every 6 vertical steps
                if dy >= 4 && dy % 6 == 0 && dy + 2 < vine.dx_offsets.len() {
                    let side = if (dy / 6) % 2 == 0 { -2 } else { 1 };
                    emit(
                        Rectangle::from_coords(vx + side, vy, vx + side + 2, vy + 1),
                        Self::LICHEN_TIP,
                        backend,
                    );
                }
            }
        }
    }

    #[inline]
    fn decode_sprite_color(code: u8, cap_col: Color) -> Option<Color> {
        match code {
            1 => Some(Self::STEM_CREAM),
            2 => Some(cap_col),
            3 => Some(Self::SPOT_IVORY),
            _ => None,
        }
    }
}

// =============================================================================
// 4. Theme 2: Pixel-Art Supporting Columns & Pillars
// =============================================================================

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PillarLedgeMode {
    /// Drops pillars all the way to `screen_rect.max.y`.
    ScreenBottom,
    /// Lands pillars on stationary windows underneath when aligned, forming stacked arcades.
    WindowLedges,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PillarFadeStyle {
    /// Classic 4x4 Bayer ordered pixel dithering (crisp opaque pixels crystallize into place).
    RetroBayerDither,
    /// Smooth RGBA alpha ramp across each fluted stone strip.
    SmoothAlpha,
}

#[derive(Copy, Clone, Debug)]
struct ColumnInstance {
    center_x: i32,
    landing_y: i32,
    progress: f32, // 0.0 ..= 1.0
    delay: f32,    // Staggered architectural settling across wide spans
}

const BAYER_4X4: [[u8; 4]; 4] = [
    [0, 8, 2, 10],
    [12, 4, 14, 6],
    [3, 11, 1, 9],
    [15, 7, 13, 5],
];

pub struct PillarsTheme {
    win_rect: Rectangle,
    columns: Vec<ColumnInstance>,
    pub ledge_mode: PillarLedgeMode,
    pub fade_style: PillarFadeStyle,
    mature: bool,
    bounds: Option<Rectangle>,
}

impl PillarsTheme {
    const MIN_HEIGHT: i32 = 16;
    const STONE_HIGHLIGHT: Color = Color::rgba(0xEE, 0xEC, 0xE4, 0xFF);
    const STONE_LIT: Color = Color::rgba(0xD8, 0xD4, 0xC8, 0xFF);
    const STONE_MID: Color = Color::rgba(0xBA, 0xB5, 0xA6, 0xFF);
    const STONE_FLUTE: Color = Color::rgba(0x8E, 0x89, 0x7C, 0xFF);
    const STONE_SHADOW: Color = Color::rgba(0x6C, 0x68, 0x5D, 0xFF);

    pub fn new(
        win_rect: Rectangle,
        screen_rect: Rectangle,
        lower_ledges: &[Rectangle],
        ledge_mode: PillarLedgeMode,
        fade_style: PillarFadeStyle,
    ) -> Self {
        let mut columns = Vec::new();
        let w = win_rect.dx();
        if w >= 36 {
            let left_x = win_rect.min.x + 10;
            let right_x = win_rect.max.x - 10;
            let span = (right_x - left_x).max(0);
            let segments = ((span + 95) / 190).max(1);

            for i in 0..=segments {
                let cx = if segments == 0 {
                    (left_x + right_x) / 2
                } else {
                    left_x + (span * i) / segments
                };
                let landing_y = Self::resolve_landing_y(
                    win_rect.max.y,
                    cx,
                    screen_rect,
                    lower_ledges,
                    ledge_mode,
                );
                if landing_y - win_rect.max.y >= Self::MIN_HEIGHT {
                    // Corner pilasters settle slightly ahead of interior shafts
                    let is_corner = i == 0 || i == segments;
                    columns.push(ColumnInstance {
                        center_x: cx,
                        landing_y,
                        progress: 0.0,
                        delay: if is_corner { 0.0 } else { 0.12 },
                    });
                }
            }
        }

        let mature = columns.is_empty();
        let mut theme = Self {
            win_rect,
            columns,
            ledge_mode,
            fade_style,
            mature,
            bounds: None,
        };
        theme.recompute_bounds();
        theme
    }

    fn resolve_landing_y(
        top_y: i32,
        center_x: i32,
        screen_rect: Rectangle,
        lower_ledges: &[Rectangle],
        mode: PillarLedgeMode,
    ) -> i32 {
        let mut best_y = screen_rect.max.y;
        if mode == PillarLedgeMode::WindowLedges {
            for ledge in lower_ledges {
                if ledge.min.y >= top_y + Self::MIN_HEIGHT
                    && ledge.min.y < best_y
                    && (center_x - 6) >= ledge.min.x
                    && (center_x + 6) <= ledge.max.x
                {
                    best_y = ledge.min.y;
                }
            }
        }
        best_y
    }

    /// Re-evaluates supporting ledges when another desktop window moves or closes.
    /// Returns the dirty damage rectangle if any column had to dematerialize and re-drop.
    pub fn sync_ledges(
        &mut self,
        screen_rect: Rectangle,
        lower_ledges: &[Rectangle],
    ) -> Option<Rectangle> {
        let mut dirty = None;
        for col in &mut self.columns {
            let next_y = Self::resolve_landing_y(
                self.win_rect.max.y,
                col.center_x,
                screen_rect,
                lower_ledges,
                self.ledge_mode,
            );
            if next_y != col.landing_y {
                let max_y = col.landing_y.max(next_y);
                dirty = union_rect(
                    dirty,
                    Rectangle::from_coords(
                        col.center_x - 8,
                        self.win_rect.max.y,
                        col.center_x + 8,
                        max_y,
                    ),
                );
                col.landing_y = next_y;
                col.progress = 0.0;
                self.mature = false;
            }
        }
        if dirty.is_some() {
            self.recompute_bounds();
        }
        dirty
    }

    pub fn step(&mut self, dt_ms: u32) -> bool {
        if self.mature {
            return false;
        }
        let delta = (dt_ms as f32) * 0.00018; // ~5.5s full architectural materialization
        let mut all_done = true;
        let mut any_changed = false;

        for col in &mut self.columns {
            if col.delay > 0.0 {
                col.delay = (col.delay - delta).max(0.0);
                all_done = false;
            } else if col.progress < 1.0 {
                col.progress = (col.progress + delta).min(1.0);
                any_changed = true;
                if col.progress < 1.0 {
                    all_done = false;
                }
            }
        }
        self.mature = all_done;
        any_changed
    }

    fn recompute_bounds(&mut self) {
        let mut b = None;
        for col in &self.columns {
            if col.landing_y - self.win_rect.max.y >= Self::MIN_HEIGHT {
                b = union_rect(
                    b,
                    Rectangle::from_coords(
                        col.center_x - 8,
                        self.win_rect.max.y,
                        col.center_x + 8,
                        col.landing_y,
                    ),
                );
            }
        }
        self.bounds = b;
    }

    pub fn paint<B: OrnamentBackend>(&self, clip: Rectangle, backend: &mut B) {
        let top_y = self.win_rect.max.y;
        for col in &self.columns {
            if col.progress <= 0.0 || col.landing_y - top_y < Self::MIN_HEIGHT {
                continue;
            }
            // Stage 1 (0.0..0.40): Capital & Plinth crystallize first
            let cap_alpha = (col.progress / 0.40).clamp(0.0, 1.0);
            // Stage 2 (0.25..1.00): Fluted shaft fills between capital and plinth
            let shaft_alpha = ((col.progress - 0.25) / 0.75).clamp(0.0, 1.0);

            let cx = col.center_x;
            let bot_y = col.landing_y;

            // Capital: Abacus (14x2), Echinus (12x2), Necking groove (10x1)
            self.paint_stone_band(
                Rectangle::from_coords(cx - 7, top_y, cx + 7, top_y + 2),
                Self::STONE_LIT,
                Self::STONE_SHADOW,
                cap_alpha,
                clip,
                backend,
            );
            self.paint_stone_band(
                Rectangle::from_coords(cx - 6, top_y + 2, cx + 6, top_y + 4),
                Self::STONE_MID,
                Self::STONE_SHADOW,
                cap_alpha,
                clip,
                backend,
            );
            self.paint_stone_band(
                Rectangle::from_coords(cx - 5, top_y + 4, cx + 5, top_y + 5),
                Self::STONE_SHADOW,
                Self::STONE_SHADOW,
                cap_alpha,
                clip,
                backend,
            );

            // Plinth / Attic Base: Torus (12x2) + Plinth block (14x3)
            self.paint_stone_band(
                Rectangle::from_coords(cx - 6, bot_y - 5, cx + 6, bot_y - 3),
                Self::STONE_LIT,
                Self::STONE_SHADOW,
                cap_alpha,
                clip,
                backend,
            );
            self.paint_stone_band(
                Rectangle::from_coords(cx - 7, bot_y - 3, cx + 7, bot_y),
                Self::STONE_MID,
                Self::STONE_SHADOW,
                cap_alpha,
                clip,
                backend,
            );

            // Fluted Shaft (10px wide: 5 vertical 2px flutes/arrises)
            let shaft_top = top_y + 5;
            let shaft_bot = bot_y - 5;
            if shaft_alpha > 0.0 && shaft_bot > shaft_top {
                let flute_cols = [
                    Self::STONE_HIGHLIGHT,
                    Self::STONE_FLUTE,
                    Self::STONE_LIT,
                    Self::STONE_FLUTE,
                    Self::STONE_SHADOW,
                ];
                for (f_idx, &f_col) in flute_cols.iter().enumerate() {
                    let fx0 = cx - 5 + (f_idx as i32) * 2;
                    let strip = Rectangle::from_coords(fx0, shaft_top, fx0 + 2, shaft_bot);
                    self.emit_faded_rect(strip, f_col, shaft_alpha, clip, backend);
                }
            }
        }
    }

    fn paint_stone_band<B: OrnamentBackend>(
        &self,
        rect: Rectangle,
        lit: Color,
        right_bevel: Color,
        alpha: f32,
        clip: Rectangle,
        backend: &mut B,
    ) {
        if rect.dx() <= 2 {
            self.emit_faded_rect(rect, lit, alpha, clip, backend);
            return;
        }
        let body = Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x - 2, rect.max.y);
        let bevel = Rectangle::from_coords(rect.max.x - 2, rect.min.y, rect.max.x, rect.max.y);
        self.emit_faded_rect(body, lit, alpha, clip, backend);
        self.emit_faded_rect(bevel, right_bevel, alpha, clip, backend);
    }

    fn emit_faded_rect<B: OrnamentBackend>(
        &self,
        rect: Rectangle,
        color: Color,
        alpha: f32,
        clip: Rectangle,
        backend: &mut B,
    ) {
        let Some(vis) = rect.clip(clip) else {
            return;
        };
        if alpha >= 0.999 {
            backend.fill_pixel_rect(vis, color);
            return;
        }
        match self.fade_style {
            PillarFadeStyle::SmoothAlpha => {
                backend.fill_pixel_rect(vis, with_alpha(color, alpha));
            }
            PillarFadeStyle::RetroBayerDither => {
                let level = (alpha * 16.0) as u8;
                if level == 0 {
                    return;
                }
                for y in vis.min.y..vis.max.y {
                    let row = &BAYER_4X4[(y.rem_euclid(4)) as usize];
                    let mut run_x0: Option<i32> = None;
                    for x in vis.min.x..vis.max.x {
                        let on = level > row[(x.rem_euclid(4)) as usize];
                        match (on, run_x0) {
                            (true, None) => run_x0 = Some(x),
                            (false, Some(x0)) => {
                                backend.fill_pixel_rect(
                                    Rectangle::from_coords(x0, y, x, y + 1),
                                    color,
                                );
                                run_x0 = None;
                            }
                            _ => {}
                        }
                    }
                    if let Some(x0) = run_x0 {
                        backend.fill_pixel_rect(
                            Rectangle::from_coords(x0, y, vis.max.x, y + 1),
                            color,
                        );
                    }
                }
            }
        }
    }
}

// =============================================================================
// 5. Theme 3: Vector Architectural Font-Serif Construction Sketches
// =============================================================================

#[derive(Copy, Clone, Debug)]
struct CubicBezier {
    p0: Vec2,
    p1: Vec2,
    p2: Vec2,
    p3: Vec2,
    w_start: f32,
    w_end: f32,
}

impl CubicBezier {
    #[inline]
    fn eval(&self, t: f32) -> Vec2 {
        let u = 1.0 - t;
        let tt = t * t;
        let uu = u * u;
        let uuu = uu * u;
        let ttt = tt * t;
        Vec2::new(
            uuu * self.p0.x
                + 3.0 * uu * t * self.p1.x
                + 3.0 * u * tt * self.p2.x
                + ttt * self.p3.x,
            uuu * self.p0.y
                + 3.0 * uu * t * self.p1.y
                + 3.0 * u * tt * self.p2.y
                + ttt * self.p3.y,
        )
    }

    fn sample_partial(&self, t_max: f32, steps: usize, pts: &mut Vec<Vec2>, ws: &mut Vec<f32>) {
        pts.clear();
        ws.clear();
        if t_max <= 0.001 || steps == 0 {
            return;
        }
        for i in 0..=steps {
            let u = (i as f32) / (steps as f32);
            let t = u * t_max.clamp(0.0, 1.0);
            pts.push(self.eval(t));
            ws.push(self.w_start + (self.w_end - self.w_start) * t);
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct GuideArc {
    center: Vec2,
    radius: f32,
    start_angle: f32,
    sweep_angle: f32,
}

#[derive(Clone, Debug)]
struct CornerSerifPlate {
    hairlines: [(Vec2, Vec2); 3], // Horizontal overshoot, vertical overshoot, serif slab limit
    fillet_circle: GuideArc,      // Primary bracket tangent circle
    quadrant_arc: GuideArc,       // Secondary corner compass arc
    bracket_curve: CubicBezier,   // Concave fillet joining stem border to serif tip
    cupped_terminal: CubicBezier, // Slightly cupped Roman serif base stroke
}

pub struct SerifSketchTheme {
    win_rect: Rectangle,
    plates: [CornerSerifPlate; 4],
    progress: f32, // 0.0 ..= 1.0 across the 3 drafting passes
    bounds: Rectangle,
}

impl SerifSketchTheme {
    const GUIDE_GRAPHITE: Color = Color::rgba(0x5A, 0x69, 0x78, 0x78);
    const COMPASS_BLUE: Color = Color::rgba(0x3B, 0x66, 0x8C, 0x88);
    const SERIF_INK: Color = Color::rgba(0x1E, 0x22, 0x29, 0xE8);

    pub fn new(win_id: u32, win_rect: Rectangle) -> Self {
        let mut rng = Rng64::seeded(win_id, win_rect, 0x5345_5249_4653);
        let proj = 18.0 + rng.next_f32() * 5.0; // Serif horizontal projection (18..23 px)
        let drop = 20.0 + rng.next_f32() * 6.0; // Vertical bracket tangency depth
        let slab = 2.5;                         // Tip thickness before bracket swell
        let radius = 11.0 + rng.next_f32() * 3.0;

        let corners = [
            (win_rect.min.x as f32, win_rect.min.y as f32, -1.0f32, -1.0f32), // Top-Left
            (win_rect.max.x as f32, win_rect.min.y as f32, 1.0f32, -1.0f32),  // Top-Right
            (win_rect.min.x as f32, win_rect.max.y as f32, -1.0f32, 1.0f32),  // Bottom-Left
            (win_rect.max.x as f32, win_rect.max.y as f32, 1.0f32, 1.0f32),   // Bottom-Right
        ];

        let plates = corners.map(|(cx, cy, sx, sy)| {
            // `sy < 0` at top (interior is +y => -sy); `sy > 0` at bottom (interior is -y => -sy).
            let in_y = -sy;
            let overshoot = proj + 11.0;

            let h_line = (Vec2::new(cx, cy), Vec2::new(cx + sx * overshoot, cy));
            let v_line = (Vec2::new(cx, cy), Vec2::new(cx, cy + sy * (overshoot * 0.85)));
            let tip_tick = (
                Vec2::new(cx + sx * proj, cy + sy * 5.0),
                Vec2::new(cx + sx * proj, cy + in_y * (slab + 6.0)),
            );

            // Tangent guide circle tucked inside the exterior serif bracket pocket
            let fillet_center = Vec2::new(cx + sx * radius, cy + in_y * (slab + radius));
            let fillet_circle = GuideArc {
                center: fillet_center,
                radius,
                start_angle: 0.0,
                sweep_angle: TAU,
            };

            // Exterior corner quadrant compass sweep
            let start_ang = match (sx > 0.0, sy > 0.0) {
                (false, false) => PI,          // Top-Left quadrant: PI .. 1.5*PI
                (true, false) => -FRAC_PI_2,   // Top-Right quadrant: -0.5*PI .. 0
                (false, true) => FRAC_PI_2,    // Bottom-Left quadrant: 0.5*PI .. PI
                (true, true) => 0.0,           // Bottom-Right quadrant: 0 .. 0.5*PI
            };
            let quadrant_arc = GuideArc {
                center: Vec2::new(cx, cy),
                radius: proj * 0.72,
                start_angle: start_ang,
                sweep_angle: FRAC_PI_2,
            };

            // Smooth bracket cubic Bezier from vertical window stem out to serif tip
            let bracket_curve = CubicBezier {
                p0: Vec2::new(cx + sx * 0.5, cy + in_y * drop),
                p1: Vec2::new(cx + sx * 0.8, cy + in_y * (slab + radius * 0.45)),
                p2: Vec2::new(cx + sx * (proj * 0.42), cy + in_y * slab),
                p3: Vec2::new(cx + sx * proj, cy + in_y * slab),
                w_start: 1.1,
                w_end: 1.6,
            };

            // Slightly cupped Roman terminal along `y = cy` (bows 1.4px into exterior `sy`)
            let cupped_terminal = CubicBezier {
                p0: Vec2::new(cx, cy + sy * 0.5),
                p1: Vec2::new(cx + sx * (proj * 0.35), cy + sy * 1.4),
                p2: Vec2::new(cx + sx * (proj * 0.72), cy + sy * 1.4),
                p3: Vec2::new(cx + sx * proj, cy + in_y * slab),
                w_start: 1.5,
                w_end: 1.2,
            };

            CornerSerifPlate {
                hairlines: [h_line, v_line, tip_tick],
                fillet_circle,
                quadrant_arc,
                bracket_curve,
                cupped_terminal,
            }
        });

        let pad = 38;
        let bounds = Rectangle::from_coords(
            win_rect.min.x - pad,
            win_rect.min.y - pad,
            win_rect.max.x + pad,
            win_rect.max.y + pad,
        );

        Self {
            win_rect,
            plates,
            progress: 0.0,
            bounds,
        }
    }

    pub fn is_mature(&self) -> bool {
        self.progress >= 1.0
    }

    pub fn step(&mut self, dt_ms: u32) -> bool {
        if self.progress >= 1.0 {
            return false;
        }
        self.progress = (self.progress + (dt_ms as f32) * 0.00014).min(1.0);
        true
    }

    pub fn paint<B: OrnamentBackend>(&self, clip: Rectangle, backend: &mut B) {
        if self.bounds.clip(clip).is_none() || self.progress <= 0.0 {
            return;
        }

        let pass1_t = (self.progress / 0.32).clamp(0.0, 1.0);
        let pass2_t = ((self.progress - 0.22) / 0.40).clamp(0.0, 1.0);
        let pass3_t = ((self.progress - 0.52) / 0.48).clamp(0.0, 1.0);

        let mut pts = Vec::with_capacity(32);
        let mut ws = Vec::with_capacity(32);

        for plate in &self.plates {
            // Pass 1: Architectural overshoot hairlines & limit ticks
            if pass1_t > 0.0 {
                for &(a, b) in &plate.hairlines {
                    let tip = a.lerp(b, pass1_t);
                    backend.stroke_tapered_path(&[a, tip], &[0.8, 0.6], Self::GUIDE_GRAPHITE);
                }
            }

            // Pass 2: Compass guide circles + center pin crosshairs
            if pass2_t > 0.0 {
                Self::stroke_partial_arc(
                    &plate.fillet_circle,
                    pass2_t,
                    0.75,
                    Self::COMPASS_BLUE,
                    &mut pts,
                    &mut ws,
                    backend,
                );
                Self::stroke_partial_arc(
                    &plate.quadrant_arc,
                    pass2_t,
                    0.70,
                    Self::GUIDE_GRAPHITE,
                    &mut pts,
                    &mut ws,
                    backend,
                );
                // 5px compass pin crosshair at fillet circle center
                let c = plate.fillet_circle.center;
                backend.stroke_tapered_path(
                    &[Vec2::new(c.x - 2.5, c.y), Vec2::new(c.x + 2.5, c.y)],
                    &[0.7, 0.7],
                    Self::COMPASS_BLUE,
                );
                backend.stroke_tapered_path(
                    &[Vec2::new(c.x, c.y - 2.5), Vec2::new(c.x, c.y + 2.5)],
                    &[0.7, 0.7],
                    Self::COMPASS_BLUE,
                );
            }

            // Pass 3: Bracketed & cupped Roman serif ink strokes
            if pass3_t > 0.0 {
                let bracket_u = (pass3_t / 0.65).clamp(0.0, 1.0);
                plate
                    .bracket_curve
                    .sample_partial(bracket_u, 18, &mut pts, &mut ws);
                if pts.len() >= 2 {
                    backend.stroke_tapered_path(&pts, &ws, Self::SERIF_INK);
                }

                let cup_u = ((pass3_t - 0.35) / 0.65).clamp(0.0, 1.0);
                if cup_u > 0.0 {
                    plate
                        .cupped_terminal
                        .sample_partial(cup_u, 14, &mut pts, &mut ws);
                    if pts.len() >= 2 {
                        backend.stroke_tapered_path(&pts, &ws, Self::SERIF_INK);
                    }
                }
            }
        }
    }

    fn stroke_partial_arc<B: OrnamentBackend>(
        arc: &GuideArc,
        frac: f32,
        width: f32,
        color: Color,
        pts: &mut Vec<Vec2>,
        ws: &mut Vec<f32>,
        backend: &mut B,
    ) {
        pts.clear();
        ws.clear();
        let steps = 20usize;
        let max_ang = arc.sweep_angle * frac.clamp(0.0, 1.0);
        if max_ang.abs() < 0.02 {
            return;
        }
        for i in 0..=steps {
            let theta = arc.start_angle + max_ang * ((i as f32) / (steps as f32));
            let (s, c) = sin_cos_f32(theta);
            pts.push(Vec2::new(
                arc.center.x + arc.radius * c,
                arc.center.y + arc.radius * s,
            ));
            ws.push(width);
        }
        backend.stroke_tapered_path(pts, ws, color);
    }
}

// =============================================================================
// 6. Theme 4: Growing Clothoid (Euler-Spiral) Filigree & C/S-Scrollwork
// =============================================================================

#[derive(Copy, Clone, Debug, Default)]
struct GridCell {
    owner_id: u16, // 0 = empty, u16::MAX = window interior, 1.. = tendril_id + 1
    step_idx: u16,
}

#[derive(Clone, Debug)]
struct ClothoidTendril {
    id: u16,
    parent_id: u16,
    depth: u8,
    points: Vec<Vec2>,
    theta: f32,
    kappa: f32,
    sigma: f32, // Linear rate of curvature change d(kappa)/ds
    s_accum: f32,
    turn_accum: f32,
    next_bud_turn: f32,
    max_steps: usize,
    base_width: f32,
    finial_steps_left: Option<u8>,
    finished: bool,
}

pub struct FiligreeTheme {
    win_rect: Rectangle,
    rng: Rng64,
    tendrils: Vec<ClothoidTendril>,
    grid: Vec<GridCell>,
    grid_origin: Point,
    grid_w: usize,
    grid_h: usize,
    bounds: Rectangle,
    mature: bool,
}

impl FiligreeTheme {
    const MARGIN: i32 = 64;
    const CELL_PX: i32 = 3;
    const STEP_DS: f32 = 1.5;

    const SCROLL_PRIMARY: Color = Color::rgba(0x2C, 0x35, 0x3E, 0xE6);
    const SCROLL_FILIGREE: Color = Color::rgba(0x4E, 0x5D, 0x6C, 0xCC);
    const FINIAL_ACCENT: Color = Color::rgba(0x7A, 0x64, 0x3E, 0xD8);

    pub fn new(win_id: u32, win_rect: Rectangle) -> Self {
        let mut rng = Rng64::seeded(win_id, win_rect, 0x4649_4C49_4752);
        let bounds = Rectangle::from_coords(
            win_rect.min.x - Self::MARGIN,
            win_rect.min.y - Self::MARGIN,
            win_rect.max.x + Self::MARGIN,
            win_rect.max.y + Self::MARGIN,
        );
        let grid_w = ((bounds.dx() + Self::CELL_PX - 1) / Self::CELL_PX).max(1) as usize;
        let grid_h = ((bounds.dy() + Self::CELL_PX - 1) / Self::CELL_PX).max(1) as usize;
        let mut grid = vec![GridCell::default(); grid_w * grid_h];

        // Mark `win_rect` interior as off-limits in the occupancy grid
        for gy in 0..grid_h {
            let py = bounds.min.y + (gy as i32) * Self::CELL_PX + 1;
            for gx in 0..grid_w {
                let px = bounds.min.x + (gx as i32) * Self::CELL_PX + 1;
                if win_rect.contains(Point::new(px, py)) {
                    grid[gy * grid_w + gx].owner_id = u16::MAX;
                }
            }
        }

        let mut theme = Self {
            win_rect,
            rng,
            tendrils: Vec::with_capacity(32),
            grid,
            grid_origin: bounds.min,
            grid_w,
            grid_h,
            bounds,
            mature: win_rect.dx() < 24 || win_rect.dy() < 24,
        };

        if !theme.mature {
            theme.seed_border_stems();
        }
        theme
    }

    /// Seeds primary stems tangent to all four borders so curls peel directly out of the frame.
    fn seed_border_stems(&mut self) {
        let w = self.win_rect.dx() as f32;
        let h = self.win_rect.dy() as f32;

        // Each tuple: (start_pos, border_tangent_angle, outward_normal)
        let anchors = [
            // Top edge: peel upward (-y) from two counter-flowing tangential stems
            (
                Vec2::new(
                    self.win_rect.min.x as f32 + w * 0.22,
                    self.win_rect.min.y as f32 - 1.0,
                ),
                0.0,
                Vec2::new(0.0, -1.0),
            ),
            (
                Vec2::new(
                    self.win_rect.min.x as f32 + w * 0.78,
                    self.win_rect.min.y as f32 - 1.0,
                ),
                PI,
                Vec2::new(0.0, -1.0),
            ),
            // Bottom edge: peel downward (+y)
            (
                Vec2::new(
                    self.win_rect.min.x as f32 + w * 0.28,
                    self.win_rect.max.y as f32 + 1.0,
                ),
                PI,
                Vec2::new(0.0, 1.0),
            ),
            (
                Vec2::new(
                    self.win_rect.min.x as f32 + w * 0.72,
                    self.win_rect.max.y as f32 + 1.0,
                ),
                0.0,
                Vec2::new(0.0, 1.0),
            ),
            // Left edge: peel westward (-x)
            (
                Vec2::new(
                    self.win_rect.min.x as f32 - 1.0,
                    self.win_rect.min.y as f32 + h * 0.35,
                ),
                FRAC_PI_2,
                Vec2::new(-1.0, 0.0),
            ),
            // Right edge: peel eastward (+x)
            (
                Vec2::new(
                    self.win_rect.max.x as f32 + 1.0,
                    self.win_rect.min.y as f32 + h * 0.65,
                ),
                -FRAC_PI_2,
                Vec2::new(1.0, 0.0),
            ),
        ];

        for (pos, theta0, n_out) in anchors {
            let (ty, tx) = sin_cos_f32(theta0);
            // Cross product `tx * n_out.y - ty * n_out.x` selects outward turning sign in +y-down space
            let turn_sign = if (tx * n_out.y - ty * n_out.x) >= 0.0 {
                1.0
            } else {
                -1.0
            };
            let sigma_mag = 0.0014 + self.rng.next_f32() * 0.0006;
            let id = (self.tendrils.len() as u16) + 1;
            self.stamp_grid(pos, id, 0);
            self.tendrils.push(ClothoidTendril {
                id,
                parent_id: 0,
                depth: 0,
                points: vec![pos],
                theta: theta0,
                kappa: turn_sign * 0.004,
                sigma: turn_sign * sigma_mag,
                s_accum: 0.0,
                turn_accum: 0.0,
                next_bud_turn: 1.35 + self.rng.next_f32() * 0.35,
                max_steps: self.rng.range_i32(48, 68) as usize,
                base_width: 2.1,
                finial_steps_left: None,
                finished: false,
            });
        }
    }

    pub fn is_mature(&self) -> bool {
        self.mature
    }

    pub fn step(&mut self, _dt_ms: u32) -> bool {
        if self.mature {
            return false;
        }

        let mut any_advanced = false;
        let mut buds: Vec<ClothoidTendril> = Vec::new();
        let current_count = self.tendrils.len();

        for idx in 0..current_count {
            if self.tendrils[idx].finished {
                continue;
            }
            any_advanced = true;

            // Integrate clothoid one micro-step `ds` using midpoint curvature
            let ds = Self::STEP_DS;
            let (next_pt, next_theta, next_kappa, dtheta_abs, step_idx, id, parent_id) = {
                let t = &self.tendrils[idx];
                let last = *t.points.last().unwrap_or(&Vec2::new(0.0, 0.0));
                let mid_theta = t.theta + t.kappa * (0.5 * ds) + 0.5 * t.sigma * (0.25 * ds * ds);
                let (sin_m, cos_m) = sin_cos_f32(mid_theta);
                let candidate = Vec2::new(last.x + cos_m * ds, last.y + sin_m * ds);
                let dtheta = t.kappa * ds + 0.5 * t.sigma * ds * ds;
                (
                    candidate,
                    t.theta + dtheta,
                    t.kappa + t.sigma * ds,
                    dtheta.abs(),
                    t.points.len() as u16,
                    t.id,
                    t.parent_id,
                )
            };

            // Check window exclusion & spatial kissing against neighboring scrolls
            if self.hits_obstacle(next_pt, id, parent_id, step_idx) {
                let t = &mut self.tendrils[idx];
                match t.finial_steps_left {
                    None if t.points.len() >= 8 => {
                        // Curl sharply inward into a tight volute finial instead of crossing
                        t.sigma *= 2.6;
                        t.kappa *= 1.45;
                        t.finial_steps_left = Some(3);
                    }
                    _ => {
                        t.finished = true;
                    }
                }
                continue;
            }

            self.stamp_grid(next_pt, id, step_idx);
            let t = &mut self.tendrils[idx];
            t.points.push(next_pt);
            t.theta = next_theta;
            t.kappa = next_kappa;
            t.s_accum += ds;
            t.turn_accum += dtheta_abs;

            if let Some(rem) = t.finial_steps_left {
                if rem <= 1 {
                    t.finished = true;
                    continue;
                }
                t.finial_steps_left = Some(rem - 1);
            }

            if t.points.len() >= t.max_steps || t.turn_accum >= TAU * 1.45 {
                t.finished = true;
                continue;
            }

            // Bud a counter-curling C/S-scroll off the convex outer spine
            if t.depth < 2
                && self.tendrils.len() + buds.len() < 28
                && t.finial_steps_left.is_none()
                && t.turn_accum >= t.next_bud_turn
            {
                t.next_bud_turn += 1.65;
                let (sin_t, cos_t) = sin_cos_f32(t.theta);
                let turn_sign = if t.sigma >= 0.0 { 1.0 } else { -1.0 };
                // Inward normal is `turn_sign * (-sin_t, cos_t)`; outer spine is its negation
                let out_nx = -turn_sign * (-sin_t);
                let out_ny = -turn_sign * cos_t;
                let bud_origin = Vec2::new(next_pt.x + out_nx * 1.4, next_pt.y + out_ny * 1.4);

                let bud_id = (self.tendrils.len() + buds.len() + 1) as u16;
                let child_depth = t.depth + 1;
                let child_sigma = -t.sigma * (1.28 + self.rng.next_f32() * 0.25);
                buds.push(ClothoidTendril {
                    id: bud_id,
                    parent_id: t.id,
                    depth: child_depth,
                    points: vec![bud_origin],
                    theta: t.theta,
                    kappa: -turn_sign * 0.005,
                    sigma: child_sigma,
                    s_accum: 0.0,
                    turn_accum: 0.0,
                    next_bud_turn: 1.45,
                    max_steps: (t.max_steps * 2) / 3,
                    base_width: (t.base_width * 0.72).max(0.95),
                    finial_steps_left: None,
                    finished: false,
                });
            }
        }

        for bud in buds {
            if let Some(&p0) = bud.points.first() {
                self.stamp_grid(p0, bud.id, 0);
            }
            self.tendrils.push(bud);
        }

        if !any_advanced || self.tendrils.iter().all(|t| t.finished) {
            self.mature = true;
        }
        any_advanced
    }

    fn hits_obstacle(&self, pt: Vec2, id: u16, parent_id: u16, step_idx: u16) -> bool {
        let px = floor_i32(pt.x);
        let py = floor_i32(pt.y);
        if !self.bounds.inset(2).contains(Point::new(px, py)) {
            return true;
        }
        // Keep tendrils outside `win_rect` (allowing 2px tangential clearance after peel-off)
        let guard = if step_idx <= 4 {
            self.win_rect
        } else {
            self.win_rect.inset(-2)
        };
        if guard.contains(Point::new(px, py)) {
            return true;
        }

        let gx = (px - self.grid_origin.x) / Self::CELL_PX;
        let gy = (py - self.grid_origin.y) / Self::CELL_PX;
        if gx < 0 || gy < 0 || (gx as usize) >= self.grid_w || (gy as usize) >= self.grid_h {
            return true;
        }

        // Probe 3x3 neighborhood in occupancy grid for tangential kissing
        let x0 = (gx - 1).max(0) as usize;
        let x1 = ((gx + 1) as usize).min(self.grid_w - 1);
        let y0 = (gy - 1).max(0) as usize;
        let y1 = ((gy + 1) as usize).min(self.grid_h - 1);

        for cy in y0..=y1 {
            for cx in x0..=x1 {
                let cell = self.grid[cy * self.grid_w + cx];
                if cell.owner_id == 0 {
                    continue;
                }
                if cell.owner_id == u16::MAX {
                    if step_idx > 4 {
                        return true;
                    }
                    continue;
                }
                // Ignore own recent trail (<= 7 steps) so consecutive 1.5px steps don't self-block
                if cell.owner_id == id && step_idx.saturating_sub(cell.step_idx) <= 7 {
                    continue;
                }
                // Ignore parent's spine during initial 6-step tangential peel
                if cell.owner_id == parent_id && step_idx <= 6 {
                    continue;
                }
                return true;
            }
        }
        false
    }

    fn stamp_grid(&mut self, pt: Vec2, owner_id: u16, step_idx: u16) {
        let gx = (floor_i32(pt.x) - self.grid_origin.x) / Self::CELL_PX;
        let gy = (floor_i32(pt.y) - self.grid_origin.y) / Self::CELL_PX;
        if gx >= 0 && gy >= 0 && (gx as usize) < self.grid_w && (gy as usize) < self.grid_h {
            let idx = (gy as usize) * self.grid_w + (gx as usize);
            if self.grid[idx].owner_id == 0 {
                self.grid[idx] = GridCell { owner_id, step_idx };
            }
        }
    }

    pub fn paint<B: OrnamentBackend>(&self, clip: Rectangle, backend: &mut B) {
        if self.bounds.clip(clip).is_none() {
            return;
        }
        let mut widths = Vec::with_capacity(80);
        for t in &self.tendrils {
            if t.points.len() < 2 {
                continue;
            }
            widths.clear();
            let n = (t.points.len() - 1) as f32;
            for i in 0..t.points.len() {
                let u = (i as f32) / n;
                // Calligraphic copperplate swell: swells through mid-belly, tapers to needle finial
                let swell = sin_f32(PI * u);
                let w = (0.35 + 0.85 * swell) * t.base_width * (1.0 - 0.35 * u);
                widths.push(w.max(0.45));
            }
            let color = match t.depth {
                0 => Self::SCROLL_PRIMARY,
                1 => Self::SCROLL_FILIGREE,
                _ => Self::FINIAL_ACCENT,
            };
            backend.stroke_tapered_path(&t.points, &widths, color);
        }
    }
}

// =============================================================================
// 7. `rio` Window Ornament Lifecycle State Machine & Compositor Manager
// =============================================================================

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ThemeKind {
    MossAndVines,
    SupportingPillars,
    ArchitecturalSerifs,
    GrowingFiligree,
}

pub enum ThemeGenerator {
    Moss(MossTheme),
    Pillars(PillarsTheme),
    Serifs(SerifSketchTheme),
    Filigree(FiligreeTheme),
}

impl ThemeGenerator {
    pub fn bounds(&self) -> Option<Rectangle> {
        match self {
            Self::Moss(m) => m.bounds,
            Self::Pillars(p) => p.bounds,
            Self::Serifs(s) => Some(s.bounds),
            Self::Filigree(f) => Some(f.bounds),
        }
    }

    pub fn is_fully_idle(&self, enable_vine_sway: bool) -> bool {
        match self {
            Self::Moss(m) => m.structural_mature && !enable_vine_sway,
            Self::Pillars(p) => p.mature,
            Self::Serifs(s) => s.is_mature(),
            Self::Filigree(f) => f.is_mature(),
        }
    }

    pub fn step(&mut self, dt_ms: u32, enable_vine_sway: bool) -> bool {
        match self {
            Self::Moss(m) => m.step(dt_ms, enable_vine_sway),
            Self::Pillars(p) => p.step(dt_ms),
            Self::Serifs(s) => s.step(dt_ms),
            Self::Filigree(f) => f.step(dt_ms),
        }
    }

    pub fn paint<B: OrnamentBackend>(&self, clip: Rectangle, backend: &mut B) {
        match self {
            Self::Moss(m) => m.paint(clip, backend),
            Self::Pillars(p) => p.paint(clip, backend),
            Self::Serifs(s) => s.paint(clip, backend),
            Self::Filigree(f) => f.paint(clip, backend),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OrnamentPhase {
    /// Window is actively being dragged or resized; border art stays cleared.
    Sweeping,
    /// Window has stopped moving and is waiting out `dwell_delay_ms` before sprouting.
    Dormant { settled_at_ms: u64 },
    /// Procedural border art is actively growing on ambient ticks.
    Growing { last_tick_ms: u64 },
    /// Growth has completed; 0 Hz timer wakeups until moved or disturbed.
    Mature,
}

#[derive(Copy, Clone, Debug)]
pub struct OrnamentConfig {
    pub dwell_delay_ms: u64,
    pub growth_tick_ms: u64,
    pub enable_vine_sway: bool,
    pub pillar_ledge_mode: PillarLedgeMode,
    pub pillar_fade_style: PillarFadeStyle,
}

impl Default for OrnamentConfig {
    fn default() -> Self {
        Self {
            dwell_delay_ms: 10_000, // 10s stillness threshold before first pixel/curve
            growth_tick_ms: 125,    // 8 Hz ambient growth pulse
            enable_vine_sway: false,
            pillar_ledge_mode: PillarLedgeMode::WindowLedges,
            pillar_fade_style: PillarFadeStyle::RetroBayerDither,
        }
    }
}

pub struct WindowOrnamentEntry {
    pub win_id: u32,
    pub outer_rect: Rectangle, // Includes `rio`'s 4px window border
    pub z_index: u32,
    pub theme: ThemeKind,
    pub phase: OrnamentPhase,
    pub generator: Option<ThemeGenerator>,
}

pub struct RioOrnamentManager {
    pub config: OrnamentConfig,
    windows: BTreeMap<u32, WindowOrnamentEntry>,
}

impl RioOrnamentManager {
    pub fn new(config: OrnamentConfig) -> Self {
        Self {
            config,
            windows: BTreeMap::new(),
        }
    }

    /// Selects a default theme from `/dev/wsys/<id>/label` if per-app personalities are desired.
    pub fn theme_for_label(label: &str) -> ThemeKind {
        if label.contains("acme") || label.contains("sam") {
            ThemeKind::ArchitecturalSerifs
        } else if label.contains("stats")
            || label.contains("winwatch")
            || label.contains("faces")
        {
            ThemeKind::SupportingPillars
        } else if label.contains("page") || label.contains("proof") {
            ThemeKind::GrowingFiligree
        } else {
            ThemeKind::MossAndVines
        }
    }

    /// Registers a new stationary `rio` window (`outer_rect` includes the 4-pixel border).
    pub fn upsert_window(
        &mut self,
        win_id: u32,
        outer_rect: Rectangle,
        z_index: u32,
        theme: ThemeKind,
        now_ms: u64,
    ) {
        self.windows.insert(
            win_id,
            WindowOrnamentEntry {
                win_id,
                outer_rect,
                z_index,
                theme,
                phase: OrnamentPhase::Dormant {
                    settled_at_ms: now_ms,
                },
                generator: None,
            },
        );
    }

    /// Invoked when Button-1/2 border resize or Button-3 window move begins.
    /// Immediately clears ornament state and returns the dirty exterior damage rectangle.
    pub fn begin_interactive_sweep(
        &mut self,
        win_id: u32,
        screen_rect: Rectangle,
    ) -> Option<Rectangle> {
        let mut dirty = None;
        if let Some(entry) = self.windows.get_mut(&win_id) {
            if let Some(gen) = entry.generator.take() {
                dirty = gen.bounds();
            }
            entry.phase = OrnamentPhase::Sweeping;
        }
        if let Some(ld) = self.revalidate_all_pillars(screen_rect) {
            dirty = union_rect(dirty, ld);
        }
        dirty
    }

    /// Invoked on `/dev/wsys/<id>/wctl` move/resize or live drag motion.
    /// Sheds any active border art immediately and restarts the dwell timer once stationary.
    pub fn on_geometry_changed(
        &mut self,
        win_id: u32,
        new_outer_rect: Rectangle,
        screen_rect: Rectangle,
        now_ms: u64,
    ) -> Option<Rectangle> {
        let mut dirty = None;
        if let Some(entry) = self.windows.get_mut(&win_id) {
            if entry.outer_rect == new_outer_rect
                && !matches!(entry.phase, OrnamentPhase::Sweeping)
            {
                return None;
            }
            if let Some(gen) = entry.generator.take() {
                dirty = gen.bounds();
            }
            entry.outer_rect = new_outer_rect;
            if !matches!(entry.phase, OrnamentPhase::Sweeping) {
                entry.phase = OrnamentPhase::Dormant {
                    settled_at_ms: now_ms,
                };
            }
        }
        if let Some(ld) = self.revalidate_all_pillars(screen_rect) {
            dirty = union_rect(dirty, ld);
        }
        dirty
    }

    /// Invoked on mouse button release after a `rio` move/resize sweep finishes.
    pub fn end_interactive_sweep(
        &mut self,
        win_id: u32,
        final_outer_rect: Rectangle,
        screen_rect: Rectangle,
        now_ms: u64,
    ) -> Option<Rectangle> {
        let mut dirty = None;
        if let Some(entry) = self.windows.get_mut(&win_id) {
            if let Some(gen) = entry.generator.take() {
                dirty = gen.bounds();
            }
            entry.outer_rect = final_outer_rect;
            entry.phase = OrnamentPhase::Dormant {
                settled_at_ms: now_ms,
            };
        }
        if let Some(ld) = self.revalidate_all_pillars(screen_rect) {
            dirty = union_rect(dirty, ld);
        }
        dirty
    }

    pub fn remove_window(&mut self, win_id: u32, screen_rect: Rectangle) -> Option<Rectangle> {
        let mut dirty = self
            .windows
            .remove(&win_id)
            .and_then(|e| e.generator)
            .and_then(|g| g.bounds());
        if let Some(ld) = self.revalidate_all_pillars(screen_rect) {
            dirty = union_rect(dirty, ld);
        }
        dirty
    }

    /// Advances procedural growth across settled windows and returns exterior damage rects.
    pub fn tick(&mut self, now_ms: u64, screen_rect: Rectangle) -> Vec<Rectangle> {
        let stationary_ledges = self.collect_stationary_rects(None);
        let win_ids: Vec<u32> = self.windows.keys().copied().collect();
        let mut dirty_rects = Vec::new();

        for id in win_ids {
            let Some(entry) = self.windows.get_mut(&id) else {
                continue;
            };
            match entry.phase {
                OrnamentPhase::Sweeping | OrnamentPhase::Mature => {}
                OrnamentPhase::Dormant { settled_at_ms } => {
                    if now_ms.saturating_sub(settled_at_ms) >= self.config.dwell_delay_ms {
                        let ledges: Vec<Rectangle> = stationary_ledges
                            .iter()
                            .copied()
                            .filter(|&r| r != entry.outer_rect)
                            .collect();
                        let mut gen = Self::instantiate_generator(
                            entry.win_id,
                            entry.outer_rect,
                            entry.theme,
                            screen_rect,
                            &ledges,
                            &self.config,
                        );
                        let _ = gen.step(
                            self.config.growth_tick_ms as u32,
                            self.config.enable_vine_sway,
                        );
                        if let Some(b) = gen.bounds().and_then(|r| r.clip(screen_rect)) {
                            dirty_rects.push(b);
                        }
                        entry.phase = if gen.is_fully_idle(self.config.enable_vine_sway) {
                            OrnamentPhase::Mature
                        } else {
                            OrnamentPhase::Growing {
                                last_tick_ms: now_ms,
                            }
                        };
                        entry.generator = Some(gen);
                    }
                }
                OrnamentPhase::Growing { last_tick_ms } => {
                    let elapsed = now_ms.saturating_sub(last_tick_ms);
                    if elapsed >= self.config.growth_tick_ms {
                        if let Some(gen) = entry.generator.as_mut() {
                            if gen.step(elapsed as u32, self.config.enable_vine_sway) {
                                if let Some(b) = gen.bounds().and_then(|r| r.clip(screen_rect)) {
                                    dirty_rects.push(b);
                                }
                            }
                            entry.phase = if gen.is_fully_idle(self.config.enable_vine_sway) {
                                OrnamentPhase::Mature
                            } else {
                                OrnamentPhase::Growing {
                                    last_tick_ms: now_ms,
                                }
                            };
                        }
                    }
                }
            }
        }
        dirty_rects
    }

    /// Computes the next deadline for `rio`'s event loop (`None` => 0 Hz wakeups when idle).
    pub fn next_wakeup_ms(&self, _now_ms: u64) -> Option<u64> {
        let mut earliest: Option<u64> = None;
        for entry in self.windows.values() {
            let candidate = match entry.phase {
                OrnamentPhase::Dormant { settled_at_ms } => {
                    Some(settled_at_ms.saturating_add(self.config.dwell_delay_ms))
                }
                OrnamentPhase::Growing { last_tick_ms } => {
                    Some(last_tick_ms.saturating_add(self.config.growth_tick_ms))
                }
                OrnamentPhase::Sweeping | OrnamentPhase::Mature => None,
            };
            if let Some(t) = candidate {
                earliest = Some(earliest.map_or(t, |cur| cur.min(t)));
            }
        }
        earliest
    }

    /// Paints `win_id`'s exterior ornament during `rio`'s back-to-front Z-order pass,
    /// right before drawing `win_id`'s 4-pixel border and client surface.
    pub fn paint_window_ornament<B: OrnamentBackend>(
        &self,
        win_id: u32,
        clip: Rectangle,
        backend: &mut B,
    ) {
        if let Some(gen) = self.windows.get(&win_id).and_then(|e| e.generator.as_ref()) {
            gen.paint(clip, backend);
        }
    }

    /// Ornaments stay transparent to mouse hit-testing; only `outer_rect` captures input.
    pub fn hit_test_window(&self, pt: Point) -> Option<u32> {
        self.windows
            .values()
            .filter(|w| w.outer_rect.contains(pt))
            .max_by_key(|w| w.z_index)
            .map(|w| w.win_id)
    }

    fn collect_stationary_rects(&self, exclude_id: Option<u32>) -> Vec<Rectangle> {
        self.windows
            .values()
            .filter(|w| {
                Some(w.win_id) != exclude_id && !matches!(w.phase, OrnamentPhase::Sweeping)
            })
            .map(|w| w.outer_rect)
            .collect()
    }

    fn revalidate_all_pillars(&mut self, screen_rect: Rectangle) -> Option<Rectangle> {
        let ids: Vec<u32> = self.windows.keys().copied().collect();
        let mut total_dirty = None;

        for id in ids {
            let ledges = self.collect_stationary_rects(Some(id));
            if let Some(entry) = self.windows.get_mut(&id) {
                if let Some(ThemeGenerator::Pillars(pillars)) = entry.generator.as_mut() {
                    if let Some(d) = pillars.sync_ledges(screen_rect, &ledges) {
                        total_dirty = union_rect(total_dirty, d);
                        if matches!(entry.phase, OrnamentPhase::Mature) {
                            entry.phase = OrnamentPhase::Growing { last_tick_ms: 0 };
                        }
                    }
                }
            }
        }
        total_dirty
    }

    fn instantiate_generator(
        win_id: u32,
        outer_rect: Rectangle,
        theme: ThemeKind,
        screen_rect: Rectangle,
        stationary_ledges: &[Rectangle],
        cfg: &OrnamentConfig,
    ) -> ThemeGenerator {
        match theme {
            ThemeKind::MossAndVines => ThemeGenerator::Moss(MossTheme::new(win_id, outer_rect)),
            ThemeKind::SupportingPillars => ThemeGenerator::Pillars(PillarsTheme::new(
                outer_rect,
                screen_rect,
                stationary_ledges,
                cfg.pillar_ledge_mode,
                cfg.pillar_fade_style,
            )),
            ThemeKind::ArchitecturalSerifs => {
                ThemeGenerator::Serifs(SerifSketchTheme::new(win_id, outer_rect))
            }
            ThemeKind::GrowingFiligree => {
                ThemeGenerator::Filigree(FiligreeTheme::new(win_id, outer_rect))
            }
        }
    }
}

// =============================================================================
// 8. Software Fallback Adapter (Stamps Vector Paths onto `r9-draw` Pixel Grids)
// =============================================================================

/// Helper for `/dev/draw` software surfaces when `#G` Venus `PaintedPath` is unavailable:
/// rasterizes variable-width polylines into crisp pixel boxes via `fill_rect` FnMut.
pub struct SoftwareDrawAdapter<F: FnMut(Rectangle, Color)> {
    pub fill_fn: F,
}

impl<F: FnMut(Rectangle, Color)> OrnamentBackend for SoftwareDrawAdapter<F> {
    #[inline]
    fn fill_pixel_rect(&mut self, rect: Rectangle, color: Color) {
        (self.fill_fn)(rect, color);
    }

    fn stroke_tapered_path(&mut self, points: &[Vec2], widths: &[f32], color: Color) {
        if points.len() < 2 {
            return;
        }
        for i in 0..(points.len() - 1) {
            let a = points[i];
            let b = points[i + 1];
            let w0 = widths.get(i).copied().unwrap_or(1.0);
            let w1 = widths.get(i + 1).copied().unwrap_or(w0);
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let steps = (ceil_i32(dx.abs().max(dy.abs())) * 2).max(1);
            for s in 0..=steps {
                let t = (s as f32) / (steps as f32);
                let px = a.x + dx * t;
                let py = a.y + dy * t;
                let r = (w0 + (w1 - w0) * t) * 0.5;
                let x0 = floor_i32(px - r);
                let y0 = floor_i32(py - r);
                let x1 = ceil_i32(px + r).max(x0 + 1);
                let y1 = ceil_i32(py + r).max(y0 + 1);
                (self.fill_fn)(Rectangle::from_coords(x0, y0, x1, y1), color);
            }
        }
    }
}

// =============================================================================
// 9. Unit Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct RecordingBackend {
        pixel_rects: Vec<(Rectangle, Color)>,
        paths: Vec<(Vec<Vec2>, Vec<f32>, Color)>,
    }

    impl OrnamentBackend for RecordingBackend {
        fn fill_pixel_rect(&mut self, rect: Rectangle, color: Color) {
            self.pixel_rects.push((rect, color));
        }
        fn stroke_tapered_path(&mut self, points: &[Vec2], widths: &[f32], color: Color) {
            self.paths.push((points.to_vec(), widths.to_vec(), color));
        }
    }

    const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 1280, 800);

    #[test]
    fn dwell_gate_holds_back_art_and_move_immediately_sheds() {
        let mut mgr = RioOrnamentManager::new(OrnamentConfig {
            dwell_delay_ms: 5_000,
            growth_tick_ms: 100,
            ..OrnamentConfig::default()
        });
        let win = Rectangle::from_coords(200, 150, 500, 350);
        mgr.upsert_window(1, win, 10, ThemeKind::MossAndVines, 0);

        // Before 5,000 ms dwell: zero damage and zero draw primitives
        assert!(mgr.tick(4_900, SCREEN).is_empty());
        let mut rec = RecordingBackend::default();
        mgr.paint_window_ornament(1, SCREEN, &mut rec);
        assert!(rec.pixel_rects.is_empty());

        // Cross dwell threshold: transitions Dormant -> Growing and draws moss pixels
        assert!(!mgr.tick(5_000, SCREEN).is_empty());
        for t in (5_100..=7_000).step_by(100) {
            mgr.tick(t, SCREEN);
        }
        mgr.paint_window_ornament(1, SCREEN, &mut rec);
        assert!(!rec.pixel_rects.is_empty());

        // Moving the window immediately clears ornament art and returns damage bounds
        let moved = Rectangle::from_coords(240, 180, 540, 380);
        let shed_dirty = mgr.on_geometry_changed(1, moved, SCREEN, 7_050);
        assert!(shed_dirty.is_some());

        rec.pixel_rects.clear();
        mgr.paint_window_ornament(1, SCREEN, &mut rec);
        assert!(rec.pixel_rects.is_empty());
    }

    #[test]
    fn moss_mushrooms_and_vines_stay_strictly_outside_window_rect() {
        let win = Rectangle::from_coords(300, 200, 620, 420);
        let mut moss = MossTheme::new(7, win);
        for _ in 0..110 {
            moss.step(125, true);
        }

        let mut rec = RecordingBackend::default();
        moss.paint(SCREEN, &mut rec);
        assert!(rec.pixel_rects.len() > 40);

        for (r, _) in &rec.pixel_rects {
            assert_eq!(
                r.clip(win),
                None,
                "Moss/mushroom/vine pixel {r:?} intruded into window interior {win:?}"
            );
        }
    }

    #[test]
    fn pillars_land_on_lower_window_ledge_and_regrow_when_ledge_moves() {
        let mut mgr = RioOrnamentManager::new(OrnamentConfig {
            dwell_delay_ms: 1_000,
            growth_tick_ms: 200,
            ..OrnamentConfig::default()
        });
        let upper = Rectangle::from_coords(200, 100, 420, 260);
        let lower_ledge = Rectangle::from_coords(150, 480, 500, 700);

        mgr.upsert_window(1, upper, 2, ThemeKind::SupportingPillars, 0);
        mgr.upsert_window(2, lower_ledge, 1, ThemeKind::MossAndVines, 0);

        for t in (1_000..=8_000).step_by(200) {
            mgr.tick(t, SCREEN);
        }

        // Verify upper window's pillars stopped cleanly on `lower_ledge.min.y` (480)
        let mut rec = RecordingBackend::default();
        mgr.paint_window_ornament(1, SCREEN, &mut rec);
        assert!(!rec.pixel_rects.is_empty());
        let max_painted_y = rec.pixel_rects.iter().map(|(r, _)| r.max.y).max().unwrap();
        assert_eq!(max_painted_y, lower_ledge.min.y);

        // Move `lower_ledge` out from underneath -> pillars reset and re-extend to floor (800)
        let shifted = Rectangle::from_coords(700, 480, 1050, 700);
        assert!(mgr.on_geometry_changed(2, shifted, SCREEN, 8_100).is_some());

        for t in (8_200..=15_500).step_by(200) {
            mgr.tick(t, SCREEN);
        }
        rec.pixel_rects.clear();
        mgr.paint_window_ornament(1, SCREEN, &mut rec);
        let new_max_y = rec.pixel_rects.iter().map(|(r, _)| r.max.y).max().unwrap();
        assert_eq!(new_max_y, SCREEN.max.y);
    }

    #[test]
    fn serif_and_filigree_vectors_grow_outside_window_and_reach_0hz_maturity() {
        let mut mgr = RioOrnamentManager::new(OrnamentConfig {
            dwell_delay_ms: 500,
            growth_tick_ms: 100,
            enable_vine_sway: false,
            ..OrnamentConfig::default()
        });
        let w_serif = Rectangle::from_coords(120, 120, 380, 320);
        let w_filigree = Rectangle::from_coords(520, 160, 820, 400);

        mgr.upsert_window(10, w_serif, 1, ThemeKind::ArchitecturalSerifs, 0);
        mgr.upsert_window(11, w_filigree, 2, ThemeKind::GrowingFiligree, 0);

        for t in (500..=18_000).step_by(100) {
            mgr.tick(t, SCREEN);
        }

        // Once mature, `next_wakeup_ms` returns None so idle desktop burns 0 timer ticks
        assert_eq!(mgr.next_wakeup_ms(18_000), None);

        let mut rec_s = RecordingBackend::default();
        mgr.paint_window_ornament(10, SCREEN, &mut rec_s);
        assert!(rec_s.paths.len() >= 20);
        let inner_s = w_serif.inset(1);
        for (pts, _, _) in &rec_s.paths {
            for p in pts {
                assert!(!inner_s.contains(Point::new(floor_i32(p.x), floor_i32(p.y))));
            }
        }

        let mut rec_f = RecordingBackend::default();
        mgr.paint_window_ornament(11, SCREEN, &mut rec_f);
        assert!(rec_f.paths.len() >= 6); // 6 primary border stems + budded C/S-scrolls
        let inner_f = w_filigree.inset(1);
        for (pts, _, _) in &rec_f.paths {
            for p in pts {
                assert!(!inner_f.contains(Point::new(floor_i32(p.x), floor_i32(p.y))));
            }
        }
    }
}
```

---

## 5\. Compositor & Event-Loop Integration in `sys/src/cmd/rio/`

Integrating `RioOrnamentManager` into `rio` touches three targeted call sites without altering `/dev/wsys` client semantics or `r9SL` Wayland window surfaces:

### 5.1 Back-to-Front Z-Order Compositor Pass

Paint each window's exterior ornament right *before* painting its 4-pixel `rio` border and client image. Higher Z-order windows drawn later in the pass naturally occlude any background moss, pillars, serifs, or filigree:

```rust
// Inside `rio`'s back-to-front repaint loop (`damage_clip: Rectangle`):
for win in windows_sorted_back_to_front {
    // 1. Paint exterior ornament behind the 4px frame (using `#G` Venus or software adapter)
    {
        let mut adapter = SoftwareDrawAdapter {
            fill_fn: |r, col| display.screen.fill_rect(r, col),
        };
        ornaments.paint_window_ornament(win.id, damage_clip, &mut adapter);
    }

    // 2. Classic 4px `rio` border + client `/dev/draw` surface draw cleanly on top
    display.screen.border(win.outer_rect, 4, win.border_color);
    display.screen.draw(
        win.outer_rect.inset(4),
        &win.client_img,
        None,
        Point::new(0, 0),
    );
}
display.flush();
```

When `#G` Venus / `r9-gpui` hardware compositing is active, implement `OrnamentBackend::stroke_tapered_path` directly via GPUI `PathBuilder` / `PaintedPath` triangle-strip ribbons so `SerifSketchTheme` and `FiligreeTheme` render with full hardware anti-aliasing.

### 5.2 Interactive Sweep & `/dev/wsys/<id>/wctl` Geometry Hooks

* **Interactive Move / Resize Start (`/dev/mouse` Button 1/2 border grab or Button 3 `Move`/`Resize`):** Call `ornaments.begin_interactive_sweep(win_id, screen_rect)` and union the returned `Option<Rectangle>` into `rio`'s frame damage accumulator so the old border art clears on the very first drag frame.
* **Interactive Sweep Release:** Call `ornaments.end_interactive_sweep(win_id, final_outer_rect, screen_rect, now_ms)` to arm `OrnamentPhase::Dormant { settled_at_ms: now_ms }`.
* **Programmatic `/dev/wsys/<id>/wctl` `move` / `resize` / `current`:** Call `ornaments.on_geometry_changed(win_id, new_outer_rect, screen_rect, now_ms)` on geometry mutations (note that `z_index` focus raises without `outer_rect` movement preserve existing growth undisturbed, or optionally reset if desired).
* **Window Exit / `Delete`:** Call `ornaments.remove_window(win_id, screen_rect)` so any upper-window pillars resting on the deleted window's ledge automatically dematerialize and re-extend to the next lower ledge or screen floor.

### 5.3 Zero-Idle Event-Loop Deadline Multiplexing

Query `ornaments.next_wakeup_ms(now_ms)` before blocking in `rio`'s event dispatcher:

* If `Some(deadline_ms)`, arm the poll/timer timeout for `deadline_ms.saturating_sub(now_ms)` and feed the `Vec<Rectangle>` returned by `ornaments.tick(now_ms, screen_rect)` into `rio`'s compositor damage list.
* If `None`, block indefinitely on `/dev/mouse`, `/dev/cons`, and `/dev/wsys` with `0 Hz` timer overhead.

---

## 6\. Verification & Symmetric QEMU Gate Checklist

| Gate / Check | Command / Verification Procedure | Pass Criteria |
| :---- | :---- | :---- |
| **1\. Host Unit & Invariant Suite** | `rustc --test sys/src/cmd/rio/src/ornament.rs -o /tmp/ornament_test && /tmp/ornament_test` | All 4 tests pass: dwell gate holds back growth, moves shed cleanly, no pixel/curve intrudes into `win_rect`, stacked pillar ledges re-drop on lower window move, and `next_wakeup_ms` reaches `None` (`0 Hz`) at maturity. |
| **2\. `#![forbid(unsafe_code)]` Audit** | `tools/retire-check` & `UNSAFE-AUDIT.md` check | Zero `unsafe` blocks added across `sys/src/cmd/rio/`. |
| **3\. Cross-Arch `a.out` Build (`x86_64` & `aarch64`)** | `cargo xtask build --pkg rio --arch x86_64` and `--arch aarch64` | Clean `#![no_std]` \+ `alloc` build linked against `r9-draw` on both architectures. |
| **4\. QEMU Framebuffer Smoke Gate (`gates/`)** | Boot `rio` with 4 stationary test windows (`rc`, `stats`, `acme`, `page`) under `dwellDelayMs = 1000`; capture `/dev/screen` CRC before dwell (`t = 500ms`), after growth (`t = 6000ms`), and immediately after writing `move -x +20` to `/dev/wsys/1/wctl`. | `t = 500ms` matches austere 4 px `rio` borders; `t = 6000ms` exhibits non-zero exterior ornament pixels around all 4 windows with untouched interior client CRCs; `wctl` move restores austere border immediately. |

&nbsp;
