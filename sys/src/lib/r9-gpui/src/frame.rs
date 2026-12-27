//! Explicit Layout -> Prepaint -> Paint frame pipeline.
//!
//! Application state stays retained while each scheduled frame rebuilds a
//! complete [`Scene`] through three observable phases:
//!
//! 1. [`FrameLayout`] / [`LayoutLayer`]: complete geometry, stacking order,
//!    clipping inputs, layer opacity, content metadata, hitbox geometry, and
//!    optional cursor/sweep geometry. Retained callers implement
//!    [`FrameLayoutSource`] or build a layout with the native builders.
//! 2. [`Prepaint`]: computes every primitive's effective clip
//!    (`bounds ∩ primitive clip ∩ layer clip ∩ screen`), shapes/rasterizes text
//!    through the shared [`TextPainter`]/[`SharedGlyphAtlas`], records atlas
//!    upload bookkeeping and clipped [`Hitbox`] records, and emits the complete
//!    back-to-front [`Scene`] into a [`PrepaintFrame`]. A `PrepaintFrame` can
//!    only be produced by prepaint; its fields are private.
//! 3. [`Paint`] / [`FramePipeline`]: feeds the complete scene to a
//!    [`ScenePresenter`], which clears the full target and renders/submits/
//!    presents it at the backend contract. Idle frames never call `render`.
//!
//! [`FramePipeline`] integrates the bounded [`FrameScheduler`] (pending and
//! in-flight depth one) and enforces phase order with a phase log and counters.
//! There is no Taffy/CSS dependency and no partial scene painting; every
//! scheduled frame paints the complete target.

use std::fmt;

use r9_draw::{Color, Point, Rectangle};

use crate::atlas::{AtlasUpload, SharedGlyphAtlas};
use crate::composition::{
    CursorPlacement, FrameScheduler, FrameSchedulerStats, FrameTicket, SoftwareCursor, SweepOverlay,
};
use crate::presenter::{PresentedFrame, PresenterError, ScenePresenter};
use crate::scene::{PolychromeSprite, Quad, Scene, ScenePrimitive};
use crate::text::TextPainter;

/// A text item placed by the layout phase.
#[derive(Clone, Debug, PartialEq)]
pub enum TextPlacement {
    /// Draw at frame coordinates, clipped to the text clip.
    At { x: i32, y: i32 },
    /// Draw vertically centered in `rect`, clipped to the text clip.
    InRect { rect: Rectangle, pad_x: i32 },
    /// Draw wrapped in `rect`, clipped to the text clip.
    Wrapped { rect: Rectangle, pad_x: i32 },
}

/// Text content metadata produced by layout; prepaint shapes/rasterizes it.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutText {
    pub text: String,
    pub clip: Rectangle,
    pub color: Color,
    pub scale: i32,
    pub placement: TextPlacement,
}

impl LayoutText {
    pub fn at(
        text: impl Into<String>,
        x: i32,
        y: i32,
        clip: Rectangle,
        color: Color,
        scale: i32,
    ) -> Self {
        Self {
            text: text.into(),
            clip: clip.canonical(),
            color,
            scale,
            placement: TextPlacement::At { x, y },
        }
    }

    pub fn in_rect(
        text: impl Into<String>,
        rect: Rectangle,
        clip: Rectangle,
        color: Color,
        scale: i32,
        pad_x: i32,
    ) -> Self {
        Self {
            text: text.into(),
            clip: clip.canonical(),
            color,
            scale,
            placement: TextPlacement::InRect { rect: rect.canonical(), pad_x },
        }
    }

    pub fn wrapped(
        text: impl Into<String>,
        rect: Rectangle,
        clip: Rectangle,
        color: Color,
        scale: i32,
        pad_x: i32,
    ) -> Self {
        Self {
            text: text.into(),
            clip: clip.canonical(),
            color,
            scale,
            placement: TextPlacement::Wrapped { rect: rect.canonical(), pad_x },
        }
    }
}

/// Ordered content metadata for one layer.
#[derive(Clone, Debug, PartialEq)]
pub enum LayoutContent {
    Primitive(ScenePrimitive),
    Text(LayoutText),
}

