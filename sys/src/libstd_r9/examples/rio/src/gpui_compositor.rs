#![forbid(unsafe_code)]

//! The `r9-gpui` compositor for `rio`.
//!
//! Window borders, focus highlight, the `vdbar` virtual-desktop strip and
//! the desktop are emitted as one [`Scene`].  Externally bound `#G`
//! surfaces keep their `gpu_res_id` in [`GpuSurface`] for the host-blit
//! path; the compositor never copies guest pixels.
//!
//! A configured [`GpuiStyle`] maps theme roles and border width onto quads.
//! Shadows, wallpaper textures and body opacity are emitted only when the
//! presenter's [`PresenterCapabilities`] say it renders them faithfully;
//! otherwise the frame degrades to opaque fills and records a
//! [`GpuiDiagnostic`] so the caller can route effects to the native renderer.
//! External `#G` surfaces are always opaque: the host blit never blends.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::rc::Rc;

use r9_desktop_config::{ColorRole, ResolvedDesktop, Rgba, ShadowSpec};
use r9_draw::{Color, Rectangle};
use r9_gpui::atlas::AtlasTile;
use r9_gpui::composition::{
    CompositionLayer, CompositionModel, CompositionTracker, ComposedFrame, SoftwareCursor,
    SweepOverlay,
};
use r9_gpui::presenter::PresenterCapabilities;
use r9_gpui::scene::{PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow};
use r9_gpui::theme::{Theme, bevel_highlight, bevel_shadow, to_draw_color};
use r9_gpui::{
    FrameLayout, FrameLayoutSource, FramePipeline, FramePipelineError, GpuWindowFactory,
    LayoutHitbox, LayoutLayer, MaliWindowFactory, PrepaintFrame, PresentedFrame, PresenterError,
    ScenePresenter, SoftwareScenePresenter, SoftwareSurface, WindowRenderPath,
};

use crate::effects::{scale_alpha, shadow_extent_rounded};
use crate::frame_phases::{
    CURSOR_HITBOX_ID, FramePhase as RioFramePhase, PhaseCounts, PhaseEntry, PhaseReport,
    SWEEP_HITBOX_ID,
};
use crate::geometry::WindowGeometry;
use crate::vdesk::VdeskManager;
use crate::window::{
    BODY_COLOR, DESKTOP_COLOR, FOCUS_BORDER, IDLE_BORDER, TITLE_COLOR, WinId, Window, WindowManager,
};
use crate::wsys::CompositorStats;

/// The virtual desktop bar height.
pub const VDBAR_H: i32 = 26;
/// The bar background.
pub const VDBAR_BG: u32 = 0x1F29_38FF;
/// The active desktop tab.
pub const VDBAR_ACTIVE: u32 = 0x2E7D_32FF;
/// The inactive desktop tab.
pub const VDBAR_TAB: u32 = 0x3B4A_5FFF;
/// The external-surface placeholder fill.
pub const GPU_SURFACE_BG: u32 = 0x2A2A_2AFF;
/// Layer id of the desktop/wallpaper base layer in a [`CompositionModel`].
pub const BASE_LAYER_ID: u32 = 0;
/// Layer id of the virtual-desktop bar overlay layer.
pub const VDBAR_LAYER_ID: u32 = u32::MAX;
/// Base layer id for per-layer shadow geometry in a [`FrameLayout`].
const SHADOW_LAYER_BASE: u32 = 0x8000_0000;
/// Hitbox id of the sweep/drag overlay in a retained frame layout.
pub const SWEEP_LAYOUT_HITBOX_ID: u32 = SWEEP_HITBOX_ID;
/// Hitbox id of the cursor overlay in a retained frame layout.
pub const CURSOR_LAYOUT_HITBOX_ID: u32 = CURSOR_HITBOX_ID;

/// Convert retained composition state into complete Layout geometry, stacking,
/// per-layer clips, overlays, and interactive hitboxes. This is the retained
/// model -> `FrameLayout` conversion used by the GPUI Layout phase; Prepaint
/// computes effective clips/hitboxes and the complete Scene from it.
pub fn composition_layout(model: &CompositionModel) -> FrameLayout {
    let screen = model.screen.canonical();
    let mut layout = FrameLayout::new(screen).with_background(model.background);
    for (index, layer) in model.layers.iter().enumerate() {
        let bounds = layer.bounds.canonical();
        let clip = layer.clip.canonical();
        if !layer.shadows.is_empty() {
            let mut extent = Rectangle::default();
            for shadow in &layer.shadows {
                let shadow_extent =
                    shadow.bounds.canonical().union(shadow.clip.canonical());
                extent = if extent.is_empty() { shadow_extent } else { extent.union(shadow_extent) };
            }
            if let Some(visible) = extent.intersect(screen).filter(|rect| !rect.is_empty()) {
                let mut shadow_layer =
                    LayoutLayer::new(SHADOW_LAYER_BASE.wrapping_add(index as u32), visible)
                        .with_clip(screen)
                        .with_opacity(1.0)
                        .with_opaque(false)
                        .with_revision(layer.revision);
                for shadow in &layer.shadows {
                    shadow_layer.push_primitive(ScenePrimitive::Shadow(shadow.clone()));
                }
                layout.push_layer(shadow_layer);
            }
        }
        let mut out = LayoutLayer::new(layer.id, bounds)
            .with_clip(clip)
            .with_opacity(1.0)
            .with_opaque(layer.opaque)
            .with_revision(layer.revision);
        for primitive in &layer.primitives {
            out.push_primitive(primitive.clone());
        }
        out.push_hitbox(LayoutHitbox::new(layer.id, bounds).with_clip(clip));
        layout.push_layer(out);
    }
    if let Some(sweep) = &model.sweep {
        layout = layout.with_sweep(sweep.clone());
        if let Some(visible) =
            sweep.rect.canonical().intersect(screen).filter(|rect| !rect.is_empty())
        {
            let mut overlay = LayoutLayer::new(SWEEP_HITBOX_ID, visible)
                .with_clip(screen)
                .with_opaque(false);
            overlay.push_hitbox(LayoutHitbox::new(SWEEP_HITBOX_ID, sweep.rect.canonical()));
            layout.push_layer(overlay);
        }
    }
    if let Some(cursor) = &model.cursor {
        layout = layout.with_cursor(cursor.clone());
        if let Some(overlay) = model.cursor_overlay {
            layout = layout.with_cursor_overlay(overlay);
        }
        if let Some(placement) = cursor.placement(screen, model.cursor_overlay)
            && let Some(visible) =
                placement.bounds.canonical().intersect(screen).filter(|rect| !rect.is_empty())
        {
            let mut overlay = LayoutLayer::new(CURSOR_HITBOX_ID, visible)
                .with_clip(screen)
                .with_opaque(false);
            overlay.push_hitbox(LayoutHitbox::new(CURSOR_HITBOX_ID, placement.bounds));
            layout.push_layer(overlay);
        }
    }
    layout
}

