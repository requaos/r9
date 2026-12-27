//! Rio living window ornaments: deterministic core contract, manager, rasterizer,
//! math helpers, and the four theme modules.
//!
//! All geometry is emitted as ordered integer [`OrnamentQuad`] values clipped to
//! the screen and strictly outside the owning window's canonical outer rectangle.

pub mod filigree;
pub mod manager;
pub mod math;
pub mod moss;
pub mod pillars;
pub mod raster;
pub mod serifs;

use r9_desktop_config::{OrnamentTheme, PillarFade, PillarLedges, Rgba};
use r9_draw::geom::Rectangle;

use crate::window::WinId;

pub use filigree::FiligreeTheme;
pub use manager::RioOrnamentManager;
pub use moss::MossTheme;
pub use pillars::PillarsTheme;
pub use raster::{push_rect, push_tapered_path, quads_bounds};
pub use serifs::SerifSketchTheme;

// Plan §3.4 safety and resource bounds.
pub const MAX_ORNAMENTED_WINDOWS: usize = 32;
pub const MAX_GENERATOR_BYTES_PER_WINDOW: usize = 2_097_152;
pub const MAX_ORNAMENT_MEMORY_BYTES_TOTAL: usize = 8_388_608;
pub const MAX_OCCUPANCY_GRID_BYTES_TOTAL: usize = 2_097_152;
pub const MAX_ORNAMENT_DIAGNOSTICS: usize = 32;
pub const MAX_PATH_POINTS_PER_STROKE: usize = 512;
pub const MAX_POINTS_PER_WINDOW: usize = 16_384;
pub const MAX_QUADS_PER_WINDOW: usize = 4_096;
pub const MAX_QUADS_TOTAL: usize = 16_384;
pub const MAX_MOSS_BORDER_CELLS: usize = 16_384;
pub const MAX_MUSHROOMS_PER_WINDOW: usize = 256;
pub const MAX_VINES_PER_WINDOW: usize = 64;
pub const MAX_PILLAR_COLUMNS_PER_WINDOW: usize = 64;
pub const MAX_SERIF_PLATES_PER_WINDOW: usize = 4;
pub const MAX_GUIDE_PATHS_PER_PLATE: usize = 16;
pub const MAX_BEZIER_PATHS_PER_PLATE: usize = 8;
pub const MAX_FILIGREE_TENDRILS: usize = 28;
pub const MAX_OCCUPANCY_GRID_CELLS: usize = 262_144;
pub const MAX_OCCUPANCY_GRID_BYTES: usize = 1_048_576;
pub const MAX_CATCH_UP_MS: u64 = 2_000;
pub const MAX_PROCEDURAL_QUANTA_PER_TICK: usize = 16;

/// Fixed per-entry manager overhead accounted for every admitted window.
pub const ENTRY_OVERHEAD_BYTES: usize = 1024;

/// One integer screen-space rectangle with straight-alpha colour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrnamentQuad {
    pub rect: Rectangle,
    pub color: Rgba,
}

/// Worst-case cached quad storage reserved for one admitted window.
pub const QUAD_CACHE_RESERVE_BYTES: usize =
    MAX_QUADS_PER_WINDOW * core::mem::size_of::<OrnamentQuad>();

/// Pre-allocation resource request computed by a theme without allocating.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceRequest {
    pub bytes: usize,
    pub grid_bytes: usize,
}

/// Bounded, coded theme/manager overflow error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrnamentOverflow {
    InvalidGeometry,
    CollectionBudget,
    PointBudget,
    GridBudget,
    QuadBudget,
}

/// Environment passed to themes. `theme` is always a concrete theme, never
/// `ByLabel`. `ledges` holds the canonical outer rectangles of visible,
/// stationary, lower windows in back-to-front order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeContext<'a> {
    pub id: WinId,
    pub outer: Rectangle,
    pub screen: Rectangle,
    pub theme: OrnamentTheme,
    pub pillar_ledges: PillarLedges,
    pub pillar_fade: PillarFade,
    pub vine_sway: bool,
    pub ledges: &'a [Rectangle],
}