/// Interactive geometry described by layout; prepaint computes its clip.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutHitbox {
    pub id: u32,
    pub bounds: Rectangle,
    pub clip: Rectangle,
}

impl LayoutHitbox {
    pub fn new(id: u32, bounds: Rectangle) -> Self {
        let bounds = bounds.canonical();
        Self { id, bounds, clip: bounds }
    }

    pub fn with_clip(mut self, clip: Rectangle) -> Self {
        self.clip = clip.canonical();
        self
    }
}

/// One stacked layer in complete geometry, back-to-front order.
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutLayer {
    pub id: u32,
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub opacity: f32,
    pub opaque: bool,
    pub revision: u64,
    pub content: Vec<LayoutContent>,
    pub hitboxes: Vec<LayoutHitbox>,
}

impl LayoutLayer {
    pub fn new(id: u32, bounds: Rectangle) -> Self {
        let bounds = bounds.canonical();
        Self {
            id,
            bounds,
            clip: bounds,
            opacity: 1.0,
            opaque: true,
            revision: 0,
            content: Vec::new(),
            hitboxes: Vec::new(),
        }
    }

    pub fn with_clip(mut self, clip: Rectangle) -> Self {
        self.clip = clip.canonical();
        self
    }

    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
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

    pub fn push(&mut self, content: LayoutContent) -> &mut Self {
        self.content.push(content);
        self
    }

    pub fn push_primitive(&mut self, primitive: ScenePrimitive) -> &mut Self {
        self.content.push(LayoutContent::Primitive(primitive));
        self
    }

    pub fn push_text(&mut self, text: LayoutText) -> &mut Self {
        self.content.push(LayoutContent::Text(text));
        self
    }

    pub fn push_hitbox(&mut self, hitbox: LayoutHitbox) -> &mut Self {
        self.hitboxes.push(hitbox);
        self
    }
}

/// Complete layout input for one scheduled frame.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameLayout {
    pub screen: Rectangle,
    pub background: Color,
    /// Layers in back-to-front stacking order.
    pub layers: Vec<LayoutLayer>,
    pub sweep: Option<SweepOverlay>,
    pub cursor: Option<SoftwareCursor>,
    pub cursor_overlay: Option<Rectangle>,
}

impl FrameLayout {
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

    pub fn with_background(mut self, background: Color) -> Self {
        self.background = background;
        self
    }

    pub fn push_layer(&mut self, layer: LayoutLayer) -> &mut Self {
        self.layers.push(layer);
        self
    }

    pub fn with_layer(mut self, layer: LayoutLayer) -> Self {
        self.layers.push(layer);
        self
    }

    pub fn with_sweep(mut self, sweep: SweepOverlay) -> Self {
        self.sweep = Some(sweep);
        self
    }

    pub fn with_cursor(mut self, cursor: SoftwareCursor) -> Self {
        self.cursor = Some(cursor);
        self
    }

    pub fn with_cursor_overlay(mut self, overlay: Rectangle) -> Self {
        self.cursor_overlay = Some(overlay.canonical());
        self
    }
}

/// Retained-state caller contract: produce complete geometry each scheduled frame.
pub trait FrameLayoutSource {
    fn layout_frame(&self, screen: Rectangle) -> FrameLayout;
}

impl FrameLayoutSource for FrameLayout {
    fn layout_frame(&self, _screen: Rectangle) -> FrameLayout {
        self.clone()
    }
}

/// A clip-honoring interactive rectangle emitted by prepaint.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Hitbox {
    pub id: u32,
    pub layer: u32,
    pub bounds: Rectangle,
    pub effective_clip: Rectangle,
}

impl Hitbox {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.effective_clip.contains(Point::new(x, y))
    }
}

/// Draw-work counters for one prepaint pass.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct PrepaintStats {
    pub layers: usize,
    pub layers_culled: usize,
    pub primitives_input: usize,
    pub primitives_emitted: usize,
    pub primitives_culled: usize,
    pub text_items: usize,
    pub text_glyphs: usize,
    pub hitboxes: usize,
    pub atlas_uploads: usize,
    pub sweep_primitives: usize,
    pub cursor_primitives: usize,
}

