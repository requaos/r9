//! rio composition model: stacking, occlusion culling, sweep/cursor overlays,
//! damage coalescing, swapchain ownership, bounded frame scheduling and
//! software cursor compositing.
//!
//! The model is renderer-agnostic: [`CompositionModel::compose`] emits an
//! ordinary [`Scene`] for any [`ScenePresenter`](crate::presenter::ScenePresenter),
//! while [`CompositionTracker`] turns model changes and explicit invalidations
//! into bounded, coalesced damage rectangles. Damage is scheduling and
//! diagnostic input only; it never selects partial painting or partial scanout.
//! [`FrameScheduler`] bounds frame requests to depth one and separates them
//! from presentation completion. Backend GPU fences, vblank atomic flips and
//! display-release fences govern presentation; a fixed polling interval such
//! as rio's `FRAME_MS = 16` is only a damage poll cadence, never a vsync
//! guarantee. No hardware access is required.

use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};

use r9_draw::{Color, Point, Rectangle};

use crate::atlas::AtlasTile;
use crate::scene::{PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow};

/// Default maximum number of damage rectangles before coalescing to full screen.
pub const DEFAULT_DAMAGE_MAX_RECTS: usize = 8;
/// Default screen-area percentage at which damage coalesces to full screen.
pub const DEFAULT_DAMAGE_FULL_SCREEN_PERCENT: u32 = 60;

/// Bounded damage coalescing policy.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DamagePolicy {
    pub max_rects: usize,
    pub full_screen_percent: u32,
}

impl Default for DamagePolicy {
    fn default() -> Self {
        Self {
            max_rects: DEFAULT_DAMAGE_MAX_RECTS,
            full_screen_percent: DEFAULT_DAMAGE_FULL_SCREEN_PERCENT,
        }
    }
}

/// Counting snapshot for one accumulator.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct DamageStats {
    pub invalidations: u64,
    pub taken: u64,
    pub full_screen: u64,
}

/// Counting snapshot for a [`CompositionTracker`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct CompositionTrackerStats {
    pub updates: u64,
    pub damaged_frames: u64,
    pub full_repaints: u64,
    pub total_damage_rects: u64,
}

fn area(rect: Rectangle) -> u64 {
    let r = rect.canonical();
    u64::from(r.dx().max(0) as u32) * u64::from(r.dy().max(0) as u32)
}

fn touches_or_overlaps(a: Rectangle, b: Rectangle) -> bool {
    let a = a.canonical();
    let b = b.canonical();
    !a.is_empty()
        && !b.is_empty()
        && a.min.x <= b.max.x
        && b.min.x <= a.max.x
        && a.min.y <= b.max.y
        && b.min.y <= a.max.y
}

/// Clip, merge overlapping/touching rectangles, and coalesce to the full
/// screen when the count or area threshold is exceeded.
pub fn merge_damage_rects(
    rects: impl IntoIterator<Item = Rectangle>,
    screen: Rectangle,
    policy: DamagePolicy,
) -> Vec<Rectangle> {
    let screen = screen.canonical();
    if screen.is_empty() {
        return Vec::new();
    }
    let mut clipped: Vec<Rectangle> = rects
        .into_iter()
        .filter_map(|r| r.canonical().intersect(screen))
        .filter(|r| !r.is_empty())
        .collect();
    if clipped.is_empty() {
        return Vec::new();
    }
    clipped.sort_by_key(|r| (r.min.y, r.min.x, r.max.y, r.max.x));
    let mut out: Vec<Rectangle> = Vec::new();
    for rect in clipped {
        let mut current = rect;
        let mut changed = true;
        while changed {
            changed = false;
            let mut index = 0;
            while index < out.len() {
                if touches_or_overlaps(current, out[index]) {
                    let other = out.swap_remove(index);
                    current = current.union(other);
                    changed = true;
                } else {
                    index += 1;
                }
            }
        }
        out.push(current);
    }
    out.sort_by_key(|r| (r.min.y, r.min.x, r.max.y, r.max.x));
    let total: u64 = out.iter().map(|r| area(*r)).sum();
    let screen_area = area(screen);
    if out.len() > policy.max_rects {
        return vec![screen];
    }
    if policy.full_screen_percent > 0
        && screen_area > 0
        && total.saturating_mul(100)
            >= screen_area.saturating_mul(u64::from(policy.full_screen_percent))
    {
        return vec![screen];
    }
    out
}

/// Accumulates dirty rectangles and returns coalesced damage on [`take`](Self::take).
#[derive(Clone, Debug)]
pub struct DamageAccumulator {
    screen: Rectangle,
    policy: DamagePolicy,
    pending: Vec<Rectangle>,
    full: bool,
    stats: DamageStats,
}

impl DamageAccumulator {
    pub fn new(screen: Rectangle, policy: DamagePolicy) -> Self {
        Self {
            screen: screen.canonical(),
            policy,
            pending: Vec::new(),
            full: false,
            stats: DamageStats::default(),
        }
    }

    pub fn screen(&self) -> Rectangle {
        self.screen
    }

    pub fn policy(&self) -> DamagePolicy {
        self.policy
    }

    pub fn stats(&self) -> DamageStats {
        self.stats
    }

    pub fn is_dirty(&self) -> bool {
        self.full || !self.pending.is_empty()
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Queue a dirty rectangle; clipped to the screen on take.
    pub fn invalidate(&mut self, rect: Rectangle) {
        self.stats.invalidations += 1;
        let Some(rect) = rect.canonical().intersect(self.screen) else { return };
        if !rect.is_empty() {
            self.pending.push(rect);
        }
    }

    /// Queue full-screen damage.
    pub fn invalidate_all(&mut self) {
        self.stats.invalidations += 1;
        self.full = true;
    }

    /// Coalesce and drain the queued damage.
    pub fn take(&mut self) -> Vec<Rectangle> {
        let out = if self.full {
            if self.screen.is_empty() { Vec::new() } else { vec![self.screen] }
        } else {
            let rects = std::mem::take(&mut self.pending);
            merge_damage_rects(rects, self.screen, self.policy)
        };
        self.pending.clear();
        self.full = false;
        if !out.is_empty() {
            self.stats.taken += 1;
            if out == vec![self.screen] {
                self.stats.full_screen += 1;
            }
        }
        out
    }
}

/// A selection/sweep outline overlay rectangle.
#[derive(Clone, Debug, PartialEq)]
pub struct SweepOverlay {
    pub rect: Rectangle,
    pub thickness: i32,
    pub color: Color,
}

impl SweepOverlay {
    pub fn new(rect: Rectangle, thickness: i32, color: Color) -> Self {
        Self { rect, thickness, color }
    }