/// Convert an already-complete [`Scene`] into a one-layer frame layout for the
/// explicit phase path (used by direct scene presentation entry points).
pub fn scene_layout(scene: &Scene) -> FrameLayout {
    let screen = scene.bounds.canonical();
    let mut layout = FrameLayout::new(screen).with_background(scene.background);
    if !scene.is_empty() {
        let mut layer = LayoutLayer::new(0, screen).with_clip(screen).with_revision(0);
        for primitive in scene.primitives() {
            layer.push_primitive(primitive.clone());
        }
        layout.push_layer(layer);
    }
    layout
}

/// Retained [`FrameLayoutSource`] over a [`CompositionModel`].
pub struct CompositionLayoutSource<'a> {
    model: &'a CompositionModel,
}

impl<'a> CompositionLayoutSource<'a> {
    pub fn new(model: &'a CompositionModel) -> Self {
        Self { model }
    }
}

impl FrameLayoutSource for CompositionLayoutSource<'_> {
    fn layout_frame(&self, _screen: Rectangle) -> FrameLayout {
        composition_layout(self.model)
    }
}

/// Retained [`FrameLayoutSource`] over a complete [`Scene`].
pub struct SceneLayoutSource<'a> {
    scene: &'a Scene,
}

impl<'a> SceneLayoutSource<'a> {
    pub fn new(scene: &'a Scene) -> Self {
        Self { scene }
    }
}

impl FrameLayoutSource for SceneLayoutSource<'_> {
    fn layout_frame(&self, _screen: Rectangle) -> FrameLayout {
        scene_layout(self.scene)
    }
}

fn pipeline_error(err: FramePipelineError) -> PresenterError {
    match err {
        FramePipelineError::Presenter(err) => err,
        other => PresenterError::Io(io::Error::other(other.to_string())),
    }
}

/// One externally rendered `#G` surface composited above the scene.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GpuSurface {
    /// The `rio` window id.
    pub window_id: WinId,
    /// The VirtIO-GPU Venus resource to blit.
    pub gpu_res_id: u32,
    /// The destination rectangle in window coordinates.
    pub dest: Rectangle,
    /// The resource width.
    pub width: u32,
    /// The resource height.
    pub height: u32,
}

/// One composed frame: scene primitives plus the host-blit pass-through.
#[derive(Clone, Debug)]
pub struct GpuiFrame {
    /// The scene to submit.
    pub scene: Scene,
    /// External surfaces to sample by resource id.
    pub gpu_surfaces: Vec<GpuSurface>,
    /// Per-pass counters.
    pub stats: CompositorStats,
    /// Requested effects the backend could not render, once each.
    pub diagnostics: Vec<GpuiDiagnostic>,
    /// Whether scene quads may carry translucent alpha.
    pub alpha_capable: bool,
}

/// Optional overlays composed on top of the GPUI/rio scene.
#[derive(Clone, Debug)]
pub struct GpuiOverlay {
    /// Selection/sweep outline rectangle.
    pub sweep: Option<Rectangle>,
    pub sweep_thickness: i32,
    /// Defaults to the configured theme's sweep colour.
    pub sweep_color: Option<Color>,
    /// Software cursor overlay (VOP2 has no legacy hardware cursor plane).
    pub cursor: Option<SoftwareCursor>,
    /// Exclusive overlay that hides/clips the cursor beneath it.
    pub cursor_overlay: Option<Rectangle>,
}

impl Default for GpuiOverlay {
    fn default() -> Self {
        Self {
            sweep: None,
            sweep_thickness: 2,
            sweep_color: None,
            cursor: None,
            cursor_overlay: None,
        }
    }
}

/// A layered/sweep/cursor-composed GPUI frame.
#[derive(Clone, Debug)]
pub struct GpuiLayeredFrame {
    pub frame: GpuiFrame,
    pub composed: ComposedFrame,
    pub model: CompositionModel,
}

/// One complete frame that passed through the explicit Layout -> Prepaint ->
/// Paint pipeline.
#[derive(Clone, Debug)]
pub struct GpuiPhasedFrame {
    pub frame: GpuiFrame,
    pub prepaint: PrepaintFrame,
    pub presented: PresentedFrame,
}

/// A configured effect the frame left out or kept opaque.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum GpuiDiagnostic {
    /// Drop shadow requested; the backend lacks faithful shadows.
    ShadowUnsupported,
    /// Body opacity below 100%; the backend cannot blend.
    OpacityUnsupported,
    /// Wallpaper requested; no polychrome backend or no cached texture.
    WallpaperUnsupported,
    /// Translucency requested for this `#G` window; its blit stays opaque.
    ExternalSurfaceOpaque(WinId),
}

/// The shared desktop style as the GPUI path consumes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuiStyle {
    pub theme: Theme,
    pub shadow: Option<ShadowSpec>,
    pub opacity_focused: u8,
    pub opacity_unfocused: u8,
    /// A wallpaper image is configured.
    pub wallpaper: bool,
}

impl GpuiStyle {
    /// Opaque, shadowless, no wallpaper.
    pub fn new(theme: Theme) -> Self {
        Self { theme, shadow: None, opacity_focused: 100, opacity_unfocused: 100, wallpaper: false }
    }

    pub fn from_resolved(resolved: &ResolvedDesktop) -> Self {
        Self {
            theme: Theme::from_resolved(resolved),
            shadow: resolved.shadow.clone(),
            opacity_focused: resolved.opacity_focused,
            opacity_unfocused: resolved.opacity_unfocused,
            wallpaper: resolved.wallpaper.is_some(),
        }
    }

    pub fn with_shadow(mut self, shadow: Option<ShadowSpec>) -> Self {
        self.shadow = shadow;
        self
    }