/// Prepaint failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// Layout contained text content but no shared [`TextPainter`] was supplied.
    MissingTextPainter { layer: u32 },
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingTextPainter { layer } => {
                write!(f, "frame prepaint: layer {layer} has text but no TextPainter")
            }
        }
    }
}

impl std::error::Error for FrameError {}

/// A complete scene plus hitboxes/atlas bookkeeping produced only by prepaint.
#[derive(Clone, Debug, PartialEq)]
pub struct PrepaintFrame {
    scene: Scene,
    hitboxes: Vec<Hitbox>,
    atlas_uploads: Vec<AtlasUpload>,
    cursor: Option<CursorPlacement>,
    sweep_strips: Vec<Rectangle>,
    stats: PrepaintStats,
    sequence: Option<u64>,
}

impl PrepaintFrame {
    pub fn scene(&self) -> &Scene {
        &self.scene
    }

    pub fn into_scene(self) -> Scene {
        self.scene
    }

    pub fn hitboxes(&self) -> &[Hitbox] {
        &self.hitboxes
    }

    /// Topmost hitbox whose effective clip contains `(x, y)`.
    pub fn hit_test(&self, x: i32, y: i32) -> Option<&Hitbox> {
        self.hitboxes.iter().rev().find(|hitbox| hitbox.contains(x, y))
    }

    pub fn atlas_uploads(&self) -> &[AtlasUpload] {
        &self.atlas_uploads
    }

    pub fn atlas_upload_count(&self) -> usize {
        self.atlas_uploads.len()
    }

    pub fn cursor(&self) -> Option<&CursorPlacement> {
        self.cursor.as_ref()
    }

    pub fn sweep_strips(&self) -> &[Rectangle] {
        &self.sweep_strips
    }

    pub fn stats(&self) -> PrepaintStats {
        self.stats
    }

    pub fn sequence(&self) -> Option<u64> {
        self.sequence
    }

    pub(crate) fn with_sequence(mut self, sequence: u64) -> Self {
        self.sequence = Some(sequence);
        self
    }
}

/// Prepaint builder: clips every primitive, paints text through a shared
/// atlas, and builds the complete back-to-front [`Scene`].
pub struct Prepaint<'a> {
    layout: &'a FrameLayout,
    text: Option<&'a TextPainter>,
    atlas: Option<SharedGlyphAtlas>,
}

impl<'a> Prepaint<'a> {
    pub fn new(layout: &'a FrameLayout) -> Self {
        Self { layout, text: None, atlas: None }
    }

    pub fn with_text_painter(mut self, painter: &'a TextPainter) -> Self {
        self.text = Some(painter);
        self
    }

    /// Override the atlas used for upload tracking. By default the text
    /// painter's shared atlas is used; presenters still drain the uploads.
    pub fn with_atlas(mut self, atlas: SharedGlyphAtlas) -> Self {
        self.atlas = Some(atlas);
        self
    }

