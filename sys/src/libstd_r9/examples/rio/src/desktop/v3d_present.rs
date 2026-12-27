//! Native V3D 4.2 hardware desktop presenter for `rio` over `#G/v3d`.
//!
//! Translates the live [`WindowedDesktop`] into complete frames through the
//! explicit phase pipeline: `layout` computes complete geometry/stacking/
//! clips/hitboxes, `prepaint` updates GUI/shared-atlas caches and emits the
//! complete [`r9_gpui::Scene`] (base scene plus pointer), and `paint` is the
//! only phase that renders/submits/flips the complete target through
//! [`V3dPresenter`] or [`MaliPresenter`]. Falls back cleanly to `/dev/draw` if
//! `#G/v3d` is absent or returns an error.

use std::cell::{RefCell, RefMut};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use guitools::canvas::glyph_rows;
use r9_desktop_config::{ColorRole, ShadowSpec};
use r9_draw::{Color, Point, Rectangle};
use r9_gpui::atlas::{AtlasError, AtlasKind, AtlasTile, GlyphKey};
use r9_gpui::scene::{MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow};
use r9_gpui::theme::{Theme, bevel_highlight, bevel_shadow, to_draw_color};
use r9_gpui::{
    GlyphAtlas, Hitbox, LayoutHitbox, MaliDevice, MaliPresenter, MaliPresenterConfig,
    MaliPresenterStats, MaliWaitMode, PresentedFrame, PresenterError, ScenePresenter, V3dDevice,
    V3dDeviceInfo, V3dPresenter, V3dPresenterStats, V3dStats,
};
#[cfg(target_os = "r9")]
use r9_gpui::MaliWindowFactory;

use super::{
    AssetSource, ConsoleLayout, ContextMenu, DragMode, Image, MENU_ITEM_H, Px, SMALL_CHAR_W,
    SceneRenderer, SceneSnapshot, StyledRow, WindowGeometry, WindowedDesktop, row_style_runs,
    scale_alpha, style_color_px, subtract, window_cursor,
};
use crate::frame_phases::{
    MENU_HITBOX_ID, PhaseCounts, PhaseEntry, PhaseGate, PhaseReport, SWEEP_HITBOX_ID,
    resolve_hitboxes,
};
use crate::effects::shadow_extent_rounded;
use crate::geometry::{effective_radius, rect_inside_rounded};
use crate::shellfont::ShellFont;
use crate::window::WinId;

const MENU_FONT_ID: u32 = 0xFFFF_0001;
const CURSOR_FONT_ID: u32 = 0xFFFF_0002;
const GUI_FONT_BASE: u32 = 0x8000_0000;
const GUI_TILE_MAX: u32 = 128;

/// Source of live `/dev/draw` GUI sub-window pixels (`clock`, `stats`, `netmgr`).
pub(super) trait GuiPixels {
    fn has(&self, win: WinId) -> bool;
    fn read_rgba(&self, win: WinId, rect: Rectangle) -> Option<Vec<u8>>;
}

pub(super) struct DrawGuiPixels<'a> {
    pub(super) imgs: BTreeMap<WinId, &'a r9_draw::Image>,
}

impl GuiPixels for DrawGuiPixels<'_> {
    fn has(&self, win: WinId) -> bool {
        self.imgs.contains_key(&win)
    }

    fn read_rgba(&self, win: WinId, rect: Rectangle) -> Option<Vec<u8>> {
        let img = self.imgs.get(&win)?;
        let r = rect.intersect(img.rect())?;
        if r.is_empty() {
            return None;
        }
        img.unload_rgba(r).ok()
    }
}

struct CachedGui {
    rect: Rectangle,
    tiles: Vec<(Rectangle, GlyphKey, AtlasTile)>,
    oversized: bool,
    needs_refresh: bool,
}

/// Bounded V3D software-to-hardware recovery state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum V3dState {
    Hardware,
    TemporarySoftware {
        reason: String,
        attempts: u32,
        next_retry_at: u64,
    },
    PersistentSoftware {
        reason: String,
        attempts: u32,
    },
    Unavailable {
        reason: String,
    },
}

impl V3dState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Hardware => "hardware",
            Self::TemporarySoftware { .. } => "temporary_software",
            Self::PersistentSoftware { .. } => "persistent_software",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Hardware => None,
            Self::TemporarySoftware { reason, .. }
            | Self::PersistentSoftware { reason, .. }
            | Self::Unavailable { reason } => Some(reason),
        }
    }
}

/// Retry bounds and optional on-demand hardware self-test.
#[derive(Clone, Debug)]
pub(super) struct V3dRecoveryConfig {
    pub max_attempts: u32,
    pub backoff_ms: Vec<u64>,
    pub selftest: bool,
}

impl Default for V3dRecoveryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            backoff_ms: vec![500, 1000, 2000],
            selftest: false,
        }
    }
}

impl V3dRecoveryConfig {
    pub(super) fn from_env() -> Self {
        let retry_max = std::env::var("R9_RIO_V3D_RETRY_MAX").ok();
        let retry_ms = std::env::var("R9_RIO_V3D_RETRY_MS").ok();
        let selftest = std::env::var_os("R9_RIO_V3D_SELFTEST");
        Self::from_values(
            retry_max.as_deref(),
            retry_ms.as_deref(),
            selftest.as_deref().and_then(|value| value.to_str()),
        )
    }

    fn from_values(retry_max: Option<&str>, retry_ms: Option<&str>, selftest: Option<&str>) -> Self {
        let mut config = Self::default();
        if let Some(value) = retry_max
            && let Ok(attempts) = value.trim().parse::<u32>()
        {
            config.max_attempts = attempts;
        }
        if let Some(value) = retry_ms {
            let parsed: Vec<u64> = value
                .split(',')
                .filter_map(|part| part.trim().parse::<u64>().ok())
                .collect();
            if !parsed.is_empty() {
                config.backoff_ms = parsed;
            }
        }
        config.selftest = selftest == Some("1");
        config
    }

    fn delay_ms(&self, attempt: u32) -> u64 {
        if self.backoff_ms.is_empty() {
            return 0;
        }
        let index = (attempt as usize).min(self.backoff_ms.len() - 1);
        self.backoff_ms[index]
    }
}

/// Point-in-time diagnostics for the V3D controller and presenters.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct V3dDiagnostics {
    pub state: V3dState,
    pub reason: String,
    pub hardware_reason: String,
    pub hardware_frames: u64,
    pub software_frames: u64,
    pub temporary_software_frames: u64,
    pub persistent_software_frames: u64,
    pub unavailable_software_frames: u64,
    pub resets: u64,
    pub retries: u64,
    pub recoveries: u64,
    pub first_hardware_frame_at_ms: Option<u64>,
    pub presenter: V3dPresenterStats,
}

/// Desktop-level presenter and atlas-reset diagnostics.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct V3dDesktopDiagnostics {
    pub presenter: V3dPresenterStats,
    pub mono_resets: u64,
    pub poly_resets: u64,
    pub gui_full_reads: u64,
    pub gui_partial_reads: u64,
    pub gui_read_pixels: u64,
    pub gui_oversized_fallbacks: u64,
    pub scene_rebuilds: u64,
    pub pointer_only_frames: u64,
    pub terminal_emits: u64,
    pub layout_phases: u64,
    pub prepaint_phases: u64,
    pub paint_phases: u64,
    pub phase_log: Vec<PhaseEntry>,
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct V3dPerf {
    pub hardware_frames: u64,
    pub software_frames: u64,
    pub temporary_software_frames: u64,
    pub persistent_software_frames: u64,
    pub unavailable_software_frames: u64,
    pub resets: u64,
    pub waits: u64,
    pub retries: u64,
    pub recoveries: u64,
    pub atlas_resets: u64,
    pub atlas_mono_resets: u64,
    pub atlas_poly_resets: u64,
    pub atlas_exhaustions: u64,
    pub atlas_evictions: u64,
    pub atlas_uploads: u64,
    pub atlas_bytes: u64,
    pub scene_rebuilds: u64,
    pub pointer_only_frames: u64,
    pub bo_allocs: u64,
    pub bo_frees: u64,
    pub first_frame: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(super) enum V3dPresentOutcome {
    Hardware,
    Software,
}

pub(super) trait DesktopScenePresenter: ScenePresenter {
    fn atlas_mut(&self) -> RefMut<'_, GlyphAtlas>;
    fn presenter_size(&self) -> (u32, u32);
    fn atlas_pending(&self) -> (usize, usize);
}

impl DesktopScenePresenter for V3dPresenter {
    fn atlas_mut(&self) -> RefMut<'_, GlyphAtlas> {
        V3dPresenter::atlas_mut(self)
    }

    fn presenter_size(&self) -> (u32, u32) {
        let info = self.device_info();
        (info.width, info.height)
    }

    fn atlas_pending(&self) -> (usize, usize) {
        let atlas = self.shared_atlas();
        let atlas = atlas.borrow();
        let bytes = atlas.pending_uploads().iter().map(|upload| upload.bytes.len()).sum();
        (atlas.pending_len(), bytes)
    }
}

impl DesktopScenePresenter for MaliPresenter {
    fn atlas_mut(&self) -> RefMut<'_, GlyphAtlas> {
        MaliPresenter::atlas_mut(self)
    }

    fn presenter_size(&self) -> (u32, u32) {
        let info = self.device_info();
        (info.width, info.height)
    }

    fn atlas_pending(&self) -> (usize, usize) {
        let atlas = self.shared_atlas();
        let atlas = atlas.borrow();
        let bytes = atlas.pending_uploads().iter().map(|upload| upload.bytes.len()).sum();
        (atlas.pending_len(), bytes)
    }
}

pub(super) type MaliDesktop = V3dDesktop<MaliPresenter>;

/// Complete layout geometry for one rendered V3D/Mali desktop frame.
#[allow(dead_code)]
struct DesktopWindowLayout {
    id: WinId,
    geom: WindowGeometry,
    outer: Rectangle,
    inner: Rectangle,
    publish: Option<Rectangle>,
    outer_clip: Rectangle,
    inner_clip: Rectangle,
    focused: bool,
    live_gui: bool,
    opacity: u8,
}

/// One live GUI publication hole in back-to-front window order.
#[allow(dead_code)]
struct DesktopGuiHole {
    id: WinId,
    publish: Rectangle,
    shape: Rectangle,
    radius: i32,
    opacity: u8,
}

/// Cursor placement produced by Layout.
#[allow(dead_code)]
struct DesktopPointerLayout {
    origin: Point,
    image: Image,
    moved: bool,
}

/// Layout phase output for [`V3dDesktop`]: retained desktop geometry and
/// stacking, outer/inner/publish rects and clips, GUI holes, cursor placement,
/// sweep/menu geometry, and interactive hitbox declarations. Scheduling
/// snapshot/damage/idle decisions gate whether a frame reaches this phase.
#[allow(dead_code)]
struct DesktopLayout {
    screen: Rectangle,
    snapshot: SceneSnapshot,
    full: bool,
    damaged_rects: Vec<Rectangle>,
    windows: Vec<DesktopWindowLayout>,
    gui_holes: Vec<DesktopGuiHole>,
    sweep: Option<Rectangle>,
    menu: Option<ContextMenu>,
    pointer: DesktopPointerLayout,
    pointer_only: bool,
    hitboxes: Vec<LayoutHitbox>,
}

/// Prepaint phase output: GUI atlas/cache updates and the complete final
/// back-to-front scene (base scene plus pointer), resolved hitboxes, and
/// whether the pointer-only base-scene cache was reused.
#[allow(dead_code)]
struct DesktopPrepaint {
    scene: Scene,
    hitboxes: Vec<Hitbox>,
    pointer_only: bool,
}

pub(super) struct V3dDesktop<P = V3dPresenter> {
    presenter: P,
    snapshot: Option<SceneSnapshot>,
    cursor: Option<(Point, Image)>,
    cursor_tile: Option<(u32, u32, GlyphKey, AtlasTile, Vec<u8>)>,
    gui_cache: HashMap<WinId, CachedGui>,
    font_epoch: u32,
    font_metrics: (i32, i32),
    damage: Vec<Rectangle>,
    full: bool,
    frames: u64,
    last_size: Option<(u32, u32)>,
    mono_resets: u64,
    poly_resets: u64,
    gui_full_reads: u64,
    gui_partial_reads: u64,
    gui_read_pixels: u64,
    gui_oversized_fallbacks: u64,
    base_scene: Option<Scene>,
    scene_rebuilds: u64,
    pointer_only_frames: u64,
    terminal_emits: u64,
    peak_pending_uploads: usize,
    peak_pending_upload_bytes: usize,
    phases: PhaseGate,
}

impl V3dDesktop<V3dPresenter> {
    #[allow(dead_code)]
    pub(super) fn from_shared_device(
        device: Rc<RefCell<Box<dyn V3dDevice>>>,
        width: u32,
        height: u32,
    ) -> Result<Self, PresenterError> {
        let presenter = V3dPresenter::from_shared(Rc::clone(&device), width, height)?;
        Ok(Self::from_presenter(presenter))
    }

    #[allow(dead_code)]
    pub(super) fn from_device(
        device: Box<dyn V3dDevice>,
        width: u32,
        height: u32,
    ) -> Result<Self, PresenterError> {
        let shared: Rc<RefCell<Box<dyn V3dDevice>>> = Rc::new(RefCell::new(device));
        Self::from_shared_device(shared, width, height)
    }

    #[allow(dead_code)]
    pub(super) fn with_presenter(presenter: V3dPresenter) -> Self {
        Self::from_presenter(presenter)
    }

    pub(super) fn device_info(&self) -> V3dDeviceInfo {
        self.presenter.device_info()
    }

    pub(super) fn presenter_stats(&self) -> V3dPresenterStats {
        self.presenter.stats()
    }

    #[allow(dead_code)]
    pub(super) fn diagnostics(&self) -> V3dDesktopDiagnostics {
        V3dDesktopDiagnostics {
            presenter: self.presenter.stats(),
            mono_resets: self.mono_resets,
            poly_resets: self.poly_resets,
            gui_full_reads: self.gui_full_reads,
            gui_partial_reads: self.gui_partial_reads,
            gui_read_pixels: self.gui_read_pixels,
            gui_oversized_fallbacks: self.gui_oversized_fallbacks,
            scene_rebuilds: self.scene_rebuilds,
            pointer_only_frames: self.pointer_only_frames,
            terminal_emits: self.terminal_emits,
            layout_phases: self.phase_counts().layout_phases,
            prepaint_phases: self.phase_counts().prepaint_phases,
            paint_phases: self.phase_counts().paint_phases,
            phase_log: self.phase_log().to_vec(),
        }
    }

    fn phase_counts(&self) -> PhaseCounts {
        self.phases.counts()
    }

    fn phase_log(&self) -> &[PhaseEntry] {
        self.phases.log()
    }
}

impl<P: DesktopScenePresenter> PhaseReport for V3dDesktop<P> {
    fn phase_counts(&self) -> PhaseCounts {
        self.phases.counts()
    }

    fn phase_log(&self) -> Vec<PhaseEntry> {
        self.phases.log().to_vec()
    }
}

impl V3dDesktop<MaliPresenter> {
    #[allow(dead_code)]
    pub(super) fn from_shared_mali_device(
        device: Rc<RefCell<Box<dyn MaliDevice>>>,
        width: u32,
        height: u32,
        target_count: u8,
    ) -> Result<Self, PresenterError> {
        let wait_mode = if target_count > 1 {
            MaliWaitMode::Deferred
        } else {
            MaliWaitMode::WaitBeforeFlip
        };
        let presenter = MaliPresenter::from_shared_with_config(
            Rc::clone(&device),
            width,
            height,
            MaliPresenterConfig { target_count, wait_mode },
        )?;
        Ok(Self::from_presenter(presenter))
    }

    #[allow(dead_code)]
    pub(super) fn from_mali_device(
        device: Box<dyn MaliDevice>,
        width: u32,
        height: u32,
        target_count: u8,
    ) -> Result<Self, PresenterError> {
        let shared: Rc<RefCell<Box<dyn MaliDevice>>> = Rc::new(RefCell::new(device));
        Self::from_shared_mali_device(shared, width, height, target_count)
    }

    pub(super) fn presenter_stats(&self) -> MaliPresenterStats {
        self.presenter.stats()
    }
}

impl<P: DesktopScenePresenter> V3dDesktop<P> {
    fn from_presenter(presenter: P) -> Self {
        Self {
            presenter,
            snapshot: None,
            cursor: None,
            cursor_tile: None,
            gui_cache: HashMap::new(),
            font_epoch: 1,
            font_metrics: (0, 0),
            damage: Vec::new(),
            full: true,
            frames: 0,
            last_size: None,
            mono_resets: 0,
            poly_resets: 0,
            gui_full_reads: 0,
            gui_partial_reads: 0,
            gui_read_pixels: 0,
            gui_oversized_fallbacks: 0,
            base_scene: None,
            scene_rebuilds: 0,
            pointer_only_frames: 0,
            terminal_emits: 0,
            peak_pending_uploads: 0,
            peak_pending_upload_bytes: 0,
            phases: PhaseGate::new(),
        }
    }

    pub(super) fn invalidate(&mut self, rect: Rectangle) {
        self.damage.push(rect);
    }

    #[allow(dead_code)]
    pub(super) fn invalidate_all(&mut self) {
        self.full = true;
    }