    pub fn with_opacity(mut self, focused: u8, unfocused: u8) -> Self {
        self.opacity_focused = focused.min(100);
        self.opacity_unfocused = unfocused.min(100);
        self
    }

    pub fn with_wallpaper(mut self, wallpaper: bool) -> Self {
        self.wallpaper = wallpaper;
        self
    }

    fn opacity(&self, focused: bool) -> u8 {
        if focused { self.opacity_focused } else { self.opacity_unfocused }
    }
}

/// One desktop tab parsed from `/dev/wsys/vdesk`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VdbarSlot {
    /// The slot id.
    pub id: u32,
    /// The tab label.
    pub label: String,
    /// Whether the slot is current.
    pub active: bool,
    /// The window count shown in the tab.
    pub windows: usize,
}

struct VdbarColors {
    bg: Color,
    active: Color,
    tab: Color,
    text: Color,
    badge: Color,
}

const LEGACY_VDBAR: VdbarColors = VdbarColors {
    bg: Color(VDBAR_BG),
    active: Color(VDBAR_ACTIVE),
    tab: Color(VDBAR_TAB),
    text: Color(0xFFFF_FFFF),
    badge: Color(0x0B12_20FF),
};

#[derive(Clone, Debug)]
struct WindowSpan {
    id: WinId,
    start: usize,
    end: usize,
    bounds: Rectangle,
    opaque: bool,
}

#[derive(Clone, Debug)]
struct VdbarSpan {
    start: usize,
    end: usize,
    bounds: Rectangle,
    opaque: bool,
}

struct GpuiBuilt {
    frame: GpuiFrame,
    windows: Vec<WindowSpan>,
    vdbar: Option<VdbarSpan>,
}

struct FrameBuilder {
    scene: Scene,
    stats: CompositorStats,
    gpu_surfaces: Vec<GpuSurface>,
    diagnostics: Vec<GpuiDiagnostic>,
    windows: Vec<WindowSpan>,
}

impl FrameBuilder {
    fn quad(&mut self, quad: Quad) {
        self.scene.push(ScenePrimitive::Quad(quad));
    }

    fn diagnose(&mut self, diagnostic: GpuiDiagnostic) {
        if !self.diagnostics.contains(&diagnostic) {
            self.diagnostics.push(diagnostic);
        }
    }
}

/// Role colours as quads may carry them on this backend.
#[derive(Copy, Clone)]
struct Painter {
    alpha: bool,
}

impl Painter {
    fn opaque(self, c: Rgba) -> Color {
        to_draw_color(Rgba { a: 0xFF, ..c })
    }

    fn color(self, c: Rgba) -> Color {
        if self.alpha { to_draw_color(c) } else { self.opaque(c) }
    }

    fn body(self, c: Rgba, opacity: u8) -> Color {
        if self.alpha {
            to_draw_color(Rgba { a: scale_alpha(c.a, opacity), ..c })
        } else {
            self.opaque(c)
        }
    }
}

/// A `rio` compositor over `r9-gpui` scenes.
#[derive(Clone, Debug)]
pub struct GpuiCompositor {
    screen: Rectangle,
    style: Option<GpuiStyle>,
    caps: PresenterCapabilities,
    wallpaper_tile: Option<AtlasTile>,
}

impl GpuiCompositor {
    /// Compose for a screen with the legacy unconfigured colours.
    pub fn new(screen: Rectangle) -> Self {
        Self {
            screen: screen.canonical(),
            style: None,
            caps: PresenterCapabilities::NONE,
            wallpaper_tile: None,
        }
    }

    /// Compose with a configured style for a backend declaring `caps`.
    pub fn with_style(screen: Rectangle, style: GpuiStyle, caps: PresenterCapabilities) -> Self {
        Self { style: Some(style), caps, ..Self::new(screen) }
    }

    pub fn style(&self) -> Option<&GpuiStyle> {
        self.style.as_ref()
    }

    pub fn capabilities(&self) -> PresenterCapabilities {
        self.caps
    }

    /// The decoded wallpaper already uploaded to the presenter's polychrome atlas.
    pub fn set_wallpaper_tile(&mut self, tile: Option<AtlasTile>) {
        self.wallpaper_tile = tile;
    }

    /// The screen rectangle.
    pub fn screen(&self) -> Rectangle {
        self.screen
    }

    /// The vdbar strip.
    pub fn vdbar_rect(&self) -> Rectangle {
        Rectangle::from_coords(
            self.screen.min.x,
            (self.screen.max.y - VDBAR_H).max(self.screen.min.y),
            self.screen.max.x,
            self.screen.max.y,
        )
    }

    /// Parse the virtual-desktop table into bar tabs.
    pub fn vdbar_slots(vdesk: &VdeskManager) -> Vec<VdbarSlot> {
        let table = vdesk.format_vdesk_table();
        let mut slots = Vec::new();
        for line in table.lines() {
            let mut words = line.split_whitespace();
            let Some(id) = words.next().and_then(|value| value.parse::<u32>().ok()) else {
                continue;
            };
            let _kind = words.next();
            let active = words.next() == Some("*");
            let windows = words.next().and_then(|value| value.parse().ok()).unwrap_or(0);
            let _target = words.next();
            let label = words.collect::<Vec<_>>().join(" ");
            slots.push(VdbarSlot { id, label, active, windows });
        }
        slots
    }

    /// Build one scene and its external-surface descriptors.
    pub fn build_frame(&self, wm: &WindowManager) -> GpuiFrame {
        self.build_built(wm, self.caps).frame
    }