    pub fn strips(&self) -> Vec<Rectangle> {
        sweep_strips(self.rect, self.thickness)
    }
}

/// The four outline strips of a sweep rectangle, never narrower than one pixel.
pub fn sweep_strips(rect: Rectangle, thickness: i32) -> Vec<Rectangle> {
    let rect = rect.canonical();
    if rect.is_empty() {
        return Vec::new();
    }
    let t = thickness.max(1);
    if t.saturating_mul(2) >= rect.dx() || t.saturating_mul(2) >= rect.dy() {
        return vec![rect];
    }
    vec![
        Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, rect.min.y + t),
        Rectangle::from_coords(rect.min.x, rect.max.y - t, rect.max.x, rect.max.y),
        Rectangle::from_coords(rect.min.x, rect.min.y + t, rect.min.x + t, rect.max.y - t),
        Rectangle::from_coords(rect.max.x - t, rect.min.y + t, rect.max.x, rect.max.y - t),
    ]
}

/// Straight-alpha RGBA software cursor bitmap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl CursorImage {
    pub fn new(width: u32, height: u32, pixels: impl Into<Vec<u8>>) -> Self {
        Self { width, height, pixels: pixels.into() }
    }

    pub fn solid(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let pixels =
            rgba.iter().copied().cycle().take((width as usize) * (height as usize) * 4).collect();
        Self { width, height, pixels }
    }

    pub fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.pixels.len() == (self.width as usize) * (self.height as usize) * 4
    }

    pub fn pixel(&self, x: i32, y: i32) -> Option<[u8; 4]> {
        if x < 0 || y < 0 || x as u32 >= self.width || y as u32 >= self.height || !self.is_valid() {
            return None;
        }
        let off = ((y as usize) * (self.width as usize) + x as usize) * 4;
        Some([self.pixels[off], self.pixels[off + 1], self.pixels[off + 2], self.pixels[off + 3]])
    }

    pub fn fingerprint(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.width.hash(&mut hasher);
        self.height.hash(&mut hasher);
        self.pixels.hash(&mut hasher);
        hasher.finish()
    }
}

/// A software-composited cursor (VOP2 has no legacy hardware cursor plane).
#[derive(Clone, Debug, PartialEq)]
pub struct SoftwareCursor {
    pub image: CursorImage,
    pub position: Point,
    pub clip: Rectangle,
    pub alpha: f32,
    pub visible: bool,
    /// Optional polychrome atlas tile for emitting the cursor into a [`Scene`].
    pub tile: Option<AtlasTile>,
}

impl SoftwareCursor {
    pub fn new(image: CursorImage, position: Point, screen: Rectangle) -> Self {
        Self { image, position, clip: screen.canonical(), alpha: 1.0, visible: true, tile: None }
    }

    pub fn with_clip(mut self, clip: Rectangle) -> Self {
        self.clip = clip;
        self
    }

    pub fn with_position(mut self, position: Point) -> Self {
        self.position = position;
        self
    }

    pub fn with_alpha(mut self, alpha: f32) -> Self {
        self.alpha = alpha;
        self
    }

    pub fn with_visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    pub fn with_tile(mut self, tile: Option<AtlasTile>) -> Self {
        self.tile = tile;
        self
    }

    pub fn rect(&self) -> Rectangle {
        Rectangle::from_coords(
            self.position.x,
            self.position.y,
            self.position.x.saturating_add_i32(self.image.width),
            self.position.y.saturating_add_i32(self.image.height),
        )
    }

    /// Visible placement after clipping to screen/clip and subtracting an
    /// exclusive overlay. `None` when outside, hidden, or fully covered.
    pub fn placement(
        &self,
        screen: Rectangle,
        overlay: Option<Rectangle>,
    ) -> Option<CursorPlacement> {
        if !self.visible || self.alpha <= 0.0 || self.alpha.is_nan() || !self.image.is_valid() {
            return None;
        }
        let bounds = self.rect().canonical();
        let screen = screen.canonical();
        let clip = bounds.intersect(self.clip.canonical())?.intersect(screen)?;
        let mut clips = vec![clip];
        if let Some(overlay) = overlay.map(Rectangle::canonical).filter(|r| !r.is_empty()) {
            let mut remaining = Vec::new();
            for rect in clips {
                remaining.extend(subtract_rect(rect, overlay));
            }
            clips = remaining;
        }
        if clips.is_empty() {
            return None;
        }
        clips.sort_by_key(|r| (r.min.y, r.min.x, r.max.y, r.max.x));
        Some(CursorPlacement { bounds, clips, alpha: self.alpha.clamp(0.0, 1.0), tile: self.tile })
    }
}

trait SaturatingAddI32 {
    fn saturating_add_i32(self, other: u32) -> Self;
}

impl SaturatingAddI32 for i32 {
    fn saturating_add_i32(self, other: u32) -> i32 {
        self.saturating_add(i32::try_from(other).unwrap_or(i32::MAX))
    }
}

/// The clipped placement of a software cursor.
#[derive(Clone, Debug, PartialEq)]
pub struct CursorPlacement {
    pub bounds: Rectangle,
    pub clips: Vec<Rectangle>,
    pub alpha: f32,
    pub tile: Option<AtlasTile>,
}

impl CursorPlacement {
    pub fn is_visible(&self) -> bool {
        !self.clips.is_empty()
    }