/// Common theme generator contract. Every allocation must be bounded by the
/// value returned from `resource_request`.
pub trait ThemeGenerator {
    fn resource_request(ctx: &ThemeContext<'_>) -> Result<ResourceRequest, OrnamentOverflow>
    where
        Self: Sized;

    fn new(ctx: &ThemeContext<'_>) -> Result<Self, OrnamentOverflow>
    where
        Self: Sized;

    fn advance(&mut self, dt_ms: u64, ctx: &ThemeContext<'_>) -> Result<(), OrnamentOverflow>;

    fn sync_environment(&mut self, _ctx: &ThemeContext<'_>) -> Result<bool, OrnamentOverflow> {
        Ok(false)
    }

    fn emit_quads(
        &mut self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow>;

    fn is_mature(&self) -> bool;

    fn has_eligible_sway(&self) -> bool {
        false
    }

    fn allocated_bytes(&self) -> usize;

    fn grid_bytes(&self) -> usize {
        0
    }

    /// Resolves `ByLabel` with the plan's case-sensitive substring precedence.
    fn resolve_theme(theme: OrnamentTheme, label: &str) -> OrnamentTheme
    where
        Self: Sized,
    {
        resolve_theme(theme, label)
    }
}

/// Resolves `ByLabel` with the plan's case-sensitive substring precedence:
/// `acme`/`sam` => Serifs, `stats`/`winwatch`/`faces` => Pillars,
/// `page`/`proof` => Filigree, else Moss. Concrete themes pass through.
pub fn resolve_theme(theme: OrnamentTheme, label: &str) -> OrnamentTheme {
    match theme {
        OrnamentTheme::ByLabel => {
            if label.contains("acme") || label.contains("sam") {
                OrnamentTheme::Serifs
            } else if label.contains("stats") || label.contains("winwatch") || label.contains("faces")
            {
                OrnamentTheme::Pillars
            } else if label.contains("page") || label.contains("proof") {
                OrnamentTheme::Filigree
            } else {
                OrnamentTheme::Moss
            }
        }
        concrete => concrete,
    }
}

fn concrete_ctx<'a>(theme: OrnamentTheme, ctx: &ThemeContext<'a>) -> ThemeContext<'a> {
    let mut copy = *ctx;
    copy.theme = if theme == OrnamentTheme::ByLabel {
        if copy.theme == OrnamentTheme::ByLabel {
            OrnamentTheme::Moss
        } else {
            copy.theme
        }
    } else {
        theme
    };
    copy
}

/// Concrete enum dispatch over the four theme generators.
#[derive(Debug)]
pub enum ThemeDispatch {
    Moss(MossTheme),
    Pillars(PillarsTheme),
    Serifs(SerifSketchTheme),
    Filigree(FiligreeTheme),
}

impl ThemeDispatch {
    pub fn resolve_theme(theme: OrnamentTheme, label: &str) -> OrnamentTheme {
        resolve_theme(theme, label)
    }

    pub fn resource_request(
        theme: OrnamentTheme,
        ctx: &ThemeContext<'_>,
    ) -> Result<ResourceRequest, OrnamentOverflow> {
        let concrete = concrete_ctx(theme, ctx);
        match concrete.theme {
            OrnamentTheme::Moss => MossTheme::resource_request(&concrete),
            OrnamentTheme::Pillars => PillarsTheme::resource_request(&concrete),
            OrnamentTheme::Serifs => SerifSketchTheme::resource_request(&concrete),
            OrnamentTheme::Filigree => FiligreeTheme::resource_request(&concrete),
            OrnamentTheme::ByLabel => Ok(ResourceRequest::default()),
        }
    }

    pub fn new(
        theme: OrnamentTheme,
        ctx: &ThemeContext<'_>,
    ) -> Result<Self, OrnamentOverflow> {
        let concrete = concrete_ctx(theme, ctx);
        Ok(match concrete.theme {
            OrnamentTheme::Moss => ThemeDispatch::Moss(MossTheme::new(&concrete)?),
            OrnamentTheme::Pillars => ThemeDispatch::Pillars(PillarsTheme::new(&concrete)?),
            OrnamentTheme::Serifs => ThemeDispatch::Serifs(SerifSketchTheme::new(&concrete)?),
            OrnamentTheme::Filigree => ThemeDispatch::Filigree(FiligreeTheme::new(&concrete)?),
            OrnamentTheme::ByLabel => ThemeDispatch::Moss(MossTheme::new(&concrete)?),
        })
    }

    pub fn theme(&self) -> OrnamentTheme {
        match self {
            ThemeDispatch::Moss(_) => OrnamentTheme::Moss,
            ThemeDispatch::Pillars(_) => OrnamentTheme::Pillars,
            ThemeDispatch::Serifs(_) => OrnamentTheme::Serifs,
            ThemeDispatch::Filigree(_) => OrnamentTheme::Filigree,
        }
    }

    fn concrete_for<'a>(&self, ctx: &ThemeContext<'a>) -> ThemeContext<'a> {
        concrete_ctx(self.theme(), ctx)
    }

    pub fn advance(
        &mut self,
        dt_ms: u64,
        ctx: &ThemeContext<'_>,
    ) -> Result<(), OrnamentOverflow> {
        let concrete = self.concrete_for(ctx);
        match self {
            ThemeDispatch::Moss(g) => g.advance(dt_ms, &concrete),
            ThemeDispatch::Pillars(g) => g.advance(dt_ms, &concrete),
            ThemeDispatch::Serifs(g) => g.advance(dt_ms, &concrete),
            ThemeDispatch::Filigree(g) => g.advance(dt_ms, &concrete),
        }
    }