    pub(super) fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        self.presenter.resize(width, height)?;
        self.full = true;
        Ok(())
    }

    #[allow(dead_code)]
    pub(super) fn frames(&self) -> u64 {
        self.frames
    }

    #[allow(dead_code)]
    pub(super) fn size(&self) -> (u32, u32) {
        self.last_size.unwrap_or_else(|| self.presenter.presenter_size())
    }

    /// Production entry point: schedule a frame, then run the explicit
    /// Layout -> Prepaint -> Paint phases. Idle frames return `Ok(None)` before
    /// any phase runs; every scheduled frame runs all three in order.
    pub(super) fn present<S: AssetSource>(
        &mut self,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        gui: &dyn GuiPixels,
        at: Point,
    ) -> Result<Option<PresentedFrame>, PresenterError> {
        let Some(layout) = self.layout(renderer, desk, gui, at) else { return Ok(None) };
        let ticket = self.phases.begin();
        self.phases.layout(ticket).expect("layout phase follows scheduling");
        let prepaint = self.prepaint(renderer, desk, gui, &layout);
        let (pending_uploads, pending_bytes) = self.presenter.atlas_pending();
        self.peak_pending_uploads = self.peak_pending_uploads.max(pending_uploads);
        self.peak_pending_upload_bytes = self.peak_pending_upload_bytes.max(pending_bytes);
        self.phases.prepaint(ticket).expect("prepaint follows layout");
        self.phases.paint(ticket).expect("paint follows prepaint");
        let presented = self.paint(layout, prepaint)?;
        Ok(Some(presented))
    }

    /// Layout phase (plus scheduling gate): snapshot/damage/idle decisions and
    /// complete geometry/stacking/clips/hitboxes. Returns `None` for idle.
    fn layout<S: AssetSource>(
        &mut self,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        gui: &dyn GuiPixels,
        at: Point,
    ) -> Option<DesktopLayout> {
        let screen = desk.wm.screen();
        let snap = SceneSnapshot::of(desk, renderer.backdrop_serial(), &|id| gui.has(id));
        let ornament_revision_changed = self
            .snapshot
            .as_ref()
            .is_some_and(|old| old.ornament_revision != snap.ornament_revision);
        if ornament_revision_changed {
            self.base_scene = None;
        }
        let damaged_rects: Vec<Rectangle> = match &self.snapshot {
            Some(old) if !self.full && !ornament_revision_changed => match old.damage(&snap) {
                Some(mut found) => {
                    found.append(&mut std::mem::take(&mut self.damage));
                    found
                }
                None => {
                    self.damage.clear();
                    vec![screen]
                }
            },
            _ => {
                self.damage.clear();
                vec![screen]
            }
        };
        let full = self.full || ornament_revision_changed;
        self.full = false;

        let pending_gui_refresh = self.gui_cache.iter().any(|(&id, cached)| {
            cached.needs_refresh
                && !cached.oversized
                && snap.windows.iter().any(|w| w.id == id && w.live_gui)
        });

        let (origin, pointer) = match window_cursor(desk, at) {
            Some(found) => found,
            None => (at, renderer.pointer(&desk.style.theme).clone()),
        };
        let moved = self
            .cursor
            .as_ref()
            .is_none_or(|(old, image)| *old != origin || image.pixels != pointer.pixels);

        if damaged_rects.is_empty() && !moved && !full && !pending_gui_refresh {
            self.snapshot = Some(snap);
            return None;
        }

        let ornament_revision_unchanged = self
            .snapshot
            .as_ref()
            .is_some_and(|old| old.ornament_revision == snap.ornament_revision);
        let snapshot_unchanged = self.snapshot.as_ref() == Some(&snap);
        let pointer_only = !full
            && damaged_rects.is_empty()
            && snapshot_unchanged
            && ornament_revision_unchanged
            && !pending_gui_refresh
            && self.base_scene.is_some();

        let mut windows = Vec::with_capacity(snap.windows.len());
        let mut hitboxes = Vec::new();
        for w in &snap.windows {
            let Some(geom) = desk.geometry(w.id) else { continue };
            let outer = geom.outer();
            let inner = geom.inner();
            let publish = geom.publish();
            let outer_clip = outer.intersect(screen).unwrap_or_default();
            let inner_clip = inner.intersect(screen).unwrap_or_default();
            windows.push(DesktopWindowLayout {
                id: w.id,
                geom,
                outer,
                inner,
                publish,
                outer_clip,
                inner_clip,
                focused: w.focused,
                live_gui: w.live_gui,
                opacity: desk.style.opacity(w.focused),
            });
            hitboxes.push(LayoutHitbox::new(w.id, outer).with_clip(screen));
        }
        let gui_holes: Vec<DesktopGuiHole> = windows
            .iter()
            .filter(|w| w.live_gui)
            .filter_map(|w| {
                let publish = w.publish?;
                Some(DesktopGuiHole {
                    id: w.id,
                    publish,
                    shape: w.geom.inner(),
                    radius: w.geom.inner_radius(),
                    opacity: w.opacity,
                })
            })
            .collect();
        let sweep = snap.sweep;
        let menu = snap.menu.clone();
        if let Some(menu) = &menu {
            hitboxes.push(LayoutHitbox::new(MENU_HITBOX_ID, menu.rect()).with_clip(screen));
        }
        if let Some(rect) = sweep {
            hitboxes.push(LayoutHitbox::new(SWEEP_HITBOX_ID, rect).with_clip(screen));
        }
        Some(DesktopLayout {
            screen,
            snapshot: snap,
            full,
            damaged_rects,
            windows,
            gui_holes,
            sweep,
            menu,
            pointer: DesktopPointerLayout { origin, image: pointer, moved },
            pointer_only,
            hitboxes,
        })
    }

    /// Prepaint phase: atlas/GUI cache updates, text and cursor emission, clip
    /// resolution, and complete final Scene construction (base scene + pointer).
    fn prepaint<S: AssetSource>(
        &mut self,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        gui: &dyn GuiPixels,
        layout: &DesktopLayout,
    ) -> DesktopPrepaint {
        let screen = layout.screen;
        let pointer = &layout.pointer.image;
        if layout.pointer_only {
            let resets_before = self.poly_resets;
            let cursor_tile = self.ensure_cursor_tile(pointer);
            if self.poly_resets == resets_before
                && let Some(base) = self.base_scene.as_ref()
            {
                let mut scene = base.clone();
                self.append_pointer(
                    &mut scene,
                    screen,
                    layout.pointer.origin,
                    pointer,
                    cursor_tile,
                );
                let hitboxes = resolve_hitboxes(&layout.hitboxes, screen, 0);
                return DesktopPrepaint { scene, hitboxes, pointer_only: true };
            }
            self.base_scene = None;
        }

        // Invalidate the monochrome glyph atlas if font metrics changed (config reload).
        let cell = desk.style.cell;
        let metrics = (cell.width, cell.height);
        if self.font_metrics != metrics {
            self.presenter.atlas_mut().clear_plane(AtlasKind::Monochrome);
            self.mono_resets += 1;
            self.font_epoch = self.font_epoch.wrapping_add(1).max(1);
            self.font_metrics = metrics;
            self.base_scene = None;
        }

        // Prune closed GUI windows from the polychrome cache and release their
        // shared-atlas tiles so exited/removed clients do not linger until LRU.
        let stale_keys: Vec<GlyphKey> = self
            .gui_cache
            .iter()
            .filter(|(id, _)| !layout.windows.iter().any(|w| w.id == **id && w.live_gui))
            .flat_map(|(_, cached)| cached.tiles.iter().map(|(_, key, _)| *key))
            .collect();
        for key in stale_keys {
            self.presenter.atlas_mut().remove(&key);
        }
        self.gui_cache.retain(|&id, _| layout.windows.iter().any(|w| w.id == id && w.live_gui));

        // Update any new, resized, or damaged GUI windows in the polychrome atlas.
        // Full frames/resizes read and upload the whole publish rect; steady
        // windows read only damaged subrects and queue sub-tile atlas updates.
        for w in layout.windows.iter().filter(|w| w.live_gui) {
            let Some(publish) = w.publish else { continue };
            let cached = self.gui_cache.get(&w.id);
            let cache_matches = cached.is_some_and(|c| c.rect == publish);
            let needs_refresh = cached.is_some_and(|c| c.needs_refresh);
            // Reuse cached client tiles while a window is dragged or
            // resized: translate them on a move and stretch them to the new
            // size during a resize.  The full client readback happens once
            // the geometry stops changing (needs_refresh), not every frame.
            let dragging = matches!(
                desk.drag,
                DragMode::Moving { id, .. }
                    | DragMode::Resizing { id, .. }
                    | DragMode::SweepResize { id, .. }
                    if id == w.id
            );
            let reused = if !layout.full && dragging {
                self.gui_cache.get(&w.id).and_then(|cached| {
                    if cached.rect == publish {
                        return None;
                    }
                    if cached.oversized {
                        return Some(CachedGui {
                            rect: publish,
                            tiles: Vec::new(),
                            oversized: true,
                            needs_refresh: true,
                        });
                    }
                    let old = cached.rect;
                    let ow = old.dx().max(1);
                    let oh = old.dy().max(1);
                    let nw = publish.dx().max(1);
                    let nh = publish.dy().max(1);
                    let map_x = |x: i32| publish.min.x + ((x - old.min.x) * nw / ow);
                    let map_y = |y: i32| publish.min.y + ((y - old.min.y) * nh / oh);
                    let tiles = cached
                        .tiles
                        .iter()
                        .map(|(rect, key, tile)| {
                            let x0 = map_x(rect.min.x);
                            let y0 = map_y(rect.min.y);
                            let x1 = map_x(rect.max.x).max(x0 + 1);
                            let y1 = map_y(rect.max.y).max(y0 + 1);
                            (
                                Rectangle::from_coords(x0, y0, x1, y1),
                                *key,
                                *tile,
                            )
                        })
                        .collect();
                    Some(CachedGui {
                        rect: publish,
                        tiles,
                        oversized: false,
                        needs_refresh: true,
                    })
                })
            } else {
                None
            };
            if let Some(entry) = reused {
                self.gui_cache.insert(w.id, entry);
                continue;
            }
            if cache_matches && cached.is_some_and(|c| c.oversized) && !needs_refresh {
                continue;
            }
            if layout.full || !cache_matches || needs_refresh {
                if self.gui_window_oversized(publish) {
                    self.gui_cache.insert(
                        w.id,
                        CachedGui {
                            rect: publish,
                            tiles: Vec::new(),
                            oversized: true,
                            needs_refresh: false,
                        },
                    );
                    self.gui_oversized_fallbacks += 1;
                    continue;
                }
                let protect = self.gui_protected_keys(&layout.snapshot, Some(w.id));
                let (shape, radius) = (w.geom.inner(), w.geom.inner_radius());
                if let Some(rgba) = self.read_gui_full(w.id, publish, gui) {
                    self.upload_gui_window(w.id, publish, &rgba, &protect, shape, radius);
                }
                continue;
            }
            let hits: Vec<Rectangle> = layout
                .damaged_rects
                .iter()
                .filter_map(|d| d.intersect(publish))
                .filter(|r| !r.is_empty())
                .collect();
            if hits.is_empty() {
                continue;
            }
            let hits = merge_gui_damage(hits);
            let (shape, radius) = (w.geom.inner(), w.geom.inner_radius());
            if hits.iter().any(|hit| *hit == publish) {
                let protect = self.gui_protected_keys(&layout.snapshot, Some(w.id));
                if let Some(rgba) = self.read_gui_full(w.id, publish, gui) {
                    self.upload_gui_window(w.id, publish, &rgba, &protect, shape, radius);
                }
            } else {
                self.update_gui_damage(w.id, &hits, gui, shape, radius);
            }
        }

        // Update pointer cursor tile in the polychrome atlas if its pixels changed.
        let cursor_tile = self.ensure_cursor_tile(pointer);

        // Build the complete V3D scene from the laid-out geometry and stacking.
        let theme = &desk.style.theme;
        let mut scene = Scene::new(screen);
        scene.background =
            to_draw_color(r9_desktop_config::Rgba { a: 0xFF, ..theme.rgba(ColorRole::Desktop) });

        for w in &layout.windows {
            let geom = w.geom;
            let focused = w.focused;
            let opacity = w.opacity;

            let outer_radius = geom.outer_radius();
            let inner_radius = geom.inner_radius();
            if let Some(spec) = desk.style.resolved.shadow.as_ref()
                && let Some(shadow) =
                    make_shadow(geom.outer(), spec, theme.window_corner_radius)
            {
                scene.push(ScenePrimitive::Shadow(shadow));
            }

            emit_ornament_quads(
                &mut scene,
                screen,
                desk.ornaments.quads_for_window(w.id),
            );
            if geom.has_border() {
                let base = theme.border(focused);
                let border_color = to_draw_color(base);
                if outer_radius > 0 || theme.window_bevel {
                    let radii = [outer_radius as f32; 4];
                    scene.push(ScenePrimitive::Quad(
                        Quad::new(geom.outer(), border_color).with_radius(radii),
                    ));
                    if theme.window_bevel {
                        emit_bevel_strips(
                            &mut scene,
                            geom.outer(),
                            radii,
                            1,
                            to_draw_color(bevel_highlight(base)),
                            to_draw_color(bevel_shadow(base)),
                        );
                    }
                } else {
                    for strip in geom.border_strips().into_iter().filter(|r| !r.is_empty()) {
                        scene.push(ScenePrimitive::Quad(Quad::new(strip, border_color)));
                    }
                }
            }

            let bg_rgba = theme.window_background(focused);
            let bg_color = to_draw_color(r9_desktop_config::Rgba {
                a: scale_alpha(bg_rgba.a, opacity),
                ..bg_rgba
            });
            let body_quad = |rect: Rectangle| {
                let mut q = Quad::new(rect, bg_color);
                if inner_radius > 0 {
                    q = q.with_radius([inner_radius as f32; 4]);
                }
                q
            };

            if w.live_gui {
                if let Some(publish) = w.publish {
                    for margin in subtract(geom.inner(), publish) {
                        if !margin.is_empty() {
                            scene.push(ScenePrimitive::Quad(Quad::new(margin, bg_color)));
                        }
                    }
                    if let Some(cached) = self.gui_cache.get(&w.id)
                        && !cached.tiles.is_empty()
                        && !cached.oversized
                    {
                        let alpha = (opacity.min(100) as f32) / 100.0;
                        for &(tile_rect, _, tile) in &cached.tiles {
                            let mut sprite = PolychromeSprite::new(tile_rect, tile);
                            sprite.clip = publish;
                            sprite.opacity = alpha;
                            scene.push(ScenePrimitive::PolychromeSprite(sprite));
                        }
                    } else {
                        scene.push(ScenePrimitive::Quad(body_quad(publish)));
                    }
                } else if !geom.inner().is_empty() {
                    scene.push(ScenePrimitive::Quad(body_quad(geom.inner())));
                }
            } else {
                if !geom.inner().is_empty() {
                    scene.push(ScenePrimitive::Quad(body_quad(geom.inner())));
                }
                if let Some(term) = desk.terms.get(&w.id).filter(|t| !t.gui_active) {
                    let mut font = renderer.font_mut();
                    self.emit_terminal(&mut scene, desk, geom, focused, term, &mut font);
                }
            }
        }

        // Sweep / drag outline overlay.
        if let Some(rect) = layout.sweep {
            emit_frame_outline(&mut scene, rect, 2, to_draw_color(theme.rgba(ColorRole::Sweep)));
        }

        // Context menu overlay.
        if let Some(menu) = &layout.menu {
            let mut font = renderer.font_mut();
            let shadow = desk.style.resolved.shadow.as_ref();
            self.emit_menu(&mut scene, theme, menu, shadow, &mut font);
        }

        self.base_scene = Some(scene.clone());
        self.scene_rebuilds += 1;

        // Pointer cursor on top; the complete scene is returned by Prepaint.
        self.append_pointer(&mut scene, screen, layout.pointer.origin, pointer, cursor_tile);
        let hitboxes = resolve_hitboxes(&layout.hitboxes, screen, 0);
        DesktopPrepaint { scene, hitboxes, pointer_only: false }
    }

    /// Paint phase: render/submit/present the complete scene and flip the target.
    /// This is the only production V3D/Mali path that calls the presenter.
    fn paint(
        &mut self,
        layout: DesktopLayout,
        prepaint: DesktopPrepaint,
    ) -> Result<PresentedFrame, PresenterError> {
        let presented = self.presenter.render(&prepaint.scene)?;
        self.frames += 1;
        if prepaint.pointer_only {
            self.pointer_only_frames += 1;
        }
        self.last_size = Some((presented.width, presented.height));
        self.cursor = Some((layout.pointer.origin, layout.pointer.image));
        self.snapshot = Some(layout.snapshot);
        Ok(presented)
    }

    fn append_pointer(
        &self,
        scene: &mut Scene,
        screen: Rectangle,
        origin: Point,
        pointer: &Image,
        cursor_tile: Option<AtlasTile>,
    ) {
        if let Some(tile) = cursor_tile {
            let bounds = Rectangle::from_coords(
                origin.x,
                origin.y,
                origin.x + pointer.width as i32,
                origin.y + pointer.height as i32,
            );
            let mut sprite = PolychromeSprite::new(bounds, tile);
            sprite.clip = screen;
            scene.push(ScenePrimitive::PolychromeSprite(sprite));
        }
    }

    fn emit_terminal(
        &mut self,
        scene: &mut Scene,
        desk: &WindowedDesktop,
        geom: WindowGeometry,
        focused: bool,
        term: &super::TermWindow,
        font: &mut ShellFont,
    ) {
        self.terminal_emits += 1;
        let theme = &desk.style.theme;
        let sb = geom.scroll();
        if !sb.is_empty() {
            scene.push(ScenePrimitive::Quad(
                Quad::new(sb, to_draw_color(theme.rgba(ColorRole::ScrollBg)))
                    .with_radius([theme.scrollbar_track_corner_radius as f32; 4]),
            ));
        }
        if let Some(rule) = geom.scroll_rule() {
            scene.push(ScenePrimitive::Quad(Quad::new(
                rule,
                to_draw_color(theme.rgba(ColorRole::ScrollRule)),
            )));
        }
        let shape = geom.inner();
        let shape_radius = geom.inner_radius();
        let layout = ConsoleLayout::new(geom.text(), desk.style.cell);
        let text = term.wrapped(&layout);
        let back = layout.clamp_scroll(text.len(), term.scrollback);
        if let Some(thumb) = layout.thumb(sb, text.len(), back) {
            scene.push(ScenePrimitive::Quad(
                Quad::new(thumb, to_draw_color(theme.rgba(ColorRole::ScrollThumb)))
                    .with_radius([theme.scrollbar_thumb_corner_radius as f32; 4]),
            ));
        }

        let clip = geom.text();
        let selection = term.shell.selection(term).filter(|s| !s.is_empty());
        let base_fg = super::px(theme.rgba(ColorRole::WindowFg));
        let base_bg = super::px(theme.window_background(focused));
        let (sel_fg, sel_bg) = (
            super::px(theme.rgba(ColorRole::SelectionFg)),
            super::px(theme.rgba(ColorRole::SelectionBg)),
        );
        let history_len = term.transcript.lines.len();

        for (n, i) in layout.visible(text.len(), back).enumerate() {
            let row = &text.rows[i];
            let at = layout.row_origin(n);
            let selected = selection.and_then(|s| s.row_span(row));
            let plain = if row.line < history_len {
                term.transcript.styled_line(row.line).is_none_or(StyledRow::is_plain)
            } else {
                term.transcript.styled_partial().is_plain()
            };
            if selected.is_none() && plain {
                self.emit_shell_text(
                    scene,
                    clip,
                    at.x,
                    at.y,
                    &row.text,
                    px_to_color(base_fg),
                    false,
                    font,
                    shape,
                    shape_radius,
                );
                continue;
            }
            let underline_y = at.y + (layout.glyph_height - 2).max(0);
            for (start, end, style) in row_style_runs(term, row) {
                let mut cuts = vec![start, end];
                if let Some(sel) = &selected {
                    if sel.start > start && sel.start < end {
                        cuts.push(sel.start);
                    }
                    if sel.end > start && sel.end < end {
                        cuts.push(sel.end);
                    }
                }
                cuts.sort_unstable();
                cuts.dedup();
                for pair in cuts.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    if a >= b {
                        continue;
                    }
                    let is_selected =
                        selected.as_ref().is_some_and(|sel| a >= sel.start && b <= sel.end);
                    let piece = &row.text[a..b];
                    let cells_before = row.text[..a].chars().count() as i32;
                    let x0 = at.x + cells_before * layout.cell_width;
                    let x1 = x0 + piece.chars().count() as i32 * layout.cell_width;
                    let (fg, bg) = if is_selected {
                        (sel_fg, sel_bg)
                    } else {
                        let fg = style.fg.map_or(base_fg, style_color_px);
                        let bg = style.bg.map_or(base_bg, style_color_px);
                        if style.reverse { (bg, fg) } else { (fg, bg) }
                    };
                    let fg = if style.dim && !is_selected { bg.lerp(fg, 0.5) } else { fg };
                    let paint_bg = is_selected || style.bg.is_some() || style.reverse;
                    if paint_bg {
                        let cell_rect = Rectangle::from_coords(x0, at.y, x1, at.y + layout.pitch);
                        if rect_inside_rounded(shape, shape_radius, cell_rect) {
                            let mut q = Quad::new(cell_rect, px_to_color(bg));
                            q.clip = clip;
                            scene.push(ScenePrimitive::Quad(q));
                        }
                    }
                    self.emit_shell_text(
                        scene,
                        clip,
                        x0,
                        at.y,
                        piece,
                        px_to_color(fg),
                        style.bold,
                        font,
                        shape,
                        shape_radius,
                    );
                    if style.underline {
                        let ul = Rectangle::from_coords(x0, underline_y, x1, underline_y.saturating_add(1));
                        if rect_inside_rounded(shape, shape_radius, ul) {
                            let mut q = Quad::new(ul, px_to_color(fg));
                            q.clip = clip;
                            scene.push(ScenePrimitive::Quad(q));
                        }
                    }
                }
            }
        }

        if focused
            && term.transcript.cursor_visible()
            && back == 0
            && let Some(caret) = layout.caret_rect(&text, back)
        {
            if rect_inside_rounded(shape, shape_radius, caret) {
                let mut q = Quad::new(caret, to_draw_color(theme.rgba(ColorRole::Cursor)));
                q.clip = clip;
                scene.push(ScenePrimitive::Quad(q));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_shell_text(
        &mut self,
        scene: &mut Scene,
        clip: Rectangle,
        x: i32,
        y: i32,
        text: &str,
        color: Color,
        bold: bool,
        font: &mut ShellFont,
        shape: Rectangle,
        shape_radius: i32,
    ) {
        let cell_w = font.metrics().width;
        let mut cx = x;
        for ch in text.chars() {
            if ch != ' ' {
                if let Some(tile) = self.ensure_shell_glyph(ch, bold, font) {
                    let bounds = Rectangle::from_coords(
                        cx,
                        y,
                        cx + tile.rect.width as i32,
                        y + tile.rect.height as i32,
                    );
                    if !rect_inside_rounded(shape, shape_radius, bounds) {
                        cx = cx.saturating_add(cell_w);
                        continue;
                    }
                    let mut sprite = MonochromeSprite::new(bounds, tile, color);
                    sprite.clip = clip;
                    scene.push(ScenePrimitive::MonochromeSprite(sprite));
                }
            }
            cx = cx.saturating_add(cell_w);
        }
    }

    fn ensure_shell_glyph(&mut self, ch: char, bold: bool, font: &mut ShellFont) -> Option<AtlasTile> {
        let key = GlyphKey::new(self.font_epoch, ch as u32, u16::from(bold), AtlasKind::Monochrome);
        if let Some(tile) = self.presenter.atlas_mut().tile(&key) {
            return Some(tile);
        }
        let mask = font.mask(ch);
        let (w, h) = (mask.width, mask.height);
        if w == 0 || h == 0 {
            return None;
        }
        let owned;
        let pixels: &[u8] = if bold {
            let mut smeared = mask.coverage.clone();
            for row in 0..h as usize {
                let base = row * w as usize;
                for col in (1..w as usize).rev() {
                    smeared[base + col] = smeared[base + col].max(smeared[base + col - 1]);
                }
            }
            owned = smeared;
            &owned
        } else {
            &mask.coverage
        };
        let inserted = self.presenter.atlas_mut().insert(key, w, h, pixels);
        match inserted {
            Ok(tile) => Some(tile),
            Err(AtlasError::Exhausted) => {
                self.presenter.atlas_mut().clear_plane(AtlasKind::Monochrome);
                self.mono_resets += 1;
                self.presenter.atlas_mut().insert(key, w, h, pixels).ok()
            }
            Err(_) => None,
        }
    }

    fn emit_menu(
        &mut self,
        scene: &mut Scene,
        theme: &Theme,
        menu: &super::ContextMenu,
        shadow: Option<&ShadowSpec>,
        font: &mut ShellFont,
    ) {
        let layout = menu.layout();
        let mr = layout.outer();
        let outer_radius = layout.outer_radius();
        if let Some(spec) = shadow
            && let Some(shadow) = make_shadow(mr, spec, theme.menu_corner_radius)
        {
            scene.push(ScenePrimitive::Shadow(shadow));
        }
        let outer_radii = [outer_radius as f32; 4];
        scene.push(ScenePrimitive::Quad(
            Quad::new(mr, to_draw_color(theme.rgba(ColorRole::MenuBorder))).with_radius(outer_radii),
        ));
        let inner = mr.inset(super::MENU_BORDER);
        let inner_radius = (outer_radius - super::MENU_BORDER).max(0) as f32;
        scene.push(ScenePrimitive::Quad(
            Quad::new(inner, to_draw_color(theme.rgba(ColorRole::MenuBg)))
                .with_radius([inner_radius; 4]),
        ));
        let metrics = font.metrics();
        let use_shell_font = !font.is_builtin() && metrics.height <= MENU_ITEM_H;
        let step_w = if use_shell_font { metrics.width.max(1) } else { SMALL_CHAR_W };
        for (idx, item) in menu.items.iter().enumerate() {
            let ir = layout.item_rect(idx);
            let radius = layout.item_radius(idx);
            let hovered = menu.hovered == Some(idx);
            let face = if hovered {
                theme.rgba(ColorRole::MenuHover)
            } else {
                theme.rgba(ColorRole::MenuItemBg)
            };
            let radii = [radius as f32; 4];
            if theme.menu_item_bevel {
                scene.push(ScenePrimitive::Quad(
                    Quad::new(ir, to_draw_color(face)).with_radius(radii),
                ));
                emit_bevel_strips(
                    scene,
                    ir,
                    radii,
                    theme.menu_item_bevel_thickness as i32,
                    to_draw_color(bevel_highlight(face)),
                    to_draw_color(bevel_shadow(face)),
                );
            } else if hovered || face != theme.rgba(ColorRole::MenuBg) {
                scene.push(ScenePrimitive::Quad(
                    Quad::new(ir, to_draw_color(face)).with_radius(radii),
                ));
            }
            let fg = to_draw_color(if hovered {
                theme.rgba(ColorRole::MenuHoverText)
            } else {
                theme.rgba(ColorRole::MenuText)
            });
            let (at, max_chars) = layout.text(idx, step_w);
            let label: String = item.label.chars().take(max_chars).collect();
            if use_shell_font {
                let ty = ir.min.y + ((MENU_ITEM_H - metrics.height) / 2).max(1);
                self.emit_shell_text(
                    scene,
                    mr,
                    at.x,
                    ty,
                    &label,
                    fg,
                    false,
                    font,
                    mr,
                    outer_radius,
                );
            } else {
                let mut cx = at.x;
                for ch in label.chars() {
                    if ch != ' '
                        && let Some(tile) = self.ensure_menu_glyph(ch)
                    {
                        let bounds = Rectangle::from_coords(cx, at.y, cx + 5, at.y + 7);
                        if rect_inside_rounded(mr, outer_radius, bounds) {
                            let mut sprite = MonochromeSprite::new(bounds, tile, fg);
                            sprite.clip = mr;
                            scene.push(ScenePrimitive::MonochromeSprite(sprite));
                        }
                    }
                    cx += SMALL_CHAR_W;
                }
            }
        }
    }

    fn ensure_menu_glyph(&mut self, ch: char) -> Option<AtlasTile> {
        let key = GlyphKey::new(MENU_FONT_ID, ch as u32, 1, AtlasKind::Monochrome);
        if let Some(tile) = self.presenter.atlas_mut().tile(&key) {
            return Some(tile);
        }
        let rows = glyph_rows(ch);
        let mut cov = [0u8; 35];
        for (ry, &bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits >> (4 - rx)) & 1 != 0 {
                    cov[ry * 5 + rx] = 255;
                }
            }
        }
        let inserted = self.presenter.atlas_mut().insert(key, 5, 7, &cov);
        match inserted {
            Ok(tile) => Some(tile),
            Err(AtlasError::Exhausted) => {
                self.presenter.atlas_mut().clear_plane(AtlasKind::Monochrome);
                self.mono_resets += 1;
                self.presenter.atlas_mut().insert(key, 5, 7, &cov).ok()
            }
            Err(_) => None,
        }
    }

    fn ensure_cursor_tile(&mut self, pointer: &Image) -> Option<AtlasTile> {
        let (w, h) = (pointer.width, pointer.height);
        if w == 0 || h == 0 {
            return None;
        }
        let mut bytes = Vec::with_capacity((w * h * 4) as usize);
        for p in &pointer.pixels {
            bytes.extend_from_slice(&[p.r, p.g, p.b, p.a]);
        }
        if let Some((cw, ch, key, tile, prev)) = &mut self.cursor_tile
            && *cw == w
            && *ch == h
        {
            if *prev == bytes && self.presenter.atlas_mut().contains(key) {
                return Some(*tile);
            }
            if let Ok(updated) = self.presenter.atlas_mut().update(*key, &bytes) {
                *prev = bytes;
                *tile = updated;
                return Some(updated);
            }
        }
        let key = GlyphKey::new(CURSOR_FONT_ID, (w << 16) | (h & 0xFFFF), 0, AtlasKind::Polychrome);
        let protect: Vec<GlyphKey> = self
            .gui_cache
            .values()
            .flat_map(|cached| cached.tiles.iter().map(|(_, key, _)| *key))
            .collect();
        let inserted = self.presenter.atlas_mut().insert_with_evict(key, w, h, &bytes, &protect);
        match inserted {
            Ok(tile) => {
                self.cursor_tile = Some((w, h, key, tile, bytes));
                Some(tile)
            }
            Err(AtlasError::Exhausted) => {
                self.reset_polychrome();
                let tile = self.presenter.atlas_mut().insert(key, w, h, &bytes).ok()?;
                self.cursor_tile = Some((w, h, key, tile, bytes));
                Some(tile)
            }
            Err(_) => None,
        }
    }

    fn reset_polychrome(&mut self) {
        self.presenter.atlas_mut().clear_plane(AtlasKind::Polychrome);
        self.poly_resets += 1;
        self.gui_cache.clear();
        self.cursor_tile = None;
        self.base_scene = None;
    }

    fn read_gui_full(
        &mut self,
        win_id: WinId,
        rect: Rectangle,
        gui: &dyn GuiPixels,
    ) -> Option<Vec<u8>> {
        let rgba = gui.read_rgba(win_id, rect)?;
        self.gui_full_reads += 1;
        self.gui_read_pixels += rect.dx().max(0) as u64 * rect.dy().max(0) as u64;
        Some(rgba)
    }

    fn update_gui_damage(
        &mut self,
        win_id: WinId,
        hits: &[Rectangle],
        gui: &dyn GuiPixels,
        shape: Rectangle,
        radius: i32,
    ) {
        let Some(cached) = self.gui_cache.get(&win_id) else { return };
        let tiles = cached.tiles.clone();
        for (tile_rect, key, _) in tiles {
            for hit in hits {
                let Some(inter) = hit.intersect(tile_rect) else { continue };
                if inter.is_empty() {
                    continue;
                }
                let Some(mut rgba) = gui.read_rgba(win_id, inter) else { continue };
                let width = inter.dx() as u32;
                let height = inter.dy() as u32;
                if rgba.len() != (width as usize * height as usize * 4) {
                    continue;
                }
                mask_gui_shape(&mut rgba, inter, shape, radius);
                let lx = (inter.min.x - tile_rect.min.x) as u32;
                let ly = (inter.min.y - tile_rect.min.y) as u32;
                if self
                    .presenter
                    .atlas_mut()
                    .update_region(key, lx, ly, width, height, &rgba)
                    .is_ok()
                {
                    self.gui_partial_reads += 1;
                    self.gui_read_pixels += u64::from(width) * u64::from(height);
                }
            }
        }
    }

    fn gui_window_oversized(&mut self, rect: Rectangle) -> bool {
        let (w, h) = self.presenter.atlas_mut().dimensions(AtlasKind::Polychrome);
        let mut total = 0u64;
        let mut y = rect.min.y;
        while y < rect.max.y {
            let y1 = (y + GUI_TILE_MAX as i32).min(rect.max.y);
            let th = (y1 - y) as u64;
            let mut x = rect.min.x;
            while x < rect.max.x {
                let x1 = (x + GUI_TILE_MAX as i32).min(rect.max.x);
                let tw = (x1 - x) as u64;
                total = total.saturating_add((tw + 2).saturating_mul(th + 2));
                x = x1;
            }
            y = y1;
        }
        total > u64::from(w) * u64::from(h)
    }

    fn gui_protected_keys(
        &self,
        snap: &SceneSnapshot,
        exclude: Option<WinId>,
    ) -> Vec<GlyphKey> {
        let mut protect = Vec::new();
        for (id, cached) in &self.gui_cache {
            if Some(*id) == exclude || cached.oversized || cached.tiles.is_empty() {
                continue;
            }
            if snap.windows.iter().any(|w| w.id == *id && w.live_gui) {
                protect.extend(cached.tiles.iter().map(|(_, key, _)| *key));
            }
        }
        if let Some((_, _, key, _, _)) = &self.cursor_tile {
            protect.push(*key);
        }
        protect
    }

    fn upload_gui_window(
        &mut self,
        win_id: WinId,
        rect: Rectangle,
        rgba: &[u8],
        protect: &[GlyphKey],
        shape: Rectangle,
        radius: i32,
    ) -> bool {
        let w = rect.dx().max(0) as u32;
        let h = rect.dy().max(0) as u32;
        if w == 0 || h == 0 || rgba.len() != (w as usize * h as usize * 4) {
            return false;
        }
        let mut masked = rgba.to_vec();
        mask_gui_shape(&mut masked, rect, shape, radius);
        let rgba = masked.as_slice();
        // Fast path: same geometry -> overwrite existing tiles in-place.
        if let Some(cached) = self.gui_cache.get(&win_id)
            && cached.rect == rect
            && !cached.oversized
        {
            let mut ok = true;
            for &(tile_rect, key, _) in &cached.tiles {
                let sub = extract_subrect(rgba, w, rect, tile_rect);
                if self.presenter.atlas_mut().update(key, &sub).is_err() {
                    ok = false;
                    break;
                }
            }
            if ok {
                if let Some(cached) = self.gui_cache.get_mut(&win_id) {
                    cached.needs_refresh = false;
                }
                return false;
            }
        }
        let old_keys: Vec<GlyphKey> = self
            .gui_cache
            .get(&win_id)
            .map(|c| c.tiles.iter().map(|(_, key, _)| *key).collect())
            .unwrap_or_default();
        let mut keep = protect.to_vec();
        let mut new_keys = Vec::new();
        let mut tiles = Vec::new();
        let mut exhausted = false;
        let mut tile_idx = 0u16;
        let mut y = rect.min.y;
        while y < rect.max.y && !exhausted {
            let y1 = (y + GUI_TILE_MAX as i32).min(rect.max.y);
            let mut x = rect.min.x;
            while x < rect.max.x {
                let x1 = (x + GUI_TILE_MAX as i32).min(rect.max.x);
                let sub_rect = Rectangle::from_coords(x, y, x1, y1);
                let tw = (x1 - x) as u32;
                let th = (y1 - y) as u32;
                let sub = extract_subrect(rgba, w, rect, sub_rect);
                // Encode dimensions into glyph_id so resized windows never collide.
                let key = GlyphKey::new(
                    GUI_FONT_BASE.wrapping_add(win_id),
                    (tw << 16) | (th & 0xFFFF),
                    tile_idx,
                    AtlasKind::Polychrome,
                );
                let existed = self.presenter.atlas_mut().contains(&key);
                let res = if existed {
                    self.presenter.atlas_mut().update(key, &sub)
                } else {
                    self.presenter.atlas_mut().insert_with_evict(key, tw, th, &sub, &keep)
                };
                match res {
                    Ok(tile) => {
                        if !existed {
                            new_keys.push(key);
                            keep.push(key);
                        }
                        tiles.push((sub_rect, key, tile));
                    }
                    Err(AtlasError::Exhausted) => {
                        exhausted = true;
                        break;
                    }
                    Err(_) => {
                        for key in &new_keys {
                            self.presenter.atlas_mut().discard(key);
                        }
                        return false;
                    }
                }
                tile_idx = tile_idx.wrapping_add(1);
                x = x1;
            }
            y = y1;
        }
        if exhausted {
            for key in &new_keys {
                self.presenter.atlas_mut().discard(key);
            }
            self.gui_cache
                .insert(
                    win_id,
                    CachedGui { rect, tiles: Vec::new(), oversized: false, needs_refresh: false },
                );
            return false;
        }
        let used_keys: Vec<GlyphKey> = tiles.iter().map(|(_, key, _)| *key).collect();
        for key in &old_keys {
            if !used_keys.contains(key) {
                self.presenter.atlas_mut().discard(key);
            }
        }
        self.gui_cache.insert(
            win_id,
            CachedGui { rect, tiles, oversized: false, needs_refresh: false },
        );
        false
    }
}

pub(super) struct V3dRecovery {
    device: Option<Rc<RefCell<Box<dyn V3dDevice>>>>,
    desktop: Option<V3dDesktop>,
    state: V3dState,
    config: V3dRecoveryConfig,
    width: u32,
    height: u32,
    attempts: u32,
    retired: V3dPresenterStats,
    hardware_frames: u64,
    software_frames: u64,
    temporary_software_frames: u64,
    persistent_software_frames: u64,
    unavailable_software_frames: u64,
    resets: u64,
    retries: u64,
    recoveries: u64,
    first_hardware_frame_at_ms: Option<u64>,
    hardware_reason: String,
    software_invalidate: bool,
    software_frame_logged: bool,
}

impl V3dRecovery {
    fn new_base(width: u32, height: u32, config: V3dRecoveryConfig) -> Self {
        Self {
            device: None,
            desktop: None,
            state: V3dState::Unavailable { reason: String::new() },
            config,
            width: width.max(1),
            height: height.max(1),
            attempts: 0,
            retired: V3dPresenterStats::default(),
            hardware_frames: 0,
            software_frames: 0,
            temporary_software_frames: 0,
            persistent_software_frames: 0,
            unavailable_software_frames: 0,
            resets: 0,
            retries: 0,
            recoveries: 0,
            first_hardware_frame_at_ms: None,
            hardware_reason: String::from("initial"),
            software_invalidate: false,
            software_frame_logged: false,
        }
    }

    #[allow(dead_code)]
    pub(super) fn unavailable(reason: impl Into<String>) -> Self {
        let mut recovery = Self::new_base(1, 1, V3dRecoveryConfig::default());
        recovery.enter_unavailable(reason.into());
        recovery
    }

    #[allow(dead_code)]
    pub(super) fn from_device(
        device: Box<dyn V3dDevice>,
        width: u32,
        height: u32,
        config: V3dRecoveryConfig,
        now_ms: u64,
    ) -> Self {
        let shared: Rc<RefCell<Box<dyn V3dDevice>>> = Rc::new(RefCell::new(device));
        Self::open_with(width, height, config, now_ms, move || Ok(shared))
    }

    pub(super) fn open_with<F>(
        width: u32,
        height: u32,
        config: V3dRecoveryConfig,
        now_ms: u64,
        probe: F,
    ) -> Self
    where
        F: FnOnce() -> Result<Rc<RefCell<Box<dyn V3dDevice>>>, PresenterError>,
    {
        let mut recovery = Self::new_base(width, height, config);
        match probe() {
            Ok(shared) => recovery.start_shared(shared, width, height),
            Err(err) => {
                let reason = match err {
                    PresenterError::NoGpu => "v3d hardware unavailable (NoGpu)".to_owned(),
                    other => format!("v3d probe failed: {other}"),
                };
                recovery.enter_unavailable(reason);
            }
        }
        let _ = now_ms;
        recovery
    }

    pub(super) fn open_system(
        width: u32,
        height: u32,
        config: V3dRecoveryConfig,
        now_ms: u64,
    ) -> Self {
        #[cfg(target_os = "r9")]
        {
            Self::open_with(width, height, config, now_ms, || {
                use std::path::Path;
                use r9_gpui::NamespaceV3dDevice;
                let mut last_err = None;
                for prefix in ["/dev/gpu", "#G"] {
                    match NamespaceV3dDevice::open(Path::new(prefix)) {
                        Ok(device) => {
                            eprintln!("rio: v3d device opened via {prefix}/v3d");
                            let shared: Rc<RefCell<Box<dyn V3dDevice>>> =
                                Rc::new(RefCell::new(Box::new(device) as Box<dyn V3dDevice>));
                            return Ok(shared);
                        }
                        Err(PresenterError::NoGpu) => {}
                        Err(err) => last_err = Some((prefix, err)),
                    }
                }
                if let Some((prefix, err)) = last_err {
                    eprintln!("rio: v3d probe via {prefix}/v3d failed: {err}");
                    Err(PresenterError::Io(std::io::Error::other(format!(
                        "probe via {prefix}/v3d failed: {err}"
                    ))))
                } else {
                    eprintln!(
                        "rio: v3d unavailable on /dev/gpu and #G; using /dev/draw software presenter"
                    );
                    Err(PresenterError::NoGpu)
                }
            })
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = (width, height, config, now_ms);
            Self::unavailable("v3d is not supported on this host")
        }
    }

    fn start_shared(
        &mut self,
        shared: Rc<RefCell<Box<dyn V3dDevice>>>,
        width: u32,
        height: u32,
    ) {
        match Self::build_hardware(&shared, width, height, self.config.selftest) {
            Ok(desktop) => {
                let info = desktop.device_info();
                let mode = if info.back_gpu_va.is_some() {
                    "double-buffered"
                } else {
                    "single-buffered"
                };
                eprintln!(
                    "rio: v3d 4.2 hardware presenter active ({}x{} {mode})",
                    info.width, info.height
                );
                crate::timing::mark("rio-v3d-ready");
                self.device = Some(shared);
                self.desktop = Some(desktop);
                self.attempts = 0;
                self.enter_hardware("initial");
            }
            Err(reason) => self.enter_unavailable(format!("v3d init failed: {reason}")),
        }
    }

    fn build_hardware(
        device: &Rc<RefCell<Box<dyn V3dDevice>>>,
        width: u32,
        height: u32,
        selftest: bool,
    ) -> Result<V3dDesktop, String> {
        if selftest {
            let result = { device.borrow_mut().selftest() };
            result.map_err(|err| format!("selftest failed: {err}"))?;
        }
        V3dDesktop::from_shared_device(Rc::clone(device), width, height)
            .map_err(|err| format!("presenter init failed: {err}"))
    }

    #[allow(dead_code)]
    pub(super) fn state(&self) -> &V3dState {
        &self.state
    }