    pub fn clip_union(&self) -> Rectangle {
        self.clips.iter().copied().reduce(|a, b| a.union(b)).unwrap_or_default()
    }
}

/// Composite a software cursor over an RGBA base buffer, returning the new
/// buffer and the computed placement. Old cursor pixels are naturally restored
/// because the result is recomputed from the base scene.
pub fn composite_cursor_rgba(
    base: &[u8],
    width: u32,
    height: u32,
    screen: Rectangle,
    cursor: Option<&SoftwareCursor>,
    overlay: Option<Rectangle>,
) -> (Vec<u8>, Option<CursorPlacement>) {
    let mut out = base.to_vec();
    let screen = screen.canonical();
    let Some(cursor) = cursor else { return (out, None) };
    let Some(placement) = cursor.placement(screen, overlay) else {
        return (out, None);
    };
    if base.len() != (width as usize) * (height as usize) * 4 {
        return (out, Some(placement));
    }
    let scale = (placement.alpha * 255.0).round().clamp(0.0, 255.0) as u32;
    for clip in &placement.clips {
        for y in clip.min.y..clip.max.y {
            for x in clip.min.x..clip.max.x {
                let Some(src) =
                    cursor.image.pixel(x - placement.bounds.min.x, y - placement.bounds.min.y)
                else {
                    continue;
                };
                let alpha = (u32::from(src[3]) * scale + 127) / 255;
                if alpha == 0 {
                    continue;
                }
                let px = x - screen.min.x;
                let py = y - screen.min.y;
                if px < 0 || py < 0 || px as u32 >= width || py as u32 >= height {
                    continue;
                }
                let off = ((py as usize) * (width as usize) + px as usize) * 4;
                if off + 3 >= out.len() {
                    continue;
                }
                let inv = 255 - alpha;
                for channel in 0..3 {
                    let s = u32::from(src[channel]);
                    let d = u32::from(out[off + channel]);
                    out[off + channel] = ((s * alpha + d * inv + 127) / 255) as u8;
                }
                out[off + 3] = 255;
            }
        }
    }
    (out, Some(placement))
}

fn subtract_rect(rect: Rectangle, cut: Rectangle) -> Vec<Rectangle> {
    let rect = rect.canonical();
    let cut = cut.canonical();
    let Some(inter) = rect.intersect(cut) else { return vec![rect] };
    [
        Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, inter.min.y),
        Rectangle::from_coords(rect.min.x, inter.max.y, rect.max.x, rect.max.y),
        Rectangle::from_coords(rect.min.x, inter.min.y, inter.min.x, inter.max.y),
        Rectangle::from_coords(inter.max.x, inter.min.y, rect.max.x, inter.max.y),
    ]
    .into_iter()
    .filter(|r| !r.is_empty())
    .collect()
}

/// One stacked compositor layer (window, desktop backdrop or overlay bar).
#[derive(Clone, Debug, PartialEq)]
pub struct CompositionLayer {
    pub id: u32,
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub opaque: bool,
    /// Bumped by the caller when layer content changes (text, atlas tile, ...).
    pub revision: u64,
    pub shadows: Vec<Shadow>,
    pub primitives: Vec<ScenePrimitive>,
}

impl CompositionLayer {
    pub fn new(id: u32, bounds: Rectangle) -> Self {
        let bounds = bounds.canonical();
        Self {
            id,
            bounds,
            clip: bounds,
            opaque: true,
            revision: 0,
            shadows: Vec::new(),
            primitives: Vec::new(),
        }
    }

    pub fn with_clip(mut self, clip: Rectangle) -> Self {
        self.clip = clip;
        self
    }

    pub fn with_opaque(mut self, opaque: bool) -> Self {
        self.opaque = opaque;
        self
    }

    pub fn with_revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    pub fn with_shadows(mut self, shadows: Vec<Shadow>) -> Self {
        self.shadows = shadows;
        self
    }

    pub fn with_primitives(mut self, primitives: Vec<ScenePrimitive>) -> Self {
        self.primitives = primitives;
        self
    }

    pub fn push(&mut self, primitive: ScenePrimitive) -> &mut Self {
        self.primitives.push(primitive);
        self
    }

    pub fn push_shadow(&mut self, shadow: Shadow) -> &mut Self {
        self.shadows.push(shadow);
        self
    }

    pub fn shadow_extent(&self, screen: Rectangle) -> Option<Rectangle> {
        let screen = screen.canonical();
        self.shadows
            .iter()
            .filter_map(|s| {
                let extent = s.bounds.canonical().union(s.clip.canonical());
                extent.intersect(screen)
            })
            .reduce(|a, b| a.union(b))
    }

    /// Union of the layer footprint and shadow extents clipped to the screen.
    pub fn damage_extent(&self, screen: Rectangle) -> Rectangle {
        let screen = screen.canonical();
        let mut extent = Rectangle::default();
        if let Some(footprint) = self.bounds.canonical().intersect(self.clip.canonical()) {
            extent = extent.union(footprint);
        }
        for shadow in &self.shadows {
            extent = extent.union(shadow.bounds.canonical().union(shadow.clip.canonical()));
        }
        for primitive in &self.primitives {
            extent = extent.union(
                primitive_bounds(primitive).canonical().union(primitive_clip(primitive).canonical()),
            );
        }
        extent.intersect(screen).unwrap_or_default()
    }

    fn footprint(&self, screen: Rectangle) -> Rectangle {
        self.bounds
            .canonical()
            .intersect(self.clip.canonical())
            .and_then(|r| r.intersect(screen))
            .unwrap_or_default()
    }
}

/// Complete composition input for one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct CompositionModel {
    pub screen: Rectangle,
    pub background: Color,
    /// Layers in back-to-front stacking order.
    pub layers: Vec<CompositionLayer>,
    pub sweep: Option<SweepOverlay>,
    pub cursor: Option<SoftwareCursor>,
    /// An exclusive overlay that hides/clips the cursor beneath it.
    pub cursor_overlay: Option<Rectangle>,
}