    pub fn build(self) -> Result<PrepaintFrame, FrameError> {
        let layout = self.layout;
        let screen = layout.screen.canonical();
        let painter = self.text;
        if let Some(painter) = painter {
            painter.begin_frame();
        }
        let atlas = self.atlas.or_else(|| painter.map(TextPainter::shared_atlas));
        let uploads_before = atlas.as_ref().map_or(0, |atlas| atlas.borrow().pending_len());

        let mut scene = Scene::new(screen);
        scene.background = layout.background;
        let mut hitboxes = Vec::new();
        let mut sweep_strips = Vec::new();
        let mut stats = PrepaintStats { layers: layout.layers.len(), ..Default::default() };

        for layer in &layout.layers {
            let layer_clip = layer.clip.canonical();
            let opacity = layer.opacity;
            let layer_visible = opacity > 0.0 && !layer_clip.is_empty() && !screen.is_empty();
            let mut emitted = false;
            if layer_visible {
                let opacity = opacity.min(1.0);
                for content in &layer.content {
                    match content {
                        LayoutContent::Primitive(primitive) => {
                            stats.primitives_input += 1;
                            let (bounds, clip) = primitive_bounds_clip(primitive);
                            let Some(effective) =
                                clip_intersection(&[bounds, clip, layer_clip, screen])
                            else {
                                stats.primitives_culled += 1;
                                continue;
                            };
                            let mut out = primitive.clone();
                            set_primitive_clip(&mut out, effective);
                            apply_opacity(&mut out, opacity);
                            scene.push(out);
                            stats.primitives_emitted += 1;
                            emitted = true;
                        }
                        LayoutContent::Text(text) => {
                            stats.text_items += 1;
                            let Some(text_clip) =
                                clip_intersection(&[text.clip, layer_clip, screen])
                            else {
                                continue;
                            };
                            let Some(painter) = painter else {
                                return Err(FrameError::MissingTextPainter { layer: layer.id });
                            };
                            let before = scene.len();
                            match &text.placement {
                                TextPlacement::At { x, y } => {
                                    painter.draw_text(
                                        &mut scene, text_clip, *x, *y, &text.text, text.color,
                                        text.scale,
                                    );
                                }
                                TextPlacement::InRect { rect, pad_x } => {
                                    painter.draw_in_rect_clipped(
                                        &mut scene, *rect, text_clip, &text.text, text.color,
                                        text.scale, *pad_x,
                                    );
                                }
                                TextPlacement::Wrapped { rect, pad_x } => {
                                    painter.draw_wrapped_clipped(
                                        &mut scene, *rect, text_clip, &text.text, text.color,
                                        text.scale, *pad_x,
                                    );
                                }
                            }
                            normalize_tail(&mut scene, before, layer_clip, screen, opacity);
                            let glyphs = scene.len().saturating_sub(before);
                            stats.text_glyphs += glyphs;
                            if glyphs > 0 {
                                emitted = true;
                            }
                        }
                    }
                }
                for hitbox in &layer.hitboxes {
                    let Some(effective) =
                        clip_intersection(&[hitbox.bounds, hitbox.clip, layer_clip, screen])
                    else {
                        continue;
                    };
                    hitboxes.push(Hitbox {
                        id: hitbox.id,
                        layer: layer.id,
                        bounds: hitbox.bounds.canonical(),
                        effective_clip: effective,
                    });
                    stats.hitboxes += 1;
                    emitted = true;
                }
            }
            if !emitted {
                stats.layers_culled += 1;
            }
        }

        if let Some(sweep) = &layout.sweep {
            for strip in sweep.strips() {
                let Some(clipped) = strip.canonical().intersect(screen) else { continue };
                if clipped.is_empty() {
                    continue;
                }
                let mut quad = Quad::new(strip, sweep.color);
                quad.clip = clipped;
                scene.push(ScenePrimitive::Quad(quad));
                sweep_strips.push(clipped);
                stats.sweep_primitives += 1;
            }
        }

        let cursor = layout
            .cursor
            .as_ref()
            .and_then(|cursor| cursor.placement(screen, layout.cursor_overlay));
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

        let atlas_uploads = match &atlas {
            Some(atlas) => {
                let atlas = atlas.borrow();
                let pending = atlas.pending_uploads();
                let start = if pending.len() >= uploads_before { uploads_before } else { 0 };
                pending[start..].to_vec()
            }
            None => Vec::new(),
        };
        stats.atlas_uploads = atlas_uploads.len();

        Ok(PrepaintFrame {
            scene,
            hitboxes,
            atlas_uploads,
            cursor,
            sweep_strips,
            stats,
            sequence: None,
        })
    }
}

/// The Paint phase: complete-target render/submit/present through the presenter.
pub struct Paint;

impl Paint {
    pub fn paint(
        frame: &PrepaintFrame,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<PresentedFrame, PresenterError> {
        presenter.render(frame.scene())
    }
}

/// One observed phase transition in a [`FramePipeline`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FramePhase {
    Layout,
    Prepaint,
    Paint,
}

impl fmt::Display for FramePhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Layout => f.write_str("layout"),
            Self::Prepaint => f.write_str("prepaint"),
            Self::Paint => f.write_str("paint"),
        }
    }
}