    fn build_built(&self, wm: &WindowManager, caps: PresenterCapabilities) -> GpuiBuilt {
        let mut out = FrameBuilder {
            scene: Scene::new(self.screen),
            stats: CompositorStats::default(),
            gpu_surfaces: Vec::new(),
            diagnostics: Vec::new(),
            windows: Vec::new(),
        };
        let record_vdbar = |out: &mut FrameBuilder, bar: Rectangle, bg: Color, colors: &VdbarColors| {
            let start = out.scene.len();
            self.push_vdbar(&mut out.scene, &wm.vdesk, colors);
            let end = out.scene.len();
            if end > start && !bar.is_empty() {
                Some(VdbarSpan {
                    start,
                    end,
                    bounds: bar,
                    opaque: bg.a() == 255,
                })
            } else {
                None
            }
        };
        let vdbar = match &self.style {
            None => {
                out.quad(Quad::new(self.screen, Color(DESKTOP_COLOR)));
                self.push_legacy_windows(&mut out, wm);
                record_vdbar(&mut out, self.vdbar_rect(), LEGACY_VDBAR.bg, &LEGACY_VDBAR)
            }
            Some(style) => {
                let paint = Painter { alpha: caps.alpha };
                let t = &style.theme;
                out.quad(Quad::new(self.screen, paint.opaque(t.rgba(ColorRole::Desktop))));
                if style.wallpaper {
                    match self.wallpaper_tile.filter(|_| caps.polychrome) {
                        Some(tile) => {
                            out.scene.push(ScenePrimitive::PolychromeSprite(
                                PolychromeSprite::new(self.screen, tile),
                            ));
                        }
                        None => out.diagnose(GpuiDiagnostic::WallpaperUnsupported),
                    }
                }
                self.push_styled_windows(&mut out, wm, style, caps, paint);
                let vdbar = VdbarColors {
                    bg: paint.color(t.rgba(ColorRole::VdbarBg)),
                    active: paint.color(t.rgba(ColorRole::VdbarActive)),
                    tab: paint.color(t.rgba(ColorRole::VdbarTab)),
                    text: paint.color(t.rgba(ColorRole::VdbarText)),
                    badge: paint.color(t.rgba(ColorRole::VdbarBadge)),
                };
                record_vdbar(&mut out, self.vdbar_rect(), vdbar.bg, &vdbar)
            }
        };
        GpuiBuilt {
            frame: GpuiFrame {
                scene: out.scene,
                gpu_surfaces: out.gpu_surfaces,
                stats: out.stats,
                diagnostics: out.diagnostics,
                alpha_capable: caps.alpha,
            },
            windows: out.windows,
            vdbar,
        }
    }

    fn style_stamp(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        format!("{:?}", self.style).hash(&mut hasher);
        self.caps.shadows.hash(&mut hasher);
        self.caps.polychrome.hash(&mut hasher);
        self.caps.alpha.hash(&mut hasher);
        self.wallpaper_tile
            .map(|tile| (tile.kind, tile.rect.x, tile.rect.y, tile.rect.width, tile.rect.height, tile.image))
            .hash(&mut hasher);
        hasher.finish()
    }

    fn window_revision(window: &Window, style_stamp: u64) -> u64 {
        let mut hasher = DefaultHasher::new();
        style_stamp.hash(&mut hasher);
        window.id.hash(&mut hasher);
        window.label.hash(&mut hasher);
        window.rect.hash(&mut hasher);
        window.hidden.hash(&mut hasher);
        window.current.hash(&mut hasher);
        window.scrolling.hash(&mut hasher);
        window.gpu_res_id.hash(&mut hasher);
        window.gpu_width.hash(&mut hasher);
        window.gpu_height.hash(&mut hasher);
        window.console.len().hash(&mut hasher);
        window.console.total_written().hash(&mut hasher);
        window.console.dropped().hash(&mut hasher);
        window.border_width().hash(&mut hasher);
        window.corner_radius().hash(&mut hasher);
        hasher.finish()
    }

    fn model_from_built(
        &self,
        wm: &WindowManager,
        built: &GpuiBuilt,
        overlay: &GpuiOverlay,
    ) -> CompositionModel {
        let style_stamp = self.style_stamp();
        let primitives = built.frame.scene.primitives();
        let base_end = built
            .windows
            .first()
            .map(|span| span.start)
            .or_else(|| built.vdbar.as_ref().map(|span| span.start))
            .unwrap_or(primitives.len());
        let mut model = CompositionModel::new(self.screen);
        model.background = built.frame.scene.background;
        if base_end > 0 {
            let base = CompositionLayer::new(BASE_LAYER_ID, self.screen)
                .with_clip(self.screen)
                .with_opaque(true)
                .with_revision(style_stamp)
                .with_primitives(primitives[..base_end].to_vec());
            model.push_layer(base);
        }
        for span in &built.windows {
            if span.end <= span.start {
                continue;
            }
            let mut shadows = Vec::new();
            let mut content = Vec::new();
            for primitive in &primitives[span.start..span.end] {
                match primitive {
                    ScenePrimitive::Shadow(shadow) => shadows.push(shadow.clone()),
                    other => content.push(other.clone()),
                }
            }
            let revision = wm
                .window(span.id)
                .map_or(style_stamp, |window| Self::window_revision(window, style_stamp));
            let layer = CompositionLayer::new(span.id, span.bounds)
                .with_clip(span.bounds)
                .with_opaque(span.opaque)
                .with_revision(revision)
                .with_shadows(shadows)
                .with_primitives(content);
            model.push_layer(layer);
        }
        if let Some(vdbar) = &built.vdbar {
            let layer = CompositionLayer::new(VDBAR_LAYER_ID, vdbar.bounds)
                .with_clip(vdbar.bounds)
                .with_opaque(vdbar.opaque)
                .with_revision(style_stamp)
                .with_primitives(primitives[vdbar.start..vdbar.end].to_vec());
            model.push_layer(layer);
        }
        if let Some(rect) = overlay.sweep {
            let color = overlay.sweep_color.unwrap_or_else(|| {
                self.style
                    .as_ref()
                    .map(|style| to_draw_color(style.theme.rgba(ColorRole::Sweep)))
                    .unwrap_or(Color::WHITE)
            });
            model.sweep = Some(SweepOverlay::new(rect, overlay.sweep_thickness.max(1), color));
        }
        model.cursor = overlay.cursor.clone();
        model.cursor_overlay = overlay.cursor_overlay;
        model
    }

    /// Build the layered P3 composition model for `wm` plus optional overlays.
    pub fn build_composition_model(
        &self,
        wm: &WindowManager,
        overlay: &GpuiOverlay,
    ) -> CompositionModel {
        let built = self.build_built(wm, self.caps);
        self.model_from_built(wm, &built, overlay)
    }

    /// Build a layered/composed frame with occlusion culling, sweep and cursor.
    pub fn build_layered_frame(
        &self,
        wm: &WindowManager,
        overlay: &GpuiOverlay,
    ) -> GpuiLayeredFrame {
        let built = self.build_built(wm, self.caps);
        let model = self.model_from_built(wm, &built, overlay);
        let composed = model.compose();
        let mut frame = built.frame;
        frame.scene = composed.scene.clone();
        GpuiLayeredFrame { frame, composed, model }
    }