impl CompositionModel {
    pub fn new(screen: Rectangle) -> Self {
        Self {
            screen: screen.canonical(),
            background: Color::BLACK,
            layers: Vec::new(),
            sweep: None,
            cursor: None,
            cursor_overlay: None,
        }
    }

    pub fn push_layer(&mut self, layer: CompositionLayer) -> &mut Self {
        self.layers.push(layer);
        self
    }

    pub fn compose(&self) -> ComposedFrame {
        compose_model(self)
    }
}

/// Draw-work counters for one composed frame.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct CompositionStats {
    pub layers: usize,
    pub visible_layers: usize,
    pub culled_layers: usize,
    pub primitives_input: usize,
    pub primitives_emitted: usize,
    pub primitives_clipped: usize,
    pub primitives_occluded: usize,
    pub shadows_input: usize,
    pub shadows_emitted: usize,
    pub shadows_occluded: usize,
    pub sweep_primitives: usize,
    pub cursor_primitives: usize,
}

/// The scene and overlay metadata produced from one [`CompositionModel`].
#[derive(Clone, Debug, PartialEq)]
pub struct ComposedFrame {
    pub scene: Scene,
    pub stats: CompositionStats,
    pub cursor: Option<CursorPlacement>,
    pub sweep_strips: Vec<Rectangle>,
}

fn primitive_bounds(primitive: &ScenePrimitive) -> Rectangle {
    match primitive {
        ScenePrimitive::Quad(quad) => quad.bounds,
        ScenePrimitive::Shadow(shadow) => shadow.bounds,
        ScenePrimitive::MonochromeSprite(sprite) => sprite.bounds,
        ScenePrimitive::PolychromeSprite(sprite) => sprite.bounds,
        ScenePrimitive::Underline(underline) => underline.bounds,
    }
}

fn primitive_clip(primitive: &ScenePrimitive) -> Rectangle {
    match primitive {
        ScenePrimitive::Quad(quad) => quad.clip,
        ScenePrimitive::Shadow(shadow) => shadow.clip,
        ScenePrimitive::MonochromeSprite(sprite) => sprite.clip,
        ScenePrimitive::PolychromeSprite(sprite) => sprite.clip,
        ScenePrimitive::Underline(underline) => underline.clip,
    }
}

fn set_primitive_clip(primitive: &mut ScenePrimitive, clip: Rectangle) {
    match primitive {
        ScenePrimitive::Quad(quad) => quad.clip = clip,
        ScenePrimitive::Shadow(shadow) => shadow.clip = clip,
        ScenePrimitive::MonochromeSprite(sprite) => sprite.clip = clip,
        ScenePrimitive::PolychromeSprite(sprite) => sprite.clip = clip,
        ScenePrimitive::Underline(underline) => underline.clip = clip,
    }
}

fn shadow_hash(shadows: &[Shadow]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for shadow in shadows {
        shadow.bounds.hash(&mut hasher);
        shadow.clip.hash(&mut hasher);
        shadow.color.0.hash(&mut hasher);
        shadow.blur_radius.to_bits().hash(&mut hasher);
        shadow.corner_radius.to_bits().hash(&mut hasher);
    }
    shadows.len().hash(&mut hasher);
    hasher.finish()
}

fn hash_tile(tile: AtlasTile, hasher: &mut DefaultHasher) {
    (tile.kind as u8).hash(hasher);
    tile.rect.x.hash(hasher);
    tile.rect.y.hash(hasher);
    tile.rect.width.hash(hasher);
    tile.rect.height.hash(hasher);
    tile.image.hash(hasher);
}

fn primitive_hash(primitives: &[ScenePrimitive]) -> u64 {
    let mut hasher = DefaultHasher::new();
    primitives.len().hash(&mut hasher);
    for primitive in primitives {
        match primitive {
            ScenePrimitive::Quad(quad) => {
                0u8.hash(&mut hasher);
                quad.bounds.hash(&mut hasher);
                quad.clip.hash(&mut hasher);
                quad.background.0.hash(&mut hasher);
                quad.border.0.hash(&mut hasher);
                for radius in quad.corner_radii {
                    radius.to_bits().hash(&mut hasher);
                }
                for width in quad.border_widths {
                    width.to_bits().hash(&mut hasher);
                }
            }
            ScenePrimitive::Shadow(shadow) => {
                1u8.hash(&mut hasher);
                shadow.bounds.hash(&mut hasher);
                shadow.clip.hash(&mut hasher);
                shadow.color.0.hash(&mut hasher);
                shadow.blur_radius.to_bits().hash(&mut hasher);
                shadow.corner_radius.to_bits().hash(&mut hasher);
            }
            ScenePrimitive::MonochromeSprite(sprite) => {
                2u8.hash(&mut hasher);
                sprite.bounds.hash(&mut hasher);
                sprite.clip.hash(&mut hasher);
                hash_tile(sprite.tile, &mut hasher);
                sprite.color.0.hash(&mut hasher);
                sprite.mask.hash(&mut hasher);
            }
            ScenePrimitive::PolychromeSprite(sprite) => {
                3u8.hash(&mut hasher);
                sprite.bounds.hash(&mut hasher);
                sprite.clip.hash(&mut hasher);
                hash_tile(sprite.tile, &mut hasher);
                sprite.opacity.to_bits().hash(&mut hasher);
            }
            ScenePrimitive::Underline(underline) => {
                4u8.hash(&mut hasher);
                underline.bounds.hash(&mut hasher);
                underline.clip.hash(&mut hasher);
                underline.color.0.hash(&mut hasher);
                underline.thickness.to_bits().hash(&mut hasher);
                underline.wavy.hash(&mut hasher);
            }
        }
    }
    hasher.finish()
}

fn cursor_fingerprint(cursor: &SoftwareCursor) -> u64 {
    let mut hasher = DefaultHasher::new();
    cursor.image.fingerprint().hash(&mut hasher);
    cursor
        .tile
        .map(|tile| (tile.image, tile.rect.x, tile.rect.y, tile.rect.width, tile.rect.height))
        .hash(&mut hasher);
    hasher.finish()
}