    pub fn sync_environment(
        &mut self,
        ctx: &ThemeContext<'_>,
    ) -> Result<bool, OrnamentOverflow> {
        let concrete = self.concrete_for(ctx);
        match self {
            ThemeDispatch::Moss(g) => g.sync_environment(&concrete),
            ThemeDispatch::Pillars(g) => g.sync_environment(&concrete),
            ThemeDispatch::Serifs(g) => g.sync_environment(&concrete),
            ThemeDispatch::Filigree(g) => g.sync_environment(&concrete),
        }
    }

    pub fn emit_quads(
        &mut self,
        ctx: &ThemeContext<'_>,
        out: &mut Vec<OrnamentQuad>,
    ) -> Result<(), OrnamentOverflow> {
        let concrete = self.concrete_for(ctx);
        match self {
            ThemeDispatch::Moss(g) => g.emit_quads(&concrete, out),
            ThemeDispatch::Pillars(g) => g.emit_quads(&concrete, out),
            ThemeDispatch::Serifs(g) => g.emit_quads(&concrete, out),
            ThemeDispatch::Filigree(g) => g.emit_quads(&concrete, out),
        }
    }

    pub fn is_mature(&self) -> bool {
        match self {
            ThemeDispatch::Moss(g) => g.is_mature(),
            ThemeDispatch::Pillars(g) => g.is_mature(),
            ThemeDispatch::Serifs(g) => g.is_mature(),
            ThemeDispatch::Filigree(g) => g.is_mature(),
        }
    }

    pub fn has_eligible_sway(&self) -> bool {
        match self {
            ThemeDispatch::Moss(g) => g.has_eligible_sway(),
            ThemeDispatch::Pillars(g) => g.has_eligible_sway(),
            ThemeDispatch::Serifs(g) => g.has_eligible_sway(),
            ThemeDispatch::Filigree(g) => g.has_eligible_sway(),
        }
    }

    pub fn allocated_bytes(&self) -> usize {
        match self {
            ThemeDispatch::Moss(g) => g.allocated_bytes(),
            ThemeDispatch::Pillars(g) => g.allocated_bytes(),
            ThemeDispatch::Serifs(g) => g.allocated_bytes(),
            ThemeDispatch::Filigree(g) => g.allocated_bytes(),
        }
    }

    pub fn grid_bytes(&self) -> usize {
        match self {
            ThemeDispatch::Moss(g) => g.grid_bytes(),
            ThemeDispatch::Pillars(g) => g.grid_bytes(),
            ThemeDispatch::Serifs(g) => g.grid_bytes(),
            ThemeDispatch::Filigree(g) => g.grid_bytes(),
        }
    }
}

/// Snapshot of one visible window, ordered back-to-front by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrnamentWindowSnapshot<'a> {
    pub id: WinId,
    pub outer: Rectangle,
    pub z_position: u32,
    pub label: &'a str,
    pub interacting: bool,
}

/// Result of reconciliation/tick/config changes for the presenter scheduler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrnamentUpdate {
    pub visual_changed: bool,
    /// Old ∪ new visible ornament quad bounds clipped to the screen (hints only).
    pub scheduling_bounds: Option<Rectangle>,
}

impl OrnamentUpdate {
    pub fn merge(self, other: Self) -> Self {
        Self {
            visual_changed: self.visual_changed || other.visual_changed,
            scheduling_bounds: merge_bounds(self.scheduling_bounds, other.scheduling_bounds),
        }
    }
}

pub(crate) fn merge_bounds(
    a: Option<Rectangle>,
    b: Option<Rectangle>,
) -> Option<Rectangle> {
    match (a, b) {
        (None, None) => None,
        (Some(r), None) | (None, Some(r)) => Some(r),
        (Some(a), Some(b)) => Some(Rectangle::from_coords(
            a.min.x.min(b.min.x),
            a.min.y.min(b.min.y),
            a.max.x.max(b.max.x),
            a.max.y.max(b.max.y),
        )),
    }
}

/// Fixed coded diagnostic kinds; no heap strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OrnamentDiagnosticCode {
    InvalidGeometry,
    GeneratorOverflow,
    WindowLimit,
    MemoryLimit,
    GridLimit,
    QuadLimit,
    GeneratorBudget,
}

/// One bounded diagnostic entry with coalesced repeat count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrnamentDiagnostic {
    pub code: OrnamentDiagnosticCode,
    pub window_id: Option<WinId>,
    pub count: u32,
}

/// Live resource accounting snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrnamentResourceStats {
    pub windows: usize,
    pub bytes: usize,
    pub grid_bytes: usize,
    pub quads: usize,
    pub shed: u64,
}