    /// Build the complete retained Layout input (geometry, stacking, clips,
    /// overlays, and interactive hitboxes) for `wm` plus optional overlays.
    pub fn build_layout(&self, wm: &WindowManager, overlay: &GpuiOverlay) -> FrameLayout {
        let built = self.build_built(wm, self.caps);
        let model = self.model_from_built(wm, &built, overlay);
        composition_layout(&model)
    }

    /// Run one scheduled frame through Layout -> Prepaint -> Paint. The
    /// pipeline decides whether a frame is due; idle calls return `Ok(None)`
    /// without running layout, prepaint, paint, or presenter render.
    pub fn render_pipeline(
        &self,
        wm: &WindowManager,
        overlay: &GpuiOverlay,
        pipeline: &mut FramePipeline,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<Option<GpuiPhasedFrame>, PresenterError> {
        let Some(ticket) = pipeline.begin_frame() else { return Ok(None) };
        let caps = self.caps.intersect(presenter.capabilities());
        let built = self.build_built(wm, caps);
        let model = self.model_from_built(wm, &built, overlay);
        let layout = composition_layout(&model);
        pipeline.layout(ticket, layout).map_err(pipeline_error)?;
        let prepaint = pipeline.prepaint(ticket, None).map_err(pipeline_error)?;
        let presented = pipeline.paint(ticket, &prepaint, presenter).map_err(pipeline_error)?;
        let mut frame = built.frame;
        frame.scene = prepaint.scene().clone();
        Ok(Some(GpuiPhasedFrame { frame, prepaint, presented }))
    }

    fn push_legacy_windows(&self, out: &mut FrameBuilder, wm: &WindowManager) {
        for id in wm.visible_windows() {
            let Some(window) = wm.window(id) else { continue };
            let start = out.scene.len();
            let border = if window.current { FOCUS_BORDER } else { IDLE_BORDER };
            let width = if window.current { 4.0 } else { 2.0 };
            out.quad(Quad::new(window.rect, Color(border)).with_border(Color(border), [width; 4]));
            out.quad(Quad::new(window.titlebar_rect(), Color(TITLE_COLOR)));
            if window.has_gpu() {
                out.stats.gpu_surfaces += 1;
                out.quad(Quad::new(window.content_rect(), Color(GPU_SURFACE_BG)));
                out.gpu_surfaces.push(GpuSurface {
                    window_id: id,
                    gpu_res_id: window.gpu_res_id.unwrap_or(0),
                    dest: window.content_rect(),
                    width: window.gpu_width,
                    height: window.gpu_height,
                });
            } else {
                out.quad(Quad::new(window.content_rect(), Color(BODY_COLOR)));
            }
            let label_rect = Rectangle::from_coords(
                window.titlebar_rect().min.x + 8,
                window.titlebar_rect().min.y + 8,
                window.titlebar_rect().max.x - 8,
                window.titlebar_rect().min.y + 12,
            );
            out.quad(Quad::new(
                label_rect,
                if window.current { Color(0x0F76_6EFF) } else { Color(0x6474_8BFF) },
            ));
            if window.dirty {
                out.stats.damaged += 1;
            }
            out.stats.windows += 1;
            out.windows.push(WindowSpan {
                id,
                start,
                end: out.scene.len(),
                bounds: window.rect,
                opaque: true,
            });
        }
    }

    fn push_styled_windows(
        &self,
        out: &mut FrameBuilder,
        wm: &WindowManager,
        style: &GpuiStyle,
        caps: PresenterCapabilities,
        paint: Painter,
    ) {
        let t = &style.theme;
        if style.shadow.is_some() && !caps.shadows {
            out.diagnose(GpuiDiagnostic::ShadowUnsupported);
        }
        if style.opacity_focused.min(style.opacity_unfocused) < 100 && !caps.alpha {
            out.diagnose(GpuiDiagnostic::OpacityUnsupported);
        }
        for id in wm.visible_windows() {
            let Some(window) = wm.window(id) else { continue };
            let start = out.scene.len();
            let focused = window.current;
            let geom =
                WindowGeometry::new(window.rect, t.border_width, true).with_radius(t.window_corner_radius);
            let outer_radius = geom.outer_radius();
            let inner_radius = geom.inner_radius();
            let title = geom.titlebar().filter(|r| !r.is_empty());
            let content = geom.content();
            let opacity = style.opacity(focused);
            let border = paint.color(t.border(focused));
            let title_bg = paint.color(t.rgba(ColorRole::TitleBg));
            let body = paint.body(t.window_background(focused), opacity);
            let see_through = |c: Color| c.0 & 0xFF != 0xFF;
            let translucent = (geom.has_border() && see_through(border))
                || (title.is_some() && see_through(title_bg))
                || (!window.has_gpu() && !content.is_empty() && see_through(body));
            if let Some(spec) = style.shadow.as_ref().filter(|_| caps.shadows)
                && let Some(shadow) = gpui_shadow(window.rect, spec, t.window_corner_radius)
            {
                if translucent {
                    for part in knock_out(shadow, window.rect) {
                        out.scene.push(ScenePrimitive::Shadow(part));
                    }
                } else {
                    out.scene.push(ScenePrimitive::Shadow(shadow));
                }
            }
            let rounded = outer_radius > 0 || t.window_bevel;
            if geom.has_border() {
                if rounded {
                    let radii = [outer_radius as f32; 4];
                    out.quad(Quad::new(geom.outer(), border).with_radius(radii));
                    if t.window_bevel {
                        let base = t.border(focused);
                        emit_bevel_quads(
                            out,
                            geom.outer(),
                            radii,
                            1,
                            paint.color(bevel_highlight(base)),
                            paint.color(bevel_shadow(base)),
                        );
                    }
                } else {
                    for strip in geom.border_strips().into_iter().filter(|r| !r.is_empty()) {
                        out.quad(Quad::new(strip, border));
                    }
                }
            }
            if let Some(title) = title {
                if inner_radius > 0 {
                    out.quad(
                        Quad::new(title, title_bg)
                            .with_radius([inner_radius as f32, inner_radius as f32, 0.0, 0.0]),
                    );
                } else {
                    out.quad(Quad::new(title, title_bg));
                }
            }
            let body_quad = |rect: Rectangle, color: Color| {
                if inner_radius > 0 {
                    Quad::new(rect, color)
                        .with_radius([0.0, 0.0, inner_radius as f32, inner_radius as f32])
                } else {
                    Quad::new(rect, color)
                }
            };
            if window.has_gpu() {
                out.stats.gpu_surfaces += 1;
                if opacity < 100 {
                    out.diagnose(GpuiDiagnostic::ExternalSurfaceOpaque(id));
                }
                if !content.is_empty() {
                    out.quad(body_quad(content, paint.opaque(t.rgba(ColorRole::GpuPlaceholder))));
                }
                out.gpu_surfaces.push(GpuSurface {
                    window_id: id,
                    gpu_res_id: window.gpu_res_id.unwrap_or(0),
                    dest: content,
                    width: window.gpu_width,
                    height: window.gpu_height,
                });
            } else if !content.is_empty() {
                out.quad(body_quad(content, body));
            }
            if let Some(title) = title {
                let label = Rectangle::from_coords(
                    title.min.x + 8,
                    title.min.y + 8,
                    title.max.x - 8,
                    title.min.y + 12,
                );
                if label.min.x < label.max.x && label.max.y <= title.max.y {
                    out.quad(Quad::new(label, paint.color(t.title_label(focused))));
                }
            }
            if window.dirty {
                out.stats.damaged += 1;
            }
            out.stats.windows += 1;
            out.windows.push(WindowSpan {
                id,
                start,
                end: out.scene.len(),
                bounds: window.rect,
                opaque: !translucent,
            });
        }
    }

    /// Just the scene, for callers that do not need the pass-through table.
    pub fn build_scene(&self, wm: &WindowManager) -> Scene {
        self.build_frame(wm).scene
    }

    /// Just the host-blit descriptors.
    pub fn gpu_surfaces(&self, wm: &WindowManager) -> Vec<GpuSurface> {
        self.build_frame(wm).gpu_surfaces
    }

    fn push_vdbar(&self, scene: &mut Scene, vdesk: &VdeskManager, colors: &VdbarColors) {
        let bar = self.vdbar_rect();
        if bar.is_empty() {
            return;
        }
        scene.push(ScenePrimitive::Quad(Quad::new(bar, colors.bg)));
        let slots = Self::vdbar_slots(vdesk);
        if slots.is_empty() {
            return;
        }
        let width = (bar.dx() / slots.len() as i32).max(72);
        for (index, slot) in slots.iter().enumerate() {
            let x = bar.min.x + index as i32 * width;
            let tab = Rectangle::from_coords(
                x + 4,
                bar.min.y + 4,
                (x + width - 4).min(bar.max.x),
                bar.max.y - 4,
            );
            if tab.is_empty() {
                break;
            }
            scene.push(ScenePrimitive::Quad(
                Quad::new(tab, if slot.active { colors.active } else { colors.tab })
                    .with_radius([4.0; 4]),
            ));
            let label_width = (slot.label.chars().count() * 6)
                .min((tab.dx() - 20).max(0) as usize)
                .max(10) as i32;
            scene.push(ScenePrimitive::Quad(Quad::new(
                Rectangle::from_coords(
                    tab.min.x + 8,
                    tab.min.y + 8,
                    tab.min.x + 8 + label_width,
                    tab.min.y + 12,
                ),
                colors.text,
            )));
            if slot.windows > 0 {
                let badge = Rectangle::from_coords(
                    tab.max.x - 16,
                    tab.min.y + 6,
                    tab.max.x - 6,
                    tab.min.y + 16,
                );
                scene.push(ScenePrimitive::Quad(Quad::new(badge, colors.badge)));
            }
        }
    }

    /// Render one complete frame through Layout -> Prepaint -> Paint, gated by
    /// the presenter's capabilities, and clear the windows' damage bits on
    /// success. This is the only compatible `compose` path; it never calls
    /// `ScenePresenter::render` outside Paint.
    pub fn compose(
        &self,
        wm: &mut WindowManager,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<(PresentedFrame, GpuiFrame), PresenterError> {
        presenter.resize(self.screen.dx().max(1) as u32, self.screen.dy().max(1) as u32)?;
        let mut pipeline = FramePipeline::new();
        pipeline.request_frame();
        let phased = self
            .render_pipeline(wm, &GpuiOverlay::default(), &mut pipeline, presenter)?
            .ok_or_else(|| PresenterError::Io(io::Error::other("requested frame was not begun")))?;
        for window in wm.windows_mut() {
            window.dirty = false;
        }
        Ok((phased.presented, phased.frame))
    }
}

/// Which backend is presenting a rio scene.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RioPresenterState {
    Mali,
    SoftwareFallback { reason: String },
}

impl RioPresenterState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Mali => "mali",
            Self::SoftwareFallback { .. } => "software_fallback",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Mali => None,
            Self::SoftwareFallback { reason } => Some(reason),
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RioPresenterStats {
    pub frames: u64,
    pub mali_frames: u64,
    pub software_frames: u64,
    pub fallbacks: u64,
    pub full_repaints: u64,
}

/// Paint-phase adapter around the selected presenter. Only the Paint phase
/// calls this; it implements GPU-to-software fallback and success accounting
/// for exactly one complete-scene render per phase invocation.
struct RioPaintTarget<'a> {
    surface: &'a Rc<dyn SoftwareSurface>,
    presenter: &'a mut Box<dyn ScenePresenter>,
    width: u32,
    height: u32,
    state: &'a mut RioPresenterState,
    stats: &'a mut RioPresenterStats,
    full_repaint_pending: &'a mut bool,
}