fn normalize_cuts(cuts: &[Rectangle]) -> Vec<Rectangle> {
    let mut normalized: Vec<Rectangle> =
        cuts.iter().map(|r| r.canonical()).filter(|r| !r.is_empty()).collect();
    normalized.sort_by_key(|r| std::cmp::Reverse(area(*r)));
    let mut out: Vec<Rectangle> = Vec::new();
    for cut in normalized {
        if out.iter().any(|kept| kept.contains_rect(cut)) {
            continue;
        }
        out.push(cut);
    }
    out
}

fn subtract_many(mut rects: Vec<Rectangle>, cuts: &[Rectangle]) -> Vec<Rectangle> {
    let cuts = normalize_cuts(cuts);
    for cut in &cuts {
        let mut next = Vec::new();
        for rect in rects {
            next.extend(subtract_rect(rect, *cut));
        }
        rects = next;
        if rects.is_empty() {
            break;
        }
    }
    rects
}

/// Compose a model into a scene with occlusion culling and overlay layers.
pub fn compose_model(model: &CompositionModel) -> ComposedFrame {
    let screen = model.screen.canonical();
    let mut scene = Scene::new(screen);
    scene.background = model.background;
    let mut stats = CompositionStats { layers: model.layers.len(), ..Default::default() };

    for (index, layer) in model.layers.iter().enumerate() {
        let higher: Vec<Rectangle> = model.layers[index + 1..]
            .iter()
            .filter(|above| above.opaque)
            .map(|above| above.footprint(screen))
            .filter(|r| !r.is_empty())
            .collect();
        let visible_screen =
            if screen.is_empty() { Vec::new() } else { subtract_many(vec![screen], &higher) };
        let mut emitted_from_layer = 0usize;
        for shadow in &layer.shadows {
            stats.shadows_input += 1;
            let clip = shadow.clip.canonical();
            if clip.is_empty() || shadow.color.a() == 0 {
                stats.shadows_occluded += 1;
                continue;
            }
            let mut emitted = 0usize;
            for visible in &visible_screen {
                let Some(piece) = clip.intersect(*visible) else { continue };
                if piece.is_empty() {
                    continue;
                }
                let mut out = shadow.clone();
                if piece != clip {
                    out.clip = piece;
                    stats.primitives_clipped += 1;
                }
                scene.push(ScenePrimitive::Shadow(out));
                stats.shadows_emitted += 1;
                emitted += 1;
                emitted_from_layer += 1;
            }
            if emitted == 0 {
                stats.shadows_occluded += 1;
            }
        }

        for primitive in &layer.primitives {
            stats.primitives_input += 1;
            let bounds = primitive_bounds(primitive).canonical();
            let base_clip = primitive_clip(primitive).canonical();
            if bounds.is_empty() || base_clip.is_empty() {
                stats.primitives_occluded += 1;
                continue;
            }
            let Some(effective) = base_clip
                .intersect(layer.clip.canonical())
                .and_then(|r| r.intersect(screen))
                .and_then(|r| r.intersect(bounds))
            else {
                stats.primitives_occluded += 1;
                continue;
            };
            let mut pieces = Vec::new();
            for visible in &visible_screen {
                if let Some(piece) = effective.intersect(*visible)
                    && !piece.is_empty()
                {
                    pieces.push(piece);
                }
            }
            if pieces.is_empty() {
                stats.primitives_occluded += 1;
                continue;
            }
            let clipped = pieces.len() > 1 || pieces.iter().any(|piece| *piece != base_clip);
            for piece in pieces {
                let mut out = primitive.clone();
                if piece != base_clip {
                    set_primitive_clip(&mut out, piece);
                }
                scene.push(out);
                stats.primitives_emitted += 1;
                emitted_from_layer += 1;
            }
            if clipped {
                stats.primitives_clipped += 1;
            }
        }

        if emitted_from_layer == 0 {
            stats.culled_layers += 1;
        }
    }
    stats.visible_layers = stats.layers.saturating_sub(stats.culled_layers);

    let mut sweep_strips_out = Vec::new();
    if let Some(sweep) = &model.sweep {
        for strip in sweep.strips() {
            let Some(clipped) = strip.canonical().intersect(screen) else { continue };
            if clipped.is_empty() {
                continue;
            }
            let mut quad = Quad::new(strip, sweep.color);
            quad.clip = clipped;
            scene.push(ScenePrimitive::Quad(quad));
            sweep_strips_out.push(clipped);
            stats.sweep_primitives += 1;
        }
    }

    let cursor = model.cursor.as_ref().and_then(|c| c.placement(screen, model.cursor_overlay));
    if let Some(placement) = &cursor
        && let Some(tile) = placement.tile
    {
        for clip in &placement.clips {
            let mut sprite = PolychromeSprite::new(placement.bounds, tile);
            sprite.clip = *clip;
            sprite.opacity = placement.alpha;
            scene.push(ScenePrimitive::PolychromeSprite(sprite));
            stats.cursor_primitives += 1;
        }
    }

    ComposedFrame { scene, stats, cursor, sweep_strips: sweep_strips_out }
}