    pub(super) fn state_label(&self) -> &'static str {
        self.state.label()
    }

    pub(super) fn reason(&self) -> &str {
        match &self.state {
            V3dState::Hardware => &self.hardware_reason,
            V3dState::TemporarySoftware { reason, .. }
            | V3dState::PersistentSoftware { reason, .. }
            | V3dState::Unavailable { reason } => reason,
        }
    }

    pub(super) fn attempts(&self) -> u32 {
        match &self.state {
            V3dState::TemporarySoftware { attempts, .. }
            | V3dState::PersistentSoftware { attempts, .. } => *attempts,
            V3dState::Hardware | V3dState::Unavailable { .. } => 0,
        }
    }

    #[allow(dead_code)]
    pub(super) fn first_hardware_frame_at_ms(&self) -> Option<u64> {
        self.first_hardware_frame_at_ms
    }

    pub(super) fn next_deadline(&self) -> Option<u64> {
        match &self.state {
            V3dState::TemporarySoftware { next_retry_at, .. } => Some(*next_retry_at),
            _ => None,
        }
    }

    pub(super) fn hardware_frames(&self) -> u64 {
        self.hardware_frames
    }

    pub(super) fn state_log_line(&self) -> String {
        match &self.state {
            V3dState::Hardware => format!(
                "state=hardware reason={:?} attempts={}",
                self.hardware_reason, self.attempts
            ),
            V3dState::TemporarySoftware { reason, attempts, next_retry_at } => format!(
                "state=temporary_software reason={reason:?} attempts={attempts} next_retry_at_ms={next_retry_at}"
            ),
            V3dState::PersistentSoftware { reason, attempts } => format!(
                "state=persistent_software reason={reason:?} attempts={attempts}"
            ),
            V3dState::Unavailable { reason } => {
                format!("state=unavailable reason={reason:?}")
            }
        }
    }

    fn enter_hardware(&mut self, reason: &str) {
        self.hardware_reason = reason.to_owned();
        self.software_frame_logged = false;
        let line = format!(
            "state=hardware reason={:?} attempts={}",
            self.hardware_reason, self.attempts
        );
        eprintln!("rio: v3d {line}");
        self.state = V3dState::Hardware;
    }

    fn enter_temporary(&mut self, reason: String, attempts: u32, next_retry_at: u64) {
        self.software_frame_logged = false;
        let state = V3dState::TemporarySoftware { reason, attempts, next_retry_at };
        eprintln!("rio: v3d {}", self.line_for(&state));
        self.state = state;
    }

    fn enter_persistent(&mut self, reason: String, attempts: u32) {
        self.software_frame_logged = false;
        let state = V3dState::PersistentSoftware { reason, attempts };
        eprintln!("rio: v3d {}", self.line_for(&state));
        self.state = state;
    }

    fn enter_unavailable(&mut self, reason: String) {
        self.software_frame_logged = false;
        let state = V3dState::Unavailable { reason };
        eprintln!("rio: v3d {}; using /dev/draw software presenter", self.line_for(&state));
        self.state = state;
    }

    fn line_for(&self, state: &V3dState) -> String {
        match state {
            V3dState::Hardware => {
                format!("state=hardware reason={:?} attempts={}", self.hardware_reason, self.attempts)
            }
            V3dState::TemporarySoftware { reason, attempts, next_retry_at } => format!(
                "state=temporary_software reason={reason:?} attempts={attempts} next_retry_at_ms={next_retry_at}"
            ),
            V3dState::PersistentSoftware { reason, attempts } => format!(
                "state=persistent_software reason={reason:?} attempts={attempts}"
            ),
            V3dState::Unavailable { reason } => format!("state=unavailable reason={reason:?}"),
        }
    }

    #[allow(dead_code)]
    pub(super) fn diagnostics(&self) -> V3dDiagnostics {
        V3dDiagnostics {
            state: self.state.clone(),
            reason: self.reason().to_owned(),
            hardware_reason: self.hardware_reason.clone(),
            hardware_frames: self.hardware_frames,
            software_frames: self.software_frames,
            temporary_software_frames: self.temporary_software_frames,
            persistent_software_frames: self.persistent_software_frames,
            unavailable_software_frames: self.unavailable_software_frames,
            resets: self.resets,
            retries: self.retries,
            recoveries: self.recoveries,
            first_hardware_frame_at_ms: self.first_hardware_frame_at_ms,
            presenter: self.presenter_totals(),
        }
    }

    pub(super) fn perf(&self) -> V3dPerf {
        let presenter = self.presenter_totals();
        V3dPerf {
            hardware_frames: self.hardware_frames,
            software_frames: self.software_frames,
            temporary_software_frames: self.temporary_software_frames,
            persistent_software_frames: self.persistent_software_frames,
            unavailable_software_frames: self.unavailable_software_frames,
            resets: self.resets,
            waits: presenter.fences_waited,
            retries: self.retries,
            recoveries: self.recoveries,
            atlas_resets: presenter.atlas_clears,
            atlas_mono_resets: presenter.atlas_mono_clears,
            atlas_poly_resets: presenter.atlas_poly_clears,
            atlas_exhaustions: presenter.atlas_exhaustions,
            atlas_evictions: presenter.atlas_evictions,
            atlas_uploads: presenter.atlas_uploads,
            atlas_bytes: presenter.atlas_bytes,
            scene_rebuilds: self.desktop.as_ref().map_or(0, |d| d.scene_rebuilds),
            pointer_only_frames: self.desktop.as_ref().map_or(0, |d| d.pointer_only_frames),
            bo_allocs: presenter.bo_allocations,
            bo_frees: presenter.bo_frees,
            first_frame: self.first_hardware_frame_at_ms.is_some(),
        }
    }

    fn presenter_totals(&self) -> V3dPresenterStats {
        let mut total = self.retired.clone();
        if let Some(desktop) = &self.desktop {
            total.merge(&desktop.presenter_stats());
        }
        total
    }

    pub(super) fn device_stats(&mut self) -> Option<V3dStats> {
        let device = self.device.clone()?;
        let result = { device.borrow_mut().stats() };
        result.ok()
    }

    pub(super) fn take_software_invalidate(&mut self) -> bool {
        std::mem::take(&mut self.software_invalidate)
    }

    pub(super) fn invalidate(&mut self, rect: Rectangle) {
        if let Some(desktop) = self.desktop.as_mut() {
            desktop.invalidate(rect);
        }
    }

    #[allow(dead_code)]
    pub(super) fn invalidate_all(&mut self) {
        if let Some(desktop) = self.desktop.as_mut() {
            desktop.invalidate_all();
        }
    }

    pub(super) fn resize(&mut self, width: u32, height: u32, now_ms: u64) {
        self.width = width.max(1);
        self.height = height.max(1);
        let result = match self.desktop.as_mut() {
            Some(desktop) => desktop.resize(self.width, self.height),
            None => Ok(()),
        };
        if let Err(err) = result {
            self.fail_hardware(format!("resize failed: {err}"), now_ms);
        }
    }

    pub(super) fn present<S: AssetSource>(
        &mut self,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        gui: &dyn GuiPixels,
        at: Point,
        now_ms: u64,
    ) -> Result<V3dPresentOutcome, PresenterError> {
        self.maybe_retry(now_ms);
        let result = match self.desktop.as_mut() {
            Some(desktop) => Some(desktop.present(renderer, desk, gui, at)),
            None => None,
        };
        if let Some(result) = result {
            match result {
                Ok(presented) => {
                    if let Some(frame) = presented {
                        self.note_hardware_frame(&frame, now_ms);
                    }
                    return Ok(V3dPresentOutcome::Hardware);
                }
                Err(err) => self.fail_hardware(format!("render failed: {err}"), now_ms),
            }
        }
        Ok(V3dPresentOutcome::Software)
    }

    fn maybe_retry(&mut self, now_ms: u64) {
        let due = matches!(
            &self.state,
            V3dState::TemporarySoftware { next_retry_at, .. } if now_ms >= *next_retry_at
        );
        if due {
            self.attempt_retry(now_ms);
        }
    }

    fn attempt_retry(&mut self, now_ms: u64) {
        let Some(device) = self.device.clone() else { return };
        let attempts = self.attempts.saturating_add(1);
        self.attempts = attempts;
        self.retries += 1;
        match Self::build_hardware(&device, self.width, self.height, self.config.selftest) {
            Ok(desktop) => {
                let info = desktop.device_info();
                let mode = if info.back_gpu_va.is_some() {
                    "double-buffered"
                } else {
                    "single-buffered"
                };
                eprintln!(
                    "rio: v3d hardware presenter reconstructed ({}x{} {mode})",
                    info.width, info.height
                );
                self.desktop = Some(desktop);
                let reason = format!("reconstructed after failure attempt {attempts}");
                self.enter_hardware(&reason);
            }
            Err(reason) => {
                let full = format!("reconstruction failed: {reason}");
                if attempts >= self.config.max_attempts {
                    self.enter_persistent(full, attempts);
                } else {
                    let delay = self.config.delay_ms(attempts);
                    let next_retry_at = now_ms.saturating_add(delay);
                    self.enter_temporary(full, attempts, next_retry_at);
                }
            }
        }
    }

    fn fail_hardware(&mut self, reason: String, now_ms: u64) {
        eprintln!("rio: v3d hardware presenter failed: {reason}");
        if let Some(desktop) = self.desktop.take() {
            let stats = desktop.presenter_stats();
            self.retired.merge(&stats);
        }
        self.software_invalidate = true;
        self.software_frame_logged = false;
        if let Some(device) = self.device.clone() {
            let result = { device.borrow_mut().reset() };
            self.resets += 1;
            if let Err(err) = result {
                eprintln!("rio: v3d reset failed: {err}");
            }
        }
        let attempts = self.attempts;
        if attempts >= self.config.max_attempts {
            self.enter_persistent(reason, attempts);
            return;
        }
        let delay = self.config.delay_ms(attempts);
        let next_retry_at = now_ms.saturating_add(delay);
        self.enter_temporary(reason, attempts, next_retry_at);
    }

    fn note_hardware_frame(&mut self, frame: &PresentedFrame, now_ms: u64) {
        if frame.software {
            return;
        }
        self.hardware_frames += 1;
        if self.first_hardware_frame_at_ms.is_none() {
            self.first_hardware_frame_at_ms = Some(now_ms);
            crate::timing::mark("rio-first-hardware-frame");
            eprintln!(
                "rio: first-v3d-frame at_ms={now_ms} frame={} fence={:?}",
                self.hardware_frames, frame.fence
            );
        }
        if self.attempts > 0 {
            let attempts = self.attempts;
            self.attempts = 0;
            self.recoveries += 1;
            self.hardware_reason = String::from("recovered");
            eprintln!("rio: v3d state=hardware reason=\"recovered\" attempts={attempts}");
        }
    }

    pub(super) fn note_software_frame(&mut self, now_ms: u64) {
        self.software_frames += 1;
        match &self.state {
            V3dState::TemporarySoftware { .. } => self.temporary_software_frames += 1,
            V3dState::PersistentSoftware { .. } => self.persistent_software_frames += 1,
            V3dState::Unavailable { .. } => self.unavailable_software_frames += 1,
            V3dState::Hardware => {}
        }
        if !self.software_frame_logged {
            self.software_frame_logged = true;
            let label = self.state.label();
            let reason = self.reason().to_owned();
            eprintln!(
                "rio: v3d software-frame at_ms={now_ms} state={label} reason={reason:?} hardware_frames={}",
                self.hardware_frames
            );
        }
    }
}

/// Mali presenter state for the native rio desktop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MaliState {
    Hardware,
    TemporarySoftware { reason: String, attempts: u32, next_retry_at: u64 },
    PersistentSoftware { reason: String, attempts: u32 },
    Unavailable { reason: String },
}

impl MaliState {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Hardware => "hardware",
            Self::TemporarySoftware { .. } => "temporary_software",
            Self::PersistentSoftware { .. } => "persistent_software",
            Self::Unavailable { .. } => "unavailable",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Hardware => None,
            Self::TemporarySoftware { reason, .. }
            | Self::PersistentSoftware { reason, .. }
            | Self::Unavailable { reason } => Some(reason),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct MaliRecoveryConfig {
    pub max_attempts: u32,
    pub backoff_ms: Vec<u64>,
    /// 1 = single buffer, 2/3 = pipelined double/triple buffering.
    pub target_count: u8,
}

impl Default for MaliRecoveryConfig {
    fn default() -> Self {
        Self { max_attempts: 3, backoff_ms: vec![500, 1000, 2000], target_count: 3 }
    }
}

impl MaliRecoveryConfig {
    pub(super) fn from_env() -> Self {
        let retry_max = std::env::var("R9_RIO_MALI_RETRY_MAX").ok();
        let retry_ms = std::env::var("R9_RIO_MALI_RETRY_MS").ok();
        let targets = std::env::var("R9_RIO_MALI_TARGETS").ok();
        Self::from_values(retry_max.as_deref(), retry_ms.as_deref(), targets.as_deref())
    }

    fn from_values(retry_max: Option<&str>, retry_ms: Option<&str>, targets: Option<&str>) -> Self {
        let mut config = Self::default();
        if let Some(value) = retry_max
            && let Ok(attempts) = value.trim().parse::<u32>()
        {
            config.max_attempts = attempts;
        }
        if let Some(value) = retry_ms {
            let parsed: Vec<u64> = value
                .split(',')
                .filter_map(|part| part.trim().parse::<u64>().ok())
                .collect();
            if !parsed.is_empty() {
                config.backoff_ms = parsed;
            }
        }
        if let Some(value) = targets
            && let Ok(count) = value.trim().parse::<u8>()
        {
            config.target_count = count.clamp(1, 3);
        }
        config
    }

    fn delay_ms(&self, attempt: u32) -> u64 {
        if self.backoff_ms.is_empty() {
            return 0;
        }
        let index = (attempt as usize).min(self.backoff_ms.len() - 1);
        self.backoff_ms[index]
    }
}

/// Point-in-time diagnostics for the Mali desktop presenter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MaliDiagnostics {
    pub state: MaliState,
    pub reason: String,
    pub hardware_reason: String,
    pub hardware_frames: u64,
    pub software_frames: u64,
    pub temporary_software_frames: u64,
    pub persistent_software_frames: u64,
    pub unavailable_software_frames: u64,
    pub resets: u64,
    pub retries: u64,
    pub recoveries: u64,
    pub first_hardware_frame_at_ms: Option<u64>,
    pub presenter: MaliPresenterStats,
}

pub(super) struct MaliRecovery {
    device: Option<Rc<RefCell<Box<dyn MaliDevice>>>>,
    desktop: Option<MaliDesktop>,
    state: MaliState,
    config: MaliRecoveryConfig,
    width: u32,
    height: u32,
    attempts: u32,
    retired: MaliPresenterStats,
    hardware_frames: u64,
    software_frames: u64,
    temporary_software_frames: u64,
    persistent_software_frames: u64,
    unavailable_software_frames: u64,
    resets: u64,
    retries: u64,
    recoveries: u64,
    first_hardware_frame_at_ms: Option<u64>,
    hardware_reason: String,
    software_invalidate: bool,
    software_frame_logged: bool,
}

impl MaliRecovery {
    fn new_base(width: u32, height: u32, config: MaliRecoveryConfig) -> Self {
        Self {
            device: None,
            desktop: None,
            state: MaliState::Unavailable { reason: String::new() },
            config,
            width: width.max(1),
            height: height.max(1),
            attempts: 0,
            retired: MaliPresenterStats::default(),
            hardware_frames: 0,
            software_frames: 0,
            temporary_software_frames: 0,
            persistent_software_frames: 0,
            unavailable_software_frames: 0,
            resets: 0,
            retries: 0,
            recoveries: 0,
            first_hardware_frame_at_ms: None,
            hardware_reason: String::from("initial"),
            software_invalidate: false,
            software_frame_logged: false,
        }
    }

    pub(super) fn unavailable(reason: impl Into<String>) -> Self {
        let mut recovery = Self::new_base(1, 1, MaliRecoveryConfig::default());
        recovery.enter_unavailable(reason.into());
        recovery
    }

    #[allow(dead_code)]
    pub(super) fn from_device(
        device: Box<dyn MaliDevice>,
        width: u32,
        height: u32,
        config: MaliRecoveryConfig,
        now_ms: u64,
    ) -> Self {
        let shared: Rc<RefCell<Box<dyn MaliDevice>>> = Rc::new(RefCell::new(device));
        Self::open_with(width, height, config, now_ms, move || Ok(shared))
    }

    pub(super) fn open_with<F>(
        width: u32,
        height: u32,
        config: MaliRecoveryConfig,
        now_ms: u64,
        probe: F,
    ) -> Self
    where
        F: FnOnce() -> Result<Rc<RefCell<Box<dyn MaliDevice>>>, PresenterError>,
    {
        let mut recovery = Self::new_base(width, height, config);
        match probe() {
            Ok(shared) => recovery.start_shared(shared, width, height),
            Err(err) => {
                let reason = match err {
                    PresenterError::NoGpu => "mali hardware unavailable (NoGpu)".to_owned(),
                    other => format!("mali probe failed: {other}"),
                };
                recovery.enter_unavailable(reason);
            }
        }
        let _ = now_ms;
        recovery
    }

    pub(super) fn open_system(
        width: u32,
        height: u32,
        config: MaliRecoveryConfig,
        now_ms: u64,
    ) -> Self {
        #[cfg(target_os = "r9")]
        {
            Self::open_with(width, height, config, now_ms, || {
                let factory = MaliWindowFactory::system();
                factory
                    .device()
                    .cloned()
                    .ok_or(PresenterError::NoGpu)
            })
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = (width, height, config, now_ms);
            Self::unavailable("mali is not supported on this host")
        }
    }

    fn start_shared(
        &mut self,
        shared: Rc<RefCell<Box<dyn MaliDevice>>>,
        width: u32,
        height: u32,
    ) {
        match Self::build_hardware(&shared, width, height, self.config.target_count) {
            Ok(desktop) => {
                let info = desktop.presenter.device_info();
                eprintln!(
                    "rio: mali presenter active ({}x{} targets={} {})",
                    info.width,
                    info.height,
                    self.config.target_count,
                    if self.config.target_count > 1 { "deferred" } else { "synchronous" }
                );
                crate::timing::mark("rio-mali-ready");
                self.device = Some(shared);
                self.desktop = Some(desktop);
                self.attempts = 0;
                self.enter_hardware("initial");
            }
            Err(reason) => self.enter_unavailable(format!("mali init failed: {reason}")),
        }
    }

    fn build_hardware(
        device: &Rc<RefCell<Box<dyn MaliDevice>>>,
        width: u32,
        height: u32,
        target_count: u8,
    ) -> Result<MaliDesktop, String> {
        MaliDesktop::from_shared_mali_device(Rc::clone(device), width, height, target_count)
            .map_err(|err| format!("presenter init failed: {err}"))
    }

    #[allow(dead_code)]
    pub(super) fn state(&self) -> &MaliState {
        &self.state
    }

    #[allow(dead_code)]
    pub(super) fn state_label(&self) -> &'static str {
        self.state.label()
    }

    pub(super) fn reason(&self) -> &str {
        match &self.state {
            MaliState::Hardware => &self.hardware_reason,
            MaliState::TemporarySoftware { reason, .. }
            | MaliState::PersistentSoftware { reason, .. }
            | MaliState::Unavailable { reason } => reason,
        }
    }

    pub(super) fn next_deadline(&self) -> Option<u64> {
        match &self.state {
            MaliState::TemporarySoftware { next_retry_at, .. } => Some(*next_retry_at),
            _ => None,
        }
    }

    pub(super) fn hardware_frames(&self) -> u64 {
        self.hardware_frames
    }

    pub(super) fn state_log_line(&self) -> String {
        match &self.state {
            MaliState::Hardware => format!(
                "state=hardware reason={:?} attempts={}",
                self.hardware_reason, self.attempts
            ),
            MaliState::TemporarySoftware { reason, attempts, next_retry_at } => format!(
                "state=temporary_software reason={reason:?} attempts={attempts} next_retry_at_ms={next_retry_at}"
            ),
            MaliState::PersistentSoftware { reason, attempts } => format!(
                "state=persistent_software reason={reason:?} attempts={attempts}"
            ),
            MaliState::Unavailable { reason } => {
                format!("state=unavailable reason={reason:?}")
            }
        }
    }

    fn enter_hardware(&mut self, reason: &str) {
        self.hardware_reason = reason.to_owned();
        self.software_frame_logged = false;
        let line = format!(
            "state=hardware reason={:?} attempts={}",
            self.hardware_reason, self.attempts
        );
        eprintln!("rio: mali {line}");
        self.state = MaliState::Hardware;
    }

    fn enter_temporary(&mut self, reason: String, attempts: u32, next_retry_at: u64) {
        self.software_frame_logged = false;
        let state = MaliState::TemporarySoftware { reason, attempts, next_retry_at };
        eprintln!("rio: mali {}", self.line_for(&state));
        self.state = state;
    }

    fn enter_persistent(&mut self, reason: String, attempts: u32) {
        self.software_frame_logged = false;
        let state = MaliState::PersistentSoftware { reason, attempts };
        eprintln!("rio: mali {}", self.line_for(&state));
        self.state = state;
    }

    fn enter_unavailable(&mut self, reason: String) {
        self.software_frame_logged = false;
        let state = MaliState::Unavailable { reason };
        eprintln!("rio: mali {}; using /dev/draw software presenter", self.line_for(&state));
        self.state = state;
    }

    fn line_for(&self, state: &MaliState) -> String {
        match state {
            MaliState::Hardware => {
                format!("state=hardware reason={:?} attempts={}", self.hardware_reason, self.attempts)
            }
            MaliState::TemporarySoftware { reason, attempts, next_retry_at } => format!(
                "state=temporary_software reason={reason:?} attempts={attempts} next_retry_at_ms={next_retry_at}"
            ),
            MaliState::PersistentSoftware { reason, attempts } => format!(
                "state=persistent_software reason={reason:?} attempts={attempts}"
            ),
            MaliState::Unavailable { reason } => format!("state=unavailable reason={reason:?}"),
        }
    }

    #[allow(dead_code)]
    pub(super) fn diagnostics(&self) -> MaliDiagnostics {
        MaliDiagnostics {
            state: self.state.clone(),
            reason: self.reason().to_owned(),
            hardware_reason: self.hardware_reason.clone(),
            hardware_frames: self.hardware_frames,
            software_frames: self.software_frames,
            temporary_software_frames: self.temporary_software_frames,
            persistent_software_frames: self.persistent_software_frames,
            unavailable_software_frames: self.unavailable_software_frames,
            resets: self.resets,
            retries: self.retries,
            recoveries: self.recoveries,
            first_hardware_frame_at_ms: self.first_hardware_frame_at_ms,
            presenter: self.presenter_totals(),
        }
    }

    fn presenter_totals(&self) -> MaliPresenterStats {
        let mut total = self.retired.clone();
        if let Some(desktop) = &self.desktop {
            total.merge(&desktop.presenter_stats());
        }
        total
    }

    pub(super) fn take_software_invalidate(&mut self) -> bool {
        std::mem::take(&mut self.software_invalidate)
    }

    pub(super) fn invalidate(&mut self, rect: Rectangle) {
        if let Some(desktop) = self.desktop.as_mut() {
            desktop.invalidate(rect);
        }
    }

    #[allow(dead_code)]
    pub(super) fn invalidate_all(&mut self) {
        if let Some(desktop) = self.desktop.as_mut() {
            desktop.invalidate_all();
        }
    }

    pub(super) fn resize(&mut self, width: u32, height: u32, now_ms: u64) {
        self.width = width.max(1);
        self.height = height.max(1);
        let result = match self.desktop.as_mut() {
            Some(desktop) => desktop.resize(self.width, self.height),
            None => Ok(()),
        };
        if let Err(err) = result {
            self.fail_hardware(format!("resize failed: {err}"), now_ms);
        }
    }

    pub(super) fn present<S: AssetSource>(
        &mut self,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        gui: &dyn GuiPixels,
        at: Point,
        now_ms: u64,
    ) -> Result<V3dPresentOutcome, PresenterError> {
        self.maybe_retry(now_ms);
        let result = self
            .desktop
            .as_mut()
            .map(|desktop| desktop.present(renderer, desk, gui, at));
        if let Some(result) = result {
            match result {
                Ok(presented) => {
                    if let Some(frame) = presented {
                        self.note_hardware_frame(&frame, now_ms);
                    }
                    return Ok(V3dPresentOutcome::Hardware);
                }
                Err(err) => self.fail_hardware(format!("render failed: {err}"), now_ms),
            }
        }
        Ok(V3dPresentOutcome::Software)
    }

    fn maybe_retry(&mut self, now_ms: u64) {
        let due = matches!(
            &self.state,
            MaliState::TemporarySoftware { next_retry_at, .. } if now_ms >= *next_retry_at
        );
        if due {
            self.attempt_retry(now_ms);
        }
    }

    fn attempt_retry(&mut self, now_ms: u64) {
        let Some(device) = self.device.clone() else { return };
        let attempts = self.attempts.saturating_add(1);
        self.attempts = attempts;
        self.retries += 1;
        match Self::build_hardware(&device, self.width, self.height, self.config.target_count) {
            Ok(desktop) => {
                let info = desktop.presenter.device_info();
                eprintln!(
                    "rio: mali presenter reconstructed ({}x{} targets={})",
                    info.width, info.height, self.config.target_count
                );
                self.desktop = Some(desktop);
                let reason = format!("reconstructed after failure attempt {attempts}");
                self.enter_hardware(&reason);
            }
            Err(reason) => {
                let full = format!("reconstruction failed: {reason}");
                if attempts >= self.config.max_attempts {
                    self.enter_persistent(full, attempts);
                } else {
                    let delay = self.config.delay_ms(attempts);
                    let next_retry_at = now_ms.saturating_add(delay);
                    self.enter_temporary(full, attempts, next_retry_at);
                }
            }
        }
    }

    fn fail_hardware(&mut self, mut reason: String, now_ms: u64) {
        eprintln!("rio: mali hardware presenter failed: {reason}");
        if let Some(desktop) = self.desktop.take() {
            let stats = desktop.presenter_stats();
            self.retired.merge(&stats);
        }
        self.software_invalidate = true;
        self.software_frame_logged = false;
        if let Some(device) = self.device.clone() {
            let result = { device.borrow_mut().reset() };
            self.resets += 1;
            if let Err(err) = result {
                eprintln!("rio: mali reset failed: {err}");
                reason = format!("{reason}; reset failed: {err}");
            }
        }
        let attempts = self.attempts;
        if attempts >= self.config.max_attempts {
            self.enter_persistent(reason, attempts);
            return;
        }
        let delay = self.config.delay_ms(attempts);
        let next_retry_at = now_ms.saturating_add(delay);
        self.enter_temporary(reason, attempts, next_retry_at);
    }

    fn note_hardware_frame(&mut self, frame: &PresentedFrame, now_ms: u64) {
        if frame.software {
            return;
        }
        self.hardware_frames += 1;
        if self.first_hardware_frame_at_ms.is_none() {
            self.first_hardware_frame_at_ms = Some(now_ms);
            crate::timing::mark("rio-first-mali-frame");
            eprintln!(
                "rio: first-mali-frame at_ms={now_ms} frame={} fence={:?}",
                self.hardware_frames, frame.fence
            );
        }
        if self.attempts > 0 {
            let attempts = self.attempts;
            self.attempts = 0;
            self.recoveries += 1;
            self.hardware_reason = String::from("recovered");
            eprintln!("rio: mali state=hardware reason=\"recovered\" attempts={attempts}");
        }
    }

    pub(super) fn note_software_frame(&mut self, now_ms: u64) {
        self.software_frames += 1;
        match &self.state {
            MaliState::TemporarySoftware { .. } => self.temporary_software_frames += 1,
            MaliState::PersistentSoftware { .. } => self.persistent_software_frames += 1,
            MaliState::Unavailable { .. } => self.unavailable_software_frames += 1,
            MaliState::Hardware => {}
        }
        if !self.software_frame_logged {
            self.software_frame_logged = true;
            let label = self.state.label();
            let reason = self.reason().to_owned();
            eprintln!(
                "rio: mali software-frame at_ms={now_ms} state={label} reason={reason:?} hardware_frames={}",
                self.hardware_frames
            );
        }
    }
}

fn merge_gui_damage(mut rects: Vec<Rectangle>) -> Vec<Rectangle> {
    let mut out: Vec<Rectangle> = Vec::new();
    for mut r in rects.drain(..) {
        while let Some(i) = out.iter().position(|o| o.intersect(r).is_some()) {
            r = r.union(out.swap_remove(i));
        }
        out.push(r);
    }
    out
}

fn mask_gui_shape(rgba: &mut [u8], rect: Rectangle, shape: Rectangle, radius: i32) {
    if radius <= 0 {
        return;
    }
    let w = rect.dx().max(0) as usize;
    let h = rect.dy().max(0) as usize;
    if rgba.len() != w * h * 4 {
        return;
    }
    for y in 0..h {
        for x in 0..w {
            if !crate::geometry::rounded_contains_pixel(
                shape,
                radius,
                rect.min.x + x as i32,
                rect.min.y + y as i32,
            ) {
                let i = (y * w + x) * 4;
                rgba[i + 3] = 0;
            }
        }
    }
}

fn extract_subrect(rgba: &[u8], full_w: u32, full_rect: Rectangle, sub: Rectangle) -> Vec<u8> {
    let tw = (sub.dx() as usize) * 4;
    let th = sub.dy() as usize;
    let mut out = Vec::with_capacity(tw * th);
    let sx = (sub.min.x - full_rect.min.x) as usize * 4;
    let stride = full_w as usize * 4;
    for row in 0..th {
        let sy = (sub.min.y - full_rect.min.y) as usize + row;
        let start = sy * stride + sx;
        out.extend_from_slice(&rgba[start..start + tw]);
    }
    out
}

fn px_to_color(p: Px) -> Color {
    Color::rgba(p.r, p.g, p.b, p.a)
}

/// Builds plain screen-clipped scene quads in retained ornament order. Pure and
/// deterministic: no radius, border, hitbox, atlas, or presentation state.
pub fn ornament_scene_quads(
    quads: &[crate::ornament::OrnamentQuad],
    screen: Rectangle,
) -> Vec<Quad> {
    let screen = screen.canonical();
    quads
        .iter()
        .map(|quad| {
            let mut q = Quad::new(quad.rect, to_draw_color(quad.color));
            q.clip = screen;
            q
        })
        .collect()
}

/// Appends ornament quads in retained order as plain screen-clipped quads.
pub(super) fn emit_ornament_quads(
    scene: &mut Scene,
    screen: Rectangle,
    quads: &[crate::ornament::OrnamentQuad],
) -> usize {
    let emitted = ornament_scene_quads(quads, screen);
    let count = emitted.len();
    for quad in emitted {
        scene.push(ScenePrimitive::Quad(quad));
    }
    count
}

fn emit_frame_outline(scene: &mut Scene, rect: Rectangle, thickness: i32, color: Color) {
    let t = thickness.max(1);
    let strips = [
        Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, (rect.min.y + t).min(rect.max.y)),
        Rectangle::from_coords(rect.min.x, (rect.max.y - t).max(rect.min.y), rect.max.x, rect.max.y),
        Rectangle::from_coords(rect.min.x, rect.min.y, (rect.min.x + t).min(rect.max.x), rect.max.y),
        Rectangle::from_coords((rect.max.x - t).max(rect.min.x), rect.min.y, rect.max.x, rect.max.y),
    ];
    for s in strips {
        if !s.is_empty() {
            scene.push(ScenePrimitive::Quad(Quad::new(s, color)));
        }
    }
}

fn emit_bevel_strips(
    scene: &mut Scene,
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
        scene.push(ScenePrimitive::Quad(q));
    }
}