impl RioPaintTarget<'_> {
    fn note_success(&mut self, was_gpu: bool) {
        self.stats.frames += 1;
        if was_gpu {
            self.stats.mali_frames += 1;
        } else {
            self.stats.software_frames += 1;
        }
        if *self.full_repaint_pending {
            self.stats.full_repaints += 1;
            *self.full_repaint_pending = false;
        }
    }
}

impl ScenePresenter for RioPaintTarget<'_> {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        self.presenter.resize(width, height)
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        let was_gpu = self.presenter.uses_gpu();
        match self.presenter.render(scene) {
            Ok(frame) => {
                self.note_success(was_gpu);
                Ok(frame)
            }
            Err(err) if was_gpu => {
                self.stats.fallbacks += 1;
                *self.presenter = Box::new(SoftwareScenePresenter::new(
                    Rc::clone(self.surface),
                    self.width,
                    self.height,
                ));
                *self.state = RioPresenterState::SoftwareFallback {
                    reason: format!("render failed: {err}"),
                };
                *self.full_repaint_pending = true;
                let frame = self.presenter.render(scene)?;
                self.note_success(false);
                Ok(frame)
            }
            Err(err) => Err(err),
        }
    }

    fn uses_gpu(&self) -> bool {
        self.presenter.uses_gpu()
    }

    fn capabilities(&self) -> PresenterCapabilities {
        self.presenter.capabilities()
    }
}