#[derive(Clone, Debug, PartialEq)]
struct LayerSnapshot {
    id: u32,
    bounds: Rectangle,
    clip: Rectangle,
    opaque: bool,
    revision: u64,
    footprint: Rectangle,
    extent: Rectangle,
    shadow_hash: u64,
    primitive_hash: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct CursorSnapshot {
    clips: Vec<Rectangle>,
    bounds: Rectangle,
    alpha_bits: u32,
    fingerprint: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct CompositionSnapshot {
    screen: Rectangle,
    background: Color,
    layers: Vec<LayerSnapshot>,
    sweep: Option<SweepOverlay>,
    cursor: Option<CursorSnapshot>,
    cursor_overlay: Option<Rectangle>,
}

impl CompositionSnapshot {
    fn of(model: &CompositionModel) -> Self {
        let screen = model.screen.canonical();
        let layers = model
            .layers
            .iter()
            .map(|layer| LayerSnapshot {
                id: layer.id,
                bounds: layer.bounds.canonical(),
                clip: layer.clip.canonical(),
                opaque: layer.opaque,
                revision: layer.revision,
                footprint: layer.footprint(screen),
                extent: layer.damage_extent(screen),
                shadow_hash: shadow_hash(&layer.shadows),
                primitive_hash: primitive_hash(&layer.primitives),
            })
            .collect();
        let cursor =
            model.cursor.as_ref().and_then(|c| c.placement(screen, model.cursor_overlay)).map(
                |placement| CursorSnapshot {
                    clips: placement.clips,
                    bounds: placement.bounds,
                    alpha_bits: placement.alpha.to_bits(),
                    fingerprint: model.cursor.as_ref().map_or(0, cursor_fingerprint),
                },
            );
        Self {
            screen,
            background: model.background,
            layers,
            sweep: model.sweep.clone(),
            cursor,
            cursor_overlay: model.cursor_overlay.map(|r| r.canonical()),
        }
    }

    fn higher_opaque(&self, index: usize) -> Vec<Rectangle> {
        self.layers[index + 1..]
            .iter()
            .filter(|layer| layer.opaque)
            .map(|layer| layer.footprint)
            .filter(|r| !r.is_empty())
            .collect()
    }

    fn visible_parts(&self, rect: Rectangle, above_index: usize) -> Vec<Rectangle> {
        let Some(rect) = rect.canonical().intersect(self.screen) else { return Vec::new() };
        if rect.is_empty() {
            return Vec::new();
        }
        subtract_many(vec![rect], &self.higher_opaque(above_index))
    }
}

fn rects_for_layer(snapshot: &CompositionSnapshot, index: usize) -> Vec<Rectangle> {
    snapshot.visible_parts(snapshot.layers[index].extent, index)
}

/// Tracks a [`CompositionModel`] across frames and returns coalesced damage.
#[derive(Clone, Debug)]
pub struct CompositionTracker {
    screen: Rectangle,
    policy: DamagePolicy,
    pending: DamageAccumulator,
    snapshot: Option<CompositionSnapshot>,
    stats: CompositionTrackerStats,
}

impl CompositionTracker {
    pub fn new(screen: Rectangle, policy: DamagePolicy) -> Self {
        let screen = screen.canonical();
        Self {
            screen,
            policy,
            pending: DamageAccumulator::new(screen, policy),
            snapshot: None,
            stats: CompositionTrackerStats::default(),
        }
    }

    pub fn with_default_policy(screen: Rectangle) -> Self {
        Self::new(screen, DamagePolicy::default())
    }

    pub fn stats(&self) -> CompositionTrackerStats {
        self.stats
    }

    pub fn policy(&self) -> DamagePolicy {
        self.policy
    }

    /// Explicitly queue damage (typing, atlas update, B2 damage, ...).
    pub fn invalidate(&mut self, rect: Rectangle) {
        self.pending.invalidate(rect);
    }

    /// Queue full-screen damage; the next update returns the full screen.
    pub fn invalidate_all(&mut self) {
        self.pending.invalidate_all();
    }

    /// Diff the model against the previous snapshot, accumulate pending
    /// invalidations, and return coalesced damage for this frame.
    pub fn update(&mut self, model: &CompositionModel) -> Vec<Rectangle> {
        self.stats.updates += 1;
        let new = CompositionSnapshot::of(model);
        let old = self.snapshot.take();
        match old {
            None => self.pending.invalidate_all(),
            Some(old) => {
                if old.screen != new.screen || old.background != new.background {
                    self.pending.invalidate_all();
                } else {
                    self.diff(&old, &new);
                }
            }
        }
        self.snapshot = Some(new);
        let damage = self.pending.take();
        if !damage.is_empty() {
            self.stats.damaged_frames += 1;
            self.stats.total_damage_rects += damage.len() as u64;
            if damage == vec![self.screen] {
                self.stats.full_repaints += 1;
            }
        }
        damage
    }

    fn diff(&mut self, old: &CompositionSnapshot, new: &CompositionSnapshot) {
        let old_pos = |id: u32| old.layers.iter().position(|l| l.id == id);
        let new_pos = |id: u32| new.layers.iter().position(|l| l.id == id);

        for (old_index, old_layer) in old.layers.iter().enumerate() {
            match new_pos(old_layer.id) {
                None => {
                    for rect in rects_for_layer(old, old_index) {
                        self.pending.invalidate(rect);
                    }
                }
                Some(new_index) => {
                    let new_layer = &new.layers[new_index];
                    let changed = old_layer.bounds != new_layer.bounds
                        || old_layer.clip != new_layer.clip
                        || old_layer.opaque != new_layer.opaque
                        || old_layer.revision != new_layer.revision
                        || old_layer.shadow_hash != new_layer.shadow_hash
                        || old_layer.primitive_hash != new_layer.primitive_hash;
                    if changed {
                        for rect in rects_for_layer(old, old_index) {
                            self.pending.invalidate(rect);
                        }
                        for rect in rects_for_layer(new, new_index) {
                            self.pending.invalidate(rect);
                        }
                    }
                }
            }
        }
        for (new_index, new_layer) in new.layers.iter().enumerate() {
            if old_pos(new_layer.id).is_none() {
                for rect in rects_for_layer(new, new_index) {
                    self.pending.invalidate(rect);
                }
            }
        }

        // Restack: pixels change where a swapped pair overlaps, outside any
        // opaque layer that remains above both.
        for (i, a) in new.layers.iter().enumerate() {
            for (j, b) in new.layers.iter().enumerate().skip(i + 1) {
                let (Some(oa), Some(ob)) = (old_pos(a.id), old_pos(b.id)) else { continue };
                if oa <= ob {
                    continue;
                }
                let Some(overlap) = a.extent.intersect(b.extent) else { continue };
                if overlap.is_empty() {
                    continue;
                }
                let above = new.higher_opaque(j);
                for rect in subtract_many(vec![overlap], &above) {
                    self.pending.invalidate(rect);
                }
                let old_above = old.higher_opaque(oa.max(ob));
                for rect in subtract_many(vec![overlap], &old_above) {
                    self.pending.invalidate(rect);
                }
            }
        }

        if old.sweep != new.sweep {
            if let Some(sweep) = &old.sweep {
                for strip in sweep.strips() {
                    if let Some(r) = strip.canonical().intersect(old.screen) {
                        self.pending.invalidate(r);
                    }
                }
            }
            if let Some(sweep) = &new.sweep {
                for strip in sweep.strips() {
                    if let Some(r) = strip.canonical().intersect(new.screen) {
                        self.pending.invalidate(r);
                    }
                }
            }
        }

        if old.cursor_overlay != new.cursor_overlay {
            if let Some(overlay) = old.cursor_overlay
                && let Some(r) = overlay.intersect(old.screen)
            {
                self.pending.invalidate(r);
            }
            if let Some(overlay) = new.cursor_overlay
                && let Some(r) = overlay.intersect(new.screen)
            {
                self.pending.invalidate(r);
            }
        }

        if old.cursor != new.cursor {
            if let Some(cursor) = &old.cursor {
                for clip in &cursor.clips {
                    self.pending.invalidate(*clip);
                }
            }
            if let Some(cursor) = &new.cursor {
                for clip in &cursor.clips {
                    self.pending.invalidate(*clip);
                }
            }
        }
    }
}

/// A display release fence identifier.
pub type SwapchainFence = u64;

/// Ownership state of one scanout/render buffer slot.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SwapchainSlotState {
    Free,
    Acquired,
    InFlight { fence: SwapchainFence },
    Presented { fence: SwapchainFence },
}

/// One buffer slot in a double/triple-buffered presentation swapchain.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SwapchainSlot {
    pub slot: u32,
    pub state: SwapchainSlotState,
    pub uses: u64,
    pub last_fence: Option<SwapchainFence>,
}