fn make_shadow(window: Rectangle, spec: &ShadowSpec, corner_radius: u32) -> Option<Shadow> {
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
    shadow.corner_radius = effective_radius(window, corner_radius) as f32;
    Some(shadow)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::rc::Rc;

    use r9_gpui::{PresenterError, V3dBo, V3dDevice, V3dDeviceInfo, V3dSubmit};

    use super::*;
    use crate::desktop::{FsAssets, LaunchPlan, PreparedStyle, WindowedDesktop};
    use crate::frame_phases::FramePhase;

    struct MockV3dState {
        next_id: u32,
        next_va: u32,
        bos: HashMap<u32, Vec<u8>>,
        submits: u32,
        flips: u32,
        reset_calls: u32,
        selftest_calls: u32,
        stats_calls: u32,
        fail_submit: bool,
        fail_submit_remaining: u32,
        fail_info: bool,
        fail_selftest: bool,
        fail_alloc: bool,
        stats: V3dStats,
    }

    impl MockV3dState {
        fn new() -> Self {
            Self {
                next_id: 1,
                next_va: 0x0010_0000,
                bos: HashMap::new(),
                submits: 0,
                flips: 0,
                reset_calls: 0,
                selftest_calls: 0,
                stats_calls: 0,
                fail_submit: false,
                fail_submit_remaining: 0,
                fail_info: false,
                fail_selftest: false,
                fail_alloc: false,
                stats: V3dStats::default(),
            }
        }
    }

    struct MockV3d(Rc<RefCell<MockV3dState>>);

    impl V3dDevice for MockV3d {
        fn info(&mut self) -> Result<V3dDeviceInfo, PresenterError> {
            if self.0.borrow().fail_info {
                return Err(PresenterError::Io(std::io::Error::other("mock info failure")));
            }
            Ok(V3dDeviceInfo {
                width: 800,
                height: 600,
                pitch: 800 * 4,
                front_gpu_va: 0x1000_0000,
                back_gpu_va: Some(0x1020_0000),
            })
        }

        fn alloc_bo(&mut self, size: u32, _align: u32) -> Result<V3dBo, PresenterError> {
            let mut s = self.0.borrow_mut();
            if s.fail_alloc {
                return Err(PresenterError::Io(std::io::Error::other("mock alloc failure")));
            }
            let id = s.next_id;
            s.next_id += 1;
            let len = size.div_ceil(4096) * 4096;
            let va = s.next_va;
            s.next_va += len;
            s.bos.insert(id, vec![0u8; len as usize]);
            Ok(V3dBo { id, gpu_va: va, size: len })
        }

        fn free_bo(&mut self, bo: &V3dBo) -> Result<(), PresenterError> {
            self.0.borrow_mut().bos.remove(&bo.id);
            Ok(())
        }

        fn write_bo(&mut self, bo: &V3dBo, offset: u32, data: &[u8]) -> Result<(), PresenterError> {
            let mut s = self.0.borrow_mut();
            let buf = s.bos.get_mut(&bo.id).unwrap();
            buf[offset as usize..offset as usize + data.len()].copy_from_slice(data);
            Ok(())
        }

        fn read_bo(&mut self, bo: &V3dBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError> {
            let s = self.0.borrow();
            let buf = s.bos.get(&bo.id).unwrap();
            out.copy_from_slice(&buf[offset as usize..offset as usize + out.len()]);
            Ok(())
        }

        fn submit(&mut self, _submit: &V3dSubmit) -> Result<u64, PresenterError> {
            let mut s = self.0.borrow_mut();
            s.submits += 1;
            if s.fail_submit {
                return Err(PresenterError::Io(std::io::Error::other("mock submit failure")));
            }
            if s.fail_submit_remaining > 0 {
                s.fail_submit_remaining -= 1;
                return Err(PresenterError::Io(std::io::Error::other("mock submit failure")));
            }
            Ok(u64::from(s.submits))
        }

        fn wait_fence(&mut self, _fence: u64) -> Result<(), PresenterError> {
            Ok(())
        }

        fn flip(&mut self, _back: bool) -> Result<(), PresenterError> {
            self.0.borrow_mut().flips += 1;
            Ok(())
        }

        fn reset(&mut self) -> Result<(), PresenterError> {
            self.0.borrow_mut().reset_calls += 1;
            Ok(())
        }

        fn stats(&mut self) -> Result<V3dStats, PresenterError> {
            let mut s = self.0.borrow_mut();
            s.stats_calls += 1;
            Ok(s.stats)
        }

        fn selftest(&mut self) -> Result<(), PresenterError> {
            let mut s = self.0.borrow_mut();
            s.selftest_calls += 1;
            if s.fail_selftest {
                return Err(PresenterError::Io(std::io::Error::other("mock selftest failure")));
            }
            Ok(())
        }
    }

    struct MockGui {
        windows: HashMap<WinId, (Rectangle, Vec<u8>)>,
        requests: RefCell<Vec<(WinId, Rectangle)>>,
    }

    impl MockGui {
        fn new() -> Self {
            Self { windows: HashMap::new(), requests: RefCell::new(Vec::new()) }
        }

        fn set_window(&mut self, win: WinId, rect: Rectangle, rgba: Vec<u8>) {
            assert_eq!(rgba.len(), (rect.dx() * rect.dy() * 4) as usize);
            self.windows.insert(win, (rect, rgba));
        }

        fn take_requests(&self) -> Vec<(WinId, Rectangle)> {
            std::mem::take(&mut *self.requests.borrow_mut())
        }
    }

    impl GuiPixels for MockGui {
        fn has(&self, win: WinId) -> bool {
            self.windows.contains_key(&win)
        }

        fn read_rgba(&self, win: WinId, rect: Rectangle) -> Option<Vec<u8>> {
            let (full_rect, pixels) = self.windows.get(&win)?;
            let r = rect.intersect(*full_rect)?;
            if r.is_empty() {
                return None;
            }
            self.requests.borrow_mut().push((win, r));
            let full_w = full_rect.dx() as u32;
            let sub_w = r.dx() as usize;
            let sub_h = r.dy() as usize;
            let sx = (r.min.x - full_rect.min.x) as usize * 4;
            let stride = full_w as usize * 4;
            let mut out = Vec::with_capacity(sub_w * sub_h * 4);
            for row in 0..sub_h {
                let sy = (r.min.y - full_rect.min.y) as usize + row;
                let start = sy * stride + sx;
                out.extend_from_slice(&pixels[start..start + sub_w * 4]);
            }
            Some(out)
        }
    }

    fn test_env() -> (SceneRenderer<FsAssets>, WindowedDesktop, MockGui) {
        let screen = Rectangle::from_coords(0, 0, 800, 600);
        let resolved = r9_desktop_config::ResolvedDesktop::default();
        let PreparedStyle { style, font, .. } = super::super::prepare_style_with(
            &resolved,
            &r9_draw::fontfile::StdFontSource,
            &FsAssets,
            Some((800, 600)),
        );
        let (mut desk, win) = WindowedDesktop::for_launch(screen, style, &LaunchPlan::default());
        if let Some(id) = win {
            desk.apply_shell_output(id, "hello v3d\n");
        }
        let renderer = SceneRenderer::new(FsAssets, font, &desk.style.theme);
        (renderer, desk, MockGui::new())
    }

    fn config(max_attempts: u32, backoff_ms: &[u64], selftest: bool) -> V3dRecoveryConfig {
        V3dRecoveryConfig {
            max_attempts,
            backoff_ms: backoff_ms.to_vec(),
            selftest,
        }
    }

    #[test]
    fn v3d_desktop_runs_layout_prepaint_paint_in_order_and_idle_runs_none() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, desk, gui) = test_env();
        let first = v3d
            .present(&mut renderer, &desk, &gui, Point::new(40, 40))
            .unwrap()
            .expect("scheduled first frame");
        assert!(first.primitives > 0);
        let d0 = v3d.diagnostics();
        assert_eq!((d0.layout_phases, d0.prepaint_phases, d0.paint_phases), (1, 1, 1));
        assert_eq!(
            v3d.phase_counts(),
            PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 }
        );
        assert_eq!(
            v3d.phase_log(),
            &[
                PhaseEntry { sequence: 1, phase: FramePhase::Layout },
                PhaseEntry { sequence: 1, phase: FramePhase::Prepaint },
                PhaseEntry { sequence: 1, phase: FramePhase::Paint },
            ]
        );
        assert_eq!(d0.phase_log, v3d.phase_log());

        // Idle: no phases, no presenter render, no submit.
        let idle = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert!(idle.is_none());
        assert_eq!(state.borrow().submits, 1);
        let d1 = v3d.diagnostics();
        assert_eq!((d1.layout_phases, d1.prepaint_phases, d1.paint_phases), (1, 1, 1));
        assert_eq!(d1.phase_log, d0.phase_log);
        assert_eq!(d1.presenter.frames_rendered, 1);

        // Pointer-only move: still emits the complete scene and runs all three
        // phases, including Paint with a full presenter render/flip.
        let moved = v3d.present(&mut renderer, &desk, &gui, Point::new(320, 210)).unwrap();
        assert!(moved.is_some());
        assert_eq!(state.borrow().submits, 2);
        let d2 = v3d.diagnostics();
        assert_eq!((d2.layout_phases, d2.prepaint_phases, d2.paint_phases), (2, 2, 2));
        assert_eq!(d2.pointer_only_frames, 1);
        assert_eq!(d2.presenter.frames_rendered, 2);
        assert_eq!(
            &d2.phase_log[3..],
            &[
                PhaseEntry { sequence: 2, phase: FramePhase::Layout },
                PhaseEntry { sequence: 2, phase: FramePhase::Prepaint },
                PhaseEntry { sequence: 2, phase: FramePhase::Paint },
            ]
        );
    }

    #[test]
    fn v3d_desktop_layout_and_prepaint_expose_geometry_holes_and_hitboxes() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state)), 800, 600).unwrap();
        let (mut renderer, mut desk, mut gui) = test_env();
        let gui_id = desk.alloc_term_window(Some(Rectangle::from_coords(100, 90, 420, 300)));
        desk.terms.get_mut(&gui_id).unwrap().gui_active = true;
        let publish = desk.geometry(gui_id).and_then(|g| g.publish()).unwrap();
        gui.set_window(gui_id, publish, gui_pixels(publish, 3));
        desk.handle_mouse(r9_draw::input::MouseEvent {
            xy: Point::new(700, 520),
            buttons: r9_draw::input::BUTTON_3,
            msec: 1,
            resized: false,
        });

        let layout = v3d
            .layout(&mut renderer, &desk, &gui, Point::new(40, 40))
            .expect("scheduled layout");
        assert_eq!(layout.screen, desk.wm.screen());
        assert!(!layout.windows.is_empty());
        let window = layout.windows.iter().find(|w| w.id == gui_id).expect("gui window layout");
        let geom = desk.geometry(gui_id).unwrap();
        assert_eq!(window.outer, geom.outer());
        assert_eq!(window.inner, geom.inner());
        assert_eq!(window.publish, Some(publish));
        assert_eq!(window.outer_clip, geom.outer().intersect(layout.screen).unwrap());
        assert_eq!(window.inner_clip, geom.inner().intersect(layout.screen).unwrap());
        assert!(window.live_gui);
        assert_eq!(layout.gui_holes.len(), 1);
        let hole = &layout.gui_holes[0];
        assert_eq!(hole.id, gui_id);
        assert_eq!(hole.publish, publish);
        assert_eq!(hole.shape, geom.inner());
        assert_eq!(hole.radius, geom.inner_radius());
        assert_eq!(hole.opacity, desk.style.opacity(window.focused));
        assert!(layout.menu.is_some(), "menu geometry retained by Layout");
        assert!(layout.hitboxes.iter().any(|h| h.id == gui_id));
        assert!(layout.hitboxes.iter().any(|h| h.id == MENU_HITBOX_ID));
        assert!(layout.pointer.moved);

        let prepaint = v3d.prepaint(&mut renderer, &desk, &gui, &layout);
        assert_eq!(prepaint.scene.bounds, layout.screen);
        assert!(!prepaint.scene.is_empty());
        assert!(!prepaint.pointer_only);
        assert!(prepaint.hitboxes.iter().any(|h| h.id == gui_id));
        assert!(prepaint.hitboxes.iter().any(|h| h.id == MENU_HITBOX_ID));
        assert!(prepaint.hitboxes.iter().all(|h| layout.screen.contains_rect(h.effective_clip)));

        let presented = v3d.paint(layout, prepaint).expect("paint");
        assert!(presented.primitives > 0);
        assert!(v3d.size() == (800, 600));
    }

    #[test]
    fn v3d_desktop_renders_terminal_and_gui_and_skips_idle_frames() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, desk, gui) = test_env();

        let first = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert!(first.is_some());
        assert!(first.unwrap().draw_calls > 0);
        assert_eq!(state.borrow().submits, 1);
        let first_stats = v3d.diagnostics();
        assert_eq!(first_stats.mono_resets, 1);
        assert_eq!(first_stats.presenter.frames_rendered, 1);
        assert_eq!(first_stats.presenter.atlas_mono_clears, 1);
        assert!(first_stats.presenter.atlas_uploads > 0);

        // Idle frame: nothing changed, cursor unchanged -> zero GPU submits.
        let idle = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert!(idle.is_none());
        assert_eq!(state.borrow().submits, 1);

        // Cursor move triggers a second hardware frame and page flip.
        let moved = v3d.present(&mut renderer, &desk, &gui, Point::new(60, 50)).unwrap();
        assert!(moved.is_some());
        assert_eq!(state.borrow().submits, 2);
        assert_eq!(state.borrow().flips, 1);

        v3d.reset_polychrome();
        let stats = v3d.diagnostics();
        assert_eq!(stats.poly_resets, 1);
        assert_eq!(stats.presenter.atlas_poly_clears, 1);
        assert_eq!(stats.presenter.atlas_clears, 2);
        assert_eq!(stats.presenter.frames_rendered, 2);
    }

    #[test]
    fn v3d_recovery_falls_back_then_recovers_from_transient_render_error() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        state.borrow_mut().fail_submit_remaining = 1;
        let mut recovery = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            800,
            600,
            config(3, &[100, 200, 400], false),
            0,
        );
        assert_eq!(recovery.state(), &V3dState::Hardware);
        assert_eq!(state.borrow().selftest_calls, 0);
        let (mut renderer, desk, gui) = test_env();

        let outcome = recovery
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1);
        assert_eq!(state.borrow().submits, 1, "failed hardware submit attempted");
        recovery.note_software_frame(0);
        match recovery.state() {
            V3dState::TemporarySoftware { reason, attempts, next_retry_at } => {
                assert!(reason.contains("render failed"), "{reason}");
                assert!(reason.contains("mock submit failure"), "{reason}");
                assert_eq!(*attempts, 0);
                assert_eq!(*next_retry_at, 100);
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert!(recovery.state_log_line().contains("state=temporary_software"));
        assert!(recovery.state_log_line().contains("reason="));
        let diagnostics = recovery.diagnostics();
        assert!(diagnostics.reason.contains("render failed"));
        assert_eq!(diagnostics.hardware_frames, 0);
        assert_eq!(diagnostics.software_frames, 1);
        assert_eq!(diagnostics.temporary_software_frames, 1);
        assert_eq!(diagnostics.first_hardware_frame_at_ms, None);
        assert_eq!(diagnostics.resets, 1);
        assert_eq!(recovery.next_deadline(), Some(100));

        // Before the retry deadline no reconstruction is attempted.
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 99)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1);
        assert_eq!(recovery.diagnostics().retries, 0);

        // At the deadline the presenter is rebuilt from the same device and
        // the first genuine hardware frame is recorded at t=100.
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 100)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        assert_eq!(recovery.state(), &V3dState::Hardware);
        let diagnostics = recovery.diagnostics();
        assert_eq!(diagnostics.hardware_frames, 1);
        assert_eq!(diagnostics.retries, 1);
        assert_eq!(diagnostics.recoveries, 1);
        assert_eq!(diagnostics.first_hardware_frame_at_ms, Some(100));
        assert_eq!(diagnostics.presenter.frames_rendered, 1);
        assert_eq!(state.borrow().reset_calls, 1);
        assert_eq!(state.borrow().selftest_calls, 0);
        assert_eq!(recovery.next_deadline(), None);
    }

    #[test]
    fn v3d_recovery_persistent_failure_is_bounded() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        state.borrow_mut().fail_submit = true;
        let mut recovery = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            800,
            600,
            config(3, &[100, 200, 400], false),
            0,
        );
        let (mut renderer, desk, gui) = test_env();

        let outcome = recovery
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        recovery.note_software_frame(0);
        assert_eq!(state.borrow().reset_calls, 1);
        assert_eq!(recovery.next_deadline(), Some(100));

        let mut deadlines = Vec::new();
        for _ in 0..3 {
            let due = recovery.next_deadline().expect("retry deadline");
            deadlines.push(due);
            let outcome = recovery
                .present(&mut renderer, &desk, &gui, Point::new(40, 40), due)
                .expect("present");
            assert_eq!(outcome, V3dPresentOutcome::Software);
            recovery.note_software_frame(due);
        }
        assert_eq!(deadlines, vec![100, 300, 700]);
        match recovery.state() {
            V3dState::PersistentSoftware { reason, attempts } => {
                assert!(reason.contains("render failed"), "{reason}");
                assert!(reason.contains("mock submit failure"), "{reason}");
                assert_eq!(*attempts, 3);
            }
            other => panic!("unexpected state {other:?}"),
        }
        let resets = state.borrow().reset_calls;
        assert_eq!(resets, 4, "initial failure plus one reset per retry failure");
        assert_eq!(state.borrow().submits, 4);
        let diagnostics = recovery.diagnostics();
        assert_eq!(diagnostics.retries, 3);
        assert_eq!(diagnostics.recoveries, 0);
        assert_eq!(diagnostics.hardware_frames, 0);
        assert_eq!(diagnostics.software_frames, 4);
        assert_eq!(diagnostics.temporary_software_frames, 3);
        assert_eq!(diagnostics.persistent_software_frames, 1);
        assert_eq!(diagnostics.first_hardware_frame_at_ms, None);
        assert!(recovery.state_log_line().contains("state=persistent_software"));
        assert!(recovery.state_log_line().contains("reason="));
        assert_eq!(recovery.next_deadline(), None);
        assert!(state.borrow().bos.is_empty(), "failed presenters free their BOs");

        // Persistent fallback never retries or resets in a tight loop.
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 100_000)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, resets);
        assert_eq!(state.borrow().submits, 4);
        assert_eq!(recovery.diagnostics().retries, 3);
        assert!(matches!(recovery.state(), V3dState::PersistentSoftware { .. }));
    }

    #[test]
    fn v3d_recovery_recovers_from_resize_failure_at_new_size() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut recovery = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            800,
            600,
            config(3, &[100, 200, 400], false),
            0,
        );
        let (mut renderer, desk, gui) = test_env();
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        assert_eq!(recovery.diagnostics().first_hardware_frame_at_ms, Some(0));

        state.borrow_mut().fail_info = true;
        recovery.resize(400, 300, 10);
        assert_eq!(state.borrow().reset_calls, 1);
        match recovery.state() {
            V3dState::TemporarySoftware { reason, attempts, next_retry_at } => {
                assert!(reason.contains("resize failed"), "{reason}");
                assert!(reason.contains("mock info failure"), "{reason}");
                assert_eq!(*attempts, 0);
                assert_eq!(*next_retry_at, 110);
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert_eq!(recovery.next_deadline(), Some(110));

        state.borrow_mut().fail_info = false;
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 110)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        let diagnostics = recovery.diagnostics();
        assert_eq!(diagnostics.hardware_frames, 2);
        assert_eq!(diagnostics.retries, 1);
        assert_eq!(diagnostics.recoveries, 1);
        assert_eq!(diagnostics.first_hardware_frame_at_ms, Some(0));
        assert_eq!(state.borrow().reset_calls, 1);
        let desktop = recovery.desktop.as_ref().expect("recovered desktop");
        assert_eq!(desktop.size(), (400, 300));
    }

    #[test]
    fn v3d_recovery_initial_unavailable_is_permanent() {
        let recovery = V3dRecovery::open_with(
            800,
            600,
            config(3, &[100, 200, 400], false),
            0,
            || Err(PresenterError::NoGpu),
        );
        match recovery.state() {
            V3dState::Unavailable { reason } => assert!(reason.contains("NoGpu"), "{reason}"),
            other => panic!("unexpected state {other:?}"),
        }
        assert_eq!(recovery.next_deadline(), None);
        assert!(recovery.state_log_line().contains("state=unavailable"));
        assert!(recovery.state_log_line().contains("reason="));
        assert_eq!(recovery.diagnostics().hardware_frames, 0);
        assert_eq!(recovery.diagnostics().software_frames, 0);

        let mut recovery = recovery;
        let (mut renderer, desk, gui) = test_env();
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("software present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        recovery.note_software_frame(0);
        let diagnostics = recovery.diagnostics();
        assert_eq!(diagnostics.software_frames, 1);
        assert_eq!(diagnostics.unavailable_software_frames, 1);
        assert_eq!(diagnostics.first_hardware_frame_at_ms, None);
    }

    #[test]
    fn v3d_recovery_config_parses_env_overrides() {
        let defaults = V3dRecoveryConfig::from_values(None, None, None);
        assert_eq!(defaults.max_attempts, 3);
        assert_eq!(defaults.backoff_ms, vec![500, 1000, 2000]);
        assert!(!defaults.selftest);

        let tuned = V3dRecoveryConfig::from_values(Some(" 2 "), Some("10, 20"), Some("1"));
        assert_eq!(tuned.max_attempts, 2);
        assert_eq!(tuned.backoff_ms, vec![10, 20]);
        assert!(tuned.selftest);
        assert_eq!(tuned.delay_ms(0), 10);
        assert_eq!(tuned.delay_ms(1), 20);
        assert_eq!(tuned.delay_ms(9), 20);
    }

    #[test]
    fn v3d_recovery_initial_init_failure_is_unavailable() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        state.borrow_mut().fail_alloc = true;
        let recovery = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            800,
            600,
            config(3, &[100, 200, 400], false),
            0,
        );
        match recovery.state() {
            V3dState::Unavailable { reason } => {
                assert!(reason.contains("init failed"), "{reason}");
                assert!(reason.contains("mock alloc failure"), "{reason}");
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert!(state.borrow().bos.is_empty());
        assert_eq!(recovery.next_deadline(), None);
    }

    #[test]
    fn v3d_recovery_selftest_is_env_gated_and_blocks_failed_backend() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let ready = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            800,
            600,
            config(3, &[100, 200, 400], false),
            0,
        );
        assert_eq!(ready.state(), &V3dState::Hardware);
        assert_eq!(state.borrow().selftest_calls, 0, "no boot latency by default");

        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let checked = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            800,
            600,
            config(3, &[100, 200, 400], true),
            0,
        );
        assert_eq!(checked.state(), &V3dState::Hardware);
        assert_eq!(state.borrow().selftest_calls, 1);

        let state = Rc::new(RefCell::new(MockV3dState::new()));
        state.borrow_mut().fail_selftest = true;
        let failed = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            800,
            600,
            config(3, &[100, 200, 400], true),
            0,
        );
        match failed.state() {
            V3dState::Unavailable { reason } => {
                assert!(reason.contains("selftest failed"), "{reason}");
                assert!(reason.contains("mock selftest failure"), "{reason}");
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert_eq!(state.borrow().selftest_calls, 1);
        assert!(state.borrow().bos.is_empty());
    }

    fn test_uif_offset_rgba(x: u32, y: u32) -> u32 {
        let mb_x = x / 8;
        let mb_y = y / 8;
        let px = x % 8;
        let py = y % 8;
        let mb_h_count = 1024 / 8;
        let mb_id = (mb_x / 4) * ((mb_h_count - 1) * 4) + mb_x + mb_y * 4;
        let mb_base = mb_id * 256;
        let top = py < 4;
        let left = px < 4;
        let tile_off = if top { 0 } else { 128 } + if left { 0 } else { 64 };
        let ux = px & 3;
        let uy = py & 3;
        mb_base + tile_off + ux * 4 + uy * 4 * 4
    }

    fn gui_pixels(rect: Rectangle, seed: u8) -> Vec<u8> {
        let n = (rect.dx() * rect.dy()) as usize;
        let mut out = vec![0u8; n * 4];
        for (i, px) in out.chunks_exact_mut(4).enumerate() {
            px[0] = (i as u8).wrapping_mul(7).wrapping_add(seed);
            px[1] = (i as u8).wrapping_mul(13).wrapping_add(seed);
            px[2] = (i as u8).wrapping_mul(29).wrapping_add(seed);
            px[3] = 0xff;
        }
        out
    }

    #[test]
    fn v3d_desktop_reads_and_uploads_only_damaged_gui_subrects() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, mut desk, mut gui) = test_env();
        let id = desk.alloc_term_window(Some(Rectangle::from_coords(100, 90, 420, 300)));
        desk.terms.get_mut(&id).unwrap().gui_active = true;
        let publish = desk.geometry(id).and_then(|g| g.publish()).unwrap();
        assert!(publish.dx() > 256, "window spans multiple GUI tiles: {publish:?}");
        let mut pixels = gui_pixels(publish, 11);
        gui.set_window(id, publish, pixels.clone());

        let first = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert!(first.is_some());
        assert_eq!(gui.take_requests(), vec![(id, publish)]);
        let d0 = v3d.diagnostics();
        assert_eq!(d0.gui_full_reads, 1);
        assert_eq!(d0.gui_partial_reads, 0);
        assert_eq!(d0.gui_read_pixels, (publish.dx() * publish.dy()) as u64);
        let uploads_after_first = d0.presenter.atlas_uploads;

        // Damage a small rect crossing the 256px GUI tile boundary.
        let damage = Rectangle::from_coords(
            publish.min.x + 250,
            publish.min.y + 5,
            publish.min.x + 270,
            publish.min.y + 13,
        )
        .intersect(publish)
        .unwrap();
        for y in damage.min.y..damage.max.y {
            for x in damage.min.x..damage.max.x {
                let idx = (((y - publish.min.y) * publish.dx() + (x - publish.min.x)) * 4) as usize;
                pixels[idx] = 0xAA;
                pixels[idx + 1] = 0xBB;
                pixels[idx + 2] = 0xCC;
                pixels[idx + 3] = 0xDD;
            }
        }
        gui.set_window(id, publish, pixels.clone());
        v3d.invalidate(damage);
        let second = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert!(second.is_some());
        let requests = gui.take_requests();
        assert_eq!(requests.len(), 2, "one read per affected tile: {requests:?}");
        assert!(requests.iter().all(|(win, _)| *win == id));
        for (_, rect) in &requests {
            assert_eq!(rect.intersect(damage), Some(*rect), "request {rect:?} outside damage {damage:?}");
            assert_ne!(*rect, publish, "partial damage must not read the whole window");
        }
        let covered: i64 = requests
            .iter()
            .map(|(_, r)| i64::from(r.dx()) * i64::from(r.dy()))
            .sum();
        assert_eq!(covered, i64::from(damage.dx()) * i64::from(damage.dy()));
        let d1 = v3d.diagnostics();
        assert_eq!(d1.gui_full_reads, 1, "no full window read on partial damage");
        assert_eq!(d1.gui_partial_reads, 2);
        assert_eq!(
            d1.gui_read_pixels,
            d0.gui_read_pixels + u64::from(damage.dx() as u32 * damage.dy() as u32)
        );
        assert_eq!(d1.presenter.atlas_uploads, uploads_after_first + 2);

        // The damaged pixels reached the GPU atlas BO via sub-tile uploads.
        let st = state.borrow();
        let (_, poly_mem) = st
            .bos
            .iter()
            .find(|(_, mem)| mem.len() == 4 * 1024 * 1024)
            .expect("poly atlas BO");
        let col = (damage.min.x - publish.min.x) / GUI_TILE_MAX as i32;
        let row = (damage.min.y - publish.min.y) / GUI_TILE_MAX as i32;
        let tiles_x = (publish.dx() + GUI_TILE_MAX as i32 - 1) / GUI_TILE_MAX as i32;
        let tile_index = (row * tiles_x + col) as u16;
        let tile_w = (publish.dx() - col * GUI_TILE_MAX as i32).min(GUI_TILE_MAX as i32) as u32;
        let tile_h = (publish.dy() - row * GUI_TILE_MAX as i32).min(GUI_TILE_MAX as i32) as u32;
        let key = GlyphKey::new(
            GUI_FONT_BASE.wrapping_add(id),
            (tile_w << 16) | (tile_h & 0xFFFF),
            tile_index,
            AtlasKind::Polychrome,
        );
        let tile = v3d.presenter.atlas_mut().tile(&key).expect("tile");
        let tx0 = publish.min.x + col * GUI_TILE_MAX as i32;
        let ty0 = publish.min.y + row * GUI_TILE_MAX as i32;
        let local = |px: i32, py: i32| -> (u32, u32) {
            (tile.rect.x + (px - tx0) as u32, tile.rect.y + (py - ty0) as u32)
        };
        let (ax, ay) = local(damage.min.x, damage.min.y);
        let off = test_uif_offset_rgba(ax, ay) as usize;
        assert_eq!(&poly_mem[off..off + 4], &[0xAA, 0xBB, 0xCC, 0xDD]);
        let (ux, uy) = local(damage.min.x - 10, damage.min.y + 2);
        let off2 = test_uif_offset_rgba(ux, uy) as usize;
        let src = (((damage.min.y + 2 - publish.min.y) * publish.dx()
            + (damage.min.x - 10 - publish.min.x))
            * 4) as usize;
        assert_eq!(&poly_mem[off2..off2 + 4], &pixels[src..src + 4]);
        drop(st);

        // Full redraw still reads and uploads the whole publish rect.
        let full_pixels = gui_pixels(publish, 77);
        gui.set_window(id, publish, full_pixels.clone());
        v3d.invalidate_all();
        v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert_eq!(gui.take_requests(), vec![(id, publish)]);
        let d2 = v3d.diagnostics();
        assert_eq!(d2.gui_full_reads, 2);
        assert_eq!(d2.gui_partial_reads, 2);
        let st = state.borrow();
        let (_, poly_mem) = st
            .bos
            .iter()
            .find(|(_, mem)| mem.len() == 4 * 1024 * 1024)
            .expect("poly atlas BO");
        let off = test_uif_offset_rgba(ax, ay) as usize;
        let dmg_src = (((damage.min.y - publish.min.y) * publish.dx()
            + (damage.min.x - publish.min.x))
            * 4) as usize;
        assert_eq!(&poly_mem[off..off + 4], &full_pixels[dmg_src..dmg_src + 4]);
    }


    fn verify_gui_pixel(
        state: &Rc<RefCell<MockV3dState>>,
        v3d: &mut V3dDesktop,
        win: WinId,
        publish: Rectangle,
        pixels: &[u8],
        px: i32,
        py: i32,
    ) {
        let col = (px - publish.min.x) / GUI_TILE_MAX as i32;
        let row = (py - publish.min.y) / GUI_TILE_MAX as i32;
        let tiles_x = (publish.dx() + GUI_TILE_MAX as i32 - 1) / GUI_TILE_MAX as i32;
        let tile_index = (row * tiles_x + col) as u16;
        let tile_w = (publish.dx() - col * GUI_TILE_MAX as i32).min(GUI_TILE_MAX as i32) as u32;
        let tile_h = (publish.dy() - row * GUI_TILE_MAX as i32).min(GUI_TILE_MAX as i32) as u32;
        let key = GlyphKey::new(
            GUI_FONT_BASE.wrapping_add(win),
            (tile_w << 16) | (tile_h & 0xFFFF),
            tile_index,
            AtlasKind::Polychrome,
        );
        let tile = v3d.presenter.atlas_mut().tile(&key).expect("tile present");
        let tx0 = publish.min.x + col * GUI_TILE_MAX as i32;
        let ty0 = publish.min.y + row * GUI_TILE_MAX as i32;
        let ax = tile.rect.x + (px - tx0) as u32;
        let ay = tile.rect.y + (py - ty0) as u32;
        let off = test_uif_offset_rgba(ax, ay) as usize;
        let src = (((py - publish.min.y) * publish.dx() + (px - publish.min.x)) * 4) as usize;
        let st = state.borrow();
        let (_, poly_mem) = st
            .bos
            .iter()
            .find(|(_, mem)| mem.len() == 4 * 1024 * 1024)
            .expect("poly atlas BO");
        assert_eq!(&poly_mem[off..off + 4], &pixels[src..src + 4]);
    }

    #[test]
    fn v3d_gui_large_window_tiles_correctly_without_resets() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, mut desk, mut gui) = test_env();
        let id = desk.alloc_term_window(Some(Rectangle::from_coords(10, 10, 790, 590)));
        desk.terms.get_mut(&id).unwrap().gui_active = true;
        let publish = desk.geometry(id).and_then(|g| g.publish()).unwrap();
        assert!(publish.dx() > 600 && publish.dy() > 500, "{publish:?}");
        let pixels = gui_pixels(publish, 23);
        gui.set_window(id, publish, pixels.clone());
        v3d.invalidate_all();
        let first = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        assert!(first.is_some());
        let expected_tiles = ((publish.dx() + GUI_TILE_MAX as i32 - 1) / GUI_TILE_MAX as i32)
            * ((publish.dy() + GUI_TILE_MAX as i32 - 1) / GUI_TILE_MAX as i32);
        let inserts_after_first = v3d.diagnostics().presenter.atlas_inserts;
        assert!(
            inserts_after_first >= expected_tiles as u64 + 1,
            "large GUI tiles ({expected_tiles}) plus cursor tile/initial glyphs inserted"
        );
        for _ in 1..20 {
            v3d.invalidate_all();
            let frame = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
            assert!(frame.is_some());
        }
        let d = v3d.diagnostics();
        assert_eq!(d.poly_resets, 0);
        assert_eq!(d.presenter.atlas_poly_clears, 0);
        assert_eq!(d.presenter.atlas_clears, 1, "only the initial mono font-metric clear");
        assert_eq!(d.presenter.atlas_mono_clears, 1);
        assert_eq!(d.presenter.atlas_exhaustions, 0);
        assert_eq!(
            d.presenter.atlas_inserts, inserts_after_first,
            "in-place full redraws reuse existing tiles"
        );
        assert_eq!(d.gui_full_reads, 20, "in-place full redraws reuse existing tiles");
        verify_gui_pixel(&state, &mut v3d, id, publish, &pixels, publish.min.x + 3, publish.min.y + 4);
        verify_gui_pixel(
            &state,
            &mut v3d,
            id,
            publish,
            &pixels,
            publish.max.x - 3,
            publish.max.y - 4,
        );
    }

    #[test]
    fn v3d_gui_lru_evicts_closed_windows_without_reset_storm() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, mut desk, mut gui) = test_env();
        let mut last = None;
        for round in 0..5u8 {
            let id = desk.alloc_term_window(Some(Rectangle::from_coords(40, 30, 680, 530)));
            desk.terms.get_mut(&id).unwrap().gui_active = true;
            let publish = desk.geometry(id).and_then(|g| g.publish()).unwrap();
            let pixels = gui_pixels(publish, 31 + round * 9);
            gui.set_window(id, publish, pixels.clone());
            v3d.invalidate_all();
            let frame = v3d.present(&mut renderer, &desk, &gui, Point::new(20, 20)).unwrap();
            assert!(frame.is_some());
            last = Some((id, publish, pixels));
            if let Some((old, _, _)) = last
                && old == id
                && round < 4
            {
                // Close this window before opening the next to exercise LRU
                // reclamation of stale tiles.
                assert!(desk.remove_window(id));
                let _ = v3d.present(&mut renderer, &desk, &gui, Point::new(20, 20)).unwrap();
            }
        }
        let (id, publish, pixels) = last.unwrap();
        let d = v3d.diagnostics();
        assert_eq!(d.poly_resets, 0, "LRU eviction must prevent reset storms");
        assert_eq!(d.presenter.atlas_poly_clears, 0);
        assert_eq!(d.presenter.atlas_exhaustions, 0);
        assert!(d.presenter.atlas_evictions > 0, "closed window tiles were reclaimed by LRU");
        verify_gui_pixel(&state, &mut v3d, id, publish, &pixels, publish.min.x + 2, publish.min.y + 2);
        verify_gui_pixel(&state, &mut v3d, id, publish, &pixels, publish.max.x - 2, publish.max.y - 2);
    }

    #[test]
    fn v3d_gui_oversized_window_falls_back_without_reset_loop() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, mut desk, mut gui) = test_env();
        let id = desk.alloc_term_window(Some(Rectangle::from_coords(0, 0, 200, 200)));
        desk.terms.get_mut(&id).unwrap().gui_active = true;
        let huge = Rectangle::from_coords(0, 0, 1150, 1150);
        desk.wm.window_mut(id).unwrap().rect = huge;
        let publish = desk.geometry(id).and_then(|g| g.publish()).unwrap();
        assert!(publish.dx() > 1024 && publish.dy() > 1024, "{publish:?}");
        let pixels = gui_pixels(publish, 5);
        gui.set_window(id, publish, pixels);
        for _ in 0..12 {
            v3d.invalidate_all();
            let frame = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
            assert!(frame.is_some());
        }
        let d = v3d.diagnostics();
        assert_eq!(d.poly_resets, 0);
        assert_eq_clears(&d);
        assert_eq!(d.gui_oversized_fallbacks, 1);
        assert_eq!(d.gui_full_reads, 0, "oversized window is rejected before readback");
        assert!(gui.take_requests().is_empty());
    }

    fn assert_eq_clears(d: &V3dDesktopDiagnostics) {
        assert_eq!(d.presenter.atlas_poly_clears, 0);
        assert_eq!(d.presenter.atlas_clears, 1, "only the initial mono font-metric clear");
    }


    #[test]
    fn v3d_pointer_only_moves_reuse_cached_base_scene() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, desk, gui) = test_env();
        let first = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap().unwrap();
        let d0 = v3d.diagnostics();
        assert_eq!(d0.scene_rebuilds, 1);
        assert_eq!(d0.pointer_only_frames, 0);
        let emits0 = d0.terminal_emits;
        assert!(emits0 >= 1);
        let inserts0 = d0.presenter.atlas_inserts;
        let base_after_first = v3d.base_scene.clone().expect("base scene cached");

        // Pointer-only move: no scene rebuild, no terminal glyph re-emission.
        let moved = v3d.present(&mut renderer, &desk, &gui, Point::new(320, 210)).unwrap().unwrap();
        assert_eq!(moved.primitives, first.primitives);
        assert_eq!(moved.draw_calls, first.draw_calls);
        assert_eq!(state.borrow().submits, 2);
        let d1 = v3d.diagnostics();
        assert_eq!(d1.scene_rebuilds, 1, "pointer-only move reused cached base scene");
        assert_eq!(d1.pointer_only_frames, 1);
        assert_eq!(d1.terminal_emits, emits0, "terminal emission skipped");
        assert_eq!(d1.presenter.atlas_inserts, inserts0);
        assert_eq!(v3d.base_scene.as_ref(), Some(&base_after_first));

        // Small damage forces one rebuild, then subsequent pointer moves reuse it.
        let dirty = Rectangle::from_coords(30, 30, 60, 60);
        v3d.invalidate(dirty);
        let rebuilt = v3d.present(&mut renderer, &desk, &gui, Point::new(321, 211)).unwrap().unwrap();
        assert_eq!(rebuilt.primitives, first.primitives);
        let d2 = v3d.diagnostics();
        assert_eq!(d2.scene_rebuilds, 2);
        assert_eq!(d2.pointer_only_frames, 1);
        assert_eq!(d2.terminal_emits, emits0 + 1);
        let moves = 8;
        for i in 0..moves {
            let frame = v3d
                .present(&mut renderer, &desk, &gui, Point::new(330 + i, 220 + i))
                .unwrap();
            assert!(frame.is_some());
        }
        let d3 = v3d.diagnostics();
        assert_eq!(d3.scene_rebuilds, 2, "invalidation was consumed once");
        assert_eq!(d3.pointer_only_frames, 1 + moves as u64);
        assert_eq!(d3.terminal_emits, emits0 + 1);
    }

    #[test]
    #[ignore]
    fn bench_v3d_pointer_only_scene_cache() {
        use std::time::Instant;
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, mut desk, gui) = test_env();
        let text: String = (0..80).map(|i| format!("line {i:02}: the quick brown fox jumps over the lazy dog\n")).collect();
        let id = desk.wm.visible_windows().first().copied().unwrap();
        desk.apply_shell_output(id, &text);
        let _ = v3d.present(&mut renderer, &desk, &gui, Point::new(40, 40)).unwrap();
        let moves = 200i32;
        let start = Instant::now();
        for i in 0..moves {
            let at = Point::new(100 + i % 400, 100 + (i / 20) % 300);
            let frame = v3d.present(&mut renderer, &desk, &gui, at).unwrap();
            assert!(frame.is_some());
        }
        let cached = start.elapsed();
        let d_cached = v3d.diagnostics();
        // Baseline: force the old full scene rebuild on every pointer move.
        let rebuilds_before = d_cached.scene_rebuilds;
        let start = Instant::now();
        for i in 0..moves {
            v3d.base_scene = None;
            let at = Point::new(110 + i % 400, 105 + (i / 20) % 300);
            let frame = v3d.present(&mut renderer, &desk, &gui, at).unwrap();
            assert!(frame.is_some());
        }
        let rebuilt = start.elapsed();
        let d_rebuilt = v3d.diagnostics();
        eprintln!(
            "pointer-only scene cache {moves} moves: cached {:?} ({} rebuilds) vs forced rebuild {:?} ({} rebuilds)",
            cached,
            d_cached.scene_rebuilds - rebuilds_before,
            rebuilt,
            d_rebuilt.scene_rebuilds - rebuilds_before
        );
        assert_eq!(d_cached.scene_rebuilds - rebuilds_before, 0, "no scene rebuilds during pointer-only moves");
        assert_eq!(d_rebuilt.scene_rebuilds - rebuilds_before, u64::from(moves as u32));
    }

    #[test]
    fn v3d_rounded_theme_emits_rounded_window_menu_scrollbar_and_bevel_primitives() {
        let screen = Rectangle::from_coords(0, 0, 800, 600);
        let mut raw = r9_desktop_config::RawDesktopSettings {
            theme_preset: "dark".into(),
            theme_border_width: 4,
            theme_window_corner_radius: 12,
            theme_window_bevel_enable: true,
            theme_menu_corner_radius: 14,
            theme_menu_item_corner_radius: 11,
            theme_menu_item_gap: 4,
            theme_menu_item_inset: 5,
            theme_menu_item_bevel_enable: true,
            theme_menu_item_bevel_thickness: 2,
            theme_scrollbar_track_corner_radius: 6,
            theme_scrollbar_thumb_corner_radius: 6,
            shadow_enable: true,
            shadow_offset_x: 0,
            shadow_offset_y: 4,
            shadow_radius: 8,
            shadow_opacity: 40,
            ..Default::default()
        };
        raw.theme_colors.insert(r9_desktop_config::ColorRole::FocusBorder, "#FF2040".into());
        raw.theme_colors.insert(r9_desktop_config::ColorRole::MenuItemBg, "#303D47".into());
        let resolved = r9_desktop_config::resolve(&r9_desktop_config::validate(&raw).unwrap());
        let PreparedStyle { style, font, .. } = super::super::prepare_style_with(
            &resolved,
            &r9_draw::fontfile::StdFontSource,
            &FsAssets,
            Some((800, 600)),
        );
        let (mut desk, win) = WindowedDesktop::for_launch(screen, style, &LaunchPlan::default());
        let id = win.unwrap();
        desk.apply_shell_output(id, "hello rounded v3d\n");
        let mut renderer = SceneRenderer::new(FsAssets, font, &desk.style.theme);
        let mut gui = MockGui::new();
        desk.handle_mouse(r9_draw::input::MouseEvent {
            xy: Point::new(700, 500),
            buttons: r9_draw::input::BUTTON_3,
            msec: 1,
            resized: false,
        });
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state)), 800, 600).unwrap();
        assert!(v3d.present(&mut renderer, &desk, &gui, Point::new(20, 20)).unwrap().is_some());
        let scene = v3d.base_scene.as_ref().expect("base scene");
        let theme = &desk.style.theme;
        let geom = desk.geometry(id).unwrap();
        let outer_radii = [geom.outer_radius() as f32; 4];
        let border = quads_with(scene, geom.outer());
        assert!(border.iter().any(|q| q.corner_radii == outer_radii
            && q.background == to_draw_color(theme.border(true))));
        let base = theme.border(true);
        assert!(border.iter().any(|q| q.clip != q.bounds
            && q.background == to_draw_color(bevel_highlight(base))));
        assert!(border.iter().any(|q| q.clip != q.bounds
            && q.background == to_draw_color(bevel_shadow(base))));
        let inner_radii = [geom.inner_radius() as f32; 4];
        assert!(quads_with(scene, geom.inner()).iter().any(|q| q.corner_radii == inner_radii));
        assert!(scene.primitives().iter().any(|p| matches!(p,
            ScenePrimitive::Shadow(s) if s.corner_radius == geom.outer_radius() as f32)));
        assert!(quads_with(scene, geom.scroll())
            .iter()
            .any(|q| q.corner_radii == [6.0; 4]));

        let menu = desk.menu.as_ref().expect("menu open");
        let layout = menu.layout();
        let menu_outer = quads_with(scene, layout.outer());
        assert!(menu_outer.iter().any(|q| q.corner_radii == [14.0; 4]
            && q.background == to_draw_color(theme.rgba(ColorRole::MenuBorder))));
        let item0 = layout.item_rect(0);
        let item_quads = quads_with(scene, item0);
        let item_bg = theme.rgba(ColorRole::MenuItemBg);
        assert!(item_quads.iter().any(|q| q.corner_radii == [11.0; 4]
            && q.background == to_draw_color(item_bg)));
        assert!(item_quads.iter().any(|q| q.clip != q.bounds
            && q.background == to_draw_color(bevel_highlight(item_bg))));
        assert!(item_quads.iter().any(|q| q.clip != q.bounds
            && q.background == to_draw_color(bevel_shadow(item_bg))));
        // The menu shadow follows the menu's rounded shape too.
        assert!(scene.primitives().iter().any(|p| matches!(p,
            ScenePrimitive::Shadow(s) if s.corner_radius == layout.outer_radius() as f32)));
        let _ = &mut gui;
    }

    fn quads_with(scene: &Scene, bounds: Rectangle) -> Vec<&Quad> {
        scene
            .primitives()
            .iter()
            .filter_map(|p| match p {
                ScenePrimitive::Quad(q) if q.bounds == bounds => Some(q),
                _ => None,
            })
            .collect()
    }

    #[derive(Default)]
    struct MockMaliState {
        next_id: u32,
        next_fence: u64,
        bos: HashSet<u32>,
        sizes: HashMap<u32, u32>,
        busy: Vec<(u32, u64)>,
        submits: u32,
        flips: u32,
        reset_calls: u32,
        fail_alloc: bool,
        fail_submit: bool,
        fail_submit_remaining: u32,
        fail_reset: bool,
        fail_display_release: bool,
        releases_waited: Vec<u64>,
        events: Vec<String>,
    }

    struct MockMali(Rc<RefCell<MockMaliState>>);

    impl MaliDevice for MockMali {
        fn info(&mut self) -> Result<r9_gpui::MaliDeviceInfo, PresenterError> {
            Ok(r9_gpui::MaliDeviceInfo {
                width: 800,
                height: 600,
                pitch: 800 * 4,
                refresh_hz: 60,
            })
        }

        fn alloc_bo(&mut self, size: u32, _align: u32) -> Result<r9_gpui::MaliBo, PresenterError> {
            let mut st = self.0.borrow_mut();
            if st.fail_alloc {
                return Err(PresenterError::Io(std::io::Error::other("mock alloc failure")));
            }
            st.next_id += 1;
            let id = st.next_id;
            st.bos.insert(id);
            st.sizes.insert(id, size);
            Ok(r9_gpui::MaliBo { id, size })
        }

        fn free_bo(&mut self, bo: &r9_gpui::MaliBo) -> Result<(), PresenterError> {
            let mut st = self.0.borrow_mut();
            if !st.bos.remove(&bo.id) {
                return Err(PresenterError::Io(std::io::Error::other("mock: free unknown BO")));
            }
            st.sizes.remove(&bo.id);
            Ok(())
        }

        fn write_bo(
            &mut self,
            _bo: &r9_gpui::MaliBo,
            _offset: u32,
            _data: &[u8],
        ) -> Result<(), PresenterError> {
            Ok(())
        }

        fn read_bo(
            &mut self,
            _bo: &r9_gpui::MaliBo,
            _offset: u32,
            _out: &mut [u8],
        ) -> Result<(), PresenterError> {
            Ok(())
        }

        fn submit(&mut self, submit: &r9_gpui::MaliSubmit) -> Result<u64, PresenterError> {
            let mut st = self.0.borrow_mut();
            st.submits += 1;
            if st.fail_submit {
                return Err(PresenterError::Io(std::io::Error::other("mock submit failure")));
            }
            if st.fail_submit_remaining > 0 {
                st.fail_submit_remaining -= 1;
                return Err(PresenterError::Io(std::io::Error::other("mock submit failure")));
            }
            if st.busy.iter().any(|(id, _)| *id == submit.target.id) {
                return Err(PresenterError::Io(std::io::Error::other("mock target reused before fence")));
            }
            st.next_fence += 1;
            let fence = st.next_fence;
            st.busy.push((submit.target.id, fence));
            st.events.push(format!("submit fence={fence} target={}", submit.target.id));
            Ok(fence)
        }

        fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError> {
            let mut st = self.0.borrow_mut();
            st.busy.retain(|(_, pending)| *pending > fence);
            st.events.push(format!("wait_fence fence={fence}"));
            Ok(())
        }

        fn flip(&mut self, slot: u32, fence: u64) -> Result<(), PresenterError> {
            let mut st = self.0.borrow_mut();
            st.flips += 1;
            st.events.push(format!("flip fence={fence} slot={slot}"));
            Ok(())
        }

        fn wait_display_release(&mut self, fence: u64) -> Result<(), PresenterError> {
            let mut st = self.0.borrow_mut();
            st.events.push(format!("wait_display_release fence={fence}"));
            if st.fail_display_release {
                return Err(PresenterError::Io(std::io::Error::other(
                    "mock display release failure",
                )));
            }
            st.releases_waited.push(fence);
            Ok(())
        }

        fn reset(&mut self) -> Result<(), PresenterError> {
            let mut st = self.0.borrow_mut();
            st.reset_calls += 1;
            st.busy.clear();
            st.events.push("reset".into());
            if st.fail_reset {
                return Err(PresenterError::Io(std::io::Error::other("mock reset failure")));
            }
            Ok(())
        }
    }

    fn mali_config(max_attempts: u32, backoff_ms: &[u64], target_count: u8) -> MaliRecoveryConfig {
        MaliRecoveryConfig {
            max_attempts,
            backoff_ms: backoff_ms.to_vec(),
            target_count,
        }
    }

    #[test]
    fn mali_desktop_renders_terminal_and_gui_and_skips_idle_frames() {
        let state = Rc::new(RefCell::new(MockMaliState::default()));
        let mut mali = MaliRecovery::from_device(
            Box::new(MockMali(Rc::clone(&state))),
            800,
            600,
            mali_config(3, &[100, 200, 400], 3),
            0,
        );
        assert_eq!(mali.state(), &MaliState::Hardware);
        assert_eq!(mali.state_label(), "hardware");
        let (mut renderer, desk, gui) = test_env();
        let first = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("present");
        assert_eq!(first, V3dPresentOutcome::Hardware);
        assert_eq!(state.borrow().submits, 1);
        assert_eq!(state.borrow().flips, 1);
        let d = mali.diagnostics();
        assert_eq!(d.hardware_frames, 1);
        assert_eq!(d.software_frames, 0);
        assert_eq!(d.presenter.frames_rendered, 1);
        let desktop = mali.desktop.as_ref().expect("mali desktop");
        let d0 = desktop.phase_counts();
        assert_eq!((d0.layout_phases, d0.prepaint_phases, d0.paint_phases), (1, 1, 1));
        let log0 = desktop.phase_log().to_vec();

        // Idle frame: same scene and cursor -> no GPU submit or flip and no phase.
        let idle = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 5)
            .expect("idle");
        assert_eq!(idle, V3dPresentOutcome::Hardware);
        assert_eq!(state.borrow().submits, 1);
        assert_eq!(state.borrow().flips, 1);
        assert_eq!(mali.diagnostics().hardware_frames, 1);
        let desktop = mali.desktop.as_ref().expect("mali desktop");
        let d1 = desktop.phase_counts();
        assert_eq!((d1.layout_phases, d1.prepaint_phases, d1.paint_phases), (1, 1, 1));
        assert_eq!(desktop.phase_log(), log0.as_slice());

        // Cursor move renders another hardware frame through all phases.
        let moved = mali
            .present(&mut renderer, &desk, &gui, Point::new(70, 60), 10)
            .expect("moved");
        assert_eq!(moved, V3dPresentOutcome::Hardware);
        assert_eq!(state.borrow().submits, 2);
        assert_eq!(state.borrow().flips, 2);
        assert_eq!(mali.diagnostics().hardware_frames, 2);
        let desktop = mali.desktop.as_ref().expect("mali desktop");
        let d2 = desktop.phase_counts();
        assert_eq!((d2.layout_phases, d2.prepaint_phases, d2.paint_phases), (2, 2, 2));
        assert_eq!(
            &desktop.phase_log()[3..],
            &[
                PhaseEntry { sequence: 2, phase: FramePhase::Layout },
                PhaseEntry { sequence: 2, phase: FramePhase::Prepaint },
                PhaseEntry { sequence: 2, phase: FramePhase::Paint },
            ]
        );
        assert!(!state.borrow().bos.is_empty());
    }

    #[test]
    fn mali_recovery_falls_back_then_recovers_from_transient_render_error() {
        let state = Rc::new(RefCell::new(MockMaliState { fail_submit_remaining: 1, ..Default::default() }));
        let mut mali = MaliRecovery::from_device(
            Box::new(MockMali(Rc::clone(&state))),
            800,
            600,
            mali_config(3, &[100, 200, 400], 3),
            0,
        );
        let (mut renderer, desk, gui) = test_env();
        let outcome = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1);
        assert!(mali.take_software_invalidate());
        match mali.state() {
            MaliState::TemporarySoftware { reason, attempts, next_retry_at } => {
                assert!(reason.contains("render failed"), "{reason}");
                assert!(reason.contains("mock submit failure"), "{reason}");
                assert_eq!(*attempts, 0);
                assert_eq!(*next_retry_at, 100);
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert_eq!(mali.next_deadline(), Some(100));
        mali.note_software_frame(0);
        assert_eq!(mali.diagnostics().software_frames, 1);
        assert_eq!(mali.diagnostics().temporary_software_frames, 1);

        let outcome = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 99)
            .expect("software present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1);
        assert_eq!(mali.diagnostics().retries, 0);

        let outcome = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 100)
            .expect("retry");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        assert_eq!(mali.state(), &MaliState::Hardware);
        let d = mali.diagnostics();
        assert_eq!(d.hardware_frames, 1);
        assert_eq!(d.retries, 1);
        assert_eq!(d.recoveries, 1);
        assert_eq!(d.first_hardware_frame_at_ms, Some(100));
        assert_eq!(d.presenter.frames_rendered, 1);
    }

    #[test]
    fn mali_recovery_persistent_failure_is_bounded() {
        let state = Rc::new(RefCell::new(MockMaliState { fail_submit: true, ..Default::default() }));
        let mut mali = MaliRecovery::from_device(
            Box::new(MockMali(Rc::clone(&state))),
            800,
            600,
            mali_config(3, &[100, 200, 400], 3),
            0,
        );
        let (mut renderer, desk, gui) = test_env();
        let outcome = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        mali.note_software_frame(0);
        assert_eq!(state.borrow().reset_calls, 1);
        assert_eq!(mali.next_deadline(), Some(100));
        let mut deadlines = Vec::new();
        for _ in 0..3 {
            let due = mali.next_deadline().expect("retry deadline");
            deadlines.push(due);
            let outcome = mali
                .present(&mut renderer, &desk, &gui, Point::new(40, 40), due)
                .expect("retry present");
            assert_eq!(outcome, V3dPresentOutcome::Software);
            mali.note_software_frame(due);
        }
        assert_eq!(deadlines, vec![100, 300, 700]);
        match mali.state() {
            MaliState::PersistentSoftware { reason, attempts } => {
                assert!(reason.contains("mock submit failure"), "{reason}");
                assert_eq!(*attempts, 3);
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert_eq!(state.borrow().reset_calls, 4);
        assert_eq!(state.borrow().submits, 4);
        assert_eq!(mali.next_deadline(), None);
        let d = mali.diagnostics();
        assert_eq!(d.retries, 3);
        assert_eq!(d.recoveries, 0);
        assert_eq!(d.hardware_frames, 0);
        assert_eq!(d.software_frames, 4);
        assert_eq!(d.persistent_software_frames, 1);
        assert!(state.borrow().bos.is_empty(), "failed presenters free their BOs");
        let outcome = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 100_000)
            .expect("persistent software");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 4);
        assert_eq!(state.borrow().submits, 4);
    }

    #[test]
    fn mali_recovery_initial_and_reset_failures_use_software_fallback() {
        let state = Rc::new(RefCell::new(MockMaliState { fail_alloc: true, ..Default::default() }));
        let mali = MaliRecovery::from_device(
            Box::new(MockMali(Rc::clone(&state))),
            800,
            600,
            mali_config(3, &[100, 200, 400], 3),
            0,
        );
        match mali.state() {
            MaliState::Unavailable { reason } => {
                assert!(reason.contains("mali init failed"), "{reason}");
                assert!(reason.contains("mock alloc failure"), "{reason}");
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert_eq!(mali.next_deadline(), None);
        assert_eq!(state.borrow().bos.len(), 0);

        let state = Rc::new(RefCell::new(MockMaliState {
            fail_submit: true,
            fail_reset: true,
            ..Default::default()
        }));
        let mut mali = MaliRecovery::from_device(
            Box::new(MockMali(Rc::clone(&state))),
            800,
            600,
            mali_config(3, &[100, 200, 400], 3),
            0,
        );
        let (mut renderer, desk, gui) = test_env();
        let outcome = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1);
        match mali.state() {
            MaliState::TemporarySoftware { reason, .. } => {
                assert!(reason.contains("render failed"), "{reason}");
                assert!(reason.contains("reset failed"), "{reason}");
                assert!(reason.contains("mock reset failure"), "{reason}");
            }
            other => panic!("unexpected state {other:?}"),
        }
        assert!(mali.take_software_invalidate());
        mali.note_software_frame(0);
        assert_eq!(mali.diagnostics().software_frames, 1);
    }

    #[test]
    fn mali_display_release_wait_orders_before_target_reuse_and_fails_closed() {
        // Host mock: target reuse waits for display release before resubmitting.
        let state = Rc::new(RefCell::new(MockMaliState::default()));
        let mut mali = MaliRecovery::from_device(
            Box::new(MockMali(Rc::clone(&state))),
            800,
            600,
            mali_config(3, &[100, 200, 400], 1),
            0,
        );
        let (mut renderer, desk, gui) = test_env();
        let first = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("first frame");
        assert_eq!(first, V3dPresentOutcome::Hardware);
        let second = mali
            .present(&mut renderer, &desk, &gui, Point::new(70, 60), 10)
            .expect("reused target frame");
        assert_eq!(second, V3dPresentOutcome::Hardware);
        {
            let st = state.borrow();
            assert_eq!(st.submits, 2);
            assert_eq!(st.flips, 2);
            assert_eq!(st.releases_waited, vec![1]);
            let release_at = st
                .events
                .iter()
                .position(|event| event.contains("wait_display_release fence=1"))
                .expect("display release wait recorded");
            let reuse_at = st
                .events
                .iter()
                .position(|event| event.contains("submit fence=2"))
                .expect("second submit recorded");
            assert!(release_at < reuse_at, "release must precede target reuse: {:?}", st.events);
        }
        let d = mali.diagnostics();
        assert_eq!(d.hardware_frames, 2);
        assert_eq!(d.presenter.display_releases_waited, 1);
        assert_eq!(d.presenter.display_release_failures, 0);

        // Fail-closed host mock: unavailable display release falls back to
        // software without resubmitting or flipping over the active front.
        let failed = Rc::new(RefCell::new(MockMaliState {
            fail_display_release: true,
            ..Default::default()
        }));
        let mut mali = MaliRecovery::from_device(
            Box::new(MockMali(Rc::clone(&failed))),
            800,
            600,
            mali_config(3, &[100, 200, 400], 1),
            0,
        );
        let (mut renderer, desk, gui) = test_env();
        let first = mali
            .present(&mut renderer, &desk, &gui, Point::new(40, 40), 0)
            .expect("first frame");
        assert_eq!(first, V3dPresentOutcome::Hardware);
        let second = mali
            .present(&mut renderer, &desk, &gui, Point::new(70, 60), 10)
            .expect("fail-closed present");
        assert_eq!(second, V3dPresentOutcome::Software);
        assert!(mali.take_software_invalidate());
        {
            let st = failed.borrow();
            assert_eq!(st.submits, 1, "active front target is not resubmitted");
            assert_eq!(st.flips, 1, "no flip overwrites the unreleased front");
            assert!(st.releases_waited.is_empty());
            assert_eq!(st.bos.len(), 1, "display-owned target BO is retained, not freed");
        }
        let d = mali.diagnostics();
        assert_eq!(d.hardware_frames, 1);
        assert_eq!(d.resets, 1);
        assert_eq!(d.presenter.display_releases_waited, 0);
        assert_eq!(d.presenter.display_release_failures, 1);
        match mali.state() {
            MaliState::TemporarySoftware { reason, .. } => {
                assert!(reason.contains("mock display release failure"), "{reason}");
            }
            other => panic!("unexpected state {other:?}"),
        }
        mali.note_software_frame(10);
        assert_eq!(mali.diagnostics().software_frames, 1);
        assert_eq!(mali.diagnostics().temporary_software_frames, 1);
    }

    #[test]
    fn mali_recovery_config_parses_env_overrides() {
        let defaults = MaliRecoveryConfig::from_values(None, None, None);
        assert_eq!(defaults.max_attempts, 3);
        assert_eq!(defaults.backoff_ms, vec![500, 1000, 2000]);
        assert_eq!(defaults.target_count, 3);
        let tuned = MaliRecoveryConfig::from_values(Some("2"), Some("10, 20"), Some("9"));
        assert_eq!(tuned.max_attempts, 2);
        assert_eq!(tuned.backoff_ms, vec![10, 20]);
        assert_eq!(tuned.target_count, 3, "targets clamp to triple buffering");
        assert_eq!(tuned.delay_ms(0), 10);
        assert_eq!(tuned.delay_ms(9), 20);
    }

    // ---- P6 sustained-load hardening and performance (host mocks) ----
    // Classification: host mock devices (`MockV3d`/`MockMali`) driving the
    // production phased `V3dDesktop`/recovery paths with from-scratch scene
    // oracles. Physical V3D/Mali hardware evidence remains pending.

    use std::time::Instant;

    use r9_desktop_config::{ResolvedDesktop, Rgba as ConfigRgba};
    use r9_gpui::atlas::{AtlasKind, GlyphKey, SharedGlyphAtlas};
    use r9_gpui::{MaliPresenterConfig, MaliWaitMode};

    const P6_SCREEN: Rectangle = Rectangle::from_coords(0, 0, 640, 480);
    const P6_SHRUNK: Rectangle = Rectangle::from_coords(0, 0, 512, 384);
    const P6_CYCLES: usize = 10;
    const P6_STEPS: usize = 12;
    const P6_SAMPLES: usize = P6_CYCLES * P6_STEPS;

    fn p6_resolved(kind: usize) -> ResolvedDesktop {
        match kind {
            0 => ResolvedDesktop {
                shadow: Some(r9_desktop_config::ShadowSpec {
                    offset_x: 6,
                    offset_y: 6,
                    radius: 4,
                    spread: 2,
                    color: ConfigRgba { r: 0, g: 0, b: 0, a: 90 },
                }),
                opacity_focused: 92,
                opacity_unfocused: 80,
                ..ResolvedDesktop::default()
            },
            1 => ResolvedDesktop {
                palette: r9_desktop_config::Palette::preset(r9_desktop_config::Preset::Dark),
                window_corner_radius: 16,
                ..ResolvedDesktop::default()
            },
            _ => ResolvedDesktop::default(),
        }
    }

    fn p6_window_rect(screen: Rectangle, slot: usize, cycle: usize, step: usize) -> Rectangle {
        let dx = screen.dx();
        let dy = screen.dy();
        let jx = ((cycle * 17 + step * 7) % 29) as i32;
        let jy = ((cycle * 11 + step * 5) % 23) as i32;
        match slot {
            0 => Rectangle::from_coords(
                18 + jx,
                16 + jy,
                (dx / 2 + 24).max(18 + jx + 150),
                dy / 2 + 24,
            ),
            _ => Rectangle::from_coords(
                dx / 4 + jx,
                dy / 4 + jy,
                (dx - 30).max(dx / 4 + jx + 150),
                (dy - 30).max(dy / 4 + jy + 110),
            ),
        }
    }

    fn p6_gui_rect(screen: Rectangle, cycle: usize) -> Rectangle {
        let dx = screen.dx();
        let dy = screen.dy();
        let left = ((dx * 3) / 5).max(240) - 20 + ((cycle * 9) % 25) as i32;
        let top = 26 + ((cycle * 7) % 29) as i32;
        Rectangle::from_coords(left.min(dx - 190), top, dx - 16, (top + 180).min(dy - 16))
    }

    fn p6_patch_gui(gui: &mut MockGui, win: WinId, publish: Rectangle, damage: Rectangle, seed: u8) {
        let Some((full_rect, mut pixels)) = gui.windows.get(&win).cloned() else { return };
        assert_eq!(full_rect, publish, "GUI patch rect matches publication");
        let w = full_rect.dx();
        for y in damage.min.y..damage.max.y {
            for x in damage.min.x..damage.max.x {
                let idx = (((y - full_rect.min.y) * w + (x - full_rect.min.x)) * 4) as usize;
                pixels[idx] = ((x as u32 * 11 + y as u32 * 7 + u32::from(seed) * 31) & 0xff) as u8;
                pixels[idx + 1] =
                    ((x as u32 * 5 + y as u32 * 13 + u32::from(seed) * 17) & 0xff) as u8;
                pixels[idx + 2] =
                    ((x as u32 * 3 + y as u32 * 3 + u32::from(seed) * 23) & 0xff) as u8;
                pixels[idx + 3] = 0xff;
            }
        }
        gui.set_window(win, full_rect, pixels);
    }

    fn p6_clone_gui(gui: &MockGui) -> MockGui {
        MockGui { windows: gui.windows.clone(), requests: RefCell::new(Vec::new()) }
    }

    enum P6Action {
        None,
        Invalidate(Rectangle),
        InvalidateAll,
        ResizeScreen(Rectangle),
    }

    struct P6Scenario {
        desk: WindowedDesktop,
        renderer: SceneRenderer<FsAssets>,
        resolved: ResolvedDesktop,
        gui: MockGui,
        at: Point,
        msec: u32,
        screen: Rectangle,
        term1: WinId,
        term2: WinId,
        gui_win: Option<WinId>,
        gui_updates: usize,
        menu_frames: usize,
        sweep_frames: usize,
    }

    impl P6Scenario {
        fn new() -> Self {
            let screen = P6_SCREEN;
            let resolved = p6_resolved(0);
            let PreparedStyle { style, font, .. } = crate::desktop::prepare_style_with(
                &resolved,
                &r9_draw::fontfile::StdFontSource,
                &FsAssets,
                Some((screen.dx() as u32, screen.dy() as u32)),
            );
            let (mut desk, startup) = WindowedDesktop::for_launch(screen, style, &LaunchPlan::default());
            let term1 = startup.expect("initial window");
            desk.wm.set_geometry(term1, p6_window_rect(screen, 0, 0, 0));
            let initial = "term% p6 shared-atlas sustained\nline one two three four\n".repeat(4);
            desk.apply_shell_output(term1, &initial);
            let term2 = desk.alloc_term_window(Some(p6_window_rect(screen, 1, 0, 0)));
            desk.apply_shell_output(term2, "term% second overlapping text body\nrow two\nrow three\n");
            let gui_win = desk.alloc_term_window(Some(p6_gui_rect(screen, 0)));
            desk.terms.get_mut(&gui_win).expect("gui term").gui_active = true;
            let publish =
                desk.geometry(gui_win).and_then(|g| g.publish()).expect("gui publish");
            let mut gui = MockGui::new();
            gui.set_window(gui_win, publish, gui_pixels(publish, 3));
            let renderer = SceneRenderer::new(FsAssets, font, &desk.style.theme);
            Self {
                desk,
                renderer,
                resolved,
                gui,
                at: Point::new(8, screen.max.y - 8),
                msec: 1,
                screen,
                term1,
                term2,
                gui_win: Some(gui_win),
                gui_updates: 0,
                menu_frames: 0,
                sweep_frames: 0,
            }
        }

        fn set_style(&mut self, resolved: ResolvedDesktop) {
            let PreparedStyle { style, font, .. } = crate::desktop::prepare_style_with(
                &resolved,
                &r9_draw::fontfile::StdFontSource,
                &FsAssets,
                Some((self.screen.dx() as u32, self.screen.dy() as u32)),
            );
            self.desk.set_style(style);
            self.renderer.set_font(font);
            self.resolved = resolved;
            self.republish_gui(7);
        }

        fn republish_gui(&mut self, seed: u8) {
            let live: Vec<WinId> = self
                .desk
                .terms
                .iter()
                .filter(|(_, term)| term.gui_active)
                .map(|(&id, _)| id)
                .collect();
            self.gui.windows.retain(|id, _| live.contains(id));
            for id in live {
                if let Some(publish) = self.desk.geometry(id).and_then(|g| g.publish()) {
                    let pixels = gui_pixels(publish, seed.wrapping_add(id as u8));
                    self.gui.set_window(id, publish, pixels);
                }
            }
        }

        fn resize_screen(&mut self, screen: Rectangle, seed: u8) {
            self.desk.resize_screen(screen);
            self.screen = screen;
            self.at = Point::new(6, screen.max.y - 6);
            self.republish_gui(seed);
        }

        fn add_gui_window(&mut self, cycle: usize) -> WinId {
            let id = self.desk.alloc_term_window(Some(p6_gui_rect(self.screen, cycle)));
            self.desk.terms.get_mut(&id).expect("new gui").gui_active = true;
            let publish =
                self.desk.geometry(id).and_then(|g| g.publish()).expect("new gui publish");
            self.gui.set_window(id, publish, gui_pixels(publish, 131u8.wrapping_add(cycle as u8)));
            self.gui_win = Some(id);
            self.gui_updates += 1;
            id
        }

        fn begin_gui_drag_move(&mut self, id: WinId) {
            let old = self.desk.wm.window(id).expect("gui window").rect;
            let moved = Rectangle::from_coords(
                old.min.x + 18,
                old.min.y + 10,
                old.max.x + 18,
                old.max.y + 10,
            );
            self.desk.wm.set_geometry(id, moved);
            let publish =
                self.desk.geometry(id).and_then(|g| g.publish()).expect("moved publish");
            let pixels = self.gui.windows.get(&id).expect("gui pixels").1.clone();
            self.gui.set_window(id, publish, pixels);
            self.desk.drag = DragMode::Moving {
                id,
                offset: Point::new(8, 8),
                button: r9_draw::input::BUTTON_1,
            };
        }

        fn jiggle_window(&mut self, target: WinId, slot: usize, cycle: usize, step: usize) {
            let mut rect = p6_window_rect(self.screen, slot, cycle, step);
            if self.desk.wm.window(target).is_some_and(|w| w.rect == rect) {
                rect = Rectangle::from_coords(
                    rect.min.x + 6,
                    rect.min.y + 5,
                    rect.max.x + 6,
                    rect.max.y + 5,
                );
            }
            self.desk.wm.set_geometry(target, rect);
        }

        fn step(&mut self, cycle: usize, step: usize) -> P6Action {
            match step {
                0 => {
                    let target = if cycle % 2 == 0 { self.term1 } else { self.term2 };
                    let line = format!(
                        "term% p6 c{cycle}s{step} shared atlas glyphs alpha beta gamma delta {cycle}\n"
                    );
                    assert!(self.desk.apply_shell_output(target, &line), "terminal update");
                    P6Action::None
                }
                1 => {
                    let w = self.screen.dx();
                    let h = self.screen.dy();
                    let next = Point::new(
                        6 + ((cycle as i32 * 43 + step as i32 * 17) % (w - 12).max(1)),
                        6 + ((cycle as i32 * 29 + step as i32 * 13) % (h - 12).max(1)),
                    );
                    self.at = if next == self.at { Point::new(next.x + 1, next.y) } else { next };
                    P6Action::None
                }
                2 => {
                    let target = if cycle % 2 == 0 { self.term1 } else { self.term2 };
                    self.desk.wm.focus_and_raise(target);
                    P6Action::None
                }
                3 => {
                    let live_gui = self.gui_win.filter(|&id| {
                        self.desk.terms.get(&id).is_some_and(|term| term.gui_active)
                    });
                    if let Some(id) = live_gui {
                        let publish = self
                            .desk
                            .geometry(id)
                            .and_then(|g| g.publish())
                            .expect("gui publish");
                        if cycle % 2 == 0 {
                            let seed = 11u8.wrapping_add(cycle as u8 * 3).wrapping_add(step as u8);
                            self.gui.set_window(id, publish, gui_pixels(publish, seed));
                            self.gui_updates += 1;
                            P6Action::Invalidate(publish)
                        } else {
                            let damage = Rectangle::from_coords(
                                publish.min.x + (publish.dx() / 4).max(1),
                                publish.min.y + (publish.dy() / 4).max(1),
                                (publish.min.x + (publish.dx() / 4).max(1) + 40)
                                    .min(publish.max.x),
                                (publish.min.y + (publish.dy() / 4).max(1) + 28)
                                    .min(publish.max.y),
                            );
                            assert!(damage.dx() > 0 && damage.dy() > 0, "damage region");
                            let seed = 37u8.wrapping_add(cycle as u8).wrapping_add(step as u8);
                            p6_patch_gui(&mut self.gui, id, publish, damage, seed);
                            self.gui_updates += 1;
                            P6Action::Invalidate(damage)
                        }
                    } else if let Some(id) = self.gui_win {
                        assert!(self
                            .desk
                            .apply_shell_output(id, &format!("term% inactive gui {cycle}\n")));
                        P6Action::None
                    } else {
                        assert!(self
                            .desk
                            .apply_shell_output(self.term2, &format!("term% no gui {cycle}\n")));
                        P6Action::None
                    }
                }
                4 => {
                    if let Some(id) = self.gui_win {
                        let old = self.desk.wm.window(id).map(|w| w.rect);
                        let mut rect = p6_gui_rect(self.screen, cycle + 1);
                        if old == Some(rect) {
                            rect = Rectangle::from_coords(
                                rect.min.x + 8,
                                rect.min.y + 6,
                                rect.max.x + 8,
                                rect.max.y + 6,
                            );
                        }
                        self.desk.wm.set_geometry(id, rect);
                        let publish = self
                            .desk
                            .geometry(id)
                            .and_then(|g| g.publish())
                            .expect("resized gui publish");
                        let seed = 53u8.wrapping_add(cycle as u8);
                        self.gui.set_window(id, publish, gui_pixels(publish, seed));
                        self.gui_updates += 1;
                    } else {
                        let target = if cycle % 2 == 0 { self.term2 } else { self.term1 };
                        let slot = if target == self.term2 { 1 } else { 0 };
                        self.jiggle_window(target, slot, cycle, step);
                    }
                    P6Action::None
                }
                5 => {
                    let click = Point::new(self.screen.max.x - 5, self.screen.max.y - 5);
                    self.at = click;
                    let (_, dirty) =
                        self.desk.handle_mouse(r9_draw::input::MouseEvent {
                            xy: click,
                            buttons: r9_draw::input::BUTTON_3,
                            msec: self.msec,
                            resized: false,
                        });
                    self.msec += 1;
                    assert!(dirty, "menu open dirty");
                    assert!(self.desk.menu.is_some(), "menu open");
                    self.menu_frames += 1;
                    P6Action::None
                }
                6 => {
                    let menu = self.desk.menu.as_ref().expect("menu retained");
                    let idx = if menu.hovered == Some(1) { 0 } else { 1 };
                    let item = menu.layout().item_rect(idx);
                    let hover = Point::new(item.min.x + 4, item.min.y + 4);
                    self.at = hover;
                    let (_, dirty) =
                        self.desk.handle_mouse(r9_draw::input::MouseEvent {
                            xy: hover,
                            buttons: r9_draw::input::BUTTON_3,
                            msec: self.msec,
                            resized: false,
                        });
                    self.msec += 1;
                    assert!(dirty, "menu hover dirty");
                    assert!(self.desk.menu.is_some(), "menu retained while hovering");
                    P6Action::None
                }
                7 => {
                    let (action, dirty) = self.desk.handle_rune('\x1b');
                    assert_eq!(action, crate::desktop::DesktopAction::None);
                    assert!(dirty, "menu close dirty");
                    assert!(self.desk.menu.is_none(), "menu closed");
                    let _ = self.desk.handle_mouse(r9_draw::input::MouseEvent {
                        xy: self.at,
                        buttons: 0,
                        msec: self.msec,
                        resized: false,
                    });
                    self.msec += 1;
                    assert_eq!(self.desk.prev_buttons, 0, "menu button released");
                    P6Action::None
                }
                8 => {
                    let x0 = 12 + ((cycle * 19) % 70) as i32;
                    let y0 = 12 + ((cycle * 13) % 45) as i32;
                    let x1 = (x0 + 130).min(self.screen.max.x - 10);
                    let y1 = (y0 + 95).min(self.screen.max.y - 10);
                    self.desk.drag = DragMode::SweepNew {
                        start: Some(Point::new(x0, y0)),
                        current: Point::new(x1, y1),
                        button: r9_draw::input::BUTTON_3,
                    };
                    assert!(self.desk.sweep_outline().is_some());
                    self.sweep_frames += 1;
                    P6Action::None
                }
                9 => {
                    self.desk.drag = DragMode::None;
                    assert!(self.desk.sweep_outline().is_none());
                    P6Action::None
                }
                10 => match cycle {
                    0 | 5 | 9 => P6Action::InvalidateAll,
                    1 => {
                        self.set_style(p6_resolved(1));
                        P6Action::None
                    }
                    2 => {
                        if let Some(id) = self.gui_win {
                            self.desk.terms.get_mut(&id).expect("gui term").gui_active = false;
                            assert!(self.desk.apply_shell_output(id, "term% gui client exited\n"));
                        }
                        P6Action::None
                    }
                    3 => {
                        if let Some(id) = self.gui_win {
                            assert!(self.desk.remove_window(id));
                            self.gui.windows.remove(&id);
                            self.gui_win = None;
                        }
                        P6Action::None
                    }
                    4 => {
                        let id = self.desk.alloc_term_window(Some(p6_gui_rect(self.screen, cycle)));
                        self.desk.terms.get_mut(&id).expect("new gui").gui_active = true;
                        let publish = self
                            .desk
                            .geometry(id)
                            .and_then(|g| g.publish())
                            .expect("new gui publish");
                        self.gui.set_window(id, publish, gui_pixels(publish, 101u8.wrapping_add(cycle as u8)));
                        self.gui_win = Some(id);
                        self.gui_updates += 1;
                        P6Action::None
                    }
                    6 => {
                        self.set_style(p6_resolved(2));
                        P6Action::None
                    }
                    7 => {
                        if let Some(id) = self.gui_win {
                            assert!(self.desk.remove_window(id));
                            self.gui.windows.remove(&id);
                            self.gui_win = None;
                        }
                        P6Action::None
                    }
                    8 => {
                        self.set_style(p6_resolved(0));
                        P6Action::None
                    }
                    _ => unreachable!(),
                },
                11 => {
                    if cycle == 4 {
                        self.resize_screen(P6_SHRUNK, 31);
                        P6Action::ResizeScreen(P6_SHRUNK)
                    } else if cycle == 8 {
                        self.resize_screen(P6_SCREEN, 47);
                        P6Action::ResizeScreen(P6_SCREEN)
                    } else {
                        let target = if cycle % 2 == 0 { self.term1 } else { self.term2 };
                        let slot = if target == self.term2 { 1 } else { 0 };
                        self.jiggle_window(target, slot, cycle, step);
                        P6Action::None
                    }
                }
                _ => unreachable!(),
            }
        }
    }

    fn p6_atlas_plane_bytes(atlas: &SharedGlyphAtlas) -> (usize, usize) {
        let atlas = atlas.borrow();
        let (mw, mh) = atlas.dimensions(AtlasKind::Monochrome);
        let (pw, ph) = atlas.dimensions(AtlasKind::Polychrome);
        (
            (mw as usize * mh as usize) + (pw as usize * ph as usize * 4),
            atlas.len(),
        )
    }

    fn p6_percentile_us(sorted: &[u64], numerator: usize, denominator: usize) -> f64 {
        let rank = (sorted.len() * numerator).div_ceil(denominator).clamp(1, sorted.len());
        sorted[rank - 1] as f64 / 1000.0
    }

    fn p6_fresh_renderer(scenario: &P6Scenario, w: u32, h: u32) -> SceneRenderer<FsAssets> {
        let PreparedStyle { font, .. } = crate::desktop::prepare_style_with(
            &scenario.resolved,
            &r9_draw::fontfile::StdFontSource,
            &FsAssets,
            Some((w, h)),
        );
        SceneRenderer::new(FsAssets, font, &scenario.desk.style.theme)
    }

    fn p6_assert_v3d_scene_matches_fresh(
        desktop: &V3dDesktop<V3dPresenter>,
        scenario: &P6Scenario,
        what: &str,
    ) -> usize {
        let (w, h) = (scenario.screen.dx() as u32, scenario.screen.dy() as u32);
        let atlas = desktop.presenter.shared_atlas();
        let fresh_state = Rc::new(RefCell::new(MockV3dState::new()));
        let fresh_shared: Rc<RefCell<Box<dyn V3dDevice>>> =
            Rc::new(RefCell::new(Box::new(MockV3d(fresh_state))));
        let fresh_presenter =
            V3dPresenter::from_shared_with_atlas(fresh_shared, w, h, Rc::clone(&atlas))
                .expect("fresh V3D presenter");
        let mut fresh = V3dDesktop::from_presenter(fresh_presenter);
        fresh.font_metrics = desktop.font_metrics;
        fresh.font_epoch = desktop.font_epoch;
        let mut fresh_renderer = p6_fresh_renderer(scenario, w, h);
        let fresh_gui = p6_clone_gui(&scenario.gui);
        let fresh_frame = fresh
            .present(&mut fresh_renderer, &scenario.desk, &fresh_gui, scenario.at)
            .expect("fresh V3D present")
            .expect("fresh V3D scheduled");
        assert_eq!(fresh.phase_counts(), PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 });
        assert_eq!(
            fresh.base_scene.as_ref(),
            desktop.base_scene.as_ref(),
            "{what}: V3D base scene differs from from-scratch scene oracle"
        );
        let expected = desktop.base_scene.as_ref().map_or(0, Scene::len)
            + usize::from(desktop.cursor_tile.is_some());
        assert_eq!(fresh_frame.primitives, expected, "{what}: V3D primitive count oracle");
        fresh_frame.primitives
    }

    fn p6_assert_mali_scene_matches_fresh(
        desktop: &V3dDesktop<MaliPresenter>,
        scenario: &P6Scenario,
        what: &str,
    ) -> usize {
        let (w, h) = (scenario.screen.dx() as u32, scenario.screen.dy() as u32);
        let atlas = desktop.presenter.shared_atlas();
        let fresh_state = Rc::new(RefCell::new(MockMaliState::default()));
        let fresh_shared: Rc<RefCell<Box<dyn MaliDevice>>> =
            Rc::new(RefCell::new(Box::new(MockMali(fresh_state))));
        let fresh_presenter = MaliPresenter::from_shared_with_config_and_atlas(
            fresh_shared,
            w,
            h,
            MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
            Rc::clone(&atlas),
        )
        .expect("fresh Mali presenter");
        let mut fresh = V3dDesktop::from_presenter(fresh_presenter);
        fresh.font_metrics = desktop.font_metrics;
        fresh.font_epoch = desktop.font_epoch;
        let mut fresh_renderer = p6_fresh_renderer(scenario, w, h);
        let fresh_gui = p6_clone_gui(&scenario.gui);
        let fresh_frame = fresh
            .present(&mut fresh_renderer, &scenario.desk, &fresh_gui, scenario.at)
            .expect("fresh Mali present")
            .expect("fresh Mali scheduled");
        assert_eq!(fresh.phase_counts(), PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 });
        assert_eq!(
            fresh.base_scene.as_ref(),
            desktop.base_scene.as_ref(),
            "{what}: Mali base scene differs from from-scratch scene oracle"
        );
        let expected = desktop.base_scene.as_ref().map_or(0, Scene::len)
            + usize::from(desktop.cursor_tile.is_some());
        assert_eq!(fresh_frame.primitives, expected, "{what}: Mali primitive count oracle");
        fresh_frame.primitives
    }

    #[test]
    fn p6_v3d_mock_sustained_load_matches_scene_oracle_and_reports_metrics() {
        let mut scenario = P6Scenario::new();
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut recovery = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            P6_SCREEN.dx() as u32,
            P6_SCREEN.dy() as u32,
            config(3, &[100, 200, 400], false),
            0,
        );
        assert_eq!(recovery.state(), &V3dState::Hardware);

        let mut times_us = Vec::with_capacity(P6_SAMPLES);
        let mut scheduled = 0usize;
        let mut idle_checks = 0usize;
        let mut oracle_samples = 0usize;
        let mut resize_frames = 0usize;
        let mut pointer_only_frames = 0usize;
        let mut full_refresh_checks = 0usize;
        let mut discard_checks = 0usize;
        let mut peak_logical_bytes = 0usize;
        let mut peak_bo_bytes = 0usize;
        let mut peak_pending_uploads = 0usize;
        let mut peak_pending_upload_bytes = 0usize;
        let mut peak_scene_primitives = 0usize;
        let mut peak_atlas_tiles = 0usize;
        let mut now_ms = 0u64;

        for cycle in 0..P6_CYCLES {
            for step in 0..P6_STEPS {
                let mut discard_keys: Vec<GlyphKey> = Vec::new();
                if step == 10 && matches!(cycle, 2 | 3 | 7) {
                    if let Some(id) = scenario.gui_win {
                        if let Some(desktop) = recovery.desktop.as_ref() {
                            if let Some(cached) = desktop.gui_cache.get(&id) {
                                discard_keys.extend(cached.tiles.iter().map(|(_, key, _)| *key));
                            }
                        }
                    }
                }
                let gui_before_step4 = if step == 4 {
                    scenario.gui_win.filter(|&id| {
                        scenario.desk.terms.get(&id).is_some_and(|term| term.gui_active)
                    })
                } else {
                    None
                };
                let desktop = recovery.desktop.as_ref().expect("v3d desktop");
                let phase_before = desktop.phase_counts();
                let hardware_before = recovery.hardware_frames();
                let scene_rebuilds_before = desktop.scene_rebuilds;
                let gui_full_before = desktop.gui_full_reads;
                let action = scenario.step(cycle, step);
                match action {
                    P6Action::None => {}
                    P6Action::Invalidate(rect) => recovery.invalidate(rect),
                    P6Action::InvalidateAll => recovery.invalidate_all(),
                    P6Action::ResizeScreen(rect) => {
                        recovery.resize(rect.dx() as u32, rect.dy() as u32, now_ms);
                        resize_frames += 1;
                    }
                }
                now_ms += 16;
                let start = Instant::now();
                let outcome = recovery
                    .present(
                        &mut scenario.renderer,
                        &scenario.desk,
                        &scenario.gui,
                        scenario.at,
                        now_ms,
                    )
                    .expect("v3d sustained present");
                let elapsed_us = start.elapsed().as_nanos().max(1) as u64;
                times_us.push(elapsed_us);
                let what = format!("v3d cycle {cycle} step {step}");
                assert_eq!(outcome, V3dPresentOutcome::Hardware, "{what}");
                assert_eq!(
                    recovery.hardware_frames(),
                    hardware_before + 1,
                    "{what}: scheduled frame presented"
                );
                let desktop = recovery.desktop.as_ref().expect("v3d desktop");
                let after_counts = desktop.phase_counts();
                assert_eq!(
                    after_counts,
                    PhaseCounts {
                        layout_phases: phase_before.layout_phases + 1,
                        prepaint_phases: phase_before.prepaint_phases + 1,
                        paint_phases: phase_before.paint_phases + 1,
                    },
                    "{what}: scheduled frame runs all phases once"
                );
                let hardware_frames = recovery.hardware_frames();
                assert_eq!(
                    after_counts,
                    PhaseCounts {
                        layout_phases: hardware_frames,
                        prepaint_phases: hardware_frames,
                        paint_phases: hardware_frames,
                    },
                    "{what}: phase counts equal scheduled frames"
                );
                let atlas = desktop.presenter.shared_atlas();
                assert_eq!(atlas.borrow().pending_len(), 0, "{what}: atlas uploads drained");
                if !discard_keys.is_empty() {
                    for key in &discard_keys {
                        assert!(
                            !atlas.borrow().contains(key),
                            "{what}: closed GUI atlas tile not reclaimed"
                        );
                    }
                    discard_checks += 1;
                }
                if gui_before_step4.is_some() {
                    assert!(
                        desktop.gui_full_reads > gui_full_before,
                        "{what}: direct GUI geometry change must refresh publication"
                    );
                    full_refresh_checks += 1;
                }
                if step == 1 {
                    assert_eq_scene_rebuilds(desktop.scene_rebuilds, scene_rebuilds_before, &what);
                    pointer_only_frames += 1;
                }
                let (atlas_bytes, atlas_tiles) = p6_atlas_plane_bytes(&atlas);
                peak_atlas_tiles = peak_atlas_tiles.max(atlas_tiles);
                let (bo_bytes, bo_count) = {
                    let st = state.borrow();
                    (st.bos.values().map(Vec::len).sum::<usize>(), st.bos.len())
                };
                assert!((7..=8).contains(&bo_count), "{what}: V3D BO count bounded: {bo_count}");
                peak_bo_bytes = peak_bo_bytes.max(bo_bytes);
                peak_pending_uploads = peak_pending_uploads.max(desktop.peak_pending_uploads);
                peak_pending_upload_bytes =
                    peak_pending_upload_bytes.max(desktop.peak_pending_upload_bytes);
                let logical = bo_bytes + atlas_bytes + desktop.peak_pending_upload_bytes;
                peak_logical_bytes = peak_logical_bytes.max(logical);
                let scene_prims = desktop.base_scene.as_ref().map_or(0, Scene::len)
                    + usize::from(desktop.cursor_tile.is_some());
                peak_scene_primitives = peak_scene_primitives.max(scene_prims);

                let sample = scheduled % 5 == 0
                    || matches!(step, 4 | 5 | 10)
                    || (step == 11 && matches!(cycle, 4 | 8));
                if sample {
                    let fresh_prims = p6_assert_v3d_scene_matches_fresh(desktop, &scenario, &what);
                    peak_scene_primitives = peak_scene_primitives.max(fresh_prims);
                    oracle_samples += 1;
                }
                scheduled += 1;
            }

            let desktop = recovery.desktop.as_ref().expect("v3d desktop");
            let phase_before = desktop.phase_counts();
            let hardware_before = recovery.hardware_frames();
            let submits_before = state.borrow().submits;
            let flips_before = state.borrow().flips;
            let outcome = recovery
                .present(
                    &mut scenario.renderer,
                    &scenario.desk,
                    &scenario.gui,
                    scenario.at,
                    now_ms,
                )
                .expect("v3d idle present");
            assert_eq!(outcome, V3dPresentOutcome::Hardware);
            assert_eq!(recovery.hardware_frames(), hardware_before, "idle frame skips hardware");
            let desktop = recovery.desktop.as_ref().expect("v3d desktop");
            assert_eq!(desktop.phase_counts(), phase_before, "idle frame runs no phases");
            assert_eq!(state.borrow().submits, submits_before, "idle frame submits nothing");
            assert_eq!(state.borrow().flips, flips_before, "idle frame flips nothing");
            idle_checks += 1;
        }

        assert_eq!(scheduled, P6_SAMPLES);
        assert_eq!(idle_checks, P6_CYCLES);
        assert_eq!(resize_frames, 2);
        assert_eq!(pointer_only_frames, P6_CYCLES);
        assert_eq!(full_refresh_checks, 6);
        assert_eq!(discard_checks, 2);
        assert!(oracle_samples >= 30, "oracle samples: {oracle_samples}");
        assert_eq!(scenario.menu_frames, P6_CYCLES);
        assert_eq!(scenario.sweep_frames, P6_CYCLES);
        assert!(scenario.gui_updates >= 12, "GUI texture updates: {}", scenario.gui_updates);
        let desktop = recovery.desktop.as_ref().expect("v3d desktop");
        assert_eq!(
            desktop.phase_counts(),
            PhaseCounts {
                layout_phases: P6_SAMPLES as u64,
                prepaint_phases: P6_SAMPLES as u64,
                paint_phases: P6_SAMPLES as u64,
            }
        );
        assert_eq!(desktop.phase_log().len(), P6_SAMPLES * 3);
        let diag = recovery.diagnostics();
        assert_eq!(diag.hardware_frames, P6_SAMPLES as u64);
        assert_eq!(diag.software_frames, 0);
        assert_eq!(diag.resets, 0);
        assert_eq!(state.borrow().submits, P6_SAMPLES as u32);
        assert!(state.borrow().flips > 0, "V3D flips exercised");
        let atlas = desktop.presenter.shared_atlas();
        assert_eq!(atlas.borrow().pending_len(), 0);
        assert!(atlas.borrow().len() > 0, "shared atlas retains live glyph/tile entries");
        assert!(peak_pending_uploads > 0, "atlas uploads were queued and drained");
        assert!(peak_scene_primitives <= 1024, "bounded scene primitives: {peak_scene_primitives}");
        assert!(peak_pending_uploads <= 256, "bounded pending uploads: {peak_pending_uploads}");
        assert!(
            peak_logical_bytes <= 16 * 1024 * 1024,
            "V3D logical BO/atlas memory bounded: {peak_logical_bytes}"
        );
        assert!(peak_atlas_tiles <= 2048, "bounded atlas tile count: {peak_atlas_tiles}");

        let mut sorted = times_us.clone();
        sorted.sort_unstable();
        let p50 = p6_percentile_us(&sorted, 50, 100);
        let p95 = p6_percentile_us(&sorted, 95, 100);
        let p99 = p6_percentile_us(&sorted, 99, 100);
        println!(
            "RIO_P6_METRICS backend=v3d_mock samples={scheduled} p50_us={p50:.1} p95_us={p95:.1} p99_us={p99:.1} peak_logical_bytes={peak_logical_bytes} peak_pending_uploads={peak_pending_uploads} peak_scene_primitives={peak_scene_primitives} peak_pending_upload_bytes={peak_pending_upload_bytes} peak_bo_bytes={peak_bo_bytes} peak_atlas_tiles={peak_atlas_tiles} idle_checks={idle_checks} oracle_samples={oracle_samples} resize_frames={resize_frames} full_refresh_checks={full_refresh_checks} discard_checks={discard_checks}"
        );

        // Recovery/reset seam: a transient hardware submit failure falls back,
        // frees presenter BOs, retries at the bounded deadline, and reconstructs
        // a complete hardware scene at the same logical BO footprint.
        let bo_count_before = state.borrow().bos.len();
        let bo_bytes_before: usize = state.borrow().bos.values().map(Vec::len).sum();
        let action = scenario.step(0, 0);
        assert!(matches!(action, P6Action::None));
        state.borrow_mut().fail_submit_remaining = 1;
        now_ms += 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("v3d failing present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1);
        assert!(recovery.desktop.is_none(), "failed V3D presenter dropped");
        assert!(state.borrow().bos.is_empty(), "failed V3D presenter frees its BOs");
        assert!(recovery.take_software_invalidate(), "software repaint invalidated");
        recovery.note_software_frame(now_ms);
        let deadline = recovery.next_deadline().expect("retry deadline");
        assert_eq!(deadline, now_ms + 100);
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, deadline - 1)
            .expect("v3d pre-deadline software present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1, "no tight retry loop");
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, deadline)
            .expect("v3d recovery present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        assert_eq!(recovery.state(), &V3dState::Hardware);
        let diag = recovery.diagnostics();
        assert_eq!(diag.retries, 1);
        assert_eq!(diag.recoveries, 1);
        assert_eq!(diag.hardware_frames, P6_SAMPLES as u64 + 1);
        assert_eq!(diag.software_frames, 1);
        assert_eq!(state.borrow().bos.len(), bo_count_before, "recovered BO count stable");
        assert_eq!(
            state.borrow().bos.values().map(Vec::len).sum::<usize>(),
            bo_bytes_before,
            "recovered logical BO bytes stable"
        );
        let desktop = recovery.desktop.as_ref().expect("recovered v3d desktop");
        assert_eq!(
            desktop.phase_counts(),
            PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 }
        );
        let recovered_atlas = desktop.presenter.shared_atlas();
        assert_eq!(recovered_atlas.borrow().pending_len(), 0);
        p6_assert_v3d_scene_matches_fresh(desktop, &scenario, "v3d recovery frame");

        // Active drag reuses translated GUI tiles, then the settled frame
        // schedules exactly one full publication refresh and returns to idle.
        let id = scenario.add_gui_window(5);
        now_ms = deadline + 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("v3d drag setup present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        let desktop = recovery.desktop.as_ref().expect("v3d drag desktop");
        let full_before = desktop.gui_full_reads;
        scenario.begin_gui_drag_move(id);
        now_ms += 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("v3d drag present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        let desktop = recovery.desktop.as_ref().expect("v3d drag desktop");
        assert_eq!(desktop.gui_full_reads, full_before, "active drag reuses translated tiles");
        assert!(desktop.gui_cache.get(&id).is_some_and(|cached| cached.needs_refresh));
        scenario.desk.drag = DragMode::None;
        now_ms += 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("v3d drag release present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        let desktop = recovery.desktop.as_ref().expect("v3d drag desktop");
        assert_eq!(
            desktop.gui_full_reads,
            full_before + 1,
            "settled drag refreshes full GUI publication"
        );
        assert!(desktop.gui_cache.get(&id).is_some_and(|cached| !cached.needs_refresh));
        let phases_before = desktop.phase_counts();
        let hardware_before = recovery.hardware_frames();
        now_ms += 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("v3d post-drag idle present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        assert_eq!(recovery.hardware_frames(), hardware_before);
        let desktop = recovery.desktop.as_ref().expect("v3d drag desktop");
        assert_eq!(desktop.phase_counts(), phases_before);
    }

    fn assert_eq_scene_rebuilds(after: u64, before: u64, what: &str) {
        assert_eq!(after, before, "{what}: pointer-only move reused cached base scene");
    }

    #[test]
    fn p6_mali_mock_sustained_load_matches_scene_oracle_and_reports_metrics() {
        let mut scenario = P6Scenario::new();
        let state = Rc::new(RefCell::new(MockMaliState::default()));
        let mut recovery = MaliRecovery::from_device(
            Box::new(MockMali(Rc::clone(&state))),
            P6_SCREEN.dx() as u32,
            P6_SCREEN.dy() as u32,
            mali_config(3, &[100, 200, 400], 3),
            0,
        );
        assert_eq!(recovery.state(), &MaliState::Hardware);

        let mut times_us = Vec::with_capacity(P6_SAMPLES);
        let mut scheduled = 0usize;
        let mut idle_checks = 0usize;
        let mut oracle_samples = 0usize;
        let mut resize_frames = 0usize;
        let mut pointer_only_frames = 0usize;
        let mut full_refresh_checks = 0usize;
        let mut discard_checks = 0usize;
        let mut peak_logical_bytes = 0usize;
        let mut peak_bo_bytes = 0usize;
        let mut peak_pending_uploads = 0usize;
        let mut peak_pending_upload_bytes = 0usize;
        let mut peak_scene_primitives = 0usize;
        let mut peak_atlas_tiles = 0usize;
        let mut now_ms = 0u64;

        for cycle in 0..P6_CYCLES {
            for step in 0..P6_STEPS {
                let mut discard_keys: Vec<GlyphKey> = Vec::new();
                if step == 10 && matches!(cycle, 2 | 3 | 7) {
                    if let Some(id) = scenario.gui_win {
                        if let Some(desktop) = recovery.desktop.as_ref() {
                            if let Some(cached) = desktop.gui_cache.get(&id) {
                                discard_keys.extend(cached.tiles.iter().map(|(_, key, _)| *key));
                            }
                        }
                    }
                }
                let gui_before_step4 = if step == 4 {
                    scenario.gui_win.filter(|&id| {
                        scenario.desk.terms.get(&id).is_some_and(|term| term.gui_active)
                    })
                } else {
                    None
                };
                let desktop = recovery.desktop.as_ref().expect("mali desktop");
                let phase_before = desktop.phase_counts();
                let hardware_before = recovery.hardware_frames();
                let scene_rebuilds_before = desktop.scene_rebuilds;
                let gui_full_before = desktop.gui_full_reads;
                let action = scenario.step(cycle, step);
                match action {
                    P6Action::None => {}
                    P6Action::Invalidate(rect) => recovery.invalidate(rect),
                    P6Action::InvalidateAll => recovery.invalidate_all(),
                    P6Action::ResizeScreen(rect) => {
                        recovery.resize(rect.dx() as u32, rect.dy() as u32, now_ms);
                        resize_frames += 1;
                    }
                }
                now_ms += 16;
                let start = Instant::now();
                let outcome = recovery
                    .present(
                        &mut scenario.renderer,
                        &scenario.desk,
                        &scenario.gui,
                        scenario.at,
                        now_ms,
                    )
                    .expect("mali sustained present");
                let elapsed_us = start.elapsed().as_nanos().max(1) as u64;
                times_us.push(elapsed_us);
                let what = format!("mali cycle {cycle} step {step}");
                assert_eq!(outcome, V3dPresentOutcome::Hardware, "{what}");
                assert_eq!(
                    recovery.hardware_frames(),
                    hardware_before + 1,
                    "{what}: scheduled frame presented"
                );
                let desktop = recovery.desktop.as_ref().expect("mali desktop");
                let after_counts = desktop.phase_counts();
                assert_eq!(
                    after_counts,
                    PhaseCounts {
                        layout_phases: phase_before.layout_phases + 1,
                        prepaint_phases: phase_before.prepaint_phases + 1,
                        paint_phases: phase_before.paint_phases + 1,
                    },
                    "{what}: scheduled frame runs all phases once"
                );
                let hardware_frames = recovery.hardware_frames();
                assert_eq!(
                    after_counts,
                    PhaseCounts {
                        layout_phases: hardware_frames,
                        prepaint_phases: hardware_frames,
                        paint_phases: hardware_frames,
                    },
                    "{what}: phase counts equal scheduled frames"
                );
                let atlas = desktop.presenter.shared_atlas();
                assert_eq!(atlas.borrow().pending_len(), 0, "{what}: atlas uploads drained");
                if !discard_keys.is_empty() {
                    for key in &discard_keys {
                        assert!(
                            !atlas.borrow().contains(key),
                            "{what}: closed GUI atlas tile not reclaimed"
                        );
                    }
                    discard_checks += 1;
                }
                if gui_before_step4.is_some() {
                    assert!(
                        desktop.gui_full_reads > gui_full_before,
                        "{what}: direct GUI geometry change must refresh publication"
                    );
                    full_refresh_checks += 1;
                }
                if step == 1 {
                    assert_eq_scene_rebuilds(desktop.scene_rebuilds, scene_rebuilds_before, &what);
                    pointer_only_frames += 1;
                }
                let (atlas_bytes, atlas_tiles) = p6_atlas_plane_bytes(&atlas);
                peak_atlas_tiles = peak_atlas_tiles.max(atlas_tiles);
                let (bo_bytes, bo_count) = {
                    let st = state.borrow();
                    (
                        st.sizes.values().map(|&size| size as usize).sum::<usize>(),
                        st.sizes.len(),
                    )
                };
                assert_eq!(bo_count, 6, "{what}: triple-buffer Mali keeps exactly 6 BOs");
                peak_bo_bytes = peak_bo_bytes.max(bo_bytes);
                peak_pending_uploads = peak_pending_uploads.max(desktop.peak_pending_uploads);
                peak_pending_upload_bytes =
                    peak_pending_upload_bytes.max(desktop.peak_pending_upload_bytes);
                let logical = bo_bytes + atlas_bytes + desktop.peak_pending_upload_bytes;
                peak_logical_bytes = peak_logical_bytes.max(logical);
                let scene_prims = desktop.base_scene.as_ref().map_or(0, Scene::len)
                    + usize::from(desktop.cursor_tile.is_some());
                peak_scene_primitives = peak_scene_primitives.max(scene_prims);

                let sample = scheduled % 5 == 0
                    || matches!(step, 4 | 5 | 10)
                    || (step == 11 && matches!(cycle, 4 | 8));
                if sample {
                    let fresh_prims = p6_assert_mali_scene_matches_fresh(desktop, &scenario, &what);
                    peak_scene_primitives = peak_scene_primitives.max(fresh_prims);
                    oracle_samples += 1;
                }
                scheduled += 1;
            }

            let desktop = recovery.desktop.as_ref().expect("mali desktop");
            let phase_before = desktop.phase_counts();
            let hardware_before = recovery.hardware_frames();
            let submits_before = state.borrow().submits;
            let flips_before = state.borrow().flips;
            let outcome = recovery
                .present(
                    &mut scenario.renderer,
                    &scenario.desk,
                    &scenario.gui,
                    scenario.at,
                    now_ms,
                )
                .expect("mali idle present");
            assert_eq!(outcome, V3dPresentOutcome::Hardware);
            assert_eq!(recovery.hardware_frames(), hardware_before, "idle frame skips hardware");
            let desktop = recovery.desktop.as_ref().expect("mali desktop");
            assert_eq!(desktop.phase_counts(), phase_before, "idle frame runs no phases");
            assert_eq!(state.borrow().submits, submits_before, "idle frame submits nothing");
            assert_eq!(state.borrow().flips, flips_before, "idle frame flips nothing");
            idle_checks += 1;
        }

        assert_eq!(scheduled, P6_SAMPLES);
        assert_eq!(idle_checks, P6_CYCLES);
        assert_eq!(resize_frames, 2);
        assert_eq!(pointer_only_frames, P6_CYCLES);
        assert_eq!(full_refresh_checks, 6);
        assert_eq!(discard_checks, 2);
        assert!(oracle_samples >= 30, "oracle samples: {oracle_samples}");
        assert_eq!(scenario.menu_frames, P6_CYCLES);
        assert_eq!(scenario.sweep_frames, P6_CYCLES);
        assert!(scenario.gui_updates >= 12, "GUI texture updates: {}", scenario.gui_updates);
        let desktop = recovery.desktop.as_ref().expect("mali desktop");
        assert_eq!(
            desktop.phase_counts(),
            PhaseCounts {
                layout_phases: P6_SAMPLES as u64,
                prepaint_phases: P6_SAMPLES as u64,
                paint_phases: P6_SAMPLES as u64,
            }
        );
        assert_eq!(desktop.phase_log().len(), P6_SAMPLES * 3);
        let diag = recovery.diagnostics();
        assert_eq!(diag.hardware_frames, P6_SAMPLES as u64);
        assert_eq!(diag.software_frames, 0);
        assert_eq!(diag.resets, 0);
        assert_eq!(state.borrow().submits, P6_SAMPLES as u32);
        assert_eq!(state.borrow().flips, P6_SAMPLES as u32);
        assert!(diag.presenter.bo_frees >= 6, "resizes free old target BOs");
        assert_eq!(diag.presenter.target_reallocations, 2);
        let atlas = desktop.presenter.shared_atlas();
        assert_eq!(atlas.borrow().pending_len(), 0);
        assert!(atlas.borrow().len() > 0, "shared atlas retains live glyph/tile entries");
        assert!(peak_pending_uploads > 0, "atlas uploads were queued and drained");
        assert!(peak_scene_primitives <= 1024, "bounded scene primitives: {peak_scene_primitives}");
        assert!(peak_pending_uploads <= 256, "bounded pending uploads: {peak_pending_uploads}");
        assert!(
            peak_logical_bytes <= 16 * 1024 * 1024,
            "Mali logical BO/atlas memory bounded: {peak_logical_bytes}"
        );
        assert!(peak_atlas_tiles <= 2048, "bounded atlas tile count: {peak_atlas_tiles}");

        let mut sorted = times_us.clone();
        sorted.sort_unstable();
        let p50 = p6_percentile_us(&sorted, 50, 100);
        let p95 = p6_percentile_us(&sorted, 95, 100);
        let p99 = p6_percentile_us(&sorted, 99, 100);
        println!(
            "RIO_P6_METRICS backend=mali_mock samples={scheduled} p50_us={p50:.1} p95_us={p95:.1} p99_us={p99:.1} peak_logical_bytes={peak_logical_bytes} peak_pending_uploads={peak_pending_uploads} peak_scene_primitives={peak_scene_primitives} peak_pending_upload_bytes={peak_pending_upload_bytes} peak_bo_bytes={peak_bo_bytes} peak_atlas_tiles={peak_atlas_tiles} idle_checks={idle_checks} oracle_samples={oracle_samples} resize_frames={resize_frames} full_refresh_checks={full_refresh_checks} discard_checks={discard_checks}"
        );

        let bo_count_before = state.borrow().sizes.len();
        let bo_bytes_before: usize = state.borrow().sizes.values().map(|&size| size as usize).sum();
        let action = scenario.step(0, 0);
        assert!(matches!(action, P6Action::None));
        state.borrow_mut().fail_submit_remaining = 1;
        now_ms += 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("mali failing present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1);
        assert!(recovery.desktop.is_none(), "failed Mali presenter dropped");
        assert!(state.borrow().bos.is_empty(), "failed Mali presenter frees its BOs");
        assert!(recovery.take_software_invalidate(), "software repaint invalidated");
        recovery.note_software_frame(now_ms);
        let deadline = recovery.next_deadline().expect("retry deadline");
        assert_eq!(deadline, now_ms + 100);
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, deadline - 1)
            .expect("mali pre-deadline software present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1, "no tight retry loop");
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, deadline)
            .expect("mali recovery present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        assert_eq!(recovery.state(), &MaliState::Hardware);
        let diag = recovery.diagnostics();
        assert_eq!(diag.retries, 1);
        assert_eq!(diag.recoveries, 1);
        assert_eq!(diag.hardware_frames, P6_SAMPLES as u64 + 1);
        assert_eq!(diag.software_frames, 1);
        assert_eq!(state.borrow().sizes.len(), bo_count_before, "recovered BO count stable");
        assert_eq!(
            state.borrow().sizes.values().map(|&size| size as usize).sum::<usize>(),
            bo_bytes_before,
            "recovered logical BO bytes stable"
        );
        let desktop = recovery.desktop.as_ref().expect("recovered mali desktop");
        assert_eq!(
            desktop.phase_counts(),
            PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 }
        );
        let recovered_atlas = desktop.presenter.shared_atlas();
        assert_eq!(recovered_atlas.borrow().pending_len(), 0);
        p6_assert_mali_scene_matches_fresh(desktop, &scenario, "mali recovery frame");

        // Active drag reuses translated GUI tiles, then the settled frame
        // schedules exactly one full publication refresh and returns to idle.
        let id = scenario.add_gui_window(5);
        now_ms = deadline + 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("mali drag setup present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        let desktop = recovery.desktop.as_ref().expect("mali drag desktop");
        let full_before = desktop.gui_full_reads;
        scenario.begin_gui_drag_move(id);
        now_ms += 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("mali drag present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        let desktop = recovery.desktop.as_ref().expect("mali drag desktop");
        assert_eq!(desktop.gui_full_reads, full_before, "active drag reuses translated tiles");
        assert!(desktop.gui_cache.get(&id).is_some_and(|cached| cached.needs_refresh));
        scenario.desk.drag = DragMode::None;
        now_ms += 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("mali drag release present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        let desktop = recovery.desktop.as_ref().expect("mali drag desktop");
        assert_eq!(
            desktop.gui_full_reads,
            full_before + 1,
            "settled drag refreshes full GUI publication"
        );
        assert!(desktop.gui_cache.get(&id).is_some_and(|cached| !cached.needs_refresh));
        let phases_before = desktop.phase_counts();
        let hardware_before = recovery.hardware_frames();
        now_ms += 16;
        let outcome = recovery
            .present(&mut scenario.renderer, &scenario.desk, &scenario.gui, scenario.at, now_ms)
            .expect("mali post-drag idle present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        assert_eq!(recovery.hardware_frames(), hardware_before);
        let desktop = recovery.desktop.as_ref().expect("mali drag desktop");
        assert_eq!(desktop.phase_counts(), phases_before);
    }

    // ---- O4 ornament scene parity (host mocks + live WindowedDesktop) ----

    const ORNAMENT_SCREEN: Rectangle = Rectangle::from_coords(0, 0, 800, 600);

    fn ornament_resolved(
        theme: r9_desktop_config::OrnamentTheme,
    ) -> r9_desktop_config::ResolvedDesktop {
        r9_desktop_config::ResolvedDesktop {
            shadow: Some(r9_desktop_config::ShadowSpec {
                offset_x: 0,
                offset_y: 0,
                radius: 8,
                spread: 20,
                color: r9_desktop_config::Rgba { r: 0, g: 0, b: 0, a: 90 },
            }),
            ornaments: r9_desktop_config::Ornaments {
                enable: true,
                dwell_delay_ms: 500,
                growth_tick_ms: 100,
                default_theme: theme,
                pillar_ledges: r9_desktop_config::PillarLedges::Windows,
                pillar_fade: r9_desktop_config::PillarFade::BayerDither,
                vine_sway: false,
            },
            ..r9_desktop_config::ResolvedDesktop::default()
        }
    }

    fn ornament_desktop(
        resolved: r9_desktop_config::ResolvedDesktop,
    ) -> (SceneRenderer<FsAssets>, WindowedDesktop, MockGui, WinId, WinId) {
        let PreparedStyle { style, font, .. } = crate::desktop::prepare_style_with(
            &resolved,
            &r9_draw::fontfile::StdFontSource,
            &FsAssets,
            Some((ORNAMENT_SCREEN.dx() as u32, ORNAMENT_SCREEN.dy() as u32)),
        );
        let (mut desk, startup) =
            WindowedDesktop::for_launch(ORNAMENT_SCREEN, style, &LaunchPlan::default());
        let lower = startup.expect("initial window");
        desk.wm.set_geometry(lower, Rectangle::from_coords(180, 140, 460, 340));
        desk.wm.window_mut(lower).unwrap().label = "lower".into();
        desk.apply_shell_output(lower, "lower ornament window\n");
        let upper = desk.alloc_term_window(Some(Rectangle::from_coords(360, 220, 640, 460)));
        desk.wm.window_mut(upper).unwrap().label = "upper".into();
        desk.apply_shell_output(upper, "upper ornament window\n");
        let renderer = SceneRenderer::new(FsAssets, font, &desk.style.theme);
        (renderer, desk, MockGui::new(), lower, upper)
    }

    fn ornament_env(
        theme: r9_desktop_config::OrnamentTheme,
    ) -> (SceneRenderer<FsAssets>, WindowedDesktop, MockGui, WinId, WinId) {
        ornament_desktop(ornament_resolved(theme))
    }

    fn ornament_advance_to_art(
        desk: &mut WindowedDesktop,
        mut now: u64,
        ids: &[WinId],
    ) -> u64 {
        for _ in 0..200 {
            if ids.iter().all(|&id| !desk.ornaments.quads_for_window(id).is_empty()) {
                return now;
            }
            let Some(deadline) = desk.next_ornament_deadline() else {
                panic!("no ornament deadline while waiting for {ids:?}");
            };
            now = deadline.max(now);
            desk.sync_ornaments(now);
        }
        panic!("ornament art missing for {ids:?}");
    }

    fn ornament_advance_to_visual_change(
        desk: &mut WindowedDesktop,
        mut now: u64,
        what: &str,
    ) -> u64 {
        let start_revision = desk.ornament_visual_revision();
        for _ in 0..200 {
            let Some(deadline) = desk.next_ornament_deadline() else {
                panic!("no ornament deadline for {what}");
            };
            now = deadline.max(now);
            let update = desk.sync_ornaments(now);
            if update.visual_changed && desk.ornament_visual_revision() != start_revision {
                return now;
            }
        }
        panic!("no ornament visual change for {what}");
    }

    fn clone_mock_gui(gui: &MockGui) -> MockGui {
        MockGui {
            windows: gui.windows.clone(),
            requests: RefCell::new(Vec::new()),
        }
    }

    fn assert_base_scene_ornaments(scene: &Scene, desk: &WindowedDesktop, gui: &MockGui) {
        let screen = desk.wm.screen().canonical();
        let primitives = scene.primitives();
        let visible = desk.wm.visible_windows();
        let expected_shadows = visible
            .iter()
            .filter(|&&id| {
                let geom = desk.geometry(id).expect("geometry");
                desk.style.resolved.shadow.as_ref().is_some_and(|spec| {
                    make_shadow(geom.outer(), spec, desk.style.theme.window_corner_radius).is_some()
                })
            })
            .count();
        let shadow_count = primitives
            .iter()
            .filter(|primitive| matches!(primitive, ScenePrimitive::Shadow(_)))
            .count();
        assert_eq!(shadow_count, expected_shadows, "unexpected shadow count");

        let mut from = 0usize;
        for &id in &visible {
            let geom = desk.geometry(id).expect("geometry");
            let focused = desk.wm.focused() == Some(id);
            let expected_quads = ornament_scene_quads(desk.ornaments.quads_for_window(id), screen);
            let shadow = desk.style.resolved.shadow.as_ref().and_then(|spec| {
                make_shadow(geom.outer(), spec, desk.style.theme.window_corner_radius)
            });
            let start = if let Some(shadow) = shadow {
                let pos = primitives[from..]
                    .iter()
                    .position(|primitive| {
                        matches!(primitive, ScenePrimitive::Shadow(s) if *s == shadow)
                    })
                    .map(|i| from + i)
                    .unwrap_or_else(|| panic!("missing shadow for window {id}"));
                pos + 1
            } else {
                from
            };
            let end = start + expected_quads.len();
            let expected: Vec<ScenePrimitive> = expected_quads
                .iter()
                .cloned()
                .map(ScenePrimitive::Quad)
                .collect();
            assert!(
                end <= primitives.len(),
                "missing ornament quads for window {id}"
            );
            assert_eq!(
                &primitives[start..end],
                expected.as_slice(),
                "exact current ornament quads must immediately follow shadow for window {id}"
            );
            let mut cursor = end;
            if geom.has_border() {
                let border_color = to_draw_color(desk.style.theme.border(focused));
                let outer_radius = geom.outer_radius();
                if outer_radius > 0 || desk.style.theme.window_bevel {
                    assert!(
                        matches!(
                            primitives.get(cursor),
                            Some(ScenePrimitive::Quad(q))
                                if q.bounds == geom.outer()
                                    && q.background == border_color
                                    && q.corner_radii == [outer_radius as f32; 4]
                        ),
                        "border must follow ornaments for window {id}"
                    );
                    cursor += 1;
                    if desk.style.theme.window_bevel {
                        cursor += 4;
                    }
                } else {
                    let strips: Vec<ScenePrimitive> = geom
                        .border_strips()
                        .into_iter()
                        .filter(|rect| !rect.is_empty())
                        .map(|rect| ScenePrimitive::Quad(Quad::new(rect, border_color)))
                        .collect();
                    assert_eq!(
                        &primitives[cursor..cursor + strips.len()],
                        strips.as_slice(),
                        "border strips must follow ornaments for window {id}"
                    );
                    cursor += strips.len();
                }
            }
            let live_gui =
                desk.terms.get(&id).is_some_and(|term| term.gui_active) && gui.has(id);
            if live_gui {
                let publish = geom.publish();
                assert!(
                    publish.is_some_and(|publish| primitives[cursor..].iter().any(|primitive| {
                        match primitive {
                            ScenePrimitive::PolychromeSprite(sprite) => sprite.clip == publish,
                            ScenePrimitive::Quad(quad) => quad.bounds == publish,
                            _ => false,
                        }
                    })),
                    "body/GUI content must follow border for window {id}"
                );
                from = cursor;
            } else {
                let bg_rgba = desk.style.theme.window_background(focused);
                let opacity = desk.style.opacity(focused);
                let bg_color = to_draw_color(r9_desktop_config::Rgba {
                    a: scale_alpha(bg_rgba.a, opacity),
                    ..bg_rgba
                });
                let inner_radius = geom.inner_radius();
                let mut body = Quad::new(geom.inner(), bg_color);
                if inner_radius > 0 {
                    body = body.with_radius([inner_radius as f32; 4]);
                }
                assert!(
                    matches!(primitives.get(cursor), Some(ScenePrimitive::Quad(quad)) if *quad == body),
                    "body must follow border for window {id}"
                );
                from = cursor + 1;
            }
        }
    }

    fn fresh_renderer_for(desk: &WindowedDesktop) -> SceneRenderer<FsAssets> {
        let PreparedStyle { font, .. } = crate::desktop::prepare_style_with(
            &desk.style.resolved,
            &r9_draw::fontfile::StdFontSource,
            &FsAssets,
            Some((ORNAMENT_SCREEN.dx() as u32, ORNAMENT_SCREEN.dy() as u32)),
        );
        SceneRenderer::new(FsAssets, font, &desk.style.theme)
    }

    fn assert_v3d_fresh_scene(
        desktop: &V3dDesktop<V3dPresenter>,
        desk: &WindowedDesktop,
        gui: &MockGui,
        at: Point,
        what: &str,
    ) {
        let atlas = desktop.presenter.shared_atlas();
        let fresh_state = Rc::new(RefCell::new(MockV3dState::new()));
        let fresh_shared: Rc<RefCell<Box<dyn V3dDevice>>> =
            Rc::new(RefCell::new(Box::new(MockV3d(fresh_state))));
        let presenter = V3dPresenter::from_shared_with_atlas(
            fresh_shared,
            ORNAMENT_SCREEN.dx() as u32,
            ORNAMENT_SCREEN.dy() as u32,
            Rc::clone(&atlas),
        )
        .expect("fresh V3D presenter");
        let mut fresh = V3dDesktop::from_presenter(presenter);
        fresh.font_metrics = desktop.font_metrics;
        fresh.font_epoch = desktop.font_epoch;
        let mut renderer = fresh_renderer_for(desk);
        let fresh_gui = clone_mock_gui(gui);
        let frame = fresh
            .present(&mut renderer, desk, &fresh_gui, at)
            .expect("fresh V3D present")
            .expect("fresh V3D frame scheduled");
        assert_eq!(fresh.scene_rebuilds, 1, "{what}: fresh V3D built once");
        assert_eq!(fresh.pointer_only_frames, 0, "{what}: fresh V3D not pointer-only");
        assert_eq!(
            fresh.base_scene.as_ref(),
            desktop.base_scene.as_ref(),
            "{what}: V3D base scene differs from from-scratch oracle"
        );
        let expected = desktop.base_scene.as_ref().map_or(0, Scene::len)
            + usize::from(desktop.cursor_tile.is_some());
        assert_eq!(frame.primitives, expected, "{what}: V3D primitive count");
        assert_eq!(
            fresh.presenter_stats().render_calls,
            1,
            "{what}: fresh V3D render called once"
        );
        assert_eq!(
            fresh.presenter_stats().frames_rendered,
            1,
            "{what}: fresh V3D frame rendered once"
        );
    }

    fn assert_mali_fresh_scene(
        desktop: &V3dDesktop<MaliPresenter>,
        desk: &WindowedDesktop,
        gui: &MockGui,
        at: Point,
        what: &str,
    ) {
        let atlas = desktop.presenter.shared_atlas();
        let fresh_state = Rc::new(RefCell::new(MockMaliState::default()));
        let fresh_shared: Rc<RefCell<Box<dyn MaliDevice>>> =
            Rc::new(RefCell::new(Box::new(MockMali(fresh_state))));
        let presenter = MaliPresenter::from_shared_with_config_and_atlas(
            fresh_shared,
            ORNAMENT_SCREEN.dx() as u32,
            ORNAMENT_SCREEN.dy() as u32,
            MaliPresenterConfig { target_count: 3, wait_mode: MaliWaitMode::Deferred },
            Rc::clone(&atlas),
        )
        .expect("fresh Mali presenter");
        let mut fresh = V3dDesktop::from_presenter(presenter);
        fresh.font_metrics = desktop.font_metrics;
        fresh.font_epoch = desktop.font_epoch;
        let mut renderer = fresh_renderer_for(desk);
        let fresh_gui = clone_mock_gui(gui);
        let frame = fresh
            .present(&mut renderer, desk, &fresh_gui, at)
            .expect("fresh Mali present")
            .expect("fresh Mali frame scheduled");
        assert_eq!(fresh.scene_rebuilds, 1, "{what}: fresh Mali built once");
        assert_eq!(fresh.pointer_only_frames, 0, "{what}: fresh Mali not pointer-only");
        assert_eq!(
            fresh.base_scene.as_ref(),
            desktop.base_scene.as_ref(),
            "{what}: Mali base scene differs from from-scratch oracle"
        );
        let expected = desktop.base_scene.as_ref().map_or(0, Scene::len)
            + usize::from(desktop.cursor_tile.is_some());
        assert_eq!(frame.primitives, expected, "{what}: Mali primitive count");
        assert_eq!(
            fresh.presenter_stats().render_calls,
            1,
            "{what}: fresh Mali render called once"
        );
        assert_eq!(
            fresh.presenter_stats().frames_rendered,
            1,
            "{what}: fresh Mali frame rendered once"
        );
    }

    #[test]
    fn v3d_ornament_scene_order_revision_pointer_only_gui_and_oracle() {
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state.clone())), 800, 600).unwrap();
        let (mut renderer, mut desk, mut gui, lower, upper) =
            ornament_env(r9_desktop_config::OrnamentTheme::Moss);
        desk.terms.get_mut(&upper).unwrap().gui_active = true;
        let publish = desk.geometry(upper).and_then(|geom| geom.publish()).unwrap();
        gui.set_window(upper, publish, gui_pixels(publish, 7));

        let base = 10_000u64;
        desk.sync_ornaments(base);
        let mut now = ornament_advance_to_art(&mut desk, base, &[lower, upper]);
        assert!(!desk.ornaments.quads_for_window(lower).is_empty());
        assert!(!desk.ornaments.quads_for_window(upper).is_empty());
        let mut pointer = Point::new(40, 40);
        let first = v3d
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("first frame");
        let first_primitives = first.primitives;
        let first_draw_calls = first.draw_calls;
        let d0 = v3d.diagnostics();
        assert_eq!(d0.scene_rebuilds, 1);
        assert_eq!(d0.pointer_only_frames, 0);
        assert_eq!((d0.presenter.render_calls, d0.presenter.frames_rendered), (1, 1));
        assert_eq!(state.borrow().submits, 1);
        assert_eq!(
            v3d.snapshot.as_ref().expect("snapshot").ornament_revision,
            desk.ornament_visual_revision()
        );
        let initial_base = v3d.base_scene.clone().expect("base scene");
        assert_base_scene_ornaments(&initial_base, &desk, &gui);
        assert!(
            initial_base
                .primitives()
                .iter()
                .any(|primitive| matches!(primitive, ScenePrimitive::PolychromeSprite(_))),
            "GUI atlas tiles must be in the base scene"
        );
        assert!(!gui.take_requests().is_empty(), "initial GUI readback");
        assert_eq!(v3d.presenter.shared_atlas().borrow().pending_len(), 0);
        assert_v3d_fresh_scene(&v3d, &desk, &gui, pointer, "initial ornament GUI frame");

        let cached_base = v3d.base_scene.clone().expect("cached base");
        let revision_before_move = desk.ornament_visual_revision();
        pointer = Point::new(320, 210);
        let moved = v3d
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("pointer frame");
        let d1 = v3d.diagnostics();
        assert_eq!(d1.scene_rebuilds, 1, "unchanged revision reuses cached base");
        assert_eq!(d1.pointer_only_frames, 1);
        assert_eq!((d1.presenter.render_calls, d1.presenter.frames_rendered), (2, 2));
        assert_eq!(state.borrow().submits, 2);
        assert_eq!(desk.ornament_visual_revision(), revision_before_move);
        assert_eq!(v3d.base_scene.as_ref(), Some(&cached_base));
        assert!(gui.take_requests().is_empty(), "pointer-only must not read GUI back");
        assert_eq!(moved.primitives, first_primitives);
        assert_eq!(moved.draw_calls, first_draw_calls);

        let revision_before_growth = desk.ornament_visual_revision();
        now = ornament_advance_to_visual_change(&mut desk, now, "v3d growth");
        assert_ne!(desk.ornament_visual_revision(), revision_before_growth);
        let growth = v3d
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("growth frame");
        assert!(growth.primitives > 0);
        let d2 = v3d.diagnostics();
        assert_eq!(d2.scene_rebuilds, 2, "ornament revision change rebuilds base_scene");
        assert_eq!(d2.pointer_only_frames, 1, "revision frame is not pointer-only");
        assert_eq!((d2.presenter.render_calls, d2.presenter.frames_rendered), (3, 3));
        assert_eq!(state.borrow().submits, 3);
        let grown_base = v3d.base_scene.clone().expect("grown base");
        assert_ne!(grown_base, cached_base);
        assert_eq!(
            v3d.snapshot.as_ref().expect("snapshot").ornament_revision,
            desk.ornament_visual_revision()
        );
        assert_base_scene_ornaments(&grown_base, &desk, &gui);
        assert_eq!(v3d.presenter.shared_atlas().borrow().pending_len(), 0);
        let _ = gui.take_requests();
        assert_v3d_fresh_scene(&v3d, &desk, &gui, pointer, "after ornament growth");

        desk.wm.set_geometry(lower, Rectangle::from_coords(120, 100, 400, 300));
        now += 1;
        let update = desk.sync_ornaments(now);
        assert!(update.visual_changed, "geometry move must shed ornaments");
        assert!(desk.ornaments.quads_for_window(lower).is_empty());
        assert!(!desk.ornaments.quads_for_window(upper).is_empty());
        let _ = v3d
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("lifecycle frame");
        let d3 = v3d.diagnostics();
        assert_eq!(d3.scene_rebuilds, 3);
        assert_eq!(d3.pointer_only_frames, 1);
        assert_eq!((d3.presenter.render_calls, d3.presenter.frames_rendered), (4, 4));
        assert_eq!(state.borrow().submits, 4);
        let moved_base = v3d.base_scene.clone().expect("moved base");
        assert_base_scene_ornaments(&moved_base, &desk, &gui);
        let _ = gui.take_requests();
        assert_v3d_fresh_scene(&v3d, &desk, &gui, pointer, "after move lifecycle");

        let revision_before_regrow = desk.ornament_visual_revision();
        let _ = ornament_advance_to_art(&mut desk, now + 1, &[lower]);
        assert!(!desk.ornaments.quads_for_window(lower).is_empty());
        assert_ne!(desk.ornament_visual_revision(), revision_before_regrow);
        let _ = v3d
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("regrowth frame");
        let d4 = v3d.diagnostics();
        assert_eq!(d4.scene_rebuilds, 4);
        assert_eq!(d4.pointer_only_frames, 1);
        assert_eq!((d4.presenter.render_calls, d4.presenter.frames_rendered), (5, 5));
        assert_eq!(state.borrow().submits, 5);
        let regrown_base = v3d.base_scene.clone().expect("regrown base");
        assert_base_scene_ornaments(&regrown_base, &desk, &gui);
        let _ = gui.take_requests();
        assert_v3d_fresh_scene(&v3d, &desk, &gui, pointer, "after regrowth lifecycle");

        pointer = Point::new(333, 222);
        let pointed = v3d
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("post-lifecycle pointer frame");
        let d5 = v3d.diagnostics();
        assert_eq!(d5.scene_rebuilds, 4);
        assert_eq!(d5.pointer_only_frames, 2);
        assert_eq!((d5.presenter.render_calls, d5.presenter.frames_rendered), (6, 6));
        assert_eq!(state.borrow().submits, 6);
        assert_eq!(v3d.base_scene.as_ref(), Some(&regrown_base));
        assert!(gui.take_requests().is_empty());
        assert_eq!(
            pointed.primitives,
            regrown_base.len() + usize::from(v3d.cursor_tile.is_some())
        );
    }

    #[test]
    fn mali_ornament_scene_order_revision_pointer_only_and_oracle() {
        let state = Rc::new(RefCell::new(MockMaliState::default()));
        let mut mali = V3dDesktop::from_mali_device(
            Box::new(MockMali(Rc::clone(&state))),
            800,
            600,
            3,
        )
        .unwrap();
        let (mut renderer, mut desk, mut gui, lower, upper) =
            ornament_env(r9_desktop_config::OrnamentTheme::Moss);
        desk.terms.get_mut(&upper).unwrap().gui_active = true;
        let publish = desk.geometry(upper).and_then(|geom| geom.publish()).unwrap();
        gui.set_window(upper, publish, gui_pixels(publish, 5));

        let base = 10_000u64;
        desk.sync_ornaments(base);
        let mut now = ornament_advance_to_art(&mut desk, base, &[lower, upper]);
        let mut pointer = Point::new(40, 40);
        let first = mali
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("mali first");
        let first_primitives = first.primitives;
        assert_eq!(mali.scene_rebuilds, 1);
        assert_eq!(mali.pointer_only_frames, 0);
        let stats0 = mali.presenter_stats();
        assert_eq!((stats0.render_calls, stats0.frames_rendered), (1, 1));
        {
            let st = state.borrow();
            assert_eq!((st.submits, st.flips), (1, 1));
        }
        let initial_base = mali.base_scene.clone().expect("mali base");
        assert_base_scene_ornaments(&initial_base, &desk, &gui);
        assert!(!gui.take_requests().is_empty(), "initial Mali GUI readback");
        assert_eq!(mali.presenter.shared_atlas().borrow().pending_len(), 0);
        assert_mali_fresh_scene(&mali, &desk, &gui, pointer, "mali initial ornament GUI frame");

        let cached_base = mali.base_scene.clone().expect("cached mali base");
        let revision_before_move = desk.ornament_visual_revision();
        pointer = Point::new(320, 210);
        let moved = mali
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("mali pointer frame");
        assert_eq!(mali.scene_rebuilds, 1);
        assert_eq!(mali.pointer_only_frames, 1);
        let stats1 = mali.presenter_stats();
        assert_eq!((stats1.render_calls, stats1.frames_rendered), (2, 2));
        {
            let st = state.borrow();
            assert_eq!((st.submits, st.flips), (2, 2));
        }
        assert_eq!(desk.ornament_visual_revision(), revision_before_move);
        assert_eq!(mali.base_scene.as_ref(), Some(&cached_base));
        assert!(gui.take_requests().is_empty(), "Mali pointer-only must not read GUI back");
        assert_eq!(moved.primitives, first_primitives);

        let revision_before_growth = desk.ornament_visual_revision();
        now = ornament_advance_to_visual_change(&mut desk, now, "mali growth");
        assert_ne!(desk.ornament_visual_revision(), revision_before_growth);
        let growth = mali
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("mali growth frame");
        assert!(growth.primitives > 0);
        assert_eq!(mali.scene_rebuilds, 2, "Mali ornament revision change rebuilds base");
        assert_eq!(mali.pointer_only_frames, 1);
        let stats2 = mali.presenter_stats();
        assert_eq!((stats2.render_calls, stats2.frames_rendered), (3, 3));
        {
            let st = state.borrow();
            assert_eq!((st.submits, st.flips), (3, 3));
        }
        let grown_base = mali.base_scene.clone().expect("mali grown base");
        assert_ne!(grown_base, cached_base);
        assert_base_scene_ornaments(&grown_base, &desk, &gui);
        let _ = gui.take_requests();
        assert_mali_fresh_scene(&mali, &desk, &gui, pointer, "mali after growth");

        desk.wm.set_geometry(lower, Rectangle::from_coords(120, 100, 400, 300));
        now += 1;
        let update = desk.sync_ornaments(now);
        assert!(update.visual_changed);
        assert!(desk.ornaments.quads_for_window(lower).is_empty());
        assert!(!desk.ornaments.quads_for_window(upper).is_empty());
        let _ = mali
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("mali lifecycle frame");
        assert_eq!(mali.scene_rebuilds, 3);
        assert_eq!(mali.pointer_only_frames, 1);
        let stats3 = mali.presenter_stats();
        assert_eq!((stats3.render_calls, stats3.frames_rendered), (4, 4));
        {
            let st = state.borrow();
            assert_eq!((st.submits, st.flips), (4, 4));
        }
        let moved_base = mali.base_scene.clone().expect("mali moved base");
        assert_base_scene_ornaments(&moved_base, &desk, &gui);
        let _ = gui.take_requests();
        assert_mali_fresh_scene(&mali, &desk, &gui, pointer, "mali after move lifecycle");

        pointer = Point::new(333, 222);
        let pointed = mali
            .present(&mut renderer, &desk, &gui, pointer)
            .unwrap()
            .expect("mali post-lifecycle pointer frame");
        assert_eq!(mali.scene_rebuilds, 3);
        assert_eq!(mali.pointer_only_frames, 2);
        let stats4 = mali.presenter_stats();
        assert_eq!((stats4.render_calls, stats4.frames_rendered), (5, 5));
        {
            let st = state.borrow();
            assert_eq!((st.submits, st.flips), (5, 5));
        }
        assert_eq!(mali.base_scene.as_ref(), Some(&moved_base));
        assert!(gui.take_requests().is_empty());
        assert_eq!(
            pointed.primitives,
            moved_base.len() + usize::from(mali.cursor_tile.is_some())
        );
    }

    #[test]
    fn v3d_and_mali_ornament_quads_add_no_hitboxes() {
        let (mut renderer, mut desk, gui, lower, upper) =
            ornament_env(r9_desktop_config::OrnamentTheme::Moss);
        let base = 10_000u64;
        desk.sync_ornaments(base);
        let _now = ornament_advance_to_art(&mut desk, base, &[lower, upper]);
        let visible = desk.wm.visible_windows();
        assert_eq!(visible.len(), 2);
        for &id in &visible {
            let geom = desk.geometry(id).unwrap();
            let quads = desk.ornaments.quads_for_window(id);
            assert!(!quads.is_empty());
            for quad in quads {
                assert!(quad.rect.intersect(geom.outer()).is_none());
                assert!(ORNAMENT_SCREEN.contains_rect(quad.rect));
                let pt = Point::new(quad.rect.min.x, quad.rect.min.y);
                let expected = visible.iter().rev().copied().find(|&other| {
                    desk.geometry(other).is_some_and(|other_geom| other_geom.outer_contains(pt))
                });
                assert_eq!(
                    desk.wm.hit_test(pt),
                    expected,
                    "ornament point {pt:?} changed window hit test"
                );
            }
        }
        let state = Rc::new(RefCell::new(MockV3dState::new()));
        let mut v3d = V3dDesktop::from_device(Box::new(MockV3d(state)), 800, 600).unwrap();
        let layout = v3d
            .layout(&mut renderer, &desk, &gui, Point::new(40, 40))
            .expect("layout");
        assert_eq!(layout.hitboxes.len(), visible.len());
        assert!(layout.hitboxes.iter().all(|hitbox| visible.contains(&hitbox.id)));
        let prepaint = v3d.prepaint(&mut renderer, &desk, &gui, &layout);
        assert_eq!(prepaint.hitboxes.len(), visible.len());
        assert!(prepaint.hitboxes.iter().all(|hitbox| visible.contains(&hitbox.id)));
        let _ = v3d.paint(layout, prepaint).expect("paint");
        assert_base_scene_ornaments(v3d.base_scene.as_ref().unwrap(), &desk, &gui);
    }

    #[test]
    fn recovery_fallback_and_cpu_full_scene_keep_current_ornaments_once() {
        use crate::desktop::{FullScenePresenter, GuiMode, SoftSurface, SurfaceOp};

        let state = Rc::new(RefCell::new(MockV3dState::new()));
        state.borrow_mut().fail_submit_remaining = 1;
        let mut recovery = V3dRecovery::from_device(
            Box::new(MockV3d(state.clone())),
            800,
            600,
            config(3, &[100, 200, 400], false),
            0,
        );
        assert_eq!(recovery.state(), &V3dState::Hardware);
        let (mut renderer, mut desk, gui, lower, upper) =
            ornament_env(r9_desktop_config::OrnamentTheme::Moss);
        let base = 10_000u64;
        desk.sync_ornaments(base);
        let now = ornament_advance_to_art(&mut desk, base, &[lower, upper]);
        let at = Point::new(40, 40);
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, at, now)
            .expect("failing hardware present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert!(recovery.desktop.is_none());
        assert_eq!(state.borrow().reset_calls, 1);
        assert!(recovery.take_software_invalidate());

        let mut cpu = FullScenePresenter::new(GuiMode::Composite);
        let mut surface = SoftSurface::new(ORNAMENT_SCREEN);
        cpu.invalidate_all();
        let ops_before = surface.log.len();
        cpu.present(&mut surface, &mut renderer, &desk, at)
            .expect("cpu fallback present");
        let ops = &surface.log[ops_before..];
        assert_eq!(
            ops.iter()
                .filter(|op| matches!(op, SurfaceOp::Show(rect) if *rect == ORNAMENT_SCREEN))
                .count(),
            1,
            "exactly one complete full-screen show"
        );
        assert_eq!(
            ops.iter()
                .filter(|op| matches!(op, SurfaceOp::Upload { rect, blend: false } if *rect == ORNAMENT_SCREEN))
                .count(),
            1,
            "exactly one complete base upload"
        );
        let mut fresh_cpu = FullScenePresenter::new(GuiMode::Composite);
        let mut fresh_surface = SoftSurface::new(ORNAMENT_SCREEN);
        let mut fresh_renderer = fresh_renderer_for(&desk);
        fresh_cpu.invalidate_all();
        fresh_cpu
            .present(&mut fresh_surface, &mut fresh_renderer, &desk, at)
            .expect("fresh cpu oracle");
        assert_eq!(surface.screen.pixels, fresh_surface.screen.pixels);
        assert_eq!(cpu.screen_image(), fresh_cpu.screen_image());

        let disabled = r9_desktop_config::ResolvedDesktop {
            ornaments: r9_desktop_config::Ornaments::default(),
            ..ornament_resolved(r9_desktop_config::OrnamentTheme::Moss)
        };
        let (mut control_renderer, control_desk, _control_gui, _control_lower, _control_upper) =
            ornament_desktop(disabled);
        let mut control_cpu = FullScenePresenter::new(GuiMode::Composite);
        let mut control_surface = SoftSurface::new(ORNAMENT_SCREEN);
        control_cpu.invalidate_all();
        control_cpu
            .present(&mut control_surface, &mut control_renderer, &control_desk, at)
            .expect("disabled ornament control");
        let width = ORNAMENT_SCREEN.dx();
        let mut saw_ornament_pixel = false;
        'quads: for &id in &[lower, upper] {
            for quad in desk.ornaments.quads_for_window(id) {
                for y in quad.rect.min.y..quad.rect.max.y {
                    for x in quad.rect.min.x..quad.rect.max.x {
                        let index = (y * width + x) as usize;
                        if surface.screen.pixels[index] != control_surface.screen.pixels[index] {
                            saw_ornament_pixel = true;
                            break 'quads;
                        }
                    }
                }
            }
        }
        assert!(
            saw_ornament_pixel,
            "CPU fallback frame must include current ornament quads"
        );

        let deadline = recovery.next_deadline().expect("retry deadline");
        assert_eq!(deadline, now + 100);
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, at, deadline - 1)
            .expect("pre-deadline software present");
        assert_eq!(outcome, V3dPresentOutcome::Software);
        assert_eq!(state.borrow().reset_calls, 1);
        let outcome = recovery
            .present(&mut renderer, &desk, &gui, at, deadline)
            .expect("recovery present");
        assert_eq!(outcome, V3dPresentOutcome::Hardware);
        assert_eq!(recovery.state(), &V3dState::Hardware);
        assert_eq!(state.borrow().reset_calls, 1);
        let desktop = recovery.desktop.as_ref().expect("recovered v3d desktop");
        assert_eq!(desktop.scene_rebuilds, 1);
        assert_eq!(desktop.pointer_only_frames, 0);
        let stats = desktop.presenter_stats();
        assert_eq!((stats.render_calls, stats.frames_rendered), (1, 1));
        assert_eq!(recovery.hardware_frames(), 1);
        assert_base_scene_ornaments(desktop.base_scene.as_ref().unwrap(), &desk, &gui);
        assert_v3d_fresh_scene(desktop, &desk, &gui, at, "after v3d recovery");
    }
}

#[cfg(test)]
mod ornament_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use r9_desktop_config::Rgba;
    use r9_draw::{Color, Rectangle};
    use r9_gpui::scene::{Quad, Scene, ScenePrimitive, Shadow};
    use r9_gpui::theme::to_draw_color;
    use r9_gpui::{ScenePresenter, SoftwareScenePresenter, SoftwareSurface};

    use super::emit_ornament_quads;
    use crate::ornament::OrnamentQuad;

    const SCENE_W: u32 = 32;
    const SCENE_H: u32 = 24;

    struct OracleSurface {
        width: u32,
        height: u32,
        pixels: RefCell<Vec<u8>>,
        fills: RefCell<Vec<(Rectangle, Color)>>,
    }

    impl OracleSurface {
        fn new(width: u32, height: u32) -> Self {
            Self {
                width,
                height,
                pixels: RefCell::new(vec![0; (width as usize) * (height as usize) * 4]),
                fills: RefCell::new(Vec::new()),
            }
        }

        fn snapshot(&self) -> Vec<u8> {
            self.pixels.borrow().clone()
        }

        fn fills(&self) -> Vec<(Rectangle, Color)> {
            self.fills.borrow().clone()
        }
    }

    impl SoftwareSurface for OracleSurface {
        fn fill_rect(&self, rect: Rectangle, color: Color) -> std::io::Result<()> {
            self.fills.borrow_mut().push((rect, color));
            let screen = Rectangle::from_coords(0, 0, self.width as i32, self.height as i32);
            let Some(rect) = rect.canonical().intersect(screen) else {
                return Ok(());
            };
            if rect.is_empty() || color.a() == 0 {
                return Ok(());
            }
            let mut pixels = self.pixels.borrow_mut();
            let src = [color.r(), color.g(), color.b(), color.a()];
            for y in rect.min.y..rect.max.y {
                for x in rect.min.x..rect.max.x {
                    let off = ((y as usize) * (self.width as usize) + x as usize) * 4;
                    let dst = [pixels[off], pixels[off + 1], pixels[off + 2], pixels[off + 3]];
                    let out = source_over(dst, src);
                    pixels[off..off + 4].copy_from_slice(&out);
                }
            }
            Ok(())
        }

        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn source_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
        let a = u32::from(src[3]);
        let inv = 255 - a;
        let blend = |s: u8, d: u8| -> u8 {
            ((u32::from(s) * a + u32::from(d) * inv + 127) / 255) as u8
        };
        [blend(src[0], dst[0]), blend(src[1], dst[1]), blend(src[2], dst[2]), 255]
    }

    fn oracle_fill(
        pixels: &mut [u8],
        width: u32,
        height: u32,
        bounds: Rectangle,
        clip: Rectangle,
        color: Color,
    ) {
        let screen = Rectangle::from_coords(0, 0, width as i32, height as i32);
        let Some(rect) = bounds
            .canonical()
            .intersect(clip.canonical())
            .and_then(|rect| rect.intersect(screen))
        else {
            return;
        };
        if color.a() == 0 {
            return;
        }
        let src = [color.r(), color.g(), color.b(), color.a()];
        for y in rect.min.y..rect.max.y {
            for x in rect.min.x..rect.max.x {
                let off = ((y as usize) * (width as usize) + x as usize) * 4;
                let dst = [pixels[off], pixels[off + 1], pixels[off + 2], pixels[off + 3]];
                let out = source_over(dst, src);
                pixels[off..off + 4].copy_from_slice(&out);
            }
        }
    }

    fn oracle_frame(scene: &Scene, width: u32, height: u32) -> Vec<u8> {
        let screen = Rectangle::from_coords(0, 0, width as i32, height as i32);
        let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
        oracle_fill(&mut pixels, width, height, screen, screen, scene.background);
        for primitive in scene.primitives() {
            match primitive {
                ScenePrimitive::Quad(quad) => {
                    if quad.bounds.is_empty() {
                        continue;
                    }
                    assert!(
                        quad.border_widths.iter().all(|width| *width <= 0.0),
                        "oracle scenes use fill-only quads"
                    );
                    oracle_fill(
                        &mut pixels,
                        width,
                        height,
                        quad.bounds,
                        quad.clip,
                        quad.background,
                    );
                }
                ScenePrimitive::Shadow(shadow) => {
                    if !shadow.bounds.is_empty() {
                        oracle_fill(
                            &mut pixels,
                            width,
                            height,
                            shadow.bounds,
                            shadow.clip,
                            shadow.color,
                        );
                    }
                }
                _ => panic!("oracle scene contains an unsupported primitive"),
            }
        }
        pixels
    }

    fn render_software(
        scene: &Scene,
        width: u32,
        height: u32,
    ) -> (Vec<u8>, Vec<(Rectangle, Color)>) {
        let surface = Rc::new(OracleSurface::new(width, height));
        let mut presenter = SoftwareScenePresenter::new(
            surface.clone() as Rc<dyn SoftwareSurface>,
            width,
            height,
        );
        let frame = presenter.render(scene).expect("software presenter renders scene");
        assert_eq!(frame.primitives, scene.len());
        assert_eq!(frame.draw_calls, scene.len());
        assert!(frame.software);
        (surface.snapshot(), surface.fills())
    }

    fn assert_frame_eq(expected: &[u8], actual: &[u8], width: u32) {
        assert_eq!(expected.len(), actual.len());
        for (i, (want, got)) in expected.iter().zip(actual).enumerate() {
            if want != got {
                let px = i / 4;
                let x = px as u32 % width;
                let y = px as u32 / width;
                let off = px * 4;
                panic!(
                    "pixel ({x},{y}) mismatch: expected {:?}, got {:?}",
                    &expected[off..off + 4],
                    &actual[off..off + 4]
                );
            }
        }
    }

    fn pixel_at(pixels: &[u8], width: u32, x: usize, y: usize) -> [u8; 4] {
        let off = (y * width as usize + x) * 4;
        [pixels[off], pixels[off + 1], pixels[off + 2], pixels[off + 3]]
    }

    fn assert_ornament_quad(primitive: &ScenePrimitive, quad: &OrnamentQuad, screen: Rectangle) {
        let ScenePrimitive::Quad(emitted) = primitive else {
            panic!("ornament primitive must be ScenePrimitive::Quad");
        };
        assert_eq!(emitted.bounds, quad.rect);
        assert_eq!(emitted.clip, screen);
        assert_eq!(emitted.background, to_draw_color(quad.color));
        assert_eq!(emitted.border, Color::TRANSPARENT);
        assert_eq!(emitted.corner_radii, [0.0; 4]);
        assert_eq!(emitted.border_widths, [0.0; 4]);
    }

    struct SceneFixture {
        scene: Scene,
        quads_lower: [OrnamentQuad; 3],
        quads_upper: [OrnamentQuad; 2],
    }

    fn ordered_scene_fixture() -> SceneFixture {
        let screen = Rectangle::from_coords(0, 0, SCENE_W as i32, SCENE_H as i32);
        let mut scene = Scene::new(screen);
        scene.background = to_draw_color(Rgba { r: 16, g: 24, b: 32, a: 0xFF });

        let quads_lower = [
            OrnamentQuad {
                rect: Rectangle::from_coords(1, 6, 5, 10),
                color: Rgba { r: 220, g: 180, b: 60, a: 0xFF },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(2, 8, 5, 14),
                color: Rgba { r: 60, g: 140, b: 220, a: 128 },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(2, 8, 5, 14),
                color: Rgba { r: 240, g: 80, b: 120, a: 64 },
            },
        ];
        let quads_upper = [
            OrnamentQuad {
                rect: Rectangle::from_coords(4, 12, 20, 14),
                color: Rgba { r: 250, g: 250, b: 250, a: 160 },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(16, 15, 20, 20),
                color: Rgba { r: 10, g: 30, b: 20, a: 0xFF },
            },
        ];

        let mut shadow = Shadow::new(
            Rectangle::from_coords(4, 4, 20, 20),
            to_draw_color(Rgba { r: 0, g: 0, b: 0, a: 96 }),
            3.0,
        );
        shadow.clip = screen;
        scene.push(ScenePrimitive::Shadow(shadow));
        assert_eq!(emit_ornament_quads(&mut scene, screen, &quads_lower), 3);
        scene.push(ScenePrimitive::Quad(
            Quad::new(Rectangle::from_coords(6, 5, 18, 18), Color::rgba(180, 180, 180, 255))
                .with_radius([2.0; 4]),
        ));
        scene.push(ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(7, 6, 17, 17),
            Color::rgba(30, 70, 110, 255),
        )));

        let mut shadow = Shadow::new(
            Rectangle::from_coords(18, 7, 32, 23),
            to_draw_color(Rgba { r: 0, g: 0, b: 0, a: 80 }),
            3.0,
        );
        shadow.clip = screen;
        scene.push(ScenePrimitive::Shadow(shadow));
        assert_eq!(emit_ornament_quads(&mut scene, screen, &quads_upper), 2);
        scene.push(ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(20, 8, 31, 21),
            Color::rgba(180, 180, 180, 255),
        )));
        scene.push(ScenePrimitive::Quad(Quad::new(
            Rectangle::from_coords(21, 9, 30, 20),
            Color::rgba(60, 40, 90, 255),
        )));

        SceneFixture { scene, quads_lower, quads_upper }
    }

    #[test]
    fn emit_ornament_quads_preserves_fields_order_and_straight_alpha() {
        let screen = Rectangle::from_coords(0, 0, 64, 48);
        let quads = [
            OrnamentQuad {
                rect: Rectangle::from_coords(1, 2, 5, 7),
                color: Rgba { r: 0x11, g: 0x22, b: 0x33, a: 0xFF },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(5, 4, 12, 9),
                color: Rgba { r: 0xAA, g: 0xBB, b: 0xCC, a: 0x80 },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(5, 4, 12, 9),
                color: Rgba { r: 0x01, g: 0x02, b: 0x03, a: 0x40 },
            },
        ];
        let mut scene = Scene::new(screen);
        assert_eq!(emit_ornament_quads(&mut scene, screen, &quads), quads.len());
        assert_eq!(scene.len(), quads.len());
        for (i, quad) in quads.iter().enumerate() {
            assert_ornament_quad(&scene.primitives()[i], quad, screen);
        }
        let ScenePrimitive::Quad(translucent) = &scene.primitives()[1] else {
            unreachable!("checked above");
        };
        assert_eq!(translucent.background, Color(0xAABB_CC80));
        assert_eq!(translucent.background.a(), 0x80);
    }

    #[test]
    fn emit_ornament_quads_handles_empty_input_and_canonical_screen_clip() {
        let screen = Rectangle::from_coords(0, 0, 16, 12);
        let mut scene = Scene::new(screen);
        assert_eq!(emit_ornament_quads(&mut scene, screen, &[]), 0);
        assert!(scene.is_empty());

        let reversed = Rectangle::from_coords(16, 12, 0, 0);
        let quads = [OrnamentQuad {
            rect: Rectangle::from_coords(2, 3, 4, 5),
            color: Rgba::rgb(1, 2, 3),
        }];
        assert_eq!(emit_ornament_quads(&mut scene, reversed, &quads), 1);
        assert_ornament_quad(&scene.primitives()[0], &quads[0], screen);

        let empty_screen = Rectangle::from_coords(0, 0, 0, 0);
        let mut empty = Scene::new(empty_screen);
        assert_eq!(emit_ornament_quads(&mut empty, empty_screen, &quads), 1);
        assert_ornament_quad(&empty.primitives()[0], &quads[0], empty_screen);
    }

    #[test]
    fn scene_orders_ornaments_after_shadow_and_before_border_and_body() {
        let fixture = ordered_scene_fixture();
        let screen = Rectangle::from_coords(0, 0, SCENE_W as i32, SCENE_H as i32);
        let primitives = fixture.scene.primitives();
        assert_eq!(primitives.len(), 11);

        assert!(matches!(primitives[0], ScenePrimitive::Shadow(_)));
        for (i, quad) in fixture.quads_lower.iter().enumerate() {
            assert_ornament_quad(&primitives[1 + i], quad, screen);
        }
        let ScenePrimitive::Quad(lower_border) = &primitives[4] else {
            panic!("lower border must follow lower ornaments");
        };
        assert_eq!(lower_border.bounds, Rectangle::from_coords(6, 5, 18, 18));
        assert_eq!(lower_border.corner_radii, [2.0; 4]);
        let ScenePrimitive::Quad(lower_body) = &primitives[5] else {
            panic!("lower body must follow lower border");
        };
        assert_eq!(lower_body.bounds, Rectangle::from_coords(7, 6, 17, 17));

        assert!(matches!(primitives[6], ScenePrimitive::Shadow(_)));
        for (i, quad) in fixture.quads_upper.iter().enumerate() {
            assert_ornament_quad(&primitives[7 + i], quad, screen);
        }
        let ScenePrimitive::Quad(upper_border) = &primitives[9] else {
            panic!("upper border must follow upper ornaments");
        };
        assert_eq!(upper_border.bounds, Rectangle::from_coords(20, 8, 31, 21));
        let ScenePrimitive::Quad(upper_body) = &primitives[10] else {
            panic!("upper body must follow upper border");
        };
        assert_eq!(upper_body.bounds, Rectangle::from_coords(21, 9, 30, 20));
    }

    #[test]
    fn full_scene_oracle_matches_ordered_ornament_occlusion_pixels() {
        let fixture = ordered_scene_fixture();
        let expected = oracle_frame(&fixture.scene, SCENE_W, SCENE_H);
        let (actual, fills) = render_software(&fixture.scene, SCENE_W, SCENE_H);
        assert_frame_eq(&expected, &actual, SCENE_W);

        let screen = Rectangle::from_coords(0, 0, SCENE_W as i32, SCENE_H as i32);
        assert_eq!(fills.len(), 12);
        assert_eq!(fills[0], (screen, fixture.scene.background));
        for (i, quad) in fixture.quads_lower.iter().enumerate() {
            assert_eq!(fills[2 + i], (quad.rect, to_draw_color(quad.color)));
        }
        for (i, quad) in fixture.quads_upper.iter().enumerate() {
            assert_eq!(fills[8 + i], (quad.rect, to_draw_color(quad.color)));
        }
    }

    #[test]
    fn software_oracle_matches_canonical_rounding_for_opaque_and_overlapping_translucent_quads() {
        let screen = Rectangle::from_coords(0, 0, 24, 16);
        let background = Rgba { r: 32, g: 48, b: 64, a: 0xFF };
        let quads = [
            OrnamentQuad {
                rect: Rectangle::from_coords(2, 2, 12, 10),
                color: Rgba { r: 200, g: 50, b: 20, a: 0xFF },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(5, 5, 15, 13),
                color: Rgba { r: 40, g: 150, b: 180, a: 0x80 },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(8, 3, 18, 8),
                color: Rgba { r: 240, g: 64, b: 128, a: 0x60 },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(10, 4, 16, 7),
                color: Rgba { r: 16, g: 224, b: 48, a: 0x37 },
            },
        ];
        let mut scene = Scene::new(screen);
        scene.background = to_draw_color(background);
        assert_eq!(emit_ornament_quads(&mut scene, screen, &quads), 4);

        let (pixels, fills) = render_software(&scene, 24, 16);
        let expected = oracle_frame(&scene, 24, 16);
        assert_frame_eq(&expected, &pixels, 24);
        assert_eq!(fills.len(), 5);
        for (i, quad) in quads.iter().enumerate() {
            assert_eq!(fills[1 + i], (quad.rect, to_draw_color(quad.color)));
        }

        assert_eq!(pixel_at(&pixels, 24, 0, 0), [32, 48, 64, 255]);
        assert_eq!(pixel_at(&pixels, 24, 3, 3), [200, 50, 20, 255]);
        assert_eq!(pixel_at(&pixels, 24, 6, 12), [36, 99, 122, 255]);
        assert_eq!(pixel_at(&pixels, 24, 6, 6), [120, 100, 100, 255]);
        assert_eq!(pixel_at(&pixels, 24, 13, 7), [113, 86, 124, 255]);
        assert_eq!(pixel_at(&pixels, 24, 16, 4), [110, 54, 88, 255]);
        assert_eq!(pixel_at(&pixels, 24, 12, 4), [90, 91, 79, 255]);
        assert_eq!(pixel_at(&pixels, 24, 11, 5), [133, 116, 97, 255]);
        assert_eq!(pixel_at(&pixels, 24, 10, 4), [172, 91, 58, 255]);
        assert_eq!(pixel_at(&pixels, 24, 13, 5), [92, 116, 108, 255]);
    }

    #[test]
    fn translucent_overlap_order_is_observable_in_oracle_pixels() {
        let screen = Rectangle::from_coords(0, 0, 12, 8);
        let background = Rgba { r: 32, g: 48, b: 64, a: 0xFF };
        let first = OrnamentQuad {
            rect: Rectangle::from_coords(2, 1, 10, 7),
            color: Rgba { r: 240, g: 64, b: 128, a: 0x60 },
        };
        let second = OrnamentQuad {
            rect: Rectangle::from_coords(4, 2, 11, 6),
            color: Rgba { r: 16, g: 224, b: 48, a: 0x37 },
        };
        let build = |quads: &[OrnamentQuad]| {
            let mut scene = Scene::new(screen);
            scene.background = to_draw_color(background);
            assert_eq!(emit_ornament_quads(&mut scene, screen, quads), quads.len());
            scene
        };
        let forward = build(&[first.clone(), second.clone()]);
        let swapped = build(&[second, first]);

        let forward_expected = oracle_frame(&forward, 12, 8);
        let swapped_expected = oracle_frame(&swapped, 12, 8);
        let (forward_pixels, _) = render_software(&forward, 12, 8);
        let (swapped_pixels, _) = render_software(&swapped, 12, 8);
        assert_frame_eq(&forward_expected, &forward_pixels, 12);
        assert_frame_eq(&swapped_expected, &swapped_pixels, 12);

        assert_eq!(pixel_at(&forward_pixels, 12, 5, 3), [90, 91, 79, 255]);
        assert_eq!(pixel_at(&swapped_pixels, 12, 5, 3), [108, 78, 86, 255]);
        assert_ne!(forward_pixels, swapped_pixels);
    }

    #[test]
    fn software_oracle_crops_quads_to_screen_and_skips_off_screen_quads() {
        let width = 20;
        let height = 14;
        let screen = Rectangle::from_coords(0, 0, width, height);
        let background = Rgba { r: 10, g: 20, b: 30, a: 0xFF };
        let quads = [
            OrnamentQuad {
                rect: Rectangle::from_coords(-4, -3, 6, 5),
                color: Rgba { r: 200, g: 100, b: 50, a: 0xFF },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(14, 10, 30, 25),
                color: Rgba { r: 80, g: 160, b: 240, a: 0x80 },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(-2, 6, 25, 9),
                color: Rgba { r: 240, g: 200, b: 80, a: 0x64 },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(25, 0, 30, 5),
                color: Rgba { r: 255, g: 0, b: 0, a: 0xFF },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(-10, -10, -2, -2),
                color: Rgba { r: 0, g: 255, b: 0, a: 0xFF },
            },
            OrnamentQuad {
                rect: Rectangle::from_coords(20, 14, 22, 16),
                color: Rgba { r: 0, g: 0, b: 255, a: 0xFF },
            },
        ];
        let mut scene = Scene::new(screen);
        scene.background = to_draw_color(background);
        assert_eq!(emit_ornament_quads(&mut scene, screen, &quads), quads.len());
        assert_eq!(scene.len(), quads.len());

        let (pixels, fills) = render_software(&scene, width as u32, height as u32);
        let expected = oracle_frame(&scene, width as u32, height as u32);
        assert_frame_eq(&expected, &pixels, width as u32);
        assert_eq!(
            fills,
            [
                (screen, scene.background),
                (Rectangle::from_coords(0, 0, 6, 5), to_draw_color(quads[0].color)),
                (Rectangle::from_coords(14, 10, 20, 14), to_draw_color(quads[1].color)),
                (Rectangle::from_coords(0, 6, 20, 9), to_draw_color(quads[2].color)),
            ]
        );

        assert_eq!(pixel_at(&pixels, width as u32, 0, 0), [200, 100, 50, 255]);
        assert_eq!(pixel_at(&pixels, width as u32, 19, 13), [45, 90, 135, 255]);
        assert_eq!(pixel_at(&pixels, width as u32, 0, 7), [100, 91, 50, 255]);
        assert_eq!(pixel_at(&pixels, width as u32, 5, 10), [10, 20, 30, 255]);
        assert_eq!(pixel_at(&pixels, width as u32, 13, 13), [10, 20, 30, 255]);
    }
}