/// Presents composed rio scenes through Mali when available and falls back to
/// a CPU-rendered presenter on init, resize, render or reset failure. Every
/// scheduled frame runs Layout -> Prepaint -> Paint through an r9-gpui
/// `FramePipeline`; scheduling trackers only decide whether a frame is due.
/// Idle frames run no phase and never call the presenter. Fallback and resize
/// force a complete repaint on the next scheduled frame.
pub struct RioScenePresenter {
    surface: Rc<dyn SoftwareSurface>,
    presenter: Box<dyn ScenePresenter>,
    width: u32,
    height: u32,
    state: RioPresenterState,
    stats: RioPresenterStats,
    full_repaint_pending: bool,
    pipeline: FramePipeline,
}

impl RioScenePresenter {
    pub fn new(
        factory: Option<Rc<dyn GpuWindowFactory>>,
        surface: Rc<dyn SoftwareSurface>,
        width: u32,
        height: u32,
    ) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        let mut stats = RioPresenterStats::default();
        let (presenter, state): (Box<dyn ScenePresenter>, RioPresenterState) = match factory {
            Some(factory) => match factory.create(width, height) {
                Ok(presenter) if presenter.uses_gpu() => (presenter, RioPresenterState::Mali),
                Ok(_) => {
                    stats.fallbacks = 1;
                    (
                        Box::new(SoftwareScenePresenter::new(Rc::clone(&surface), width, height)),
                        RioPresenterState::SoftwareFallback {
                            reason: String::from("factory returned a software presenter"),
                        },
                    )
                }
                Err(err) => {
                    stats.fallbacks = 1;
                    (
                        Box::new(SoftwareScenePresenter::new(Rc::clone(&surface), width, height)),
                        RioPresenterState::SoftwareFallback {
                            reason: describe_presenter_error("init failed", err),
                        },
                    )
                }
            },
            None => {
                stats.fallbacks = 1;
                (
                    Box::new(SoftwareScenePresenter::new(Rc::clone(&surface), width, height)),
                    RioPresenterState::SoftwareFallback {
                        reason: String::from("no GPU window factory (software fallback)"),
                    },
                )
            }
        };
        let full_repaint_pending = !matches!(state, RioPresenterState::Mali);
        Self {
            surface,
            presenter,
            width,
            height,
            state,
            stats,
            full_repaint_pending,
            pipeline: FramePipeline::new(),
        }
    }

    /// Construct with the Mali window factory and software fallback.
    pub fn with_mali(
        factory: MaliWindowFactory,
        surface: Rc<dyn SoftwareSurface>,
        width: u32,
        height: u32,
    ) -> Self {
        let factory: Rc<dyn GpuWindowFactory> = Rc::new(factory);
        Self::new(Some(factory), surface, width, height)
    }

    pub fn state(&self) -> &RioPresenterState {
        &self.state
    }

    pub fn uses_gpu(&self) -> bool {
        self.presenter.uses_gpu()
    }

    pub fn stats(&self) -> RioPresenterStats {
        self.stats
    }

    pub fn render_path(&self) -> WindowRenderPath {
        if self.presenter.uses_gpu() {
            WindowRenderPath::Venus
        } else if self.stats.fallbacks > 0 {
            WindowRenderPath::SoftwareFallback
        } else {
            WindowRenderPath::Software
        }
    }

    /// Pipeline phase counters for tests and diagnostics.
    pub fn pipeline_stats(&self) -> r9_gpui::FramePipelineStats {
        self.pipeline.stats()
    }

    /// Pipeline phase log for order verification.
    pub fn pipeline_phase_log(&self) -> &[r9_gpui::PhaseLogEntry] {
        self.pipeline.phase_log()
    }

    /// Shared phase counters mapped from the r9-gpui pipeline.
    pub fn phase_counts(&self) -> PhaseCounts {
        let stats = self.pipeline.stats();
        PhaseCounts {
            layout_phases: stats.layout_phases,
            prepaint_phases: stats.prepaint_phases,
            paint_phases: stats.paint_phases,
        }
    }

    /// Shared phase log mapped from the r9-gpui pipeline.
    pub fn phase_log(&self) -> Vec<PhaseEntry> {
        self.pipeline
            .phase_log()
            .iter()
            .map(|entry| PhaseEntry {
                sequence: entry.sequence,
                phase: match entry.phase {
                    r9_gpui::FramePhase::Layout => RioFramePhase::Layout,
                    r9_gpui::FramePhase::Prepaint => RioFramePhase::Prepaint,
                    r9_gpui::FramePhase::Paint => RioFramePhase::Paint,
                },
            })
            .collect()
    }

    /// Switch to the CPU presenter, forcing a complete repaint on the next frame.
    pub fn fallback(&mut self, reason: impl Into<String>) -> bool {
        if !self.presenter.uses_gpu() {
            self.full_repaint_pending = true;
            return false;
        }
        self.stats.fallbacks += 1;
        self.presenter =
            Box::new(SoftwareScenePresenter::new(Rc::clone(&self.surface), self.width, self.height));
        self.state = RioPresenterState::SoftwareFallback { reason: reason.into() };
        self.full_repaint_pending = true;
        true
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        let width = width.max(1);
        let height = height.max(1);
        match self.presenter.resize(width, height) {
            Ok(()) => {
                self.width = width;
                self.height = height;
                self.full_repaint_pending = true;
                Ok(())
            }
            Err(err) if self.presenter.uses_gpu() => {
                self.fallback(format!("resize failed: {err}"));
                self.presenter.resize(width, height)?;
                self.width = width;
                self.height = height;
                self.full_repaint_pending = true;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Present one complete scene through Layout -> Prepaint -> Paint. Direct
    /// callers get an unconditional scheduled frame; production model/damage
    /// paths still gate scheduling before calling this.
    pub fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        self.pipeline.request_frame();
        let source = SceneLayoutSource::new(scene);
        self.run_phases(&source, scene.bounds)?.ok_or_else(|| {
            PresenterError::Io(io::Error::other("frame pipeline did not admit explicit render"))
        })
    }

    fn run_phases(
        &mut self,
        source: &dyn FrameLayoutSource,
        screen: Rectangle,
    ) -> Result<Option<PresentedFrame>, PresenterError> {
        let Self {
            surface,
            presenter,
            width,
            height,
            state,
            stats,
            full_repaint_pending,
            pipeline,
        } = self;
        let Some(ticket) = pipeline.begin_frame() else { return Ok(None) };
        let layout = source.layout_frame(screen);
        pipeline.layout(ticket, layout).map_err(pipeline_error)?;
        let frame = pipeline.prepaint(ticket, None).map_err(pipeline_error)?;
        let mut target = RioPaintTarget {
            surface,
            presenter,
            width: *width,
            height: *height,
            state,
            stats,
            full_repaint_pending,
        };
        let presented = pipeline.paint(ticket, &frame, &mut target).map_err(pipeline_error)?;
        Ok(Some(presented))
    }

    /// Scheduling gate only: `damage` decides whether a frame is due; it is
    /// never used to paint or upload part of the scene. Any scheduled frame
    /// runs Layout -> Prepaint -> Paint over the complete scene, and idle
    /// frames return `None` without running a phase or presenter render.
    /// Fallback and resize force a full repaint on the next scheduled frame.
    pub fn render_damaged(
        &mut self,
        scene: &Scene,
        damage: &[Rectangle],
    ) -> Result<Option<PresentedFrame>, PresenterError> {
        if damage.is_empty() && !self.full_repaint_pending {
            return Ok(None);
        }
        self.render(scene).map(Some)
    }

    /// Update a composition tracker and present only dirty frames. Tracker
    /// damage is a scheduling gate; every scheduled frame converts the
    /// retained model to Layout, runs Prepaint, and renders the complete scene
    /// through Paint. Idle frames run no phase and never render. Fallback and
    /// resize force a full repaint.
    pub fn render_model(
        &mut self,
        model: &CompositionModel,
        tracker: &mut CompositionTracker,
    ) -> Result<Option<PresentedFrame>, PresenterError> {
        let damage = tracker.update(model);
        if damage.is_empty() && !self.full_repaint_pending {
            return Ok(None);
        }
        self.pipeline.request_frame();
        let source = CompositionLayoutSource::new(model);
        self.run_phases(&source, model.screen)
    }
}

impl PhaseReport for RioScenePresenter {
    fn phase_counts(&self) -> PhaseCounts {
        RioScenePresenter::phase_counts(self)
    }

    fn phase_log(&self) -> Vec<PhaseEntry> {
        RioScenePresenter::phase_log(self)
    }
}

fn describe_presenter_error(prefix: &str, err: PresenterError) -> String {
    match err {
        PresenterError::NoGpu => format!("{prefix}: mali unavailable (NoGpu)"),
        other => format!("{prefix}: {other}"),
    }
}

/// The spread, offset shadow shape, clipped to its blur extent.
fn emit_bevel_quads(
    out: &mut FrameBuilder,
    rect: Rectangle,
    radii: [f32; 4],
    thickness: i32,
    highlight: Color,
    shadow: Color,
) {
    let t = thickness.max(1);
    let strips = [
        (
            Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, (rect.min.y + t).min(rect.max.y)),
            highlight,
        ),
        (
            Rectangle::from_coords(
                rect.min.x,
                (rect.min.y + t).min(rect.max.y),
                (rect.min.x + t).min(rect.max.x),
                (rect.max.y - t).max(rect.min.y),
            ),
            highlight,
        ),
        (
            Rectangle::from_coords(
                rect.min.x,
                (rect.max.y - t).max(rect.min.y),
                rect.max.x,
                rect.max.y,
            ),
            shadow,
        ),
        (
            Rectangle::from_coords(
                (rect.max.x - t).max(rect.min.x),
                (rect.min.y + t).min(rect.max.y),
                rect.max.x,
                (rect.max.y - t).max(rect.min.y),
            ),
            shadow,
        ),
    ];
    for (clip, color) in strips {
        if clip.is_empty() {
            continue;
        }
        let mut q = Quad::new(rect, color).with_radius(radii);
        q.clip = clip;
        out.quad(q);
    }
}

