//! Deterministic moss, mushroom, and hanging-vine ornament theme.

use r9_desktop_config::{OrnamentTheme, Rgba};
use r9_draw::geom::{Point, Rectangle};

use super::math::{REFERENCE_QUANTUM_MS, Rng64, sin_f32};
use super::raster::push_rect;
use super::{
    MAX_CATCH_UP_MS, MAX_MOSS_BORDER_CELLS, MAX_MUSHROOMS_PER_WINDOW,
    MAX_PROCEDURAL_QUANTA_PER_TICK, MAX_VINES_PER_WINDOW, OrnamentOverflow, OrnamentQuad,
    ResourceRequest, ThemeContext, ThemeGenerator,
};

const SALT: u64 = 0x4D4F_5353;
const MAX_PLANNED_SPORES: usize = 4;
const MAX_PLANNED_VINES: usize = 4;
const MUSHROOM_CAP: usize = if MAX_MUSHROOMS_PER_WINDOW < 7 {
    MAX_MUSHROOMS_PER_WINDOW
} else {
    7
};
const VINE_CAP: usize = if MAX_VINES_PER_WINDOW < MAX_PLANNED_VINES {
    MAX_VINES_PER_WINDOW
} else {
    MAX_PLANNED_VINES
};
const MAX_VINE_TARGET_LEN: usize = 48;
const TAU: f32 = core::f32::consts::TAU;
const SWAY_RATE: f32 = 0.0012;

const MOSS_SHADOW: Rgba = Rgba::rgb(0x27, 0x46, 0x26);
const MOSS_MID: Rgba = Rgba::rgb(0x46, 0x74, 0x39);
const LICHEN_TIP: Rgba = Rgba::rgb(0x7B, 0xA8, 0x58);
const STEM_CREAM: Rgba = Rgba::rgb(0xE8, 0xDF, 0xC8);
const CAP_RUST: Rgba = Rgba::rgb(0xB9, 0x47, 0x34);
const CAP_OCHRE: Rgba = Rgba::rgb(0xC6, 0x86, 0x36);
const SPOT_IVORY: Rgba = Rgba::rgb(0xFA, 0xF5, 0xE6);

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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum MushroomKind {
    Pinhead,
    SpottedCap,
    ShelfLeft,
    ShelfRight,
}

#[derive(Copy, Clone, Debug)]
struct MushroomInstance {
    anchor: Point,
    kind: MushroomKind,
    maturity: u8,
    warm_tint: bool,
}

#[derive(Clone, Debug)]
struct VineStrand {
    root_x: i32,
    dx_offsets: Vec<i8>,
    target_len: usize,
    sway_phase: f32,
}

#[derive(Copy, Clone, Debug)]
struct VineSpec {
    root_x: i32,
    target_len: usize,
    sway_phase: f32,
}

#[derive(Copy, Clone, Debug)]
struct InitPlan {
    w: usize,
    h: usize,
    spores: [usize; MAX_PLANNED_SPORES],
    spore_count: usize,
    vines: [VineSpec; MAX_PLANNED_VINES],
    vine_count: usize,
    rng: Rng64,
}

#[derive(Debug)]
pub struct MossTheme {
    win_rect: Rectangle,
    rng: Rng64,
    top_moss: Vec<u8>,
    top_snapshot: Vec<u8>,
    left_moss: Vec<u8>,
    right_moss: Vec<u8>,
    left_reach: usize,
    right_reach: usize,
    mushrooms: Vec<MushroomInstance>,
    vines: Vec<VineStrand>,
    ticks: u32,
    remainder_ms: u64,
    sway_ms: u64,
    structural_mature: bool,
}

fn checked_add(a: usize, b: usize) -> Result<usize, OrnamentOverflow> {
    a.checked_add(b).ok_or(OrnamentOverflow::CollectionBudget)
}

fn checked_mul(a: usize, b: usize) -> Result<usize, OrnamentOverflow> {
    a.checked_mul(b).ok_or(OrnamentOverflow::CollectionBudget)
}