/// One entry in the pipeline phase log.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PhaseLogEntry {
    pub sequence: u64,
    pub phase: FramePhase,
}

/// Counting snapshot for a [`FramePipeline`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct FramePipelineStats {
    pub layout_phases: u64,
    pub prepaint_phases: u64,
    pub paint_phases: u64,
    pub presented: u64,
    pub failed: u64,
    pub aborted: u64,
}

/// Pipeline phase failures.
#[derive(Debug)]
pub enum FramePipelineError {
    NoActiveFrame(FramePhase),
    TicketMismatch { expected: u64, got: u64 },
    FrameSequenceMismatch { expected: u64, actual: Option<u64> },
    PhaseOutOfOrder { expected: FramePhase, current: Option<FramePhase>, attempted: FramePhase },
    Frame(FrameError),
    Presenter(PresenterError),
}

impl fmt::Display for FramePipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoActiveFrame(phase) => {
                write!(f, "frame pipeline: {phase} without an active frame")
            }
            Self::TicketMismatch { expected, got } => {
                write!(f, "frame pipeline: ticket {got} does not match active frame {expected}")
            }
            Self::FrameSequenceMismatch { expected, actual } => {
                write!(
                    f,
                    "frame pipeline: prepaint frame {actual:?} does not match ticket {expected}"
                )
            }
            Self::PhaseOutOfOrder { expected, current, attempted } => write!(
                f,
                "frame pipeline: cannot run {attempted} in phase {current:?} (expected {expected})"
            ),
            Self::Frame(err) => write!(f, "{err}"),
            Self::Presenter(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for FramePipelineError {}

impl From<FrameError> for FramePipelineError {
    fn from(err: FrameError) -> Self {
        Self::Frame(err)
    }
}

impl From<PresenterError> for FramePipelineError {
    fn from(err: PresenterError) -> Self {
        Self::Presenter(err)
    }
}

struct ActiveFrame {
    ticket: FrameTicket,
    phase: Option<FramePhase>,
    layout: Option<FrameLayout>,
}

/// Scheduled explicit Layout -> Prepaint -> Paint pipeline.
pub struct FramePipeline {
    scheduler: FrameScheduler,
    active: Option<ActiveFrame>,
    log: Vec<PhaseLogEntry>,
    stats: FramePipelineStats,
}

impl FramePipeline {
    pub fn new() -> Self {
        Self {
            scheduler: FrameScheduler::new(),
            active: None,
            log: Vec::new(),
            stats: FramePipelineStats::default(),
        }
    }

    /// Mark application state changed; bursts coalesce to depth one.
    pub fn request_frame(&mut self) {
        self.scheduler.request();
    }

    /// Start a pending frame. Idle or already in-flight calls return `None`
    /// and no phase or presenter render can run.
    pub fn begin_frame(&mut self) -> Option<FrameTicket> {
        let ticket = self.scheduler.begin_frame()?;
        self.active = Some(ActiveFrame { ticket, phase: None, layout: None });
        Some(ticket)
    }

    /// Layout phase: accept complete geometry for the active frame.
    pub fn layout(
        &mut self,
        ticket: FrameTicket,
        layout: FrameLayout,
    ) -> Result<(), FramePipelineError> {
        self.validate(ticket, None, FramePhase::Layout)?;
        let active = self.active.as_mut().expect("validated active frame");
        active.layout = Some(layout);
        active.phase = Some(FramePhase::Layout);
        self.stats.layout_phases += 1;
        self.log.push(PhaseLogEntry { sequence: ticket.sequence, phase: FramePhase::Layout });
        Ok(())
    }

    /// Prepaint phase: clip, hitbox, text/atlas bookkeeping, and complete Scene.
    pub fn prepaint(
        &mut self,
        ticket: FrameTicket,
        painter: Option<&TextPainter>,
    ) -> Result<PrepaintFrame, FramePipelineError> {
        self.validate(ticket, Some(FramePhase::Layout), FramePhase::Prepaint)?;
        let layout = self
            .active
            .as_mut()
            .and_then(|active| active.layout.take())
            .expect("layout validated above");
        let builder = Prepaint::new(&layout);
        let builder = match painter {
            Some(painter) => builder.with_text_painter(painter),
            None => builder,
        };
        match builder.build() {
            Ok(frame) => {
                let frame = frame.with_sequence(ticket.sequence);
                if let Some(active) = self.active.as_mut() {
                    active.phase = Some(FramePhase::Prepaint);
                }
                self.stats.prepaint_phases += 1;
                self.log
                    .push(PhaseLogEntry { sequence: ticket.sequence, phase: FramePhase::Prepaint });
                Ok(frame)
            }
            Err(err) => {
                self.stats.failed += 1;
                self.finish_dropped();
                Err(FramePipelineError::Frame(err))
            }
        }
    }

    /// Paint phase: render the complete prepainted scene and present it.
    pub fn paint(
        &mut self,
        ticket: FrameTicket,
        frame: &PrepaintFrame,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<PresentedFrame, FramePipelineError> {
        self.paint_with(ticket, frame, |frame| Paint::paint(frame, presenter))
    }

    /// Complete the paint phase through a caller-supplied presentation
    /// closure. The ticket completes once, only after the closure returns, so
    /// a window driving `R9Window::draw_frame` still gets phase accounting and
    /// exactly one presentation per scheduled frame.
    pub fn paint_with<F>(
        &mut self,
        ticket: FrameTicket,
        frame: &PrepaintFrame,
        present: F,
    ) -> Result<PresentedFrame, FramePipelineError>
    where
        F: FnOnce(&PrepaintFrame) -> Result<PresentedFrame, PresenterError>,
    {
        self.validate(ticket, Some(FramePhase::Prepaint), FramePhase::Paint)?;
        if frame.sequence() != Some(ticket.sequence) {
            return Err(FramePipelineError::FrameSequenceMismatch {
                expected: ticket.sequence,
                actual: frame.sequence(),
            });
        }
        match present(frame) {
            Ok(presented) => {
                if let Some(active) = self.active.as_mut() {
                    active.phase = Some(FramePhase::Paint);
                }
                self.stats.paint_phases += 1;
                self.stats.presented += 1;
                self.log
                    .push(PhaseLogEntry { sequence: ticket.sequence, phase: FramePhase::Paint });
                self.active = None;
                self.scheduler.complete(true);
                Ok(presented)
            }
            Err(err) => {
                self.stats.failed += 1;
                self.finish_dropped();
                Err(FramePipelineError::Presenter(err))
            }
        }
    }

    /// Run all phases for a requested frame; idle calls return `Ok(None)` and
    /// never invoke layout, prepaint, or presenter render.
    pub fn run_scheduled(
        &mut self,
        source: &dyn FrameLayoutSource,
        screen: Rectangle,
        painter: Option<&TextPainter>,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<Option<PresentedFrame>, FramePipelineError> {
        let Some(ticket) = self.begin_frame() else { return Ok(None) };
        let layout = source.layout_frame(screen);
        self.layout(ticket, layout)?;
        let frame = self.prepaint(ticket, painter)?;
        let presented = self.paint(ticket, &frame, presenter)?;
        Ok(Some(presented))
    }

    /// Drop the active frame before paint (for example on shutdown).
    pub fn abort_frame(&mut self) -> bool {
        if self.active.is_none() {
            return false;
        }
        self.stats.aborted += 1;
        self.finish_dropped();
        true
    }

    pub fn cancel_pending(&mut self) -> bool {
        self.scheduler.cancel_pending()
    }

    pub fn has_pending(&self) -> bool {
        self.scheduler.has_pending()
    }

    pub fn is_in_flight(&self) -> bool {
        self.scheduler.is_in_flight()
    }

    pub fn pending_depth(&self) -> usize {
        self.scheduler.pending_depth()
    }

    pub fn in_flight_depth(&self) -> usize {
        self.scheduler.in_flight_depth()
    }

    pub fn active_phase(&self) -> Option<FramePhase> {
        self.active.as_ref().and_then(|active| active.phase)
    }

    pub fn stats(&self) -> FramePipelineStats {
        self.stats
    }

    pub fn scheduler_stats(&self) -> FrameSchedulerStats {
        self.scheduler.stats()
    }

    pub fn phase_log(&self) -> &[PhaseLogEntry] {
        &self.log
    }

    pub fn clear_phase_log(&mut self) {
        self.log.clear();
    }

    fn validate(
        &self,
        ticket: FrameTicket,
        expected: Option<FramePhase>,
        attempted: FramePhase,
    ) -> Result<(), FramePipelineError> {
        let Some(active) = &self.active else {
            return Err(FramePipelineError::NoActiveFrame(attempted));
        };
        if active.ticket.sequence != ticket.sequence {
            return Err(FramePipelineError::TicketMismatch {
                expected: active.ticket.sequence,
                got: ticket.sequence,
            });
        }
        let phase_ok = match expected {
            None => active.phase.is_none(),
            Some(phase) => active.phase == Some(phase),
        };
        if !phase_ok {
            let expected = expected.unwrap_or(FramePhase::Layout);
            return Err(FramePipelineError::PhaseOutOfOrder {
                expected,
                current: active.phase,
                attempted,
            });
        }
        Ok(())
    }

    fn finish_dropped(&mut self) {
        self.active = None;
        self.scheduler.complete(false);
    }
}

impl Default for FramePipeline {
    fn default() -> Self {
        Self::new()
    }
}

fn clip_intersection(rects: &[Rectangle]) -> Option<Rectangle> {
    let mut iter = rects.iter().map(|rect| rect.canonical());
    let mut acc = iter.next()?;
    if acc.is_empty() {
        return None;
    }
    for rect in iter {
        acc = acc.intersect(rect)?;
    }
    Some(acc)
}

fn primitive_bounds_clip(primitive: &ScenePrimitive) -> (Rectangle, Rectangle) {
    match primitive {
        ScenePrimitive::Quad(quad) => (quad.bounds, quad.clip),
        ScenePrimitive::Shadow(shadow) => (shadow.bounds, shadow.clip),
        ScenePrimitive::MonochromeSprite(sprite) => (sprite.bounds, sprite.clip),
        ScenePrimitive::PolychromeSprite(sprite) => (sprite.bounds, sprite.clip),
        ScenePrimitive::Underline(underline) => (underline.bounds, underline.clip),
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

fn scale_alpha(color: Color, opacity: f32) -> Color {
    if opacity >= 1.0 {
        return color;
    }
    let alpha = (f32::from(color.a()) * opacity).round().clamp(0.0, 255.0) as u8;
    color.with_alpha(alpha)
}

fn apply_opacity(primitive: &mut ScenePrimitive, opacity: f32) {
    if opacity >= 1.0 {
        return;
    }
    match primitive {
        ScenePrimitive::Quad(quad) => {
            quad.background = scale_alpha(quad.background, opacity);
            quad.border = scale_alpha(quad.border, opacity);
        }
        ScenePrimitive::Shadow(shadow) => shadow.color = scale_alpha(shadow.color, opacity),
        ScenePrimitive::MonochromeSprite(sprite) => {
            sprite.color = scale_alpha(sprite.color, opacity);
        }
        ScenePrimitive::PolychromeSprite(sprite) => {
            sprite.opacity = (sprite.opacity * opacity).clamp(0.0, 1.0);
        }
        ScenePrimitive::Underline(underline) => {
            underline.color = scale_alpha(underline.color, opacity);
        }
    }
}

fn normalize_tail(
    scene: &mut Scene,
    start: usize,
    layer_clip: Rectangle,
    screen: Rectangle,
    opacity: f32,
) {
    let primitives = scene.primitives_mut();
    let mut index = start.min(primitives.len());
    while index < primitives.len() {
        let effective = {
            let (bounds, clip) = primitive_bounds_clip(&primitives[index]);
            clip_intersection(&[bounds, clip, layer_clip, screen])
        };
        match effective {
            Some(clip) => {
                set_primitive_clip(&mut primitives[index], clip);
                apply_opacity(&mut primitives[index], opacity);
                index += 1;
            }
            None => {
                primitives.remove(index);
            }
        }
    }
}