fn gpui_shadow(window: Rectangle, spec: &ShadowSpec, corner_radius: u32) -> Option<Shadow> {
    let clip = shadow_extent_rounded(window, spec, corner_radius)?;
    let spread = i32::try_from(spec.spread).ok()?;
    let bounds = Rectangle::from_coords(
        window.min.x.checked_sub(spread)?.checked_add(spec.offset_x)?,
        window.min.y.checked_sub(spread)?.checked_add(spec.offset_y)?,
        window.max.x.checked_add(spread)?.checked_add(spec.offset_x)?,
        window.max.y.checked_add(spread)?.checked_add(spec.offset_y)?,
    );
    let mut shadow = Shadow::new(bounds, to_draw_color(spec.color), spec.radius as f32);
    shadow.clip = clip;
    shadow.corner_radius = crate::geometry::effective_radius(window, corner_radius) as f32;
    Some(shadow)
}

/// The shadow clipped to the up-to-four bands of its clip outside `footprint`.
fn knock_out(shadow: Shadow, footprint: Rectangle) -> Vec<Shadow> {
    let c = shadow.clip;
    let (top, bottom) =
        (footprint.min.y.clamp(c.min.y, c.max.y), footprint.max.y.clamp(c.min.y, c.max.y));
    let bands = [
        Rectangle::from_coords(c.min.x, c.min.y, c.max.x, top),
        Rectangle::from_coords(c.min.x, bottom, c.max.x, c.max.y),
        Rectangle::from_coords(c.min.x, top, footprint.min.x.min(c.max.x), bottom),
        Rectangle::from_coords(footprint.max.x.max(c.min.x), top, c.max.x, bottom),
    ];
    bands
        .into_iter()
        .filter(|band| band.min.x < band.max.x && band.min.y < band.max.y)
        .map(|clip| Shadow { clip, ..shadow.clone() })
        .collect()
}