fn reserve_exact<T>(
    vec: &mut Vec<T>,
    capacity: usize,
) -> Result<(), OrnamentOverflow> {
    if capacity > 0 {
        vec.try_reserve_exact(capacity)
            .map_err(|_| OrnamentOverflow::CollectionBudget)?;
    }
    Ok(())
}

impl MossTheme {
    fn dims(outer: Rectangle) -> Result<(usize, usize), OrnamentOverflow> {
        let dx = outer.max.x as i64 - outer.min.x as i64;
        let dy = outer.max.y as i64 - outer.min.y as i64;
        if dx <= 0 || dy <= 0 {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        let w = usize::try_from(dx).map_err(|_| OrnamentOverflow::CollectionBudget)?;
        let h = usize::try_from(dy).map_err(|_| OrnamentOverflow::CollectionBudget)?;
        let cells = w
            .checked_add(h)
            .and_then(|v| v.checked_add(h))
            .ok_or(OrnamentOverflow::CollectionBudget)?;
        if cells > MAX_MOSS_BORDER_CELLS {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        Ok((w, h))
    }

    fn make_plan(ctx: &ThemeContext<'_>) -> Result<InitPlan, OrnamentOverflow> {
        let outer = ctx.outer.canonical();
        let (w, h) = Self::dims(ctx.outer)?;
        let mut rng = Rng64::seeded(ctx.id, outer, SALT);

        let mut spores = [0usize; MAX_PLANNED_SPORES];
        let mut spore_count = 0usize;
        if w >= 8 {
            let _ = rng.range_i32(2, 4);
            // Fixed three distinct columns keep admission stats independent of WinId.
            for _ in 0..3usize {
                let base = (rng.next_u32() as usize) % w;
                let idx = (0..3usize)
                    .map(|probe| (base + probe) % w)
                    .find(|cand| !spores[..spore_count].contains(cand))
                    .unwrap_or(base);
                spores[spore_count] = idx;
                spore_count += 1;
            }
        }

        let mut vines = [VineSpec {
            root_x: 0,
            target_len: 0,
            sway_phase: 0.0,
        }; MAX_PLANNED_VINES];
        let mut vine_count = 0usize;
        if w >= 24 {
            let count = (rng.range_i32(2, 4) as usize)
                .min(VINE_CAP)
                .min(MAX_VINES_PER_WINDOW);
            let margin = 4.min((w as i32) / 4);
            let rx_min = outer.min.x;
            let rx_max = outer.max.x.saturating_sub(1);
            for i in 0..count {
                let raw = if i == 0 {
                    outer.min.x.saturating_add(rng.range_i32(margin, margin + 10))
                } else if i == 1 {
                    outer.max.x.saturating_sub(rng.range_i32(margin + 1, margin + 12))
                } else {
                    rng.range_i32(
                        outer.min.x.saturating_add(margin),
                        outer.max.x.saturating_sub(margin).saturating_sub(1),
                    )
                };
                let root_x = if rx_min <= rx_max {
                    raw.clamp(rx_min, rx_max)
                } else {
                    rx_min
                };
                let target_len =
                    (rng.range_i32(18, MAX_VINE_TARGET_LEN as i32).max(0) as usize).max(1);
                let sway_phase = rng.next_f32() * TAU;
                vines[vine_count] = VineSpec {
                    root_x,
                    target_len,
                    sway_phase,
                };
                vine_count += 1;
            }
        }

        Ok(InitPlan {
            w,
            h,
            spores,
            spore_count,
            vines,
            vine_count,
            rng,
        })
    }

    fn request_bytes(w: usize, h: usize) -> Result<usize, OrnamentOverflow> {
        let top_bytes = checked_mul(w, 2)?;
        let side_bytes = checked_mul(h, 2)?;
        let mushroom_bytes =
            checked_mul(MUSHROOM_CAP, core::mem::size_of::<MushroomInstance>())?;
        let (vine_bytes, dx_bytes) = if w >= 24 {
            (
                checked_mul(VINE_CAP, core::mem::size_of::<VineStrand>())?,
                checked_mul(VINE_CAP, MAX_VINE_TARGET_LEN)?,
            )
        } else {
            (0, 0)
        };
        let mut bytes = core::mem::size_of::<Self>();
        bytes = checked_add(bytes, top_bytes)?;
        bytes = checked_add(bytes, side_bytes)?;
        bytes = checked_add(bytes, mushroom_bytes)?;
        bytes = checked_add(bytes, vine_bytes)?;
        bytes = checked_add(bytes, dx_bytes)?;
        Ok(bytes)
    }

    fn push_mushroom(&mut self, mushroom: MushroomInstance) -> Result<(), OrnamentOverflow> {
        if self.mushrooms.len() >= MUSHROOM_CAP
            || self.mushrooms.len() >= MAX_MUSHROOMS_PER_WINDOW
            || self.mushrooms.len() >= self.mushrooms.capacity()
        {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        self.mushrooms.push(mushroom);
        Ok(())
    }

    fn try_spawn_mushroom(&mut self) -> Result<(), OrnamentOverflow> {
        let w = self.top_moss.len();
        if self.rng.next_f32() < 0.65 && w > 12 {
            let idx = self.rng.range_i32(4, (w as i32) - 5) as usize;
            if self.top_moss[idx] >= 3 {
                let px = self.win_rect.min.x.saturating_add(idx as i32);
                let py = self
                    .win_rect
                    .min
                    .y
                    .saturating_sub(self.top_moss[idx] as i32);
                let too_close = self.mushrooms.iter().any(|m| {
                    (m.anchor.x as i64 - px as i64).abs() < 12
                        && (m.anchor.y as i64 - py as i64).abs() < 10
                });
                if !too_close {
                    let warm_tint = self.rng.next_f32() < 0.45;
                    self.push_mushroom(MushroomInstance {
                        anchor: Point::new(px, py),
                        kind: MushroomKind::Pinhead,
                        maturity: 10,
                        warm_tint,
                    })?;
                }
            }
        } else if self.left_reach > 14 {
            let ry = self.rng.range_i32(6, (self.left_reach as i32) - 5) as usize;
            if self.left_moss[ry] >= 2 {
                let py = self.win_rect.min.y.saturating_add(ry as i32);
                let px = self
                    .win_rect
                    .min
                    .x
                    .saturating_sub(self.left_moss[ry] as i32);
                let too_close = self
                    .mushrooms
                    .iter()
                    .any(|m| (m.anchor.y as i64 - py as i64).abs() < 10);
                if !too_close {
                    self.push_mushroom(MushroomInstance {
                        anchor: Point::new(px, py),
                        kind: MushroomKind::ShelfLeft,
                        maturity: 25,
                        warm_tint: true,
                    })?;
                }
            }
        } else if self.right_reach > 14 {
            let ry = self.rng.range_i32(6, (self.right_reach as i32) - 5) as usize;
            if self.right_moss[ry] >= 2 {
                let py = self.win_rect.min.y.saturating_add(ry as i32);
                let px = self
                    .win_rect
                    .max
                    .x
                    .saturating_add(self.right_moss[ry] as i32);
                let too_close = self
                    .mushrooms
                    .iter()
                    .any(|m| (m.anchor.y as i64 - py as i64).abs() < 10);
                if !too_close {
                    self.push_mushroom(MushroomInstance {
                        anchor: Point::new(px, py),
                        kind: MushroomKind::ShelfRight,
                        maturity: 25,
                        warm_tint: true,
                    })?;
                }
            }
        }
        Ok(())
    }

    fn step_quantum(&mut self) -> Result<(), OrnamentOverflow> {
        let w = self.top_moss.len();
        let h = self.left_moss.len();
        if w < 8 || h < 8 {
            self.structural_mature = true;
            return Ok(());
        }

        self.ticks = self.ticks.saturating_add(1);
        self.top_snapshot.copy_from_slice(&self.top_moss);
        let attempts = (w / 10).clamp(3, 18);
        for _ in 0..attempts {
            let idx = (self.rng.next_u32() as usize) % w;
            let cur = self.top_snapshot[idx];
            let left_n = if idx > 0 { self.top_snapshot[idx - 1] } else { 0 };
            let right_n = if idx + 1 < w {
                self.top_snapshot[idx + 1]
            } else {
                0
            };
            if cur == 0 && (left_n > 0 || right_n > 0) {
                self.top_moss[idx] = 1;
            } else if cur > 0
                && cur < 4
                && (left_n >= cur || right_n >= cur || self.rng.next_f32() < 0.25)
            {
                let cap = if idx < (w * 3) / 5 { 5 } else { 4 };
                if cur < cap && self.rng.next_f32() < 0.45 {
                    self.top_moss[idx] = cur + 1;
                }
            }
        }

        if self.top_moss[0] >= 2 && self.left_reach < (h * 4) / 5 {
            if self.rng.next_f32() < 0.65 {
                self.left_moss[self.left_reach] = 1;
                self.left_reach += 1;
            }
            if self.left_reach > 2 {
                let k = (self.rng.next_u32() as usize) % self.left_reach;
                if self.left_moss[k] < 4 && self.rng.next_f32() < 0.45 {
                    self.left_moss[k] += 1;
                }
            }
        }
        if self.top_moss[w - 1] >= 2 && self.right_reach < (h * 3) / 4 {
            if self.rng.next_f32() < 0.55 {
                self.right_moss[self.right_reach] = 1;
                self.right_reach += 1;
            }
            if self.right_reach > 2 {
                let k = (self.rng.next_u32() as usize) % self.right_reach;
                if self.right_moss[k] < 3 && self.rng.next_f32() < 0.40 {
                    self.right_moss[k] += 1;
                }
            }
        }

        for mushroom in &mut self.mushrooms {
            if mushroom.maturity < 100 {
                mushroom.maturity = mushroom.maturity.saturating_add(8).min(100);
                if mushroom.kind == MushroomKind::Pinhead && mushroom.maturity >= 60 {
                    mushroom.kind = MushroomKind::SpottedCap;
                }
            }
        }
        if self.mushrooms.len() < MUSHROOM_CAP
            && self.mushrooms.len() < MAX_MUSHROOMS_PER_WINDOW
            && self.ticks.is_multiple_of(6)
        {
            self.try_spawn_mushroom()?;
        }

        if self.ticks >= 16 {
            for i in 0..self.vines.len() {
                let len = self.vines[i].dx_offsets.len();
                let target = self.vines[i].target_len;
                if len < target && self.rng.next_f32() < 0.55 {
                    let prev_dx = self.vines[i].dx_offsets.last().copied().unwrap_or(0);
                    let step_dx = (self.rng.range_i32(-1, 1) as i8 + prev_dx).clamp(-3, 3);
                    if len >= self.vines[i].dx_offsets.capacity() {
                        return Err(OrnamentOverflow::CollectionBudget);
                    }
                    self.vines[i].dx_offsets.push(step_dx);
                }
            }
        }

        let top_cov = self.top_moss.iter().filter(|&&t| t > 0).count();
        let vines_done = self
            .vines
            .iter()
            .all(|v| v.dx_offsets.len() >= v.target_len);
        let fungi_done = self.mushrooms.iter().all(|m| m.maturity >= 100);
        if top_cov >= (w * 9) / 10 && vines_done && fungi_done && self.ticks > 80 {
            self.structural_mature = true;
        }
        Ok(())
    }

    #[inline]
    fn decode_sprite_color(code: u8, cap_col: Rgba) -> Option<Rgba> {
        match code {
            1 => Some(STEM_CREAM),
            2 => Some(cap_col),
            3 => Some(SPOT_IVORY),
            _ => None,
        }
    }

    fn sway_clock(&self) -> f32 {
        self.sway_ms as f32 * SWAY_RATE
    }
}

impl ThemeGenerator for MossTheme {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow> {
        let (w, h) = Self::dims(ctx.outer)?;
        Ok(ResourceRequest {
            bytes: Self::request_bytes(w, h)?,
            grid_bytes: 0,
        })
    }

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow> {
        if ctx.theme == OrnamentTheme::ByLabel {
            return Err(OrnamentOverflow::InvalidGeometry);
        }
        let plan = Self::make_plan(ctx)?;
        let request = Self::request_bytes(plan.w, plan.h)?;

        let mut top_moss = Vec::new();
        reserve_exact(&mut top_moss, plan.w)?;
        top_moss.resize(plan.w, 0);
        let mut top_snapshot = Vec::new();
        reserve_exact(&mut top_snapshot, plan.w)?;
        top_snapshot.resize(plan.w, 0);
        let mut left_moss = Vec::new();
        reserve_exact(&mut left_moss, plan.h)?;
        left_moss.resize(plan.h, 0);
        let mut right_moss = Vec::new();
        reserve_exact(&mut right_moss, plan.h)?;
        right_moss.resize(plan.h, 0);
        let mut mushrooms = Vec::new();
        reserve_exact(&mut mushrooms, MUSHROOM_CAP)?;

        for &idx in &plan.spores[..plan.spore_count] {
            if idx < top_moss.len() {
                top_moss[idx] = 1;
            }
        }

        let mut vines = Vec::new();
        if plan.w >= 24 {
            reserve_exact(&mut vines, VINE_CAP)?;
        }
        for spec in &plan.vines[..plan.vine_count] {
            let mut dx_offsets = Vec::new();
            reserve_exact(&mut dx_offsets, MAX_VINE_TARGET_LEN)?;
            if vines.len() >= vines.capacity() {
                return Err(OrnamentOverflow::CollectionBudget);
            }
            vines.push(VineStrand {
                root_x: spec.root_x,
                dx_offsets,
                target_len: spec.target_len,
                sway_phase: spec.sway_phase,
            });
        }

        let theme = Self {
            win_rect: ctx.outer.canonical(),
            rng: plan.rng,
            top_moss,
            top_snapshot,
            left_moss,
            right_moss,
            left_reach: 0,
            right_reach: 0,
            mushrooms,
            vines,
            ticks: 0,
            remainder_ms: 0,
            sway_ms: 0,
            structural_mature: plan.w < 8,
        };
        if theme.allocated_bytes() > request {
            return Err(OrnamentOverflow::CollectionBudget);
        }
        Ok(theme)
    }

    fn advance(&mut self, dt_ms: u64, _ctx: &ThemeContext<'_>) -> Result<(), OrnamentOverflow> {
        let clamped = dt_ms.min(MAX_CATCH_UP_MS);
        self.sway_ms = self.sway_ms.saturating_add(clamped);
        let total = self.remainder_ms.saturating_add(clamped);
        let whole = total / REFERENCE_QUANTUM_MS;
        self.remainder_ms = total % REFERENCE_QUANTUM_MS;
        let quanta = whole.min(MAX_PROCEDURAL_QUANTA_PER_TICK as u64);
        for _ in 0..quanta {
            if self.structural_mature {
                break;
            }
            self.step_quantum()?;
        }
        Ok(())
    }

    fn emit_quads(
        &mut self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let outer = self.win_rect;
        let min_x = outer.min.x;
        let min_y = outer.min.y;
        let max_x = outer.max.x;
        let max_y = outer.max.y;
        let w = self.top_moss.len() as i32;

        for layer in 0..5u8 {
            let y = min_y.saturating_sub(1 + layer as i32);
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
                        let col = if layer == 0 { MOSS_SHADOW } else { MOSS_MID };
                        let rect = Rectangle::from_coords(
                            min_x.saturating_add(s as i32),
                            y,
                            min_x.saturating_add(i as i32),
                            y.saturating_add(1),
                        );
                        push_rect(ctx.outer, ctx.screen, rect, col, out)?;
                    }
                    if present && is_tip {
                        let x = min_x.saturating_add(i as i32);
                        let rect = Rectangle::from_coords(
                            x,
                            y,
                            x.saturating_add(1),
                            y.saturating_add(1),
                        );
                        push_rect(ctx.outer, ctx.screen, rect, LICHEN_TIP, out)?;
                    }
                }
            }
            if let Some(s) = run_start {
                let col = if layer == 0 { MOSS_SHADOW } else { MOSS_MID };
                let rect = Rectangle::from_coords(
                    min_x.saturating_add(s as i32),
                    y,
                    min_x.saturating_add(w),
                    y.saturating_add(1),
                );
                push_rect(ctx.outer, ctx.screen, rect, col, out)?;
            }
        }

        for (ry, &th) in self.left_moss.iter().take(self.left_reach).enumerate() {
            if th == 0 {
                continue;
            }
            let y = min_y.saturating_add(ry as i32);
            let t = th as i32;
            if t > 1 {
                let rect = Rectangle::from_coords(
                    min_x.saturating_sub(t).saturating_add(1),
                    y,
                    min_x,
                    y.saturating_add(1),
                );
                push_rect(ctx.outer, ctx.screen, rect, MOSS_MID, out)?;
            }
            let x = min_x.saturating_sub(t);
            let rect = Rectangle::from_coords(x, y, x.saturating_add(1), y.saturating_add(1));
            push_rect(ctx.outer, ctx.screen, rect, LICHEN_TIP, out)?;
        }

        for (ry, &th) in self.right_moss.iter().take(self.right_reach).enumerate() {
            if th == 0 {
                continue;
            }
            let y = min_y.saturating_add(ry as i32);
            let t = th as i32;
            if t > 1 {
                let rect = Rectangle::from_coords(
                    max_x,
                    y,
                    max_x.saturating_add(t).saturating_sub(1),
                    y.saturating_add(1),
                );
                push_rect(ctx.outer, ctx.screen, rect, MOSS_SHADOW, out)?;
            }
            let x = max_x.saturating_add(t).saturating_sub(1);
            let rect = Rectangle::from_coords(x, y, x.saturating_add(1), y.saturating_add(1));
            push_rect(ctx.outer, ctx.screen, rect, MOSS_MID, out)?;
        }

        for mushroom in &self.mushrooms {
            let cap_col = if mushroom.warm_tint {
                CAP_OCHRE
            } else {
                CAP_RUST
            };
            match mushroom.kind {
                MushroomKind::Pinhead => {
                    for (r, row) in SPRITE_PINHEAD.iter().enumerate() {
                        for (c, &code) in row.iter().enumerate() {
                            if let Some(col) = Self::decode_sprite_color(code, cap_col) {
                                let px = mushroom.anchor.x.saturating_sub(1).saturating_add(c as i32);
                                let py = mushroom.anchor.y.saturating_sub(3).saturating_add(r as i32);
                                if py < outer.min.y {
                                    let rect = Rectangle::from_coords(
                                        px,
                                        py,
                                        px.saturating_add(1),
                                        py.saturating_add(1),
                                    );
                                    push_rect(ctx.outer, ctx.screen, rect, col, out)?;
                                }
                            }
                        }
                    }
                }
                MushroomKind::SpottedCap => {
                    for (r, row) in SPRITE_SPOTTED_CAP.iter().enumerate() {
                        for (c, &code) in row.iter().enumerate() {
                            if let Some(col) = Self::decode_sprite_color(code, cap_col) {
                                let px = mushroom.anchor.x.saturating_sub(3).saturating_add(c as i32);
                                let py = mushroom.anchor.y.saturating_sub(6).saturating_add(r as i32);
                                if py < outer.min.y {
                                    let rect = Rectangle::from_coords(
                                        px,
                                        py,
                                        px.saturating_add(1),
                                        py.saturating_add(1),
                                    );
                                    push_rect(ctx.outer, ctx.screen, rect, col, out)?;
                                }
                            }
                        }
                    }
                }
                MushroomKind::ShelfLeft => {
                    for (r, row) in SPRITE_SHELF_LEFT.iter().enumerate() {
                        for (c, &code) in row.iter().enumerate() {
                            if let Some(col) = Self::decode_sprite_color(code, cap_col) {
                                let px = mushroom.anchor.x.saturating_sub(5).saturating_add(c as i32);
                                let py = mushroom.anchor.y.saturating_sub(1).saturating_add(r as i32);
                                if px < outer.min.x {
                                    let rect = Rectangle::from_coords(
                                        px,
                                        py,
                                        px.saturating_add(1),
                                        py.saturating_add(1),
                                    );
                                    push_rect(ctx.outer, ctx.screen, rect, col, out)?;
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
                                let px = mushroom.anchor.x.saturating_add(mirror_c);
                                let py = mushroom.anchor.y.saturating_sub(1).saturating_add(r as i32);
                                if px >= outer.max.x {
                                    let rect = Rectangle::from_coords(
                                        px,
                                        py,
                                        px.saturating_add(1),
                                        py.saturating_add(1),
                                    );
                                    push_rect(ctx.outer, ctx.screen, rect, col, out)?;
                                }
                            }
                        }
                    }
                }
            }
        }

        let apply_sway = ctx.vine_sway && self.has_eligible_sway();
        let clock = self.sway_clock();
        for vine in &self.vines {
            let len = vine.dx_offsets.len();
            for (dy, &dx) in vine.dx_offsets.iter().enumerate() {
                let sway = if apply_sway && dy > 10 {
                    let s = sin_f32(clock + vine.sway_phase + (dy as f32) * 0.08);
                    if s > 0.55 {
                        1
                    } else if s < -0.55 {
                        -1
                    } else {
                        0
                    }
                } else {
                    0
                };
                let vx = vine.root_x.saturating_add(dx as i32).saturating_add(sway);
                let vy = max_y.saturating_add(dy as i32);
                let stem_col = if dy.saturating_add(2) >= len {
                    LICHEN_TIP
                } else {
                    MOSS_SHADOW
                };
                let rect = Rectangle::from_coords(vx, vy, vx.saturating_add(1), vy.saturating_add(1));
                push_rect(ctx.outer, ctx.screen, rect, stem_col, out)?;
                if dy >= 4 && dy % 6 == 0 && dy.saturating_add(2) < len {
                    let side = if (dy / 6) % 2 == 0 { -2 } else { 1 };
                    let lx = vx.saturating_add(side);
                    let rect =
                        Rectangle::from_coords(lx, vy, lx.saturating_add(2), vy.saturating_add(1));
                    push_rect(ctx.outer, ctx.screen, rect, LICHEN_TIP, out)?;
                }
            }
        }
        Ok(())
    }

    fn is_mature(&self) -> bool {
        self.structural_mature
    }

    fn has_eligible_sway(&self) -> bool {
        self.structural_mature
            && self
                .vines
                .iter()
                .any(|v| v.dx_offsets.len() > 8)
    }

    fn allocated_bytes(&self) -> usize {
        let mut bytes = core::mem::size_of::<Self>();
        bytes = bytes.saturating_add(self.top_moss.capacity());
        bytes = bytes.saturating_add(self.top_snapshot.capacity());
        bytes = bytes.saturating_add(self.left_moss.capacity());
        bytes = bytes.saturating_add(self.right_moss.capacity());
        bytes = bytes.saturating_add(
            self.mushrooms
                .capacity()
                .saturating_mul(core::mem::size_of::<MushroomInstance>()),
        );
        bytes = bytes.saturating_add(
            self.vines
                .capacity()
                .saturating_mul(core::mem::size_of::<VineStrand>()),
        );
        for vine in &self.vines {
            bytes = bytes.saturating_add(vine.dx_offsets.capacity());
        }
        bytes
    }

    fn grid_bytes(&self) -> usize {
        0
    }
}