/// Invalid swapchain operation.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SwapchainError {
    InvalidSlot,
    InvalidFence,
    InvalidTransition,
    StaleFence,
}

impl fmt::Display for SwapchainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSlot => f.write_str("swapchain: invalid slot"),
            Self::InvalidFence => f.write_str("swapchain: invalid fence"),
            Self::InvalidTransition => f.write_str("swapchain: invalid slot state transition"),
            Self::StaleFence => f.write_str("swapchain: release fence is stale"),
        }
    }
}

impl std::error::Error for SwapchainError {}

/// Host model of the P3 swapchain ownership contract.
///
/// A buffer is acquired for rendering, submitted with a GPU fence, presented
/// with that fence, and only becomes reusable after a display release fence
/// at or beyond the presented fence. No slot is reused while owned; a caller
/// with no free slot stalls instead of overwriting an in-flight/presented frame.
#[derive(Clone, Debug)]
pub struct FrameSwapchain {
    slots: Vec<SwapchainSlot>,
    next: usize,
    stalls: u64,
    presentations: u64,
    releases: u64,
}

impl FrameSwapchain {
    /// Create a swapchain with `count` slots clamped to 1..=3 (double/triple buffering).
    pub fn new(count: usize) -> Self {
        let count = count.clamp(1, 3);
        let slots = (0..count)
            .map(|slot| SwapchainSlot {
                slot: slot as u32,
                state: SwapchainSlotState::Free,
                uses: 0,
                last_fence: None,
            })
            .collect();
        Self { slots, next: 0, stalls: 0, presentations: 0, releases: 0 }
    }

    pub fn slots(&self) -> &[SwapchainSlot] {
        &self.slots
    }

    pub fn state(&self, slot: u32) -> Option<SwapchainSlotState> {
        self.slots.get(slot as usize).map(|s| s.state)
    }

    pub fn stalls(&self) -> u64 {
        self.stalls
    }

    pub fn presentations(&self) -> u64 {
        self.presentations
    }

    pub fn releases(&self) -> u64 {
        self.releases
    }

    /// Acquire the next free slot; returns `None` (and counts a stall) when
    /// every slot is still acquired/in-flight/presented.
    pub fn acquire(&mut self) -> Option<u32> {
        let len = self.slots.len();
        for offset in 0..len {
            let index = (self.next + offset) % len;
            if self.slots[index].state == SwapchainSlotState::Free {
                self.slots[index].state = SwapchainSlotState::Acquired;
                self.slots[index].uses += 1;
                self.next = (index + 1) % len;
                return Some(index as u32);
            }
        }
        self.stalls += 1;
        None
    }

    /// Slot index the next [`acquire`](Self::acquire) examines first. Callers
    /// use this to wait for the display release of the oldest owned slot when
    /// every slot is busy instead of growing an unbounded queue.
    pub fn next_slot(&self) -> u32 {
        self.next as u32
    }

    /// Retire an in-flight slot that will not be presented once its GPU fence
    /// has been waited (for example when presentation is disabled).
    pub fn complete_unpresented(
        &mut self,
        slot: u32,
        fence: SwapchainFence,
    ) -> Result<(), SwapchainError> {
        if fence == 0 {
            return Err(SwapchainError::InvalidFence);
        }
        let entry = self.slot_mut(slot)?;
        match entry.state {
            SwapchainSlotState::InFlight { fence: pending } if pending == fence => {
                entry.state = SwapchainSlotState::Free;
                Ok(())
            }
            SwapchainSlotState::InFlight { .. } => Err(SwapchainError::StaleFence),
            _ => Err(SwapchainError::InvalidTransition),
        }
    }

    /// Return an acquired slot to `Free` when a frame fails before submit.
    pub fn abort_acquired(&mut self, slot: u32) -> Result<(), SwapchainError> {
        let entry = self.slot_mut(slot)?;
        match entry.state {
            SwapchainSlotState::Acquired => {
                entry.state = SwapchainSlotState::Free;
                Ok(())
            }
            _ => Err(SwapchainError::InvalidTransition),
        }
    }

    fn slot_mut(&mut self, slot: u32) -> Result<&mut SwapchainSlot, SwapchainError> {
        self.slots.get_mut(slot as usize).ok_or(SwapchainError::InvalidSlot)
    }

    /// Record GPU submission for an acquired slot.
    pub fn submit(&mut self, slot: u32, fence: SwapchainFence) -> Result<(), SwapchainError> {
        if fence == 0 {
            return Err(SwapchainError::InvalidFence);
        }
        let entry = self.slot_mut(slot)?;
        match entry.state {
            SwapchainSlotState::Acquired => {
                entry.state = SwapchainSlotState::InFlight { fence };
                entry.last_fence = Some(fence);
                Ok(())
            }
            _ => Err(SwapchainError::InvalidTransition),
        }
    }

    /// Present an in-flight slot at its matching completion fence.
    pub fn present(&mut self, slot: u32, fence: SwapchainFence) -> Result<(), SwapchainError> {
        if fence == 0 {
            return Err(SwapchainError::InvalidFence);
        }
        let entry = self.slot_mut(slot)?;
        match entry.state {
            SwapchainSlotState::InFlight { fence: pending } if pending == fence => {
                entry.state = SwapchainSlotState::Presented { fence };
                self.presentations += 1;
                Ok(())
            }
            SwapchainSlotState::InFlight { .. } => Err(SwapchainError::StaleFence),
            _ => Err(SwapchainError::InvalidTransition),
        }
    }

    /// Release a presented slot with the display's release fence. The fence
    /// must be at least the presented fence; stale fences are rejected.
    pub fn release(&mut self, slot: u32, fence: SwapchainFence) -> Result<(), SwapchainError> {
        if fence == 0 {
            return Err(SwapchainError::StaleFence);
        }
        let entry = self.slot_mut(slot)?;
        match entry.state {
            SwapchainSlotState::Presented { fence: presented } => {
                if fence < presented {
                    return Err(SwapchainError::StaleFence);
                }
                entry.state = SwapchainSlotState::Free;
                self.releases += 1;
                Ok(())
            }
            _ => Err(SwapchainError::InvalidTransition),
        }
    }

    /// Release every presented slot whose fence is at or below `completed`.
    pub fn release_completed(&mut self, completed: SwapchainFence) -> usize {
        let mut released = 0;
        for slot in &mut self.slots {
            if let SwapchainSlotState::Presented { fence } = slot.state
                && fence <= completed
            {
                slot.state = SwapchainSlotState::Free;
                released += 1;
            }
        }
        self.releases += released as u64;
        released
    }
}

/// Counting snapshot for a [`FrameScheduler`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct FrameSchedulerStats {
    /// Calls to [`FrameScheduler::request`].
    pub requested: u64,
    /// Requests folded into an already pending frame (bounded depth one).
    pub coalesced: u64,
    /// In-flight frames completed with `presented = true`.
    pub presented: u64,
    /// In-flight frames completed without presentation, or cancelled pending frames.
    pub dropped: u64,
    /// `begin_frame` calls with no pending request.
    pub idle: u64,
}

/// Work handed to the renderer by [`FrameScheduler::begin_frame`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FrameTicket {
    pub sequence: u64,
}

/// Bounded state-change frame scheduler.
///
/// State changes call [`request`](Self::request); repeated changes coalesce
/// into a single pending frame (depth one) with no unbounded queue.
/// [`begin_frame`](Self::begin_frame) yields a [`FrameTicket`] only when a
/// frame was requested; idle calls return `None`. At most one frame is in
/// flight, while requests arriving during that frame coalesce into at most one
/// pending follow-up frame. [`complete`](Self::complete) releases the
/// in-flight frame as presented or dropped.
///
/// This separates scheduling from presentation timing: backend GPU fences,
/// vblank atomic flips and display-release fences govern when a rendered frame
/// is presented and released. A polling interval such as rio's
/// `FRAME_MS = 16` only throttles damage polling; it is not vsync.
#[derive(Clone, Debug, Default)]
pub struct FrameScheduler {
    pending: bool,
    in_flight: bool,
    sequence: u64,
    stats: FrameSchedulerStats,
}

impl FrameScheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request a frame for a state change. A request while a frame is already
    /// pending is coalesced into that single pending slot.
    pub fn request(&mut self) {
        self.stats.requested += 1;
        if self.pending {
            self.stats.coalesced += 1;
        } else {
            self.pending = true;
        }
    }

    /// Begin the pending frame. Returns `None` while a frame is already in
    /// flight or when no state change requested work; the latter counts idle.
    pub fn begin_frame(&mut self) -> Option<FrameTicket> {
        if self.in_flight {
            return None;
        }
        if !self.pending {
            self.stats.idle += 1;
            return None;
        }
        self.pending = false;
        self.in_flight = true;
        self.sequence = self.sequence.wrapping_add(1);
        Some(FrameTicket { sequence: self.sequence })
    }

    /// Complete the in-flight frame. `presented` true counts a presentation;
    /// false counts a dropped frame. Returns false when no frame is in flight.
    pub fn complete(&mut self, presented: bool) -> bool {
        if !self.in_flight {
            return false;
        }
        self.in_flight = false;
        if presented {
            self.stats.presented += 1;
        } else {
            self.stats.dropped += 1;
        }
        true
    }

    /// Discard a pending, not-yet-begun frame and count it as dropped.
    pub fn cancel_pending(&mut self) -> bool {
        if !self.pending {
            return false;
        }
        self.pending = false;
        self.stats.dropped += 1;
        true
    }

    pub fn has_pending(&self) -> bool {
        self.pending
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    /// Pending request queue depth (always 0 or 1).
    pub fn pending_depth(&self) -> usize {
        usize::from(self.pending)
    }

    /// In-flight frame depth (always 0 or 1).
    pub fn in_flight_depth(&self) -> usize {
        usize::from(self.in_flight)
    }

    pub fn stats(&self) -> FrameSchedulerStats {
        self.stats
    }
}
